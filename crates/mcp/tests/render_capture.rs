//! `render_capture` por stdio com processo real (Fase 1, fatia 2 da #91):
//! `tools/list` anuncia a ferramenta com o schema v1; a captura `color`
//! grava o PNG determinístico em `artifacts/render/` do projeto e o hash
//! da resposta confere com os bytes do arquivo; passes de debug
//! albedo/normal/depth capturam de verdade e pass sem dado é
//! diagnóstico `RENDER_PASS_NOT_SUPPORTED` sem imagem fingida; câmera
//! ausente e resolução acima do teto são erros estruturados estáveis.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.5,8.0]},"components":[{"type":"camera","projection":"perspective","fov_deg":60.0,"near":0.1,"far":100.0,"main":true}]},{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,0.5,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;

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
            "engine-mcp-render-stdio-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let project = root.join("proj");
        assert!(fs::create_dir_all(project.join("scenes")).is_ok());
        assert!(fs::write(project.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(project.join("scenes/main.scene.json"), SCENE).is_ok());
        Self { root }
    }

    /// Sobe o binário real do servidor MCP neste workspace, envia as
    /// linhas JSON-RPC e devolve as respostas parseadas.
    fn serve(&self, requests: &[Value]) -> Vec<Value> {
        let spawned = Command::new(env!("CARGO_BIN_EXE_engine-mcp"))
            .current_dir(&self.root)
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

fn capture_call(id: u64, extra: Value) -> Value {
    let mut arguments = json!({
        "contract_version": 1,
        "project_path": "proj",
        "scene_id": "main_hall",
        "camera_entity": "main_camera",
        "resolution": { "width": 128, "height": 96 },
        "passes": ["color"],
        "seed": 42,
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
        "params": { "name": "render_capture", "arguments": arguments },
    })
}

#[test]
fn stdio_lists_and_captures_color_deterministically() {
    let workspace = Workspace::new();
    let responses = workspace.serve(&[
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        capture_call(2, json!({ "passes": ["color", "normal"] })),
        capture_call(3, json!({ "passes": ["color", "normal"] })),
        capture_call(4, json!({ "passes": ["depth"] })),
        capture_call(5, json!({ "camera_entity": "nope" })),
        capture_call(6, json!({ "resolution": { "width": 8192, "height": 96 } })),
    ]);
    assert_eq!(responses.len(), 6);

    let tools = responses[0]["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"render_capture"), "tools/list: {names:?}");
    let render_tool = tools.iter().find(|t| t["name"] == "render_capture");
    assert!(
        render_tool.is_some_and(|t| t["inputSchema"]["properties"]["resolution"].is_object()),
        "schema anunciado deveria ser o v1 de render_capture"
    );

    // color + normal: duas imagens reais, sem diagnóstico.
    let result = &responses[1]["result"];
    assert_eq!(result["isError"], false);
    let structured = &result["structuredContent"];
    assert_eq!(structured["black_frame"], false, "{structured}");
    assert_eq!(structured["images"].as_array().map(Vec::len), Some(2));
    assert_eq!(structured["images"][1]["pass"], "normal");
    assert_eq!(structured["diagnostics"], json!([]), "{structured}");
    let image = &structured["images"][0];
    assert_eq!(image["pass"], "color");
    assert_eq!(image["width"], 128);
    assert_eq!(image["height"], 96);
    let path = image["path"].as_str().unwrap_or_default();
    assert!(
        path.starts_with("artifacts/render/main_hall-color-") && path.ends_with(".png"),
        "{path}"
    );
    // O artefato existe no projeto e o hash confere com os bytes.
    let bytes = fs::read(workspace.root.join("proj").join(path)).unwrap_or_default();
    assert!(!bytes.is_empty(), "PNG deveria existir em proj/{path}");
    assert_eq!(
        engine_physics::sha256_prefixed(&bytes),
        image["sha256"].as_str().unwrap_or_default()
    );
    let decoded = engine_render::decode_png(&bytes);
    assert!(decoded.is_ok());
    if let Ok(frame) = decoded {
        assert_eq!((frame.width, frame.height), (128, 96));
    }

    // Determinismo pelo transporte real: mesma chamada, mesmo artefato.
    let again = &responses[2]["result"]["structuredContent"];
    assert_eq!(again["images"][0]["path"], image["path"]);
    assert_eq!(again["images"][0]["sha256"], image["sha256"]);

    // Só depth: imagem real; sem color/albedo, black_frame é true.
    let structured = &responses[3]["result"]["structuredContent"];
    assert_eq!(structured["images"].as_array().map(Vec::len), Some(1));
    assert_eq!(structured["images"][0]["pass"], "depth");
    assert_eq!(structured["black_frame"], true);
    assert_eq!(structured["diagnostics"], json!([]));

    // Câmera ausente e resolução acima do teto: erro estruturado estável.
    let result = &responses[4]["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["code"],
        "RENDER_CAMERA_NOT_FOUND"
    );
    let result = &responses[5]["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["code"],
        "RENDER_RESOLUTION_TOO_LARGE"
    );
}
