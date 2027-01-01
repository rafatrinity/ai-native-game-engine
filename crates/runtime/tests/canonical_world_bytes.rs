//! `Runtime::canonical_world_bytes` (residual da #8): os bytes
//! expostos são exatamente a serialização que alimenta
//! `state_hash`, antes e depois de ticks.

use engine_runtime::Runtime;
use engine_scene::{Component, Entity, EntityId, Scene, Shape, Transform};

fn scene_with_body() -> Scene {
    let mut entity = Entity::new(EntityId::from_raw("crate"));
    entity.transform = Transform {
        position: [1.0, 2.0, 3.0],
        ..Transform::default()
    };
    entity.components.push(Component::RigidBody {
        body_type: engine_scene::BodyType::Dynamic,
        mass_kg: Some(2.0),
        physics_material: None,
        shape: Shape::Box {
            size: [1.0, 1.0, 1.0],
        },
        collision_layer: None,
    });
    Scene::from_entities(vec![entity])
}

#[test]
fn canonical_world_bytes_feed_state_hash() {
    let runtime = Runtime::new(scene_with_body(), 42, 1.0 / 60.0);
    assert!(runtime.is_ok());
    let Ok(mut runtime) = runtime else { return };
    let before = runtime.canonical_world_bytes();
    assert!(!before.is_empty());
    assert_eq!(
        engine_physics::sha256_prefixed(&before),
        runtime.state_hash()
    );
    assert!(runtime.step().is_ok());
    let after = runtime.canonical_world_bytes();
    assert_ne!(before, after, "tick avança os bytes canônicos");
    assert_eq!(
        engine_physics::sha256_prefixed(&after),
        runtime.state_hash()
    );
}
