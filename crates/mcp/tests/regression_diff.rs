//! `regression_diff` por stdio com processo real (Fase 1, fatia 3 da
//! #91): `tools/list` anuncia a ferramenta com o schema v1 (8/9); a
//! união baseline × candidato aprova o idêntico, reprova a troca
//! equiluminante pelo SSIM por canal e marca ausente como `error`;
//! candidato default é `artifacts/render`; traversal e zero testes
//! são estáveis e fail-closed.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_render::{encode_png, Rgba8Frame};
use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;

fn solid(rgba: [u8; 4]) -> Rgba8Frame {
    Rgba8Frame {
        width: 64,
        height: 64,
        pixels: rgba.repeat(64 * 64),
    }
}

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
            "engine-mcp-regression-stdio-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let project = root.join("proj");
        assert!(fs::create_dir_all(project.join("scenes")).is_ok());
        assert!(fs::create_dir_all(project.join("golden")).is_ok());
        assert!(fs::create_dir_all(project.join("candidate")).is_ok());
        assert!(fs::create_dir_all(project.join("empty")).is_ok());
        assert!(fs::write(project.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(project.join("scenes/main.scene.json"), SCENE).is_ok());
        // hero idêntico nos dois lados; swap equiluminante reprova;
        // only_baseline não tem candidato.
        let hero = encode_png(&solid([120, 130, 140, 255])).unwrap_or_default();
        assert!(fs::write(project.join("golden/hero.png"), &hero).is_ok());
        assert!(fs::write(project.join("candidate/hero.png"), &hero).is_ok());
        let red = encode_png(&solid([255, 0, 0, 255])).unwrap_or_default();
        let green = encode_png(&solid([0, 76, 0, 255])).unwrap_or_default();
        assert!(fs::write(project.join("golden/swap.png"), red).is_ok());
        assert!(fs::write(project.join("candidate/swap.png"), green).is_ok());
        assert!(fs::write(project.join("golden/only_baseline.png"), &hero).is_ok());
        // Candidato default (artifacts/render) com o hero idêntico.
        assert!(fs::create_dir_all(project.join("artifacts/render")).is_ok());
        assert!(fs::write(project.join("artifacts/render/hero.png"), &hero).is_ok());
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

fn diff_call(id: u64, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": "regression_diff", "arguments": arguments },
    })
}

#[test]
fn stdio_lists_and_diffs_baseline_against_candidate() {
    let workspace = Workspace::new();
    let responses = workspace.serve(&[
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        diff_call(
            2,
            json!({
                "contract_version": 1,
                "project_path": "proj",
                "baseline_ref": "golden",
                "candidate_ref": "candidate",
            }),
        ),
        diff_call(
            3,
            json!({
                "contract_version": 1,
                "project_path": "proj",
                "baseline_ref": "golden",
                "tests": ["hero"],
            }),
        ),
        diff_call(
            4,
            json!({
                "contract_version": 1,
                "project_path": "proj",
                "baseline_ref": "../outside",
            }),
        ),
        diff_call(
            5,
            json!({
                "contract_version": 1,
                "project_path": "proj",
                "baseline_ref": "empty",
                "candidate_ref": "empty",
            }),
        ),
    ]);
    assert_eq!(responses.len(), 5);

    let tools = responses[0]["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(tools.len(), 8, "8/9 ferramentas implementadas");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"regression_diff"), "tools/list: {names:?}");
    assert!(!names.contains(&"export_build"), "tools/list: {names:?}");
    let tool = tools.iter().find(|t| t["name"] == "regression_diff");
    assert!(
        tool.is_some_and(|t| t["inputSchema"]["properties"]["baseline_ref"].is_object()),
        "schema anunciado deveria ser o v1 de regression_diff"
    );

    // União: hero aprova, swap reprova no SSIM, only_baseline é error.
    let result = &responses[1]["result"];
    assert_eq!(result["isError"], false);
    let structured = &result["structuredContent"];
    assert_eq!(structured["passed"], false, "{structured}");
    let results = structured["results"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let by_id = |test_id: &str| {
        results
            .iter()
            .find(|r| r["test_id"] == test_id)
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(by_id("hero")["status"], "passed");
    assert_eq!(by_id("hero")["ssim"], 1.0);
    assert!(by_id("hero").get("lpips").is_none());
    assert_eq!(by_id("swap")["status"], "failed");
    assert_eq!(
        by_id("swap")["diagnostics"][0]["code"],
        "REGRESSION_SSIM_BELOW_THRESHOLD"
    );
    assert_eq!(by_id("only_baseline")["status"], "error");
    assert_eq!(
        by_id("only_baseline")["diagnostics"][0]["code"],
        "REGRESSION_CANDIDATE_MISSING"
    );

    // candidate_ref ausente lê artifacts/render e aprova o hero.
    let structured = &responses[2]["result"]["structuredContent"];
    assert_eq!(structured["passed"], true, "{structured}");
    assert_eq!(structured["results"][0]["status"], "passed");

    // Traversal é erro de ferramenta estável; zero testes reprova.
    let result = &responses[3]["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["code"],
        "REGRESSION_PATH_UNSAFE"
    );
    let structured = &responses[4]["result"]["structuredContent"];
    assert_eq!(structured["passed"], false, "{structured}");
    assert_eq!(structured["results"], json!([]));
    assert_eq!(structured["diagnostics"][0]["code"], "REGRESSION_NO_TESTS");
}
