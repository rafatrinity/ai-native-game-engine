//! Prova ponta a ponta do `export_build` (issue #13) pelo binário real
//! do servidor MCP via stdio: exporta linux-x64 com o player real
//! (`ENGINE_PLAYER_BIN`), executa o jogo exportado num diretório
//! isolado fora do workspace conferindo o hash contra o
//! `physics_step`, e cobre idempotência, asset ausente, target não
//! suportado e player ausente — tudo com erro estruturado.
//!
//! O player real é o irmão do binário do servidor no diretório de
//! build (`target/debug/engine-player`, construído pelo teste de
//! integração de `engine-export` no workspace); sem ele o teste falha
//! nomeando o caminho, nunca pula em silêncio.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
const SCENE_WITH_SCRIPT: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}},{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}]}]}"#;
const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

struct Workspace {
    root: PathBuf,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Workspace {
    fn new(scene: &str) -> Self {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        // CARGO_TARGET_TMPDIR, não /tmp: o tmpfs de /tmp (512 MiB) não
        // comporta as cópias do player debug (~263 MiB cada).
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("engine-mcp-export-{}-{nonce}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let project = root.join("proj");
        assert!(fs::create_dir_all(project.join("scenes")).is_ok());
        assert!(fs::write(project.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(project.join("scenes/main.scene.json"), scene).is_ok());
        assert!(fs::write(project.join("world.physics.json"), PHYSICS).is_ok());
        Self { root }
    }

    /// Sobe o servidor real neste workspace com `ENGINE_PLAYER_BIN`
    /// dado, envia as linhas JSON-RPC e devolve as respostas.
    fn serve(&self, player_bin: &std::path::Path, requests: &[Value]) -> Vec<Value> {
        self.serve_env(Some(player_bin), requests)
    }

    fn serve_env(&self, player_bin: Option<&std::path::Path>, requests: &[Value]) -> Vec<Value> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_engine-mcp"));
        command.current_dir(&self.root);
        match player_bin {
            Some(path) => {
                command.env("ENGINE_PLAYER_BIN", path);
            }
            None => {
                command.env_remove("ENGINE_PLAYER_BIN");
            }
        }
        let spawned = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        assert!(spawned.is_ok(), "spawn engine-mcp deveria funcionar");
        let mut child = spawned.unwrap_or_else(|_| {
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

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
}

fn export_args(key: &str, target: &str, output: &str) -> Value {
    json!({
        "contract_version": 1,
        "project_path": "proj",
        "target": target,
        "profile": "release",
        "output_path": output,
        "idempotency_key": key,
    })
}

fn player_bin() -> PathBuf {
    let server = PathBuf::from(env!("CARGO_BIN_EXE_engine-mcp"));
    let player = server.with_file_name("engine-player");
    assert!(
        player.is_file(),
        "player real ausente em {} — rode o workspace inteiro (engine-export constrói o binário)",
        player.display()
    );
    player
}

#[test]
fn export_build_runs_isolated_with_physics_parity_and_idempotency() {
    let workspace = Workspace::new(SCENE);
    let player = player_bin();
    let request = export_args("export-key-0001", "linux-x64", "dist/demo");
    let responses = workspace.serve(
        &player,
        &[
            call(
                1,
                "physics_step",
                json!({
                    "contract_version": 1,
                    "project_path": "proj",
                    "scene_id": "main_hall",
                    "seed": 42,
                    "dt": 1.0 / 60.0,
                    "ticks": 60,
                }),
            ),
            call(2, "export_build", request.clone()),
            // Replay idempotente: mesma chave+payload, mesma resposta.
            call(3, "export_build", request),
            // Mesma chave, payload diferente: reuso recusado.
            call(
                4,
                "export_build",
                export_args("export-key-0001", "linux-x64", "dist/outro"),
            ),
            // Target fora da fatia: diagnóstico estruturado.
            call(
                5,
                "export_build",
                export_args("export-key-0002", "windows-x64", "dist/demo-win"),
            ),
        ],
    );
    assert_eq!(responses.len(), 5, "{responses:?}");

    let physics = &responses[0]["result"]["structuredContent"];
    assert_eq!(responses[0]["result"]["isError"], false, "{physics}");
    let expected_hash = physics["world_state_hash"].as_str().unwrap_or_default();
    assert!(expected_hash.starts_with("sha256:"), "{physics}");

    let exported = &responses[1]["result"]["structuredContent"];
    assert_eq!(responses[1]["result"]["isError"], false, "{exported}");
    assert_eq!(exported["artifact"]["path"], "dist/demo");
    assert!(
        exported["artifact"]["sha256"]
            .as_str()
            .is_some_and(|h| h.starts_with("sha256:")),
        "{exported}"
    );
    assert!(
        exported["artifact"]["size_bytes"].as_u64().unwrap_or(0) > 0,
        "{exported}"
    );
    let diagnostics = exported["diagnostics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        diagnostics
            .iter()
            .any(|d| d["code"] == "EXPORT_PAK_WRITTEN" && d["file"] == "dist/game.pak"),
        "{exported}"
    );

    // Replay devolve a resposta original byte a byte (inclusive
    // build_ms), sem reexportar.
    assert_eq!(
        responses[2]["result"]["structuredContent"], *exported,
        "replay idempotente diverge"
    );
    let reuse = &responses[3]["result"]["structuredContent"];
    assert_eq!(responses[3]["result"]["isError"], true, "{reuse}");
    assert_eq!(reuse["code"], "INTERNAL_IDEMPOTENCY_KEY_REUSE", "{reuse}");
    let unsupported = &responses[4]["result"]["structuredContent"];
    assert_eq!(responses[4]["result"]["isError"], true, "{unsupported}");
    assert_eq!(
        unsupported["code"], "EXPORT_TARGET_UNSUPPORTED",
        "{unsupported}"
    );
    assert_eq!(unsupported["json_pointer"], "/target", "{unsupported}");

    // Jogo exportado roda isolado fora do workspace, sem rede/MCP, e o
    // hash final confere com o world_state_hash do physics_step.
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let isolated = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "engine-mcp-export-isolated-{}-{nonce}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&isolated);
    assert!(fs::create_dir_all(&isolated).is_ok());
    let dist = workspace.root.join("proj/dist");
    assert!(fs::copy(dist.join("demo"), isolated.join("demo")).is_ok());
    assert!(fs::copy(dist.join("game.pak"), isolated.join("game.pak")).is_ok());
    let run = Command::new(isolated.join("demo"))
        .current_dir(&isolated)
        .env_clear()
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .args(["--ticks", "60"])
        .output();
    assert!(run.is_ok(), "{run:?}");
    let run = run.unwrap_or_else(|_| std::process::abort());
    assert!(
        run.status.success(),
        "jogo isolado falhou: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    assert!(
        stdout.contains(&format!("state_hash={expected_hash}")),
        "hash do player diverge do physics_step: {stdout} vs {expected_hash}"
    );

    // .pak adulterado no isolado: falha estruturada, sem simular.
    let mut pak = fs::read(isolated.join("game.pak")).unwrap_or_default();
    let last = pak.len() - 1;
    pak[last] ^= 0xff;
    assert!(fs::write(isolated.join("game.pak"), pak).is_ok());
    let run = Command::new(isolated.join("demo"))
        .current_dir(&isolated)
        .env_clear()
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .output();
    assert!(run.is_ok());
    let run = run.unwrap_or_else(|_| std::process::abort());
    assert!(!run.status.success());
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("EXPORT_PAK_HASH_MISMATCH"),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let _ = fs::remove_dir_all(&isolated);
}

#[test]
fn export_build_missing_asset_and_player_fail_structured() {
    // Cena referencia logic/hero.wasm que não existe no projeto.
    let workspace = Workspace::new(SCENE_WITH_SCRIPT);
    let player = player_bin();
    let responses = workspace.serve(
        &player,
        &[call(
            1,
            "export_build",
            export_args("export-key-1001", "linux-x64", "dist/demo"),
        )],
    );
    assert_eq!(responses.len(), 1);
    let error = &responses[0]["result"]["structuredContent"];
    assert_eq!(responses[0]["result"]["isError"], true, "{error}");
    assert_eq!(error["code"], "EXPORT_ASSET_MISSING", "{error}");
    assert_eq!(error["file"], "logic/hero.wasm", "{error}");
    assert!(
        !workspace.root.join("proj/dist/demo").exists(),
        "nada escrito em falha de asset"
    );

    // Player apontado inexistente: erro nomeando a variável.
    let workspace = Workspace::new(SCENE);
    let responses = workspace.serve(
        &workspace.root.join("player-que-nao-existe"),
        &[call(
            1,
            "export_build",
            export_args("export-key-1002", "linux-x64", "dist/demo"),
        )],
    );
    assert_eq!(responses.len(), 1);
    let error = &responses[0]["result"]["structuredContent"];
    assert_eq!(responses[0]["result"]["isError"], true, "{error}");
    assert_eq!(error["code"], "EXPORT_PLAYER_NOT_FOUND", "{error}");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("ENGINE_PLAYER_BIN")),
        "{error}"
    );
}

#[test]
fn export_build_finds_sibling_player_without_env() {
    // Sem ENGINE_PLAYER_BIN, o player é o engine-player irmão do
    // executável do servidor no diretório de build.
    let _ = player_bin();
    let workspace = Workspace::new(SCENE);
    let responses = workspace.serve_env(
        None,
        &[call(
            1,
            "export_build",
            export_args("export-key-2001", "linux-x64", "dist/demo"),
        )],
    );
    assert_eq!(responses.len(), 1);
    let exported = &responses[0]["result"]["structuredContent"];
    assert_eq!(responses[0]["result"]["isError"], false, "{exported}");
    assert!(workspace.root.join("proj/dist/game.pak").is_file());
}
