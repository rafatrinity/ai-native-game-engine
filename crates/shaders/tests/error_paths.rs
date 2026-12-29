//! Caminhos de erro do pipeline (#71): diagnóstico estruturado em cada
//! falha — tarball, identidade, ambiente e saídas ausentes/inválidas do
//! compilador — nunca sucesso silencioso nem panic.
use engine_shaders::{
    compile_with_toolchain, verify_tarball_file, verify_toolchain, verify_toolchain_at,
    ShaderDiagnostic, SLANG_VERSION,
};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SOURCE: &str = "float4 main() : SV_Target { return 0; }\n";

fn unique_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-shaders-errpaths-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

/// Instala fake executável com corpo shell dado (sem shebang).
fn install(dir: &Path, name: &str, body: &str) -> PathBuf {
    let script = dir.join(name);
    assert!(std::fs::write(&script, format!("#!/bin/sh\n{body}")).is_ok());
    assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
    script
}

/// Fake cuja compilação executa `compile_body` (com `$out`/`$refl`
/// resolvidos dos argumentos), identidade válida.
fn install_compiler(dir: &Path, name: &str, compile_body: &str) -> PathBuf {
    install(
        dir,
        name,
        &format!(
            "if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
             out=\"\"; refl=\"\"; prev=\"\"\n\
             for a in \"$@\"; do\n\
             if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
             if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
             prev=\"$a\"; done\n\
             {compile_body}\n"
        ),
    )
}

#[test]
fn diagnostic_display_and_tarball_file_errors() {
    let diag = ShaderDiagnostic {
        code: "SHADER_IO",
        message: "disco cheio".to_owned(),
    };
    assert_eq!(format!("{diag}"), "SHADER_IO: disco cheio");
    // std::error::Error: utilizável como erro genérico.
    let boxed: Box<dyn std::error::Error> = Box::new(diag);
    assert_eq!(boxed.to_string(), "SHADER_IO: disco cheio");

    let dir = unique_dir("tarball");
    let missing = verify_tarball_file(&dir.join("nao-existe.tar.gz"));
    assert!(matches!(missing, Err(e) if e.code == "SHADER_IO"));

    let wrong = dir.join("slang.tar.gz");
    assert!(std::fs::write(&wrong, b"tarball adulterado").is_ok());
    let err = verify_tarball_file(&wrong);
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_TOOLCHAIN_CHECKSUM"
            && e.message.contains("esperado")),
        "checksum deveria nomear esperado/obtido: {err:?}"
    );
}

#[test]
fn toolchain_at_error_paths_are_structured() {
    let dir = unique_dir("identity-err");

    // Diretório no lugar do executável: erro de leitura que não é
    // NotFound vira SHADER_IO, não "ausente".
    let err = verify_toolchain_at(&dir, None, Duration::from_secs(5));
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_IO"),
        "diretório deveria ser SHADER_IO: {err:?}"
    );

    // Arquivo presente mas não executável: spawn falha com diagnóstico
    // próprio (#92) — falta de permissão não é ausência.
    let not_exec = dir.join("slangc-sem-x");
    assert!(std::fs::write(&not_exec, b"#!/bin/sh\necho oi\n").is_ok());
    let err = verify_toolchain_at(&not_exec, None, Duration::from_secs(5));
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_TOOLCHAIN_NOT_EXECUTABLE"),
        "não executável deveria ser NOT_EXECUTABLE: {err:?}"
    );

    // `-version` que dorme além do teto: timeout estruturado com o
    // detalhe do estado da árvore de processos.
    let slow = install(&dir, "slangc-lento", "sleep 5\n");
    let err = verify_toolchain_at(&slow, None, Duration::from_millis(200));
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"
            && e.message.contains("-version")
            && e.message.contains("árvore de processos")),
        "-version lento deveria dar timeout detalhado: {err:?}"
    );

    // Versão reportada em stderr (como o slangc real) é aceita.
    let stderr_version = install(
        &dir,
        "slangc-stderr",
        &format!("echo {SLANG_VERSION} >&2\n"),
    );
    let identity = verify_toolchain_at(&stderr_version, None, Duration::from_secs(5));
    assert!(identity.is_ok(), "versão em stderr: {identity:?}");
    if let Ok(identity) = identity {
        assert!(identity.version.contains(SLANG_VERSION));
        // Hash esperado com caixa/espaços diferentes também confere.
        let padded = format!("  {}  ", identity.sha256.to_uppercase());
        assert!(
            verify_toolchain_at(&stderr_version, Some(&padded), Duration::from_secs(5)).is_ok()
        );
    }
}

#[test]
fn compile_output_error_paths_are_structured() {
    let dir = unique_dir("compile-err");
    let work = unique_dir("compile-err-work");

    // work_dir é um arquivo: criar o diretório de trabalho falha.
    let work_file = dir.join("work-e-arquivo");
    assert!(std::fs::write(&work_file, b"x").is_ok());
    let ok_fake = install_compiler(
        &dir,
        "slangc-ok",
        "printf SPV > \"$out\"\nprintf '%s' '{\"parameters\":[]}' > \"$refl\"\n",
    );
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work_file,
        &ok_fake,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_IO"
            && e.message.contains("diretório de trabalho")),
        "work_dir arquivo deveria ser SHADER_IO: {err:?}"
    );

    // Compilador sai 0 sem escrever SPIR-V: SHADER_IO, não sucesso vazio.
    let no_spv = install_compiler(&dir, "slangc-sem-spv", "exit 0\n");
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &no_spv,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_IO"),
        "sem SPIR-V deveria ser SHADER_IO: {err:?}"
    );

    // Escreve SPIR-V mas não a reflexão: SHADER_IO.
    let no_refl = install_compiler(&dir, "slangc-sem-refl", "printf SPV > \"$out\"\n");
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &no_refl,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_IO"),
        "sem reflexão deveria ser SHADER_IO: {err:?}"
    );

    // Reflexão presente mas JSON inválido: SHADER_REFLECTION_INVALID.
    let bad_refl = install_compiler(
        &dir,
        "slangc-refl-ruim",
        "printf SPV > \"$out\"\nprintf 'nao-json' > \"$refl\"\n",
    );
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &bad_refl,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_REFLECTION_INVALID"),
        "reflexão inválida: {err:?}"
    );

    // Reflexão com descriptor set != 0 vinda do compilador: recusada.
    let multi_set = install_compiler(
        &dir,
        "slangc-multi-set",
        "printf SPV > \"$out\"\nprintf '%s' '{\"parameters\":[{\"name\":\"p\",\"binding\":{\"index\":1,\"space\":2},\"type\":{\"kind\":\"constantBuffer\"}}]}' > \"$refl\"\n",
    );
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &multi_set,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_MULTIPLE_DESCRIPTOR_SETS"),
        "set 2 via compilação: {err:?}"
    );

    // Nenhum resíduo de diretório de compilação após as falhas.
    let residue: Vec<_> = std::fs::read_dir(&work)
        .map(|entries| entries.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(residue.is_empty(), "resíduo em work: {residue:?}");
}

#[test]
fn verify_toolchain_reads_environment() {
    let dir = unique_dir("env");
    let fake = install(&dir, "slangc-env", &format!("echo {SLANG_VERSION}\n"));
    let identity = verify_toolchain_at(&fake, None, Duration::from_secs(5));
    assert!(identity.is_ok());
    let sha = identity.map(|i| i.sha256).unwrap_or_default();

    std::env::set_var("SLANGC", &fake);
    // Hash pinado via ambiente, com espaços: confere.
    std::env::set_var("SLANGC_SHA256", format!("  {sha}  "));
    assert!(verify_toolchain().is_ok());
    // Hash vazio/só espaços é tratado como não definido.
    std::env::set_var("SLANGC_SHA256", "   ");
    assert!(verify_toolchain().is_ok());
    // Hash errado via ambiente reprova com checksum.
    std::env::set_var("SLANGC_SHA256", "0".repeat(64));
    let err = verify_toolchain();
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_TOOLCHAIN_CHECKSUM"),
        "hash de ambiente errado: {err:?}"
    );
    std::env::remove_var("SLANGC_SHA256");
    std::env::remove_var("SLANGC");
}
