//! Cache de shaders em disco (issue #10, fatia 2 parcial): entrada
//! endereçada pelo `artifact_hash` da proveniência (#49), hit sem
//! recompilar, invalidação por fonte/entry/stage/toolchain e
//! fail-closed — entrada corrompida ou divergente nunca é servida,
//! sempre recompila e sobrescreve.
//!
//! O fake determinístico existente conta execuções de compilação num
//! arquivo (a conferência `-version` não conta): é a prova de que hit
//! não recompila, sem depender de tempo.
use engine_shaders::{ShaderCache, SLANG_VERSION};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";
const TIMEOUT: Duration = Duration::from_secs(10);

fn unique_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-shaders-cache-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

/// Fake slangc que conta compilações em `counter` e embute o entry no
/// SPIR-V (entry diferente ⇒ SPIR-V diferente, como no compilador
/// real). `marker` muda os bytes do executável — e portanto o checksum
/// da toolchain na identidade — sem mudar o comportamento.
fn install_fake(dir: &Path, marker: &str, counter: &Path) -> PathBuf {
    let script = dir.join("slangc-fake");
    let body = format!(
        "#!/bin/sh\n\
         # {marker}\n\
         if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
         echo compile >> '{}'\n\
         if grep -q INVALIDO \"$1\"; then echo erro >&2; exit 1; fi\n\
         out=\"\"; refl=\"\"; entry=\"\"; prev=\"\"\n\
         for a in \"$@\"; do\n\
         if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
         if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
         if [ \"$prev\" = \"-entry\" ]; then entry=\"$a\"; fi\n\
         prev=\"$a\"; done\n\
         printf 'SPIRV-%s' \"$entry\" > \"$out\"\n\
         printf '%s' '{{\"parameters\":[{{\"name\":\"params\",\"binding\":{{\"index\":0}},\"type\":{{\"kind\":\"constantBuffer\"}}}}]}}' > \"$refl\"\n",
        counter.display()
    );
    assert!(std::fs::write(&script, body).is_ok());
    assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
    script
}

fn compile_count(counter: &Path) -> usize {
    std::fs::read_to_string(counter).map_or(0, |text| text.lines().count())
}

/// Arquivos de entrada no diretório do cache, ordenados.
fn entry_files(cache_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(cache_dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| name.to_string_lossy().ends_with(".shader-cache"))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

struct Fixture {
    work: PathBuf,
    cache_dir: PathBuf,
    counter: PathBuf,
    fake: PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let dir = unique_dir(tag);
    let counter = dir.join("compiles.txt");
    let fake = install_fake(&dir, "v1", &counter);
    Fixture {
        work: unique_dir(&format!("{tag}-work")),
        cache_dir: dir.join("cache"),
        counter,
        fake,
    }
}

impl Fixture {
    fn compile(
        &self,
        cache: &mut ShaderCache,
        source: &str,
        entry: &str,
        stage: &str,
    ) -> Result<engine_shaders::CachedShader, engine_shaders::ShaderDiagnostic> {
        cache.compile_cached_with_toolchain(source, entry, stage, &self.work, &self.fake, TIMEOUT)
    }
}

#[test]
fn hit_avoids_recompilation_across_instances_and_entry_bytes_are_deterministic() {
    let fx = fixture("hit");
    let mut cache = ShaderCache::new(&fx.cache_dir);
    assert_eq!(cache.dir(), fx.cache_dir.as_path());
    assert_eq!(cache.stats().hits, 0);

    let first = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(first.is_ok(), "primeira compilação falhou: {first:?}");
    let first = first.ok();
    assert!(first.as_ref().is_some_and(|c| !c.cache_hit));
    assert!(first
        .as_ref()
        .is_some_and(|c| c.cache_store_error.is_none()));
    assert_eq!(compile_count(&fx.counter), 1);
    assert_eq!(entry_files(&fx.cache_dir).len(), 1);

    // Mesmo processo, mesma identidade: hit, slangc não compila de novo.
    let second = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(second.is_ok(), "segunda compilação falhou: {second:?}");
    assert!(second.as_ref().is_ok_and(|c| c.cache_hit));
    assert_eq!(compile_count(&fx.counter), 1, "hit recompilou");
    assert_eq!(cache.stats().hits, 1);
    assert_eq!(cache.stats().misses, 1);
    assert_eq!(cache.stats().invalid_entries, 0);
    if let (Some(first), Ok(second)) = (&first, &second) {
        assert_eq!(first.shader.spirv, second.shader.spirv);
        assert_eq!(first.shader.spirv_hash, second.shader.spirv_hash);
        assert_eq!(first.shader.bindings, second.shader.bindings);
        assert_eq!(first.shader.provenance, second.shader.provenance);
        assert!(second.shader.provenance.validate().is_ok());
    }

    // Instância nova sobre o mesmo diretório (restart do processo):
    // continua hit, sem recompilar.
    let mut reopened = ShaderCache::new(&fx.cache_dir);
    let third = fx.compile(&mut reopened, SOURCE, "main", "fragment");
    assert!(third.as_ref().is_ok_and(|c| c.cache_hit));
    assert_eq!(compile_count(&fx.counter), 1, "hit após restart recompilou");

    // Determinismo dos bytes da entrada: outro diretório, mesmos
    // inputs ⇒ arquivo de entrada byte-idêntico.
    let other_dir = unique_dir("hit-other-cache");
    let mut other = ShaderCache::new(&other_dir);
    let compiled = fx.compile(&mut other, SOURCE, "main", "fragment");
    assert!(compiled.as_ref().is_ok_and(|c| !c.cache_hit));
    let entries = entry_files(&fx.cache_dir);
    let other_entries = entry_files(&other_dir);
    assert_eq!(other_entries.len(), 1);
    assert_eq!(
        std::fs::read(&entries[0]).ok(),
        std::fs::read(&other_entries[0]).ok(),
        "bytes da entrada não são determinísticos"
    );
    assert_eq!(
        entries[0].file_name(),
        other_entries[0].file_name(),
        "nome da entrada (chave) não é determinístico"
    );
}

#[test]
fn source_entry_stage_and_toolchain_changes_miss_and_old_entries_stay_valid() {
    let fx = fixture("invalidate");
    let mut cache = ShaderCache::new(&fx.cache_dir);

    let baseline = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(baseline.as_ref().is_ok_and(|c| !c.cache_hit));
    assert_eq!(compile_count(&fx.counter), 1);

    // Fonte, entry e stage mudam a identidade: miss e recompilação,
    // mesmo com o fake produzindo SPIR-V parecido.
    let changed_source = format!("{SOURCE}// comentário muda os bytes da fonte\n");
    for (source, entry, stage) in [
        (changed_source.as_str(), "main", "fragment"),
        (SOURCE, "other_main", "fragment"),
        (SOURCE, "main", "vertex"),
    ] {
        let before = compile_count(&fx.counter);
        let compiled = fx.compile(&mut cache, source, entry, stage);
        assert!(
            compiled.as_ref().is_ok_and(|c| !c.cache_hit),
            "mudança de identidade virou hit: {compiled:?}"
        );
        assert_eq!(compile_count(&fx.counter), before + 1);
    }

    // Executável com outros bytes (mesma versão reportada) é outra
    // toolchain na identidade: miss.
    let other_tool_dir = unique_dir("invalidate-other-tool");
    let other_fake = install_fake(&other_tool_dir, "v2", &fx.counter);
    let before = compile_count(&fx.counter);
    let compiled = cache.compile_cached_with_toolchain(
        SOURCE,
        "main",
        "fragment",
        &fx.work,
        &other_fake,
        TIMEOUT,
    );
    assert!(compiled.as_ref().is_ok_and(|c| !c.cache_hit));
    assert_eq!(compile_count(&fx.counter), before + 1);

    // Voltar à identidade original é hit na entrada antiga: invalidação
    // é pela chave, sem apagar nem servir entrada de outra identidade.
    let before = compile_count(&fx.counter);
    let again = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(again.as_ref().is_ok_and(|c| c.cache_hit));
    assert_eq!(compile_count(&fx.counter), before);
    assert_eq!(cache.stats().invalid_entries, 0);
}

#[test]
fn corrupted_or_divergent_entry_is_never_served_and_self_heals() {
    // Cada variante adultera a entrada gravada de um jeito; em todas, a
    // próxima compilação tem de recusar a entrada (invalid + miss +
    // recompila), servir o shader correto e deixar entrada íntegra
    // (a seguinte é hit).
    type Tamper = Box<dyn Fn(&Path)>;
    let variants: Vec<(&str, Tamper)> = vec![
        (
            "spirv-byte-flipped",
            Box::new(|entry: &Path| {
                let mut bytes = std::fs::read(entry).unwrap_or_default();
                if let Some(last) = bytes.last_mut() {
                    *last ^= 0xff;
                }
                assert!(std::fs::write(entry, bytes).is_ok());
            }),
        ),
        (
            "binding-tampered",
            Box::new(|entry: &Path| {
                let bytes = std::fs::read(entry).unwrap_or_default();
                let text = String::from_utf8_lossy(&bytes).replace("params", "paramx");
                assert!(std::fs::write(entry, text.as_bytes()).is_ok());
            }),
        ),
        (
            "truncated",
            Box::new(|entry: &Path| {
                let bytes = std::fs::read(entry).unwrap_or_default();
                assert!(std::fs::write(entry, &bytes[..bytes.len() / 2]).is_ok());
            }),
        ),
        (
            "trailing-bytes",
            Box::new(|entry: &Path| {
                let mut bytes = std::fs::read(entry).unwrap_or_default();
                bytes.push(0);
                assert!(std::fs::write(entry, bytes).is_ok());
            }),
        ),
        (
            "bad-magic",
            Box::new(|entry: &Path| {
                let mut bytes = std::fs::read(entry).unwrap_or_default();
                bytes[0] = b'X';
                assert!(std::fs::write(entry, bytes).is_ok());
            }),
        ),
        (
            "format-version",
            Box::new(|entry: &Path| {
                let bytes = std::fs::read(entry).unwrap_or_default();
                let text = String::from_utf8_lossy(&bytes)
                    .replace("\"format_version\":1", "\"format_version\":2");
                assert!(std::fs::write(entry, text.as_bytes()).is_ok());
            }),
        ),
        (
            "header-len-lying",
            Box::new(|entry: &Path| {
                let mut bytes = std::fs::read(entry).unwrap_or_default();
                // header_len (u64 LE logo após o magic) absurdo: teto
                // recusa antes de parse/alocação proporcional.
                let magic_len = b"engine-shader-cache-v1\n".len();
                bytes[magic_len..magic_len + 8].copy_from_slice(&u64::MAX.to_le_bytes());
                assert!(std::fs::write(entry, bytes).is_ok());
            }),
        ),
    ];

    for (tag, tamper) in variants {
        let fx = fixture(tag);
        let mut cache = ShaderCache::new(&fx.cache_dir);
        let first = fx.compile(&mut cache, SOURCE, "main", "fragment");
        assert!(first.is_ok(), "[{tag}] compilação inicial falhou");
        let entries = entry_files(&fx.cache_dir);
        assert_eq!(entries.len(), 1, "[{tag}] entrada não gravada");
        tamper(&entries[0]);

        let healed = fx.compile(&mut cache, SOURCE, "main", "fragment");
        assert!(
            healed.as_ref().is_ok_and(|c| !c.cache_hit),
            "[{tag}] entrada adulterada foi servida: {healed:?}"
        );
        assert_eq!(compile_count(&fx.counter), 2, "[{tag}] não recompilou");
        assert_eq!(
            cache.stats().invalid_entries,
            1,
            "[{tag}] inválida não contada"
        );
        if let Ok(healed) = &healed {
            assert_eq!(healed.shader.spirv, b"SPIRV-main");
            assert_eq!(healed.shader.bindings.len(), 1);
            assert_eq!(healed.shader.bindings[0].name, "params");
            assert!(healed.cache_store_error.is_none());
        }
        let hit = fx.compile(&mut cache, SOURCE, "main", "fragment");
        assert!(
            hit.as_ref().is_ok_and(|c| c.cache_hit),
            "[{tag}] entrada sobrescrita não virou hit"
        );
        assert_eq!(compile_count(&fx.counter), 2);
    }
}

#[test]
fn entry_of_another_shader_is_never_served_for_this_identity() {
    let fx = fixture("swapped");
    let mut cache = ShaderCache::new(&fx.cache_dir);
    let main = fx.compile(&mut cache, SOURCE, "main", "fragment");
    let other = fx.compile(&mut cache, SOURCE, "other_main", "fragment");
    assert!(main.is_ok() && other.is_ok());
    assert_eq!(compile_count(&fx.counter), 2);
    let entries = entry_files(&fx.cache_dir);
    assert_eq!(entries.len(), 2);

    // Troca o conteúdo dos dois arquivos: cada nome passa a guardar a
    // entrada íntegra do outro shader (proveniência divergente da
    // identidade pedida). Nenhuma pode ser servida.
    let first_bytes = std::fs::read(&entries[0]).unwrap_or_default();
    let second_bytes = std::fs::read(&entries[1]).unwrap_or_default();
    assert!(std::fs::write(&entries[0], &second_bytes).is_ok());
    assert!(std::fs::write(&entries[1], &first_bytes).is_ok());

    let main_again = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(
        main_again.as_ref().is_ok_and(|c| !c.cache_hit),
        "entrada de outro shader foi servida: {main_again:?}"
    );
    assert_eq!(compile_count(&fx.counter), 3);
    assert_eq!(cache.stats().invalid_entries, 1);
    if let Ok(main_again) = &main_again {
        assert_eq!(main_again.shader.spirv, b"SPIRV-main");
    }
    let hit = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(hit.as_ref().is_ok_and(|c| c.cache_hit));
}

#[test]
fn symlink_entry_is_never_served_and_is_replaced() {
    let fx = fixture("symlink");
    let mut cache = ShaderCache::new(&fx.cache_dir);
    let first = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(first.is_ok());
    let entries = entry_files(&fx.cache_dir);
    assert_eq!(entries.len(), 1);

    // Substitui a entrada por symlink para cópia íntegra dos bytes:
    // mesmo válido, symlink nunca é servido.
    let copy = fx.cache_dir.join("copy.bin");
    assert!(std::fs::copy(&entries[0], &copy).is_ok());
    assert!(std::fs::remove_file(&entries[0]).is_ok());
    assert!(std::os::unix::fs::symlink(&copy, &entries[0]).is_ok());

    let healed = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(healed.as_ref().is_ok_and(|c| !c.cache_hit));
    assert_eq!(compile_count(&fx.counter), 2);
    assert_eq!(cache.stats().invalid_entries, 1);
    // O rename substituiu o próprio symlink por arquivo regular.
    let metadata = std::fs::symlink_metadata(&entries[0]);
    assert!(metadata.is_ok_and(|m| m.is_file()));
    let hit = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(hit.as_ref().is_ok_and(|c| c.cache_hit));
}

#[test]
fn compile_failure_is_not_cached() {
    let fx = fixture("failure");
    let mut cache = ShaderCache::new(&fx.cache_dir);
    let err = fx.compile(&mut cache, "// INVALIDO {{{\n", "main", "fragment");
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_COMPILE_FAILED"),
        "falha deveria ser estruturada: {err:?}"
    );
    assert_eq!(cache.stats().misses, 1);
    assert_eq!(cache.stats().hits, 0);
    assert!(
        entry_files(&fx.cache_dir).is_empty(),
        "falha entrou no cache"
    );

    // Corrigida a fonte, compila (miss) e depois hit.
    let ok = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(ok.as_ref().is_ok_and(|c| !c.cache_hit));
    let hit = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(hit.as_ref().is_ok_and(|c| c.cache_hit));
}

#[test]
fn store_failure_is_surfaced_and_shader_stays_correct() {
    let fx = fixture("store-failure");
    // Diretório do cache é um arquivo existente: consultar/gravar
    // falha, mas a compilação continua correta e a falha é reportada,
    // nunca silenciosa.
    let blocked = unique_dir("store-failure-blocked").join("not-a-dir");
    assert!(std::fs::write(&blocked, b"x").is_ok());
    let mut cache = ShaderCache::new(&blocked);

    let compiled = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(compiled.is_ok(), "compilação falhou: {compiled:?}");
    if let Ok(compiled) = &compiled {
        assert!(!compiled.cache_hit);
        assert_eq!(compiled.shader.spirv, b"SPIRV-main");
        assert!(
            matches!(&compiled.cache_store_error, Some(e) if e.code == "SHADER_CACHE_IO"),
            "falha de gravação não reportada: {:?}",
            compiled.cache_store_error
        );
    }
    // Sem entrada gravada, a próxima também é miss (e reporta de novo).
    let again = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(again.as_ref().is_ok_and(|c| !c.cache_hit));
    assert_eq!(compile_count(&fx.counter), 2);
}

#[test]
fn invalid_identity_refuses_before_cache_or_compile() {
    let fx = fixture("invalid-identity");
    let mut cache = ShaderCache::new(&fx.cache_dir);
    let ok = fx.compile(&mut cache, SOURCE, "main", "fragment");
    assert!(ok.is_ok());
    assert_eq!(compile_count(&fx.counter), 1);

    // Include não resolvido e entry vazio recusam na proveniência:
    // nem hit, nem compilação, nem entrada nova.
    let err = fx.compile(
        &mut cache,
        "#include \"common.slang\"\nfloat4 main() : SV_Target { return 0; }\n",
        "main",
        "fragment",
    );
    assert!(matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_UNRESOLVED"));
    let err = fx.compile(&mut cache, SOURCE, "", "fragment");
    assert!(matches!(&err, Err(e) if e.code == "SHADER_PROVENANCE_INVALID"));
    assert_eq!(
        compile_count(&fx.counter),
        1,
        "identidade inválida compilou"
    );
    assert_eq!(cache.stats().hits, 0);
    assert_eq!(entry_files(&fx.cache_dir).len(), 1);
}

#[test]
fn env_toolchain_variants_share_the_same_cache() {
    // As variantes sem caminho explícito resolvem SLANGC/PATH como
    // compile()/compile_with_timeout() e usam a mesma chave/entrada.
    // Só este teste do binário lê o ambiente; os demais passam o
    // executável explicitamente.
    let fx = fixture("env-variants");
    std::env::set_var("SLANGC", &fx.fake);
    let mut cache = ShaderCache::new(&fx.cache_dir);
    let first = cache.compile_cached(SOURCE, "main", "fragment", &fx.work);
    let second = cache.compile_cached_with_timeout(SOURCE, "main", "fragment", &fx.work, TIMEOUT);
    std::env::remove_var("SLANGC");
    assert!(first.as_ref().is_ok_and(|c| !c.cache_hit), "{first:?}");
    assert!(second.as_ref().is_ok_and(|c| c.cache_hit), "{second:?}");
    assert_eq!(compile_count(&fx.counter), 1);
}
