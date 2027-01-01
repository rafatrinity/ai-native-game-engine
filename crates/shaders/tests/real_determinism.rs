//! Critério de aceite 1 da #10: mesmo input + mesma toolchain pinada
//! => SPIR-V bit-idêntico, provado com o slangc real no job
//! `shaders-real-slangc` do CI. Sem `SLANGC_REAL_REQUIRED=1` é no-op
//! declarado (não finge cobertura), como o teste real da #71.
use engine_shaders::compile;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

fn unique_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-shaders-real-determinism-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

fn residue(work_dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(work_dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn real_slangc_same_input_bit_identical_spirv() {
    if std::env::var("SLANGC_REAL_REQUIRED").as_deref() != Ok("1") {
        return;
    }
    // Duas compilações independentes, diretórios distintos, sem cache:
    // qualquer não-determinismo do slangc real reprova aqui.
    let work1 = unique_dir("one");
    let first = compile(SOURCE, "main", "fragment", &work1);
    assert!(first.is_ok(), "primeira compilação real falhou: {first:?}");
    let work2 = unique_dir("two");
    let second = compile(SOURCE, "main", "fragment", &work2);
    assert!(second.is_ok(), "segunda compilação real falhou: {second:?}");
    if let (Ok(first), Ok(second)) = (first, second) {
        assert_eq!(first.spirv, second.spirv, "SPIR-V não é bit-idêntico");
        assert_eq!(first.spirv_hash, second.spirv_hash);
        assert_eq!(first.bindings, second.bindings);
        assert_eq!(first.provenance, second.provenance);
    }
    assert!(residue(&work1).is_empty());
    assert!(residue(&work2).is_empty());
}
