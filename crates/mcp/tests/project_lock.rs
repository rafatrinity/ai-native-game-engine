//! Prova inter-processo do lock de projeto (issue #7, fechamento M2):
//! um processo externo (este teste) segura o flock de `.engine.lock`
//! e o servidor MCP real, em outro processo, deve recusar o
//! `scene_patch` com `SCENE_PROJECT_LOCKED` retryable sem gravar
//! nada; liberado o lock, o mesmo patch aplica e a revisão avança.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;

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
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("engine-mcp-lock-{}-{nonce}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let project = root.join("proj");
        assert!(fs::create_dir_all(project.join("scenes")).is_ok());
        assert!(fs::write(project.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(project.join("scenes/main.scene.json"), SCENE).is_ok());
        Self { root }
    }

    fn scene_bytes(&self) -> Vec<u8> {
        fs::read(self.root.join("proj/scenes/main.scene.json")).unwrap_or_default()
    }

    /// Sobe o servidor real neste workspace, envia as linhas JSON-RPC
    /// e devolve as respostas parseadas.
    fn serve(&self, requests: &[Value]) -> Vec<Value> {
        let spawned = Command::new(env!("CARGO_BIN_EXE_engine-mcp"))
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        assert!(spawned.is_ok(), "spawn engine-mcp deveria funcionar");
        let mut child = spawned.unwrap_or_else(|_| std::process::abort());
        {
            let stdin = child.stdin.as_mut();
            assert!(stdin.is_some());
            if let Some(stdin) = stdin {
                for request in requests {
                    assert!(writeln!(stdin, "{request}").is_ok());
                }
            }
        }
        let output = child.wait_with_output();
        assert!(output.is_ok(), "servidor deveria encerrar no EOF");
        let stdout =
            String::from_utf8_lossy(&output.unwrap_or_else(|_| std::process::abort()).stdout)
                .into_owned();
        stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn call(&self, id: u64, name: &str, arguments: Value) -> Value {
        let responses = self.serve(&[json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        })]);
        assert_eq!(responses.len(), 1, "{responses:?}");
        responses.into_iter().next().unwrap_or(Value::Null)
    }
}

fn structured(response: &Value) -> Value {
    response["result"]["structuredContent"].clone()
}

#[test]
fn scene_patch_waits_for_interprocess_lock_and_fails_structured() {
    let workspace = Workspace::new();
    let validation = structured(&workspace.call(
        1,
        "project_validate",
        json!({"contract_version": 1, "project_path": "proj"}),
    ));
    assert_eq!(validation["valid"], true, "{validation}");
    let patch = json!({
        "contract_version": 1,
        "project_path": "proj",
        "scene_id": "main_hall",
        "base_ir_hash": validation["ir_hash"],
        "expected_revision": 0,
        "idempotency_key": "lock-probe-1",
        "timeout_ms": 400,
        "operations": [{"op": "set_transform", "entity_id": "hero",
                        "transform": {"position": [1.0, 0.0, 0.0]}}]
    });

    // Processo externo (este teste) segura o flock do projeto.
    let lock_path = workspace.root.join("proj/.engine.lock");
    let holder = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path);
    assert!(holder.is_ok(), "criar .engine.lock deveria funcionar");
    let holder = holder.unwrap_or_else(|_| std::process::abort());
    assert!(holder.try_lock().is_ok(), "flock externo deveria travar");

    let before = workspace.scene_bytes();
    let refused = structured(&workspace.call(2, "scene_patch", patch.clone()));
    assert_eq!(refused["code"], "SCENE_PROJECT_LOCKED", "{refused}");
    assert_eq!(refused["retryable"], true, "{refused}");
    assert_eq!(workspace.scene_bytes(), before, "nada pode ser gravado");
    assert!(
        !workspace.root.join("proj/.engine-state.json").exists(),
        "estado lateral não pode nascer sob lock alheio"
    );

    // Liberado o lock, o mesmo patch (mesma chave, outro processo de
    // servidor) aplica e a revisão avança exatamente 1.
    drop(holder);
    let applied = structured(&workspace.call(3, "scene_patch", patch));
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["new_revision"], 1, "{applied}");
}
