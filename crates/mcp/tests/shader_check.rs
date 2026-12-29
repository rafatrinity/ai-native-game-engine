//! `shader_check` por stdio com processo real (Fase 1, fatia 1 da #91):
//! `tools/list` anuncia a ferramenta; sem `slangc` a chamada devolve
//! `valid: false` + `SHADER_TOOLCHAIN_MISSING` (sem fingir sucesso); com
//! fake determinístico o caminho válido devolve bindings mapeados e hash;
//! traversal é erro estruturado. O ambiente local não tem Slang real — a
//! prova com a toolchain pinada é o job de CI `shaders-real-slangc`.
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const SCENE: &str =
    r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[]}"#;
const SHADER: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\nTexture2D<float4> tex;\nSamplerState samp;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";

struct Workspace {
    root: PathBuf,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Workspace {
    fn new() -> Self {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "engine-mcp-shader-stdio-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let project = root.join("proj");
        assert!(fs::create_dir_all(project.join("scenes")).is_ok());
        assert!(fs::create_dir_all(project.join("shaders")).is_ok());
        assert!(fs::write(project.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(project.join("scenes/main.scene.json"), SCENE).is_ok());
        assert!(fs::write(project.join("shaders/hero.slang"), SHADER).is_ok());
        // Symlink dentro do projeto apontando para fora (fixture de recusa).
        let outside = root.join("outside.slang");
        assert!(fs::write(&outside, "// segredo").is_ok());
        assert!(std::os::unix::fs::symlink(&outside, project.join("shaders/link.slang")).is_ok());
        Self { root }
    }

    /// Fake slangc determinístico: `-version` com a versão pinada lida do
    /// crate (fonte única) e reflexão com um binding de cada kind do mapa.
    fn install_fake(&self) -> PathBuf {
        let script = self.root.join("slangc-fake");
        let reflection = concat!(
            "{\"parameters\":[",
            "{\"name\":\"params\",\"binding\":{\"index\":0},\"type\":{\"kind\":\"constantBuffer\"}},",
            "{\"name\":\"tex\",\"binding\":{\"index\":1},\"type\":{\"kind\":\"resource\",\"baseShape\":\"texture2D\"}},",
            "{\"name\":\"samp\",\"binding\":{\"index\":2},\"type\":{\"kind\":\"samplerState\"}},",
            "{\"name\":\"data\",\"binding\":{\"index\":3},\"type\":{\"kind\":\"resource\",\"baseShape\":\"structuredBuffer\"}},",
            "{\"name\":\"accel\",\"binding\":{\"index\":4},\"type\":{\"kind\":\"resource\",\"baseShape\":\"accelerationStructure\"}}",
            "]}"
        );
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-version\" ]; then echo {}; exit 0; fi\n\
             out=\"\"; refl=\"\"; prev=\"\"\n\
             for a in \"$@\"; do\n\
             if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
             if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
             prev=\"$a\"; done\n\
             printf 'SPIRV-FAKE' > \"$out\"\n\
             printf '%s' '{}' > \"$refl\"\n",
            engine_shaders::SLANG_VERSION,
            reflection
        );
        assert!(fs::write(&script, body).is_ok());
        assert!(fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).is_ok());
        script
    }

    /// Sobe o binário real do servidor MCP neste workspace, com `SLANGC`
    /// apontando para `slangc`, envia as linhas JSON-RPC e devolve as
    /// respostas parseadas.
    fn serve(&self, slangc: &str, requests: &[Value]) -> Vec<Value> {
        let spawned = Command::new(env!("CARGO_BIN_EXE_engine-mcp"))
            .current_dir(&self.root)
            .env("SLANGC", slangc)
            .env_remove("SLANGC_SHA256")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        assert!(spawned.is_ok(), "spawn engine-mcp deveria funcionar");
        let mut child = spawned.unwrap_or_else(|_| {
            // Inalcançável após o assert; mantém o teste sem panic/unwrap.
            Command::new("true")
                .spawn()
                .unwrap_or_else(|_| std::process::abort())
        });
        if let Some(stdin) = child.stdin.as_mut() {
            for request in requests {
                assert!(writeln!(stdin, "{request}").is_ok());
            }
        }
        let waited = child.wait_with_output();
        assert!(waited.is_ok(), "wait engine-mcp deveria funcionar");
        let output = waited.unwrap_or_else(|_| std::process::abort());
        assert!(output.status.success(), "servidor saiu com erro");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

fn shader_call(id: u64, extra: Value) -> Value {
    let mut arguments = json!({
        "contract_version": 1,
        "project_path": "proj",
        "shader_path": "shaders/hero.slang",
        "targets": ["spirv"],
    });
    if let (Some(base), Some(extra)) = (arguments.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": "shader_check", "arguments": arguments },
    })
}

#[test]
fn stdio_lists_shader_check_and_missing_toolchain_is_diagnostic() {
    let workspace = Workspace::new();
    let responses = workspace.serve(
        "/nonexistent/slangc",
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            shader_call(2, json!({})),
            shader_call(3, json!({ "shader_path": "../secret.slang" })),
            shader_call(4, json!({ "shader_path": "shaders/link.slang" })),
        ],
    );
    assert_eq!(responses.len(), 4);

    let tools = responses[0]["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"shader_check"), "tools/list: {names:?}");
    let shader_tool = tools.iter().find(|t| t["name"] == "shader_check");
    assert!(
        shader_tool.is_some_and(|t| t["inputSchema"]["properties"]["shader_path"].is_object()),
        "schema anunciado deveria ser o v1 de shader_check"
    );

    // Sem slangc: resposta válida do contrato, valid=false + diagnóstico.
    let result = &responses[1]["result"];
    assert_eq!(result["isError"], false);
    let structured = &result["structuredContent"];
    assert_eq!(structured["valid"], false);
    assert_eq!(structured["bindings"], json!([]));
    assert_eq!(
        structured["diagnostics"][0]["code"], "SHADER_TOOLCHAIN_MISSING",
        "{structured}"
    );

    // Traversal com '..': o schema v1 recusa antes do despacho.
    let result = &responses[2]["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["code"], "IR_SCHEMA_VIOLATION");

    // Symlink escapando do projeto: passa no schema, recusa no servidor.
    let result = &responses[3]["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["code"], "SHADER_PATH_UNSAFE");
}

#[test]
fn stdio_fake_slangc_compiles_and_maps_bindings() {
    let workspace = Workspace::new();
    let fake = workspace.install_fake();
    let responses = workspace.serve(
        &fake.to_string_lossy(),
        &[
            shader_call(1, json!({})),
            shader_call(2, json!({ "defines": { "QUALITY": 2 } })),
            shader_call(3, json!({ "targets": ["dxil"] })),
        ],
    );
    assert_eq!(responses.len(), 3);

    let structured = &responses[0]["result"]["structuredContent"];
    assert_eq!(structured["valid"], true, "{structured}");
    assert_eq!(structured["diagnostics"], json!([]));
    let hash = structured["compiled_hashes"]["spirv"]
        .as_str()
        .unwrap_or_default();
    assert!(
        hash.starts_with("sha256:") && hash.len() == "sha256:".len() + 64,
        "hash: {hash}"
    );
    let bindings = structured["bindings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let kinds: Vec<&str> = bindings.iter().filter_map(|b| b["kind"].as_str()).collect();
    assert_eq!(
        kinds,
        [
            "uniform_buffer",
            "texture",
            "sampler",
            "storage_buffer",
            "acceleration_structure"
        ]
    );
    assert!(bindings.iter().all(|b| b["set"] == 0));

    let structured = &responses[1]["result"]["structuredContent"];
    assert_eq!(structured["valid"], false);
    assert_eq!(
        structured["diagnostics"][0]["code"],
        "SHADER_DEFINES_UNSUPPORTED"
    );

    let structured = &responses[2]["result"]["structuredContent"];
    assert_eq!(structured["valid"], false);
    assert_eq!(
        structured["diagnostics"][0]["code"],
        "SHADER_TARGET_UNSUPPORTED"
    );
    assert_eq!(structured["diagnostics"][0]["details"]["target"], "dxil");
}
