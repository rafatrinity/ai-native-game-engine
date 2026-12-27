//! Compilação real com slangc pinado; sem toolchain, diagnóstico estruturado.
use engine_shaders::compile;

const SOURCE: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

#[test]
fn compiles_deterministically_or_reports_missing_toolchain() {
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
