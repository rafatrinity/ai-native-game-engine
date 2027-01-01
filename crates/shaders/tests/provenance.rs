//! Proveniência de shader (issue #49, fatia 3): `CompiledShader` carrega
//! `ArtifactProvenance` validável construída da fonte exata, entry/stage,
//! target spirv e toolchain slangc pinada com checksum do executável
//! verificado. O fake determinístico existente (mesmo padrão de
//! `wave1.rs`/`compile.rs`) exercita a compilação sem toolchain real —
//! inclusive o caso em que ele "compilaria" um `#include` que a
//! proveniência não capturaria, que tem de falhar.
use engine_shaders::{compile_with_toolchain, verify_toolchain_at, SLANG_VERSION};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

fn unique_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-shaders-provenance-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

/// Fake slangc no padrão existente; `marker` muda os bytes do executável
/// (e portanto o checksum da toolchain) sem mudar o comportamento.
fn install_fake(dir: &Path, marker: &str) -> PathBuf {
    let script = dir.join("slangc-fake");
    let body = format!(
        "#!/bin/sh\n\
         # {marker}\n\
         if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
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
fn compiled_shader_carries_validatable_provenance() {
    let dir = unique_dir("valid");
    let fake = install_fake(&dir, "v1");
    let work = unique_dir("valid-work");
    let compiled = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_secs(10),
    );
    assert!(compiled.is_ok(), "compilação com fake falhou: {compiled:?}");
    if let Ok(compiled) = compiled {
        let provenance = &compiled.provenance;
        assert!(provenance.validate().is_ok());
        let identity = &provenance.identity;
        assert_eq!(identity.source.path, "shader.slang");
        assert!(identity.includes.is_empty());
        assert!(identity.defines.is_empty());
        assert!(identity.dependencies.is_empty());
        assert_eq!(identity.target, "spirv");
        assert_eq!(
            identity.options.get("entry").map(String::as_str),
            Some("main")
        );
        assert_eq!(
            identity.options.get("stage").map(String::as_str),
            Some("fragment")
        );
        assert_eq!(identity.toolchain.name, "slangc");
        assert_eq!(identity.toolchain.version, SLANG_VERSION);
        // Checksum é o do executável verificado, não um valor declarado.
        let verified = verify_toolchain_at(&fake, None, Duration::from_secs(5));
        assert!(verified.is_ok());
        if let Ok(verified) = verified {
            assert_eq!(
                identity.toolchain.checksum,
                format!("sha256:{}", verified.sha256)
            );
        }
    }
}

#[test]
fn provenance_hash_tracks_source_entry_stage_and_toolchain_bytes() {
    let dir = unique_dir("tracks");
    let fake = install_fake(&dir, "v1");
    let work = unique_dir("tracks-work");
    let compile_hash = |source: &str, entry: &str, stage: &str, tool: &Path| {
        compile_with_toolchain(source, entry, stage, &work, tool, Duration::from_secs(10))
            .map(|compiled| compiled.provenance.artifact_hash)
    };
    let baseline = compile_hash(SOURCE, "main", "fragment", &fake);
    assert!(baseline.is_ok(), "baseline falhou: {baseline:?}");
    // Repetir os mesmos inputs reproduz o mesmo artifact_hash.
    assert_eq!(baseline, compile_hash(SOURCE, "main", "fragment", &fake));
    // Fonte, entry e stage mudam o hash mesmo com o fake produzindo o
    // mesmo SPIR-V: a identidade é dos inputs, não só da saída.
    let changed_source = format!("{SOURCE}// comentário muda os bytes da fonte\n");
    for changed in [
        compile_hash(&changed_source, "main", "fragment", &fake),
        compile_hash(SOURCE, "other_main", "fragment", &fake),
        compile_hash(SOURCE, "main", "vertex", &fake),
    ] {
        assert!(changed.is_ok(), "compilação alterada falhou: {changed:?}");
        assert_ne!(baseline, changed);
    }
    // Executável com outros bytes (mesma versão reportada) é outra
    // toolchain na identidade.
    let other_dir = unique_dir("tracks-other-tool");
    let other_fake = install_fake(&other_dir, "v2");
    let changed_toolchain = compile_hash(SOURCE, "main", "fragment", &other_fake);
    assert!(changed_toolchain.is_ok());
    assert_ne!(baseline, changed_toolchain);
}

#[test]
fn unresolved_include_fails_even_though_fake_would_compile() {
    let dir = unique_dir("include");
    let fake = install_fake(&dir, "v1");
    let work = unique_dir("include-work");
    // O fake ignora o fonte e produziria SPIR-V; a compilação tem de
    // falhar porque o include não entraria na proveniência.
    let err = compile_with_toolchain(
        "#include \"common.slang\"\nfloat4 main() : SV_Target { return 0; }\n",
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_UNRESOLVED"),
        "include não resolvido deveria falhar: {err:?}"
    );
    let err = compile_with_toolchain(
        SOURCE,
        "",
        "fragment",
        &work,
        &fake,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_PROVENANCE_INVALID"),
        "entry vazio deveria falhar: {err:?}"
    );
}
