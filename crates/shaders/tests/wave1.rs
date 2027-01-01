//! Hardening da #71 fatias 1–2: identidade da toolchain, cache, diretório
//! único sob concorrência, timeout, include restrito e compilação real
//! pinada (só com `SLANGC_REAL_REQUIRED=1`, como no job de CI).
use engine_shaders::{compile, compile_with_toolchain, verify_toolchain_at, SLANG_VERSION};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

fn unique_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-shaders-wave1-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

/// Fake slangc: `-version` imprime `version` (contando chamadas em
/// `count_file` quando dado); compilação opcionalmente dorme `sleep_secs`,
/// senão escreve SPIR-V fake + reflexão com binding `params`.
fn install_fake(dir: &Path, version: &str, count_file: Option<&Path>, sleep_secs: u32) -> PathBuf {
    let script = dir.join("slangc-fake");
    let count = count_file.map_or_else(String::new, |p| format!("echo x >> '{}'\n", p.display()));
    let body = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then {count}echo {version}; exit 0; fi\n\
         sleep {sleep_secs}\n\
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

fn residue(work_dir: &Path) -> Vec<String> {
    std::fs::read_dir(work_dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn identity_wrong_version_hash_and_missing_are_refused() {
    let dir = unique_dir("identity");
    let wrong_version = install_fake(&dir, "1999.1", None, 0);
    let err = verify_toolchain_at(&wrong_version, None, Duration::from_secs(5));
    assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_VERSION"));

    let dir = unique_dir("identity-hash");
    let fake = install_fake(&dir, SLANG_VERSION, None, 0);
    let identity = verify_toolchain_at(&fake, None, Duration::from_secs(5));
    assert!(identity.is_ok());
    if let Ok(identity) = &identity {
        assert_eq!(identity.sha256.len(), 64);
        assert_eq!(identity.version, SLANG_VERSION);
        // Hash certo passa; hash errado reprova antes de executar.
        assert!(verify_toolchain_at(&fake, Some(&identity.sha256), Duration::from_secs(5)).is_ok());
    }
    let zeros = "0".repeat(64);
    let err = verify_toolchain_at(&fake, Some(&zeros), Duration::from_secs(5));
    assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_CHECKSUM"));

    let err = verify_toolchain_at(
        Path::new("/nonexistent/slangc"),
        None,
        Duration::from_secs(5),
    );
    assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_MISSING"));
}

#[test]
fn identity_is_cached_once_per_path() {
    let dir = unique_dir("cache");
    let count = dir.join("version-calls");
    let fake = install_fake(&dir, SLANG_VERSION, Some(&count), 0);
    let work = unique_dir("cache-work");
    for _ in 0..2 {
        let compiled = compile_with_toolchain(
            SOURCE,
            "main",
            "fragment",
            &work,
            &fake,
            Duration::from_secs(10),
        );
        assert!(compiled.is_ok());
    }
    let calls = std::fs::read_to_string(&count).unwrap_or_default();
    assert_eq!(
        calls.lines().count(),
        1,
        "-version deveria rodar 1x: {calls:?}"
    );
    assert!(residue(&work).is_empty());
}

#[test]
fn concurrent_compiles_same_work_dir_do_not_collide() {
    let dir = unique_dir("conc");
    let fake = install_fake(&dir, SLANG_VERSION, None, 1);
    let work = unique_dir("conc-work");
    let mut handles = Vec::new();
    for _ in 0..8 {
        let fake = fake.clone();
        let work = work.clone();
        handles.push(std::thread::spawn(move || {
            compile_with_toolchain(
                SOURCE,
                "main",
                "fragment",
                &work,
                &fake,
                Duration::from_secs(30),
            )
            .map(|c| c.spirv_hash)
        }));
    }
    let mut hashes = Vec::new();
    for handle in handles {
        let joined = handle.join();
        assert!(joined.is_ok());
        if let Ok(result) = joined {
            assert!(result.is_ok());
            if let Ok(hash) = result {
                hashes.push(hash);
            }
        }
    }
    assert_eq!(hashes.len(), 8);
    assert!(hashes.iter().all(|h| h == &hashes[0]));
    assert!(residue(&work).is_empty(), "resíduo: {:?}", residue(&work));
}

#[test]
fn compile_timeout_kills_and_cleans_up() {
    let dir = unique_dir("timeout");
    let fake = install_fake(&dir, SLANG_VERSION, None, 5);
    let work = unique_dir("timeout-work");
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_millis(300),
    );
    assert!(matches!(err, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"));
    assert!(residue(&work).is_empty(), "resíduo: {:?}", residue(&work));
}

#[test]
fn include_outside_root_is_forbidden() {
    let dir = unique_dir("include");
    let fake = install_fake(&dir, SLANG_VERSION, None, 0);
    let work = unique_dir("include-work");
    for source in [
        "#include \"../secret.slang\"\n",
        "#include <common.slang>\n",
        "#include \"/etc/passwd\"\n",
    ] {
        let err = compile_with_toolchain(
            source,
            "main",
            "fragment",
            &work,
            &fake,
            Duration::from_secs(10),
        );
        assert!(
            matches!(err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"),
            "deveria recusar: {source:?}"
        );
    }
    assert!(residue(&work).is_empty());
}

/// Compilação com o slangc real pinado. Sem `SLANGC_REAL_REQUIRED=1` é
/// no-op declarado; com ele (job `shaders-real-slangc` do CI e prova
/// local), qualquer ausência/divergência falha o teste.
#[test]
fn real_slangc_compiles_fixture() {
    if std::env::var("SLANGC_REAL_REQUIRED").as_deref() != Ok("1") {
        return;
    }
    let work = unique_dir("real-work");
    let compiled = compile(SOURCE, "main", "fragment", &work);
    assert!(compiled.is_ok(), "compilação real falhou: {compiled:?}");
    if let Ok(compiled) = compiled {
        assert_eq!(
            &compiled.spirv[..4],
            &[0x03, 0x02, 0x23, 0x07],
            "magic SPIR-V"
        );
        assert_eq!(compiled.bindings.len(), 1);
        assert_eq!(compiled.bindings[0].name, "params");
        assert_eq!(compiled.bindings[0].slot, 0);
        // Critério de aceite da #10: mesmo input + mesma toolchain
        // pinada => SPIR-V bit-idêntico, provado aqui com o slangc
        // real (job `shaders-real-slangc`), não com o fake. Segunda
        // compilação em diretório de trabalho distinto, sem cache.
        let work2 = unique_dir("real-work-2");
        let again = compile(SOURCE, "main", "fragment", &work2);
        assert!(again.is_ok(), "segunda compilação real falhou: {again:?}");
        if let Ok(again) = again {
            assert_eq!(compiled.spirv, again.spirv, "SPIR-V não é bit-idêntico");
            assert_eq!(compiled.spirv_hash, again.spirv_hash);
            assert_eq!(compiled.bindings, again.bindings);
            assert_eq!(compiled.provenance, again.provenance);
        }
        assert!(residue(&work2).is_empty());
    }
    let multi_set = "struct Params { float4 color; }\n[[vk::binding(1, 2)]]\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";
    let err = compile(multi_set, "main", "fragment", &work);
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_MULTIPLE_DESCRIPTOR_SETS"),
        "set 2 deveria ser recusado: {err:?}"
    );
    assert!(residue(&work).is_empty());
}

#[test]
fn replaced_executable_same_path_is_reverified() {
    let dir = unique_dir("replaced");
    let fake = install_fake(&dir, SLANG_VERSION, None, 0);
    let work = unique_dir("replaced-work");
    let compiled = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_secs(10),
    );
    assert!(compiled.is_ok());
    // Mesmo caminho, conteúdo trocado: o cache não pode servir a
    // identidade antiga; a reverificação reprova a versão errada.
    let fake = install_fake(&dir, "1999.1", None, 0);
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_secs(10),
    );
    assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_VERSION"));
    assert!(residue(&work).is_empty());
}

#[test]
fn compile_timeout_kills_descendant_holding_stdout() {
    let dir = unique_dir("tree");
    let pid_file = dir.join("descendant.pid");
    let script = dir.join("slangc-fake");
    let body = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
         sleep 30 &\n\
         echo $! > '{}'\n\
         sleep 30\n",
        pid_file.display()
    );
    assert!(std::fs::write(&script, body).is_ok());
    assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
    let work = unique_dir("tree-work");
    // Compila em thread com teto de espera: prova retorno em tempo
    // limitado sem relógio de parede (proibido pelo clippy.toml).
    let (tx, rx) = std::sync::mpsc::channel();
    let work_thread = work.clone();
    std::thread::spawn(move || {
        let err = compile_with_toolchain(
            SOURCE,
            "main",
            "fragment",
            &work_thread,
            &script,
            Duration::from_millis(500),
        );
        let _ = tx.send(err.map(|_| ()));
    });
    let err = rx.recv_timeout(Duration::from_secs(10));
    assert!(
        matches!(&err, Ok(Err(e)) if e.code == "SHADER_COMPILE_TIMEOUT"),
        "timeout não retornou em tempo limitado: {err:?}"
    );
    // O descendente (segurando stdout) morreu junto com o grupo.
    let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
    let pid = pid.trim();
    assert!(!pid.is_empty(), "fake não registrou o descendente");
    // Até ~5s de poll (100 x 50ms) para o descendente sumir.
    let mut alive = true;
    for _ in 0..100 {
        alive = std::process::Command::new("kill")
            .args(["-0", pid])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !alive {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive, "descendente {pid} sobreviveu ao timeout");
    assert!(residue(&work).is_empty(), "resíduo: {:?}", residue(&work));
}

#[test]
fn compile_timeout_detail_confirms_tree_kill() {
    let dir = unique_dir("tree-detail");
    let fake = install_fake(&dir, SLANG_VERSION, None, 5);
    let work = unique_dir("tree-detail-work");
    let err = compile_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_millis(300),
    );
    // O diagnóstico declara o estado real da árvore: encerrada e
    // confirmada aqui; se o utilitário kill faltasse/falhasse, o detalhe
    // diria NÃO confirmada em vez de fingir a garantia.
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"
            && e.message.contains("árvore de processos encerrada e confirmada")),
        "detalhe do timeout deveria confirmar a árvore: {err:?}"
    );
    assert!(residue(&work).is_empty(), "resíduo: {:?}", residue(&work));
}
