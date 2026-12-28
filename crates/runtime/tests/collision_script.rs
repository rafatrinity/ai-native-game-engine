//! Script + colisão (#70): impulso de script para baixo a cada tick é
//! absorvido pelo chão estático; o corpo repousa sem atravessar.

use std::cell::RefCell;
use std::rc::Rc;

use engine_physics::Vec3;
use engine_runtime::{HookError, PostTickHook, RenderSnapshot, Runtime, RuntimeWorldConfig};
use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape};

fn entity(id: &str, y: f64, body_type: BodyType, size: [f64; 3]) -> Entity {
    let mut entity = Entity::new(EntityId::from_raw(id));
    entity.transform.position = [0.0, y, 0.0];
    entity.components.push(Component::RigidBody {
        body_type,
        mass_kg: Some(1.0),
        physics_material: None,
        shape: Shape::Box { size },
        collision_layer: None,
    });
    entity
}

struct Capture(Rc<RefCell<Vec<f64>>>);

impl PostTickHook for Capture {
    fn after_tick(&self, snapshot: &RenderSnapshot) -> Result<(), HookError> {
        if let Some(hero) = snapshot.bodies().iter().find(|b| b.id() == "a_hero") {
            self.0.borrow_mut().push(hero.position()[1]);
        }
        Ok(())
    }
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

/// Guest em bytes: `on_tick` aplica impulso `(0, -5, 0)` na entidade
/// de índice 0 (`a_hero`, ordem determinística).
fn guest_impulse_down() -> Vec<u8> {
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
    for value in [0.0_f64, -5.0, 0.0] {
        code.push(0x44);
        code.extend_from_slice(&value.to_le_bytes());
    }
    code.extend_from_slice(&[0x10, 1]);
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0);
    body.extend_from_slice(&code);
    body.push(0x0b);
    section(&mut out, 10, &body);
    out
}

#[test]
fn script_impulse_down_is_absorbed_by_floor() -> Result<(), Box<dyn std::error::Error>> {
    let scene = Scene::from_entities(vec![
        entity("a_hero", 2.0, BodyType::Dynamic, [1.0, 1.0, 1.0]),
        entity("z_floor", -0.5, BodyType::Static, [20.0, 1.0, 20.0]),
    ]);
    let config = RuntimeWorldConfig::new(1.0 / 60.0, 7)
        .with_gravity(Vec3::new(0.0, -9.81, 0.0))
        .with_substeps(4);
    let mut runtime = Runtime::new_with_config(scene, config)
        .map_err(|error| format!("runtime válido: {error:?}"))?;
    let heights = Rc::new(RefCell::new(Vec::new()));
    runtime.add_post_tick_hook(Capture(Rc::clone(&heights)));
    assert!(runtime.attach_script(&guest_impulse_down()).is_ok());
    assert!(runtime.run(180).is_ok());
    let heights = heights.borrow();
    assert_eq!(heights.len(), 180);
    assert!(
        heights.iter().all(|y| *y >= 0.5),
        "nunca atravessa o chão: {heights:?}"
    );
    assert_eq!(heights.last(), Some(&0.5));
    Ok(())
}
