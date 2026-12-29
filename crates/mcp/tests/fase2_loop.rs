//! Fase 2 da #95 (plano da #89): validação vertical ponta a ponta.
//!
//! Um agente dirige o binário real `engine-mcp` por stdio JSON-RPC e
//! exercita as 8 ferramentas implementadas em sequência dependente no
//! mesmo projeto de referência: `project_validate`, `entity_list`,
//! `scene_get`, `scene_patch` (com `base_ir_hash`/`expected_revision`
//! vindos da resposta de `scene_get`), `physics_step` determinístico,
//! `shader_check`, `render_capture` determinística e
//! `regression_diff` contra a baseline versionada em
//! `tests/fixtures/fase2/golden/`.
//!
//! Setup fora do MCP (documentado na evidência registrada): fixture do
//! projeto, fake `slangc` determinístico (a prova com a toolchain real
//! é o job de CI `shaders-real-slangc`) e cópia da baseline versionada
//! para `golden/` do projeto. Depois do setup, tudo é `tools/call`.
//!
//! Atrito caracterizado no fim do teste: o artefato de captura é
//! endereçado por conteúdo (`<scene>-color-<hash16>.png`) e o
//! `regression_diff` casa por `<test_id>.png`; após mudança visual, a
//! captura nova tem nome novo (baseline ausente, sem métrica SSIM da
//! mudança) e o artefato antigo continua em `artifacts/render/`
//! aprovando contra a baseline — sem tool para limpar artefatos, o
//! agente precisa de filesystem fora do MCP para um gate visual
//! significativo sobre cena mudada. Ver
//! `docs/architecture/fase2-execucao-registrada.md`.
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.5,8.0]},"components":[{"type":"camera","projection":"perspective","fov_deg":60.0,"near":0.1,"far":100.0,"main":true}]},{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;
const SHADER: &str = "struct Params { float4 color; }\nConstantBuffer<Params> params;\nTexture2D<float4> tex;\nSamplerState samp;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n";
const BASELINE_PNG: &str = "main_hall-color-919318157848538f.png";
const BASELINE_SHA256: &str =
    "sha256:919318157848538ff5aea8f05bdce97bbd95ef9cf04a7495d0d8ee390147d296";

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
        let root =
            std::env::temp_dir().join(format!("engine-mcp-fase2-{}-{nonce}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let project = root.join("proj");
        assert!(fs::create_dir_all(project.join("scenes")).is_ok());
        assert!(fs::create_dir_all(project.join("shaders")).is_ok());
        assert!(fs::create_dir_all(project.join("golden")).is_ok());
        assert!(fs::write(project.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(project.join("scenes/main.scene.json"), SCENE).is_ok());
        assert!(fs::write(project.join("world.physics.json"), PHYSICS).is_ok());
        assert!(fs::write(project.join("shaders/hero.slang"), SHADER).is_ok());
        // Baseline versionada no repositório, copiada no setup.
        let baseline = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fase2/golden")
            .join(BASELINE_PNG);
        let bytes = fs::read(&baseline).unwrap_or_default();
        assert!(!bytes.is_empty(), "baseline {baseline:?} deveria existir");
        assert_eq!(
            engine_physics::sha256_prefixed(&bytes),
            BASELINE_SHA256,
            "baseline versionada mudou sem atualizar o registro"
        );
        assert!(fs::write(project.join("golden").join(BASELINE_PNG), bytes).is_ok());
        Self { root }
    }

    /// Fake slangc determinístico (mesmo padrão da fatia 1 da #91).
    fn install_fake(&self) -> PathBuf {
        let script = self.root.join("slangc-fake");
        let reflection = concat!(
            "{\"parameters\":[",
            "{\"name\":\"params\",\"binding\":{\"index\":0},\"type\":{\"kind\":\"constantBuffer\"}},",
            "{\"name\":\"tex\",\"binding\":{\"index\":1},\"type\":{\"kind\":\"resource\",\"baseShape\":\"texture2D\"}},",
            "{\"name\":\"samp\",\"binding\":{\"index\":2},\"type\":{\"kind\":\"samplerState\"}}",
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
}

/// Cliente JSON-RPC interativo: chamadas dependentes em sequência, como
/// um agente (o próximo argumento vem da resposta anterior).
struct StdioClient {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next_id: u64,
}

impl StdioClient {
    fn spawn(workspace: &Workspace, slangc: &PathBuf) -> Option<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_engine-mcp"))
            .current_dir(&workspace.root)
            .env("SLANGC", slangc)
            .env_remove("SLANGC_SHA256")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        Some(Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        })
    }

    fn send(&mut self, message: &Value) -> bool {
        writeln!(self.stdin, "{message}").is_ok() && self.stdin.flush().is_ok()
    }

    fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        self.next_id += 1;
        let id = self.next_id;
        if !self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })) {
            return None;
        }
        let mut line = String::new();
        if self.stdout.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let response: Value = serde_json::from_str(&line).ok()?;
        assert_eq!(response["jsonrpc"], "2.0", "{response}");
        assert_eq!(response["id"], id, "{response}");
        Some(response)
    }

    fn call(&mut self, name: &str, arguments: Value) -> Option<Value> {
        let response = self.request("tools/call", json!({"name": name, "arguments": arguments}))?;
        assert_eq!(response["result"]["isError"], false, "{name}: {response}");
        Some(response["result"]["structuredContent"].clone())
    }

    fn finish(mut self) -> Option<String> {
        drop(self.stdin);
        let mut stderr = String::new();
        if let Some(mut pipe) = self.child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        let status = self.child.wait().ok()?;
        assert!(status.success(), "engine-mcp saiu com {status}");
        Some(stderr)
    }
}

fn base() -> Value {
    json!({"contract_version": 1, "project_path": "proj"})
}

fn scene_args(extra: Value) -> Value {
    let mut arguments = json!({
        "contract_version": 1,
        "project_path": "proj",
        "scene_id": "main_hall"
    });
    if let (Some(object), Some(extra)) = (arguments.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    arguments
}

fn hero_position(scene: &Value) -> Value {
    scene["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entity| entity["id"] == "hero")
        .map(|entity| entity["transform"]["position"].clone())
        .unwrap_or(Value::Null)
}

#[test]
fn fase2_agent_loop_only_through_mcp_stdio() {
    let workspace = Workspace::new();
    let fake = workspace.install_fake();
    let client = StdioClient::spawn(&workspace, &fake);
    assert!(client.is_some());
    let Some(mut client) = client else {
        return;
    };

    let initialize = client.request(
        "initialize",
        json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "fase2-test", "version": "0"}}),
    );
    assert!(initialize.is_some());
    assert!(client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})));

    // 8/9 tools anunciadas; export_build ainda não existe.
    let tools = client.request("tools/list", json!({}));
    assert!(tools.is_some());
    let Some(tools) = tools else {
        return;
    };
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names.len(), 8, "{names:?}");
    for expected in [
        "project_validate",
        "entity_list",
        "scene_get",
        "scene_patch",
        "physics_step",
        "shader_check",
        "render_capture",
        "regression_diff",
    ] {
        assert!(names.contains(&expected), "{names:?}");
    }
    assert!(!names.contains(&"export_build"), "{names:?}");

    // Validar e descobrir o projeto só pelo MCP.
    let validate = client.call("project_validate", base());
    assert!(validate.is_some());
    let Some(validate) = validate else {
        return;
    };
    assert_eq!(validate["valid"], true, "{validate}");
    assert_eq!(validate["stats"]["scenes"], 1, "{validate}");
    assert_eq!(validate["stats"]["entities"], 3, "{validate}");

    let listing = client.call("entity_list", scene_args(json!({})));
    assert!(listing.is_some());
    let Some(listing) = listing else {
        return;
    };
    let ids: Vec<&str> = listing["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entity| entity["entity_id"].as_str())
        .collect();
    assert_eq!(ids, ["ground", "hero", "main_camera"], "{listing}");

    let scene = client.call("scene_get", scene_args(json!({})));
    assert!(scene.is_some());
    let Some(scene) = scene else {
        return;
    };
    assert_eq!(scene["revision"], 0, "{scene}");
    assert_eq!(hero_position(&scene), json!([0.0, 2.0, 0.0]));
    let ir_hash = scene["ir_hash"].clone();
    assert!(ir_hash.is_string(), "{scene}");

    // Alterar: mover o hero usando só valores da resposta anterior.
    let patch = client.call(
        "scene_patch",
        scene_args(json!({
            "base_ir_hash": ir_hash,
            "expected_revision": scene["revision"],
            "idempotency_key": "fase2-move-hero-1",
            "operations": [{
                "op": "set_transform",
                "entity_id": "hero",
                "transform": {"position": [1.0, 2.0, 0.0]}
            }]
        })),
    );
    assert!(patch.is_some());
    let Some(patch) = patch else {
        return;
    };
    assert_eq!(patch["applied"], true, "{patch}");
    assert_eq!(patch["new_revision"], 1, "{patch}");

    let scene = client.call("scene_get", scene_args(json!({})));
    assert!(scene.is_some());
    let Some(scene) = scene else {
        return;
    };
    assert_eq!(scene["revision"], 1, "{scene}");
    assert_eq!(hero_position(&scene), json!([1.0, 2.0, 0.0]));

    // Simular: determinístico e o hero repousa sobre o chão (topo y=0,
    // raio 0.5 ⇒ centro y=0.5).
    let sim_args = scene_args(json!({"seed": 99, "dt": 1.0 / 60.0, "ticks": 60}));
    let simulated = client.call("physics_step", sim_args.clone());
    let repeated = client.call("physics_step", sim_args);
    assert!(simulated.is_some() && repeated.is_some());
    let (Some(simulated), Some(repeated)) = (simulated, repeated) else {
        return;
    };
    assert_eq!(simulated["ticks_simulated"], 60, "{simulated}");
    assert_eq!(simulated["nan_detected"], false, "{simulated}");
    assert_eq!(
        simulated["world_state_hash"], repeated["world_state_hash"],
        "mesma chamada, mesmo hash"
    );
    let hero = simulated["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entity| entity["entity_id"] == "hero")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(hero["position"], json!([1.0, 0.5, 0.0]), "{hero}");

    // Shader do projeto válido com bindings mapeados.
    let shader = client.call(
        "shader_check",
        json!({
            "contract_version": 1,
            "project_path": "proj",
            "shader_path": "shaders/hero.slang",
            "targets": ["spirv"]
        }),
    );
    assert!(shader.is_some());
    let Some(shader) = shader else {
        return;
    };
    assert_eq!(shader["valid"], true, "{shader}");
    assert_eq!(shader["diagnostics"], json!([]), "{shader}");
    let kinds: Vec<&str> = shader["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|binding| binding["kind"].as_str())
        .collect();
    assert_eq!(kinds, ["uniform_buffer", "texture", "sampler"], "{shader}");

    // Capturar: determinística, artefato confere com o hash e é a
    // baseline versionada.
    let capture_args = scene_args(json!({
        "camera_entity": "main_camera",
        "resolution": {"width": 128, "height": 96},
        "passes": ["color"],
        "seed": 42
    }));
    let capture = client.call("render_capture", capture_args.clone());
    let capture_again = client.call("render_capture", capture_args.clone());
    assert!(capture.is_some() && capture_again.is_some());
    let (Some(capture), Some(capture_again)) = (capture, capture_again) else {
        return;
    };
    assert_eq!(capture["black_frame"], false, "{capture}");
    assert_eq!(capture["images"], capture_again["images"], "determinística");
    let image = capture["images"][0].clone();
    assert_eq!(
        image["path"],
        format!("artifacts/render/{BASELINE_PNG}"),
        "{image}"
    );
    assert_eq!(image["sha256"], BASELINE_SHA256, "{image}");
    let bytes = fs::read(
        workspace
            .root
            .join("proj/artifacts/render")
            .join(BASELINE_PNG),
    )
    .unwrap_or_default();
    assert_eq!(engine_physics::sha256_prefixed(&bytes), BASELINE_SHA256);

    // Gate visual contra a baseline versionada: aprova idêntico.
    let diff = client.call(
        "regression_diff",
        json!({
            "contract_version": 1,
            "project_path": "proj",
            "baseline_ref": "golden"
        }),
    );
    assert!(diff.is_some());
    let Some(diff) = diff else {
        return;
    };
    assert_eq!(diff["passed"], true, "{diff}");
    assert_eq!(diff["results"][0]["status"], "passed", "{diff}");
    assert_eq!(diff["results"][0]["ssim"], 1.0, "{diff}");

    // Mudança visual: mover o hero e capturar de novo. O gate reprova
    // (nunca aprova em silêncio), mas pelo atrito de nome: a captura
    // nova é outro test_id sem baseline e o artefato antigo continua
    // aprovando — caracterização registrada na #95, não comportamento
    // desejado.
    let scene = client.call("scene_get", scene_args(json!({})));
    assert!(scene.is_some());
    let Some(scene) = scene else {
        return;
    };
    let patch = client.call(
        "scene_patch",
        scene_args(json!({
            "base_ir_hash": scene["ir_hash"],
            "expected_revision": scene["revision"],
            "idempotency_key": "fase2-move-hero-2",
            "operations": [{
                "op": "set_transform",
                "entity_id": "hero",
                "transform": {"position": [-2.0, 2.0, 0.0]}
            }]
        })),
    );
    assert!(patch.is_some());
    let Some(patch) = patch else {
        return;
    };
    assert_eq!(patch["applied"], true, "{patch}");
    assert_eq!(patch["new_revision"], 2, "{patch}");

    let changed = client.call("render_capture", capture_args);
    assert!(changed.is_some());
    let Some(changed) = changed else {
        return;
    };
    assert_ne!(
        changed["images"][0]["path"], image["path"],
        "cena mudada, artefato endereçado por conteúdo muda de nome"
    );

    let diff = client.call(
        "regression_diff",
        json!({
            "contract_version": 1,
            "project_path": "proj",
            "baseline_ref": "golden"
        }),
    );
    assert!(diff.is_some());
    let Some(diff) = diff else {
        return;
    };
    assert_eq!(diff["passed"], false, "{diff}");
    let results = diff["results"].as_array().cloned().unwrap_or_default();
    assert_eq!(results.len(), 2, "{diff}");
    let stale = results
        .iter()
        .find(|result| result["status"] == "passed")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(
        stale["test_id"],
        BASELINE_PNG.trim_end_matches(".png"),
        "artefato antigo continua aprovando: {diff}"
    );
    let missing = results
        .iter()
        .find(|result| result["status"] == "error")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(
        missing["diagnostics"][0]["code"], "REGRESSION_BASELINE_MISSING",
        "{diff}"
    );

    let stderr = client.finish();
    assert!(stderr.is_some());
    if let Some(stderr) = stderr {
        let calls = stderr.matches("\"event\":\"mcp_tool_call\"").count();
        assert_eq!(calls, 15, "{stderr}");
        assert!(!stderr.contains("\"ok\":false"), "{stderr}");
    }
}
