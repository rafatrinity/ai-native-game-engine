//! Compilação real com slangc pinado; sem toolchain, diagnóstico estruturado.
use engine_shaders::compile;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

#[test]
fn compiles_deterministically_or_reports_missing_toolchain() {
    toolchain_and_compile_failures_are_structured();
    let dir = std::env::temp_dir().join(format!("engine-shaders-test-{}", std::process::id()));
    match compile(SOURCE, "main", "fragment", &dir) {
        Ok(first) => {
            let second = compile(SOURCE, "main", "fragment", &dir);
            assert!(second.is_ok());
            if let Ok(second) = second {
                assert_eq!(first.spirv_hash, second.spirv_hash);
                assert_eq!(first.bindings.len(), 1);
                assert_eq!(first.bindings[0].name, "params");
            }
        }
        Err(err) => assert_eq!(err.code, "SHADER_TOOLCHAIN_MISSING"),
    }
}

fn toolchain_and_compile_failures_are_structured() {
    let dir = std::env::temp_dir().join(format!("engine-shaders-fail-{}", std::process::id()));
    // Binário existente sem versão Slang: mismatch estruturado.
    std::env::set_var("SLANGC", "/bin/true");
    let wrong = compile(SOURCE, "main", "fragment", &dir);
    assert!(matches!(wrong, Err(e) if e.code == "SHADER_TOOLCHAIN_VERSION"));
    std::env::set_var("SLANGC", "/nonexistent/slangc");
    let missing = compile(SOURCE, "main", "fragment", &dir);
    assert!(matches!(missing, Err(e) if e.code == "SHADER_TOOLCHAIN_MISSING"));
    std::env::remove_var("SLANGC");
    // Com toolchain real, fonte inválida reprova com diagnóstico; sem ela, missing.
    match compile("isto nao e slang {{{", "main", "fragment", &dir) {
        Err(e) => assert!(
            e.code == "SHADER_COMPILE_FAILED" || e.code == "SHADER_TOOLCHAIN_MISSING",
            "{}",
            e.code
        ),
        Ok(_) => assert!(false, "fonte inválida compilou"),
    }
}
