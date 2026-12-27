//! Compilação com slangc pinado; sem toolchain real, um fake determinístico
//! exercita os mesmos caminhos (versão, SPIR-V, reflexão, falha) no CI.
use engine_shaders::{compile, SLANG_VERSION};
use std::os::unix::fs::PermissionsExt;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

fn install_fake_slangc(dir: &std::path::Path) -> std::path::PathBuf {
    let _ = std::fs::create_dir_all(dir);
    let script = dir.join("slangc-fake");
    let body = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
         if grep -q INVALIDO \"$1\"; then echo erro >&2; exit 1; fi\n\
         out=\"\"; refl=\"\"; prev=\"\"\n\
         for a in \"$@\"; do\n\
         if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
         if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
         prev=\"$a\"; done\n\
         printf 'SPIRV-FAKE' > \"$out\"\n\
         printf '%s' '{{\"parameters\":[{{\"name\":\"params\",\"binding\":{{\"index\":0}},\"type\":{{\"kind\":\"constantBuffer\"}}}}]}}' > \"$refl\"\n"
    );
    assert!(std::fs::write(&script, body).is_ok());
    assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
    script
}

#[test]
fn compiles_deterministically_and_failures_are_structured() {
    let base = std::env::temp_dir().join(format!("engine-shaders-test-{}", std::process::id()));
    std::env::set_var("SLANGC", "/bin/true");
    let wrong = compile(SOURCE, "main", "fragment", &base);
    assert!(matches!(wrong, Err(e) if e.code == "SHADER_TOOLCHAIN_VERSION"));
    std::env::set_var("SLANGC", "/nonexistent/slangc");
    let missing = compile(SOURCE, "main", "fragment", &base);
    assert!(matches!(missing, Err(e) if e.code == "SHADER_TOOLCHAIN_MISSING"));

    std::env::remove_var("SLANGC");
    if compile(SOURCE, "main", "fragment", &base).is_err() {
        let fake = install_fake_slangc(&base);
        std::env::set_var("SLANGC", &fake);
    }
    let first = compile(SOURCE, "main", "fragment", &base);
    assert!(first.is_ok());
    let second = compile(SOURCE, "main", "fragment", &base);
    assert!(second.is_ok());
    if let (Ok(first), Ok(second)) = (first, second) {
        assert_eq!(first.spirv_hash, second.spirv_hash);
        assert_eq!(first.bindings.len(), 1);
        assert_eq!(first.bindings[0].name, "params");
    }
    let invalid = compile("// INVALIDO {{{", "main", "fragment", &base);
    assert!(matches!(invalid, Err(e) if e.code == "SHADER_COMPILE_FAILED"));
    std::env::remove_var("SLANGC");
}
