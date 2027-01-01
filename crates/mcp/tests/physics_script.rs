//! Script no `physics_step` (residual da #8, ADR 0010): cena com
//! componente `script` executa o módulo WASM pelo motor de passo do
//! runtime, com composto `simulation-result-v2`; sem script, o caminho
//! e os hashes v1 ficam intactos.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_mcp::dispatch_tool;
use engine_physics::Vec3;
use engine_runtime::{Runtime, RuntimeWorldConfig};
use engine_scene::{Entity, Scene};
use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

fn scene(script_component: &str) -> String {
    format!(
        r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{{"id":"hero","transform":{{"position":[0.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]}},"components":[{{"type":"rigid_body","body_type":"dynamic","mass_kg":2.0,"shape":{{"kind":"sphere","radius":0.5}}}}{script_component}]}},{{"id":"wall","transform":{{"position":[3.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0]}},"components":[{{"type":"rigid_body","body_type":"static","shape":{{"kind":"box","size":[1.0,1.0,1.0]}}}}]}}]}}"#
    )
}

struct Fixture {
    dir: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new(scene_json: &str) -> Self {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-script-project-{}-{nonce}", std::process::id());
        let root = PathBuf::from(&dir);
        assert!(fs::create_dir_all(root.join("scenes")).is_ok());
        assert!(fs::create_dir_all(root.join("logic")).is_ok());
        assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(root.join("scenes/main.scene.json"), scene_json).is_ok());
        assert!(fs::write(root.join("world.physics.json"), PHYSICS).is_ok());
        Self { dir }
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        assert!(fs::write(PathBuf::from(&self.dir).join(relative), bytes).is_ok());
    }

    fn physics_step(&self, ticks: u64) -> Result<Value, Value> {
        dispatch_tool(
            "physics_step",
            json!({
                "contract_version": 1,
                "project_path": self.dir,
                "scene_id": "main_hall",
                "seed": 99,
                "dt": 1.0 / 60.0,
                "ticks": ticks
            }),
        )
    }
}

fn hero_x(response: &Value) -> Option<f64> {
    response["entities"]
        .as_array()?
        .iter()
        .find(|entity| entity["entity_id"] == "hero")?["position"][0]
        .as_f64()
}

fn leb(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn name(out: &mut Vec<u8>, text: &str) {
    leb(out, u32::try_from(text.len()).unwrap_or(0));
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    leb(out, u32::try_from(body.len()).unwrap_or(0));
    out.extend_from_slice(body);
}

/// Guest montado em bytes (mesmo desenho do teste C0): importa
/// `engine_v1.abi_version`/`apply_impulse`, exporta
/// `on_tick: (i32) -> i32` e aplica `(ix, 0, 0)` na entidade 0.
/// Com `trap_after_impulse`, executa `unreachable` após o impulso.
fn guest_apply_impulse(ix: f64, trap_after_impulse: bool) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    section(
        &mut out,
        1,
        &[
            3, 0x60, 0, 1, 0x7f, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f,
        ],
    );
    let mut imports = vec![2];
    name(&mut imports, "engine_v1");
    name(&mut imports, "abi_version");
    imports.extend_from_slice(&[0x00, 0]);
    name(&mut imports, "engine_v1");
    name(&mut imports, "apply_impulse");
    imports.extend_from_slice(&[0x00, 1]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[1, 2]);
    let mut exports = vec![1];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 2]);
    section(&mut out, 7, &exports);

    let mut code = vec![0x41, 0];
    for value in [ix, 0.0, 0.0] {
        code.push(0x44);
        code.extend_from_slice(&value.to_le_bytes());
    }
    code.extend_from_slice(&[0x10, 1]);
    if trap_after_impulse {
        code.push(0x00);
    }
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0);
    body.extend_from_slice(&code);
    body.push(0x0b);
    section(&mut out, 10, &body);
    out
}

#[test]
fn physics_step_runs_scene_script_through_runtime() {
    let ticks = 30;
    let with_script = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}"#,
    ));
    with_script.write("logic/hero.wasm", &guest_apply_impulse(2.0, false));
    let without_script = Fixture::new(&scene(""));

    let scripted = with_script.physics_step(ticks);
    assert!(scripted.is_ok(), "{scripted:?}");
    let Ok(scripted) = scripted else { return };
    let repeat = with_script.physics_step(ticks);
    assert_eq!(repeat.as_ref().ok(), Some(&scripted), "determinístico");

    let plain = without_script.physics_step(ticks);
    assert!(plain.is_ok(), "{plain:?}");
    let Ok(plain) = plain else { return };

    // Observável: o impulso do script move o hero em +x.
    let (scripted_x, plain_x) = (hero_x(&scripted), hero_x(&plain));
    assert!(
        scripted_x.is_some() && plain_x.is_some(),
        "{scripted} / {plain}"
    );
    let (Some(scripted_x), Some(plain_x)) = (scripted_x, plain_x) else {
        return;
    };
    assert!(scripted_x > plain_x, "{scripted_x} > {plain_x}");
    assert_ne!(scripted["world_state_hash"], plain["world_state_hash"]);

    // Identidade do artefato na resposta e no composto v2.
    assert_eq!(scripted["script_module"], "logic/hero.wasm");
    let script_hash = scripted["script_hash"].as_str().unwrap_or_default();
    assert!(
        script_hash.starts_with("sha256:") && script_hash.len() == 71,
        "{script_hash}"
    );
    assert!(plain.get("script_module").is_none(), "{plain}");
    assert!(plain.get("script_hash").is_none(), "{plain}");

    // Paridade: mesmo resultado do Runtime direto na mesma cena/config.
    let scene_document: Value =
        serde_json::from_str(&scene(r#",{"type":"script","module":"logic/hero.wasm"}"#))
            .unwrap_or(Value::Null);
    let entities: Vec<Entity> = scene_document["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entity| serde_json::from_value(entity.clone()).ok())
        .collect();
    let config = RuntimeWorldConfig::new(1.0 / 60.0, 99)
        .with_gravity(Vec3::new(0.0, -9.81, 0.0))
        .with_substeps(4);
    let runtime = Runtime::new_with_config(Scene::from_entities(entities), config);
    assert!(runtime.is_ok());
    let Ok(mut runtime) = runtime else { return };
    assert!(runtime
        .attach_script(&guest_apply_impulse(2.0, false))
        .is_ok());
    for _ in 0..ticks {
        assert!(runtime.step().is_ok());
    }
    assert_eq!(scripted["world_state_hash"], runtime.state_hash());
    let runtime_x = runtime
        .render_snapshot()
        .bodies()
        .iter()
        .find(|body| body.id() == "hero")
        .map(|body| body.position()[0]);
    assert_eq!(runtime_x, Some(scripted_x));
}

#[test]
fn script_identity_changes_simulation_result_hash_without_world_change() {
    // Módulo variante sem efeito (impulso zero): mundo final igual ao
    // sem-script, mas o composto v2 carrega a identidade do artefato.
    let ticks = 10;
    let zero = Fixture::new(&scene(r#",{"type":"script","module":"logic/hero.wasm"}"#));
    zero.write("logic/hero.wasm", &guest_apply_impulse(0.0, false));
    let plain_fixture = Fixture::new(&scene(""));

    let zero = zero.physics_step(ticks);
    let plain = plain_fixture.physics_step(ticks);
    assert!(zero.is_ok() && plain.is_ok(), "{zero:?} {plain:?}");
    let (Ok(zero), Ok(plain)) = (zero, plain) else {
        return;
    };
    assert_eq!(zero["world_state_hash"], plain["world_state_hash"]);
    assert_ne!(
        zero["simulation_result_hash"], plain["simulation_result_hash"],
        "v2 com identidade do script não colide com v1"
    );
}

#[test]
fn script_failures_are_structured_tool_errors() {
    // Módulo ausente.
    let missing = Fixture::new(&scene(r#",{"type":"script","module":"logic/hero.wasm"}"#));
    let error = missing.physics_step(5).err().unwrap_or(Value::Null);
    assert_eq!(error["code"], "PHYSICS_SCRIPT_NOT_FOUND", "{error}");

    // Entry não suportada.
    let entry = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_start"}"#,
    ));
    entry.write("logic/hero.wasm", &guest_apply_impulse(1.0, false));
    let error = entry.physics_step(5).err().unwrap_or(Value::Null);
    assert_eq!(error["code"], "PHYSICS_SCRIPT_UNSUPPORTED_ENTRY", "{error}");

    // Dois módulos distintos.
    let two = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm"},{"type":"script","module":"logic/extra.wasm"}"#,
    ));
    two.write("logic/hero.wasm", &guest_apply_impulse(1.0, false));
    two.write("logic/extra.wasm", &guest_apply_impulse(1.0, false));
    let error = two.physics_step(5).err().unwrap_or(Value::Null);
    assert_eq!(error["code"], "PHYSICS_SCRIPT_MULTIPLE_MODULES", "{error}");

    // Trap após impulso: erro estruturado, sem sucesso parcial, e a
    // repetição reproduz o mesmo erro (nada persistido).
    let trap = Fixture::new(&scene(r#",{"type":"script","module":"logic/hero.wasm"}"#));
    trap.write("logic/hero.wasm", &guest_apply_impulse(2.0, true));
    let first = trap.physics_step(5).err().unwrap_or(Value::Null);
    let second = trap.physics_step(5).err().unwrap_or(Value::Null);
    assert_eq!(first["code"], "PHYSICS_SCRIPT_FAILED", "{first}");
    assert_eq!(first, second);
}

#[cfg(unix)]
#[test]
fn script_symlink_is_refused() {
    let fixture = Fixture::new(&scene(r#",{"type":"script","module":"logic/hero.wasm"}"#));
    let outside = PathBuf::from(format!(
        ".mcp-script-outside-{}-{}",
        std::process::id(),
        NONCE.fetch_add(1, Ordering::Relaxed)
    ));
    assert!(fs::write(&outside, guest_apply_impulse(1.0, false)).is_ok());
    let link = PathBuf::from(&fixture.dir).join("logic/hero.wasm");
    let canonical_outside = outside.canonicalize().unwrap_or(outside.clone());
    assert!(std::os::unix::fs::symlink(&canonical_outside, &link).is_ok());
    let error = fixture.physics_step(5).err().unwrap_or(Value::Null);
    let _ = fs::remove_file(&outside);
    assert_eq!(error["code"], "PHYSICS_SCRIPT_PATH_UNSAFE", "{error}");
}
