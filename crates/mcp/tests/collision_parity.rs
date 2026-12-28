//! Paridade MCP×runtime com colisão mínima (#70, fatia 2): caixa cai
//! sobre chão estático e repousa em y=0.5 nos dois caminhos, com o
//! mesmo `world_state_hash`; shape mesh gera warning e não colide.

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
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"box","size":[1.0,1.0,1.0]}}]},{"id":"floor","transform":{"position":[0.0,-0.5,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[20.0,1.0,20.0]}}]},{"id":"ghost","transform":{"position":[5.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"mesh","mesh":{"path":"assets/ghost.gltf"}}}]}]}"#;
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
        let dir = format!(".mcp-collision-project-{}-{nonce}", std::process::id());
        let root = PathBuf::from(&dir);
        assert!(fs::create_dir_all(root.join("scenes")).is_ok());
        assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
        assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
        assert!(fs::write(root.join("world.physics.json"), PHYSICS).is_ok());
        Self { dir }
    }
}

#[test]
fn mcp_and_runtime_rest_on_floor_with_same_hash() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new();
    let response = dispatch_tool(
        "physics_step",
        json!({
            "contract_version": 1,
            "project_path": fixture.dir,
            "scene_id": "main_hall",
            "seed": 99,
            "dt": 1.0 / 60.0,
            "ticks": 180
        }),
    )
    .unwrap_or(Value::Null);

    let entities = response["entities"].as_array().cloned().unwrap_or_default();
    let position_y = |id: &str| {
        entities
            .iter()
            .find(|e| e["entity_id"] == id)
            .and_then(|e| e["position"][1].as_f64())
    };
    assert_eq!(position_y("hero"), Some(0.5), "{response}");
    assert!(
        position_y("ghost").is_some_and(|y| y < 0.0),
        "mesh sem colisor cai através do chão: {response}"
    );

    let codes: Vec<&str> = response["diagnostics"]
        .as_array()
        .map(|diagnostics| {
            diagnostics
                .iter()
                .filter_map(|d| d["code"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        codes.contains(&"PHYSICS_SHAPE_AABB_APPROXIMATION"),
        "{codes:?}"
    );
    assert!(
        codes.contains(&"PHYSICS_SHAPE_MESH_UNSUPPORTED"),
        "{codes:?}"
    );
    assert!(
        !codes.contains(&"PHYSICS_SHAPE_POINT_APPROXIMATION"),
        "{codes:?}"
    );

    // Runtime a partir dos mesmos arquivos do fixture.
    let root = PathBuf::from(&fixture.dir);
    let scene_document: Value =
        serde_json::from_str(&fs::read_to_string(root.join("scenes/main.scene.json"))?)?;
    let scene_entities = scene_document["entities"]
        .as_array()
        .ok_or("entities ausente na cena do fixture")?
        .iter()
        .map(|entity| serde_json::from_value::<Entity>(entity.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let config = RuntimeWorldConfig::new(1.0 / 60.0, 99)
        .with_gravity(Vec3::new(0.0, -9.81, 0.0))
        .with_substeps(4);
    let mut runtime = Runtime::new_with_config(Scene::from_entities(scene_entities), config)
        .map_err(|error| format!("runtime do fixture: {error:?}"))?;
    assert!(
        runtime
            .warnings()
            .iter()
            .any(|w| w.starts_with("RUNTIME_SHAPE_MESH_UNSUPPORTED")),
        "{:?}",
        runtime.warnings()
    );
    assert!(runtime.run(180).is_ok());
    assert_eq!(response["world_state_hash"], runtime.state_hash());
    Ok(())
}
