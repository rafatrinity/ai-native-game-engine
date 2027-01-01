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

    fn physics_step_reload(
        &self,
        ticks: u64,
        module: &str,
        after_ticks: u64,
    ) -> Result<Value, Value> {
        dispatch_tool(
            "physics_step",
            json!({
                "contract_version": 1,
                "project_path": self.dir,
                "scene_id": "main_hall",
                "seed": 99,
                "dt": 1.0 / 60.0,
                "ticks": ticks,
                "script_reload": {"module": module, "after_ticks": after_ticks}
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

/// Guest com região declarada de 1 byte: incrementa o contador a cada
/// tick e aplica impulso `contador * multiplier`. Trocar o multiplier
/// muda o código sem mudar o layout da região.
fn guest_counter_impulse(multiplier: i32) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0=(i32,f64,f64,f64)->i32, 1=(i32)->i32, 2=()->i32.
    section(
        &mut out,
        1,
        &[
            3, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 0, 1, 0x7f,
        ],
    );
    let mut imports = vec![1];
    name(&mut imports, "engine_v1");
    name(&mut imports, "apply_impulse");
    imports.extend_from_slice(&[0x00, 0]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[3, 1, 2, 2]);
    section(&mut out, 5, &[1, 0x00, 0x01]);
    let mut exports = vec![4];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 1]);
    name(&mut exports, "memory");
    exports.extend_from_slice(&[0x02, 0]);
    name(&mut exports, "engine_state_ptr");
    exports.extend_from_slice(&[0x00, 2]);
    name(&mut exports, "engine_state_len");
    exports.extend_from_slice(&[0x00, 3]);
    section(&mut out, 7, &exports);

    let mut code = vec![
        0x41, 0x00, // endereço da região
        0x41, 0x00, 0x2d, 0x00, 0x00, // i32.load8_u [0]
        0x41, 0x01, 0x6a, // contador += 1
        0x22, 0x00, // tee local 0 (tick, reutilizado como scratch)
        0x3a, 0x00, 0x00, // i32.store8 [0]
        0x41, 0x00, // entidade 0
        0x20, 0x00, // contador
        0x41,
    ];
    // i32.const multiplier (LEB assinado; valores do teste são pequenos).
    let mut value = multiplier;
    loop {
        let mut byte = u8::try_from(value & 0x7f).unwrap_or(0);
        value >>= 7;
        let sign = byte & 0x40 != 0;
        if (value == 0 && !sign) || (value == -1 && sign) {
            code.push(byte);
            break;
        }
        byte |= 0x80;
        code.push(byte);
    }
    code.extend_from_slice(&[0x6c, 0xb7]); // contador * multiplier -> f64
    for _ in 0..2 {
        code.push(0x44);
        code.extend_from_slice(&0.0_f64.to_le_bytes());
    }
    code.extend_from_slice(&[0x10, 0x00, 0x1a, 0x41, 0x00]);
    let mut bodies = vec![3];
    leb(&mut bodies, u32::try_from(code.len() + 2).unwrap_or(0));
    bodies.push(0);
    bodies.extend_from_slice(&code);
    bodies.push(0x0b);
    bodies.extend_from_slice(&[4, 0, 0x41, 0x00, 0x0b]); // ptr -> 0
    bodies.extend_from_slice(&[4, 0, 0x41, 0x01, 0x0b]); // len -> 1
    section(&mut out, 10, &bodies);
    out
}

#[test]
fn physics_step_hot_reload_preserves_world_and_declared_state() {
    let fixture = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}"#,
    ));
    fixture.write("logic/hero.wasm", &guest_counter_impulse(1));
    fixture.write("logic/hero-v2.wasm", &guest_counter_impulse(100));

    let reloaded = fixture.physics_step_reload(4, "logic/hero-v2.wasm", 2);
    assert!(reloaded.is_ok(), "{reloaded:?}");
    let Ok(reloaded) = reloaded else { return };
    assert_eq!(
        fixture.physics_step_reload(4, "logic/hero-v2.wasm", 2).ok(),
        Some(reloaded.clone()),
        "repetição idempotente"
    );
    assert_eq!(reloaded["script_reload_module"], "logic/hero-v2.wasm");
    assert_eq!(reloaded["script_reload_after_ticks"], 2);
    assert_eq!(reloaded["script_reload_attempted"], true);
    assert_eq!(reloaded["script_reload_applied"], true);
    assert!(
        reloaded["script_reload_hash"]
            .as_str()
            .is_some_and(|hash| hash.starts_with("sha256:") && hash.len() == 71),
        "{reloaded}"
    );

    // Sem reload e candidato do zero são mundos diferentes: só o reload
    // preserva contador=2 ao trocar o multiplier no meio.
    let old_only = fixture.physics_step(4);
    assert!(old_only.is_ok(), "{old_only:?}");
    let Ok(old_only) = old_only else { return };
    assert_ne!(reloaded["world_state_hash"], old_only["world_state_hash"]);
    assert!(old_only.get("script_reload_module").is_none());

    let fresh = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero-v2.wasm","entry":"on_tick"}"#,
    ));
    fresh.write("logic/hero-v2.wasm", &guest_counter_impulse(100));
    let fresh = fresh.physics_step(4);
    assert!(fresh.is_ok(), "{fresh:?}");
    let Ok(fresh) = fresh else { return };
    assert_ne!(reloaded["world_state_hash"], fresh["world_state_hash"]);

    // Paridade com o Runtime direto na mesma sequência.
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
    assert!(runtime.attach_script(&guest_counter_impulse(1)).is_ok());
    for _ in 0..2 {
        assert!(runtime.step().is_ok());
    }
    assert!(runtime.reload_script(&guest_counter_impulse(100)).is_ok());
    for _ in 0..2 {
        assert!(runtime.step().is_ok());
    }
    assert_eq!(reloaded["world_state_hash"], runtime.state_hash());
}

#[test]
fn physics_step_failed_hot_reload_keeps_previous_module() {
    let fixture = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}"#,
    ));
    fixture.write("logic/hero.wasm", &guest_counter_impulse(1));
    // Candidato sem região declarada: state_mismatch no reload.
    fixture.write("logic/hero-v2.wasm", &guest_apply_impulse(100.0, false));

    let reloaded = fixture.physics_step_reload(4, "logic/hero-v2.wasm", 2);
    assert!(reloaded.is_ok(), "{reloaded:?}");
    let Ok(reloaded) = reloaded else { return };
    assert_eq!(reloaded["script_reload_attempted"], true);
    assert_eq!(reloaded["script_reload_applied"], false);
    assert!(
        reloaded["diagnostics"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["code"] == "PHYSICS_SCRIPT_RELOAD_FAILED")
        }),
        "{reloaded}"
    );

    let old_only = fixture.physics_step(4);
    assert!(old_only.is_ok(), "{old_only:?}");
    let Ok(old_only) = old_only else { return };
    assert_eq!(reloaded["world_state_hash"], old_only["world_state_hash"]);
    assert_ne!(
        reloaded["simulation_result_hash"], old_only["simulation_result_hash"],
        "tentativa de reload entra no composto v3"
    );
}

#[test]
fn physics_step_hot_reload_negatives_are_structured() {
    let plain = Fixture::new(&scene(""));
    plain.write("logic/hero-v2.wasm", &guest_counter_impulse(100));
    let error = plain
        .physics_step_reload(4, "logic/hero-v2.wasm", 2)
        .err()
        .unwrap_or(Value::Null);
    assert_eq!(
        error["code"], "PHYSICS_SCRIPT_RELOAD_WITHOUT_SCRIPT",
        "{error}"
    );

    let fixture = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}"#,
    ));
    fixture.write("logic/hero.wasm", &guest_counter_impulse(1));
    let error = fixture
        .physics_step_reload(4, "logic/hero-v2.wasm", 5)
        .err()
        .unwrap_or(Value::Null);
    assert_eq!(
        error["code"], "PHYSICS_SCRIPT_RELOAD_INVALID_TICK",
        "{error}"
    );

    let error = fixture
        .physics_step_reload(4, "logic/missing.wasm", 2)
        .err()
        .unwrap_or(Value::Null);
    assert_eq!(error["code"], "PHYSICS_SCRIPT_NOT_FOUND", "{error}");

    let error = fixture
        .physics_step_reload(4, "../outside.wasm", 2)
        .err()
        .unwrap_or(Value::Null);
    assert_eq!(error["code"], "PHYSICS_SCRIPT_PATH_UNSAFE", "{error}");
}

#[test]
fn physics_step_hot_reload_edges_and_halt_before_reload() {
    let fixture = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}"#,
    ));
    fixture.write("logic/hero.wasm", &guest_counter_impulse(1));
    fixture.write("logic/hero-v2.wasm", &guest_counter_impulse(100));

    // Reload no início e no fim da simulação também aplicam.
    for after_ticks in [0, 4] {
        let response = fixture.physics_step_reload(4, "logic/hero-v2.wasm", after_ticks);
        assert!(response.is_ok(), "{response:?}");
        let Ok(response) = response else { return };
        assert_eq!(response["script_reload_attempted"], true, "{response}");
        assert_eq!(response["script_reload_applied"], true, "{response}");
        assert_eq!(response["script_reload_after_ticks"], after_ticks);
    }

    // Halt não-finito antes do ponto: reload não é tentado nem fingido.
    let halt = Fixture::new(&scene(
        r#",{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}"#,
    ));
    halt.write("logic/hero.wasm", &guest_counter_impulse(1));
    halt.write(
        "world.physics.json",
        br#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-1e308,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#,
    );
    halt.write("logic/hero-v2.wasm", &guest_counter_impulse(100));
    let response = dispatch_tool(
        "physics_step",
        json!({
            "contract_version": 1,
            "project_path": halt.dir,
            "scene_id": "main_hall",
            "seed": 99,
            "dt": 10.0,
            "ticks": 4,
            "script_reload": {"module": "logic/hero-v2.wasm", "after_ticks": 2}
        }),
    );
    assert!(response.is_ok(), "{response:?}");
    let Ok(response) = response else { return };
    assert_eq!(response["nan_detected"], true, "{response}");
    assert_eq!(response["script_reload_attempted"], false, "{response}");
    assert_eq!(response["script_reload_applied"], false, "{response}");
}
