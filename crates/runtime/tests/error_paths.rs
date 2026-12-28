//! Caminhos de erro e avisos do runtime (recuperação de cobertura da #69):
//! warnings de campos ignorados, reload sem script, detach, hook que falha
//! e mensagens/códigos estruturados dos erros de script.

use engine_runtime::{HookError, PreTickHook, Runtime, RuntimeError, TickContext};
use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape};

fn body_entity(material: Option<&str>, layer: Option<&str>) -> Entity {
    let mut entity = Entity::new(EntityId::from_raw("crate"));
    entity.components.push(Component::RigidBody {
        body_type: BodyType::Dynamic,
        mass_kg: Some(2.0),
        physics_material: material.map(str::to_owned),
        shape: Shape::Box {
            size: [1.0, 1.0, 1.0],
        },
        collision_layer: layer.map(str::to_owned),
    });
    entity
}

#[test]
fn ignored_material_and_layer_become_warnings_not_silent_drops() -> Result<(), RuntimeError> {
    // Entidade sem rigid_body é ignorada na construção do mundo; material e
    // camada declarados viram avisos programáticos expostos por warnings().
    let decoration = Entity::new(EntityId::from_raw("decoration"));
    let scene = Scene::from_entities(vec![decoration, body_entity(Some("rubber"), Some("props"))]);
    let runtime = Runtime::new(scene, 7, 0.1)?;
    let warnings = runtime.warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.starts_with("RUNTIME_PHYSICS_MATERIAL_IGNORED")),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.starts_with("RUNTIME_COLLISION_LAYER_IGNORED")),
        "{warnings:?}"
    );
    Ok(())
}

#[test]
fn reload_without_attached_script_is_structured_error() -> Result<(), RuntimeError> {
    let scene = Scene::from_entities(vec![body_entity(None, None)]);
    let mut runtime = Runtime::new(scene, 7, 0.1)?;
    let result = runtime.reload_script(b"\0asm\x01\0\0\0");
    assert!(result.is_err(), "reload sem script deve falhar");
    let error = result.err().unwrap_or(RuntimeError::NoBodies);
    assert_eq!(error.code(), "RUNTIME_SCRIPT_FAILED");
    assert!(
        error.message().contains("nenhum script anexado"),
        "{error:?}"
    );
    assert!(!runtime.has_script());
    Ok(())
}

#[test]
fn detach_script_clears_attachment_and_step_still_works() -> Result<(), RuntimeError> {
    let scene = Scene::from_entities(vec![body_entity(None, None)]);
    let mut runtime = Runtime::new(scene, 7, 0.1)?;
    runtime.detach_script();
    assert!(!runtime.has_script());
    runtime.step()?;
    assert_eq!(runtime.tick(), 1);
    Ok(())
}

struct FailingHook;

impl PreTickHook for FailingHook {
    fn before_tick(&self, _context: &TickContext) -> Result<(), HookError> {
        Err(HookError::new("TEST_HOOK", "falha deliberada"))
    }
}

#[test]
fn failing_hook_error_carries_phase_index_code_and_message() -> Result<(), RuntimeError> {
    let scene = Scene::from_entities(vec![body_entity(None, None)]);
    let mut runtime = Runtime::new(scene, 7, 0.1)?;
    runtime.add_pre_tick_hook(FailingHook);
    let result = runtime.step();
    assert!(result.is_err(), "hook falho aborta o tick");
    let error = result.err().unwrap_or(RuntimeError::NoBodies);
    assert_eq!(error.code(), "RUNTIME_HOOK_FAILED");
    let message = error.message();
    assert!(message.contains("PreTick"), "{message}");
    assert!(message.contains("TEST_HOOK"), "{message}");
    assert!(message.contains("falha deliberada"), "{message}");
    assert_eq!(runtime.tick(), 0, "tick não avança quando o hook falha");
    Ok(())
}

#[test]
fn script_invalid_error_explains_recovery() {
    let error = RuntimeError::ScriptInvalid {
        reason: "histórico truncado".to_owned(),
    };
    assert_eq!(error.code(), "RUNTIME_SCRIPT_INVALID");
    let message = error.message();
    assert!(message.contains("histórico truncado"), "{message}");
    assert!(message.contains("recarregue"), "{message}");
}
