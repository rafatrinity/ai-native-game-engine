//! `compile_with_timeout` (fatia 1 da #91): a toolchain do ambiente
//! (`SLANGC`) com teto explícito — é o caminho que o `shader_check` do MCP
//! usa para repassar o deadline da chamada. Um único teste sequencial,
//! porque ele muta o ambiente do processo.
use engine_shaders::{compile_with_timeout, SLANG_VERSION};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

fn install_fake(dir: &Path, name: &str, sleep_secs: u32) -> PathBuf {
    let script = dir.join(name);
    let body = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
         sleep {sleep_secs}\n\
         out=\"\"; refl=\"\"; prev=\"\"\n\
         for a in \"$@\"; do\n\
         if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
         if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
         prev=\"$a\"; done\n\
         printf 'SPIRV-FAKE' > \"$out\"\n\
         printf '%s' '{{\"parameters\":[{{\"name\":\"tex\",\"binding\":{{\"index\":1}},\"type\":{{\"kind\":\"resource\",\"baseShape\":\"texture2D\"}}}}]}}' > \"$refl\"\n"
    );
    assert!(std::fs::write(&script, body).is_ok());
    assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
    script
}

#[test]
fn compile_with_timeout_uses_env_toolchain_and_deadline() {
    let base = std::env::temp_dir().join(format!("engine-shaders-timeout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    assert!(std::fs::create_dir_all(&base).is_ok());
    let work = base.join("work");

    // Toolchain ausente: diagnóstico estruturado, sem crash.
    std::env::set_var("SLANGC", "/nonexistent/slangc");
    std::env::remove_var("SLANGC_SHA256");
    let missing = compile_with_timeout(SOURCE, "main", "fragment", &work, Duration::from_secs(5));
    assert!(matches!(missing, Err(e) if e.code == "SHADER_TOOLCHAIN_MISSING"));

    // Teto curto chega à compilação: fake lento estoura o deadline.
    let slow = install_fake(&base, "slangc-slow", 5);
    std::env::set_var("SLANGC", &slow);
    let timed_out = compile_with_timeout(
        SOURCE,
        "main",
        "fragment",
        &work,
        Duration::from_millis(300),
    );
    assert!(
        matches!(&timed_out, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"),
        "teto de 300ms deveria estourar: {timed_out:?}"
    );

    // Fake rápido dentro do teto compila e a reflexão traz o baseShape.
    let fast = install_fake(&base, "slangc-fast", 0);
    std::env::set_var("SLANGC", &fast);
    let compiled = compile_with_timeout(SOURCE, "main", "fragment", &work, Duration::from_secs(10));
    assert!(compiled.is_ok(), "compilação com fake falhou: {compiled:?}");
    if let Ok(compiled) = compiled {
        assert_eq!(compiled.bindings.len(), 1);
        assert_eq!(compiled.bindings[0].kind, "resource");
        assert_eq!(
            compiled.bindings[0].base_shape.as_deref(),
            Some("texture2D")
        );
    }
    std::env::remove_var("SLANGC");
    let _ = std::fs::remove_dir_all(&base);
}
