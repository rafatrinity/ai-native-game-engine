//! Teste C0 (fatia 3 da issue #69): loop vertical completo.
//!
//! Um agente lê e altera a cena só pelas tools MCP (`entity_list`,
//! `scene_get`, `scene_patch`, `physics_step`), as posições e o
//! `world_state_hash` batem com o `Runtime` na mesma cena/configuração,
//! e um script WASM montado em bytes anexado ao runtime aplica impulso
//! observável e determinístico. Trap de script não deixa efeito parcial.
//!
//! A exposição de script ao MCP fica para issue própria
//! (`simulation-result-v2` + `engine-runtime` como dependência de
//! produção do MCP, ADR 0010); o C0 prova script no runtime.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_mcp::dispatch_tool;
use engine_physics::Vec3;
use engine_runtime::{Runtime, RuntimeWorldConfig};
use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape, Transform};
use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":2.0,"shape":{"kind":"sphere","radius":0.5}}]},{"id":"wall","transform":{"position":[3.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[1.0,1.0,1.0]}}]}]}"#;
const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

struct Fixture {
    dir: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new() -> Self {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-c0-project-{}-{nonce}", std::process::id());
        let root = PathBuf::from(&dir);
        assert!(fs::create_dir_all(root.join("scenes")).is_ok());
        assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
        assert!(fs::write(root.join("world.physics.json"), PHYSICS).is_ok());
        Self { dir }
    }

    fn call(&self, tool: &str, mut request: Value) -> Value {
        request["contract_version"] = json!(1);
        request["project_path"] = json!(self.dir);
        dispatch_tool(tool, request).unwrap_or_else(|error| error)
    }
}

fn runtime_scene(hero_x: f64) -> Scene {
    let mut hero = Entity::new(EntityId::from_raw("hero"));
    hero.transform = Transform {
        position: [hero_x, 2.0, 0.0],
        ..Transform::default()
    };
    hero.components.push(Component::RigidBody {
        body_type: BodyType::Dynamic,
        mass_kg: Some(2.0),
        physics_material: None,
        shape: Shape::Sphere { radius: 0.5 },
        collision_layer: None,
    });
    let mut wall = Entity::new(EntityId::from_raw("wall"));
    wall.transform = Transform {
        position: [3.0, 0.0, 0.0],
        ..Transform::default()
    };
    wall.components.push(Component::RigidBody {
        body_type: BodyType::Static,
        mass_kg: None,
        physics_material: None,
        shape: Shape::Box {
            size: [1.0, 1.0, 1.0],
        },
        collision_layer: None,
    });
    Scene::from_entities(vec![hero, wall])
}

fn runtime(hero_x: f64) -> Option<Runtime> {
    let config = RuntimeWorldConfig::new(1.0 / 60.0, 99)
        .with_gravity(Vec3::new(0.0, -9.81, 0.0))
        .with_substeps(4);
    Runtime::new_with_config(runtime_scene(hero_x), config).ok()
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

/// Guest montado em bytes: importa `engine_v1.abi_version` e
/// `engine_v1.apply_impulse`, exporta `on_tick: (i32) -> i32` e aplica
/// `(ix, 0, 0)` na entidade de índice 0 (hero, ordem determinística).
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
fn c0_agent_reads_patches_and_simulates_only_through_mcp() {
    let fixture = Fixture::new();

    // Leitura: o agente descobre as entidades e a cena só pelo MCP.
    let list = fixture.call("entity_list", json!({"scene_id": "main_hall"}));
    let ids: Vec<&str> = list["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entity| entity["entity_id"].as_str())
        .collect();
    assert_eq!(ids, ["hero", "wall"], "{list}");

    let scene = fixture.call("scene_get", json!({"scene_id": "main_hall"}));
    assert_eq!(scene["revision"], 0, "{scene}");
    let hero = scene["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entity| entity["id"] == "hero");
    assert!(hero.is_some(), "{scene}");
    if let Some(hero) = hero {
        assert_eq!(hero["transform"]["position"], json!([0.0, 2.0, 0.0]));
    }
    let ir_hash = scene["ir_hash"].clone();
    assert!(ir_hash.is_string(), "{scene}");

    // Alteração: mover o hero para x=1 só pelo MCP.
    let patch = fixture.call(
        "scene_patch",
        json!({
            "scene_id": "main_hall",
            "base_ir_hash": ir_hash,
            "expected_revision": 0,
            "idempotency_key": format!("c0-{}", fixture.dir.trim_start_matches('.')),
            "operations": [{
                "op": "set_transform",
                "entity_id": "hero",
                "transform": {"position": [1.0, 2.0, 0.0]}
            }]
        }),
    );
    assert_eq!(patch["applied"], true, "{patch}");
    assert_eq!(patch["new_revision"], 1, "{patch}");

    let scene = fixture.call("scene_get", json!({"scene_id": "main_hall"}));
    assert_eq!(scene["revision"], 1, "{scene}");
    let hero = scene["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entity| entity["id"] == "hero");
    assert!(hero.is_some(), "{scene}");
    if let Some(hero) = hero {
        assert_eq!(hero["transform"]["position"], json!([1.0, 2.0, 0.0]));
    }

    // Simulação pelo MCP contra o runtime na mesma cena/configuração.
    let ticks = 30_u64;
    let simulated = fixture.call(
        "physics_step",
        json!({
            "scene_id": "main_hall",
            "seed": 99,
            "dt": 1.0 / 60.0,
            "ticks": ticks
        }),
    );
    assert_eq!(simulated["ticks_simulated"], ticks, "{simulated}");
    assert_eq!(simulated["nan_detected"], false, "{simulated}");

    let runtime = runtime(1.0);
    assert!(runtime.is_some());
    let Some(mut runtime) = runtime else {
        return;
    };
    for _ in 0..ticks {
        assert!(runtime.step().is_ok());
    }
    assert_eq!(simulated["world_state_hash"], runtime.state_hash());

    let snapshot = runtime.render_snapshot();
    let entities = simulated["entities"].as_array();
    assert!(entities.is_some_and(|entities| entities.len() == snapshot.bodies().len()));
    if let Some(entities) = entities {
        for body in snapshot.bodies() {
            let entity = entities
                .iter()
                .find(|entity| entity["entity_id"] == body.id());
            assert!(entity.is_some(), "corpo {}", body.id());
            if let Some(entity) = entity {
                let position: Vec<f64> = entity["position"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_f64)
                    .collect();
                assert_eq!(position, body.position(), "corpo {}", body.id());
            }
        }
    }
    // O hero caiu sob gravidade a partir de y=2.
    let hero = snapshot.bodies().iter().find(|body| body.id() == "hero");
    assert!(hero.is_some_and(|body| body.position()[1] < 2.0));
}

#[test]
fn c0_script_impulse_is_observable_deterministic_and_trap_is_atomic() {
    let ticks = 30;

    let run = |script: Option<Vec<u8>>| -> Option<(String, f64)> {
        let mut runtime = runtime(1.0)?;
        if let Some(wasm) = script {
            runtime.attach_script(&wasm).ok()?;
        }
        for _ in 0..ticks {
            runtime.step().ok()?;
        }
        let hero_x = runtime
            .render_snapshot()
            .bodies()
            .iter()
            .find(|body| body.id() == "hero")
            .map(|body| body.position()[0])?;
        Some((runtime.state_hash(), hero_x))
    };

    let without = run(None);
    let with_first = run(Some(guest_apply_impulse(2.0, false)));
    let with_second = run(Some(guest_apply_impulse(2.0, false)));
    assert!(without.is_some() && with_first.is_some() && with_second.is_some());
    let (Some(without), Some(with_first), Some(with_second)) = (without, with_first, with_second)
    else {
        return;
    };
    // Determinístico: mesmo guest, duas execuções, mesmo hash.
    assert_eq!(with_first, with_second);
    // Observável: com script o resultado muda e o hero avança em +x.
    assert_ne!(with_first.0, without.0);
    assert!(with_first.1 > without.1);

    // Trap após aplicar impulso: nenhum efeito parcial silencioso.
    let runtime = runtime(1.0);
    assert!(runtime.is_some());
    let Some(mut runtime) = runtime else {
        return;
    };
    assert!(runtime.step().is_ok());
    let tick_before = runtime.tick();
    let hash_before = runtime.state_hash();
    assert!(runtime
        .attach_script(&guest_apply_impulse(2.0, true))
        .is_ok());
    assert!(runtime.step().is_err());
    assert_eq!(runtime.tick(), tick_before);
    assert_eq!(runtime.state_hash(), hash_before);
    // Repetir o tick falha do mesmo jeito, sem avançar.
    assert!(runtime.step().is_err());
    assert_eq!(runtime.tick(), tick_before);
    assert_eq!(runtime.state_hash(), hash_before);
}
