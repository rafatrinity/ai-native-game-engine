//! Testes de integração `engine-runtime` × `engine-script` (fatia 2 da issue #69).
//!
//! Todos os guests WASM são montados em bytes em memória; nenhum binário `.wasm`
//! é adicionado ao repositório.

use engine_runtime::{Runtime, RuntimeError, ScriptError, ScriptLimits, SCRIPT_ABI_VERSION};
use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape, Transform};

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

fn push_f64_const(code: &mut Vec<u8>, value: f64) {
    code.push(0x44);
    code.extend_from_slice(&value.to_le_bytes());
}

/// Guest que importa `engine_v1.abi_version: () -> i32` e
/// `engine_v1.apply_impulse: (i32, f64, f64, f64) -> i32` e exporta
/// `on_tick: (i32) -> i32`. Aplica `(ix, 0.0, 0.0)` na entidade `entity_idx`.
/// Se `trap_after_impulse` for `true`, aplica o impulso e executa `unreachable`.
fn guest_apply_impulse(entity_idx: u8, ix: f64, trap_after_impulse: bool) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos:
    // 0: () -> i32
    // 1: (i32, f64, f64, f64) -> i32
    // 2: (i32) -> i32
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

    let mut code = vec![0x41, entity_idx];
    push_f64_const(&mut code, ix);
    push_f64_const(&mut code, 0.0);
    push_f64_const(&mut code, 0.0);
    code.extend_from_slice(&[0x10, 1]); // call apply_impulse
    if trap_after_impulse {
        code.push(0x00); // unreachable
    }
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0); // 0 grupos de locais
    body.extend_from_slice(&code);
    body.push(0x0b); // end
    section(&mut out, 10, &body);
    out
}

/// Guest que aplica um impulso e depois entra em loop infinito para estourar
/// fuel ou deadline de epoch.
fn guest_apply_then_spin(entity_idx: u8, ix: f64) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0=(i32,f64,f64,f64)->i32, 1=(i32)->i32
    section(
        &mut out,
        1,
        &[
            2, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f,
        ],
    );
    let mut imports = vec![1];
    name(&mut imports, "engine_v1");
    name(&mut imports, "apply_impulse");
    imports.extend_from_slice(&[0x00, 0]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[1, 1]);
    let mut exports = vec![1];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 1]);
    section(&mut out, 7, &exports);

    let mut code = vec![0x41, entity_idx];
    push_f64_const(&mut code, ix);
    push_f64_const(&mut code, 0.0);
    push_f64_const(&mut code, 0.0);
    code.extend_from_slice(&[0x10, 0, 0x1a]); // call apply_impulse; drop
                                              // loop { br 0 }
    code.extend_from_slice(&[0x03, 0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00]);
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0);
    body.extend_from_slice(&code);
    body.push(0x0b);
    section(&mut out, 10, &body);
    out
}

/// Guest com namespace de ABI errado (`engine_v2.abi_version`).
fn guest_wrong_abi_namespace() -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    section(&mut out, 1, &[2, 0x60, 0, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f]);
    let mut imports = vec![1];
    name(&mut imports, "engine_v2");
    name(&mut imports, "abi_version");
    imports.extend_from_slice(&[0x00, 0]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[1, 1]);
    let mut exports = vec![1];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 1]);
    section(&mut out, 7, &exports);
    section(&mut out, 10, &[1, 4, 0, 0x41, 0, 0x0b]);
    out
}

/// Guest com assinatura errada em `engine_v1.abi_version` (`(i32) -> i32`).
fn guest_wrong_abi_signature() -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    section(&mut out, 1, &[1, 0x60, 1, 0x7f, 1, 0x7f]);
    let mut imports = vec![1];
    name(&mut imports, "engine_v1");
    name(&mut imports, "abi_version");
    imports.extend_from_slice(&[0x00, 0]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[1, 0]);
    let mut exports = vec![1];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 1]);
    section(&mut out, 7, &exports);
    section(&mut out, 10, &[1, 4, 0, 0x41, 0, 0x0b]);
    out
}

/// Guest sem o export `on_tick`.
fn guest_missing_on_tick() -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    section(&mut out, 1, &[1, 0x60, 1, 0x7f, 1, 0x7f]);
    section(&mut out, 3, &[1, 0]);
    let mut exports = vec![1];
    name(&mut exports, "other_fn");
    exports.extend_from_slice(&[0x00, 0]);
    section(&mut out, 7, &exports);
    section(&mut out, 10, &[1, 4, 0, 0x41, 0, 0x0b]);
    out
}

fn dynamic_entity(id: &str, position: [f64; 3], mass_kg: f64) -> Entity {
    let mut entity = Entity::new(EntityId::from_raw(id));
    entity.transform = Transform {
        position,
        ..Transform::default()
    };
    entity.components.push(Component::RigidBody {
        body_type: BodyType::Dynamic,
        mass_kg: Some(mass_kg),
        physics_material: None,
        shape: Shape::Box {
            size: [1.0, 1.0, 1.0],
        },
        collision_layer: None,
    });
    entity
}

fn single_body_scene() -> Scene {
    Scene::from_entities(vec![dynamic_entity("crate", [0.0, 0.0, 0.0], 2.0)])
}

#[test]
fn adr_0009_default_limits_and_abi_version_are_exposed() {
    let limits = ScriptLimits::default();
    assert_eq!(limits.max_memory_bytes, 64 * 1024 * 1024);
    assert_eq!(limits.fuel_per_call, 10_000_000);
    assert_eq!(limits.timeout_ms, 4);
    assert_eq!(SCRIPT_ABI_VERSION, 1);
}

#[test]
fn script_impulse_is_observable_and_deterministic() -> Result<(), RuntimeError> {
    let wasm = guest_apply_impulse(0, 10.0, false);

    let mut without_script = Runtime::new(single_body_scene(), 7, 0.1)?;
    let hash_no_script = without_script.step()?;
    assert_eq!(
        without_script.render_snapshot().bodies()[0].position()[0],
        0.0
    );

    let mut a = Runtime::new(single_body_scene(), 7, 0.1)?;
    let mut b = Runtime::new(single_body_scene(), 7, 0.1)?;
    a.attach_script(&wasm)?;
    b.attach_script(&wasm)?;
    assert!(a.has_script());

    let hash_a = a.step()?;
    let hash_b = b.step()?;
    assert_eq!(hash_a, hash_b);
    assert_ne!(hash_a, hash_no_script);

    // m = 2 kg, impulso = 10 N·s -> dv = 5 m/s, dt = 0.1 s -> dx = 0.5 m.
    let snapshot = a.render_snapshot();
    let body = &snapshot.bodies()[0];
    assert_eq!(body.velocity(), [5.0, 0.0, 0.0]);
    assert_eq!(body.position(), [0.5, 0.0, 0.0]);
    Ok(())
}

#[test]
fn binding_index_maps_to_body_id_in_deterministic_lexicographical_order() -> Result<(), RuntimeError>
{
    // Inseridos em ordem inversa ("zebra" antes de "alpha").
    let scene = Scene::from_entities(vec![
        dynamic_entity("zebra", [0.0, 0.0, 0.0], 1.0),
        dynamic_entity("alpha", [0.0, 0.0, 0.0], 1.0),
    ]);
    let mut runtime = Runtime::new(scene, 1, 0.1)?;
    // Índice 0 do binding precisa ser "alpha" (ordem lexicográfica de BodyId).
    runtime.attach_script(&guest_apply_impulse(0, 4.0, false))?;
    runtime.step()?;

    let snapshot = runtime.render_snapshot();
    let bodies = snapshot.bodies();
    assert_eq!(bodies[0].id(), "alpha");
    assert_eq!(bodies[0].velocity(), [4.0, 0.0, 0.0]);
    assert_eq!(bodies[1].id(), "zebra");
    assert_eq!(bodies[1].velocity(), [0.0, 0.0, 0.0]);
    Ok(())
}

#[test]
fn script_trap_discards_candidate_without_partial_effect() -> Result<(), RuntimeError> {
    let mut runtime = Runtime::new(single_body_scene(), 11, 0.1)?;
    runtime.attach_script(&guest_apply_impulse(0, 10.0, true))?;
    let hash_before = runtime.state_hash();

    let err = runtime.step();
    assert!(matches!(
        err,
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::Trap { .. }
        })
    ));
    assert_eq!(runtime.tick(), 0);
    assert_eq!(runtime.state_hash(), hash_before);
    assert!(runtime.hash_history().is_empty());
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [0.0, 0.0, 0.0]
    );
    assert_eq!(
        runtime.render_snapshot().bodies()[0].position(),
        [0.0, 0.0, 0.0]
    );
    Ok(())
}

#[test]
fn fuel_exhaustion_discards_candidate_without_partial_effect() -> Result<(), RuntimeError> {
    let mut runtime = Runtime::new(single_body_scene(), 12, 0.1)?;
    runtime.attach_script_with_limits(
        &guest_apply_then_spin(0, 10.0),
        ScriptLimits {
            max_memory_bytes: 64 * 1024,
            fuel_per_call: 500,
            timeout_ms: 5_000,
        },
    )?;
    let hash_before = runtime.state_hash();

    let err = runtime.step();
    assert!(matches!(
        err,
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::FuelExhausted { limit: 500 }
        })
    ));
    assert_eq!(runtime.tick(), 0);
    assert_eq!(runtime.state_hash(), hash_before);
    assert!(runtime.hash_history().is_empty());
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [0.0, 0.0, 0.0]
    );
    Ok(())
}

#[test]
fn abi_is_validated_on_load() -> Result<(), RuntimeError> {
    let mut runtime = Runtime::new(single_body_scene(), 13, 0.1)?;

    assert!(matches!(
        runtime.attach_script(&guest_wrong_abi_namespace()),
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::ForbiddenImport { .. }
        })
    ));
    assert!(!runtime.has_script());

    assert!(matches!(
        runtime.attach_script(&guest_wrong_abi_signature()),
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::ImportMismatch { .. }
        })
    ));
    assert!(!runtime.has_script());

    assert!(matches!(
        runtime.attach_script(&guest_missing_on_tick()),
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::MissingExport { .. }
        })
    ));
    assert!(!runtime.has_script());
    Ok(())
}

#[test]
fn reload_with_wrong_abi_is_refused_keeping_previous_module() -> Result<(), RuntimeError> {
    let mut runtime = Runtime::new(single_body_scene(), 14, 0.1)?;
    runtime.attach_script(&guest_apply_impulse(0, 6.0, false))?;

    // Trocas inválidas precisam ser recusadas sem substituir o módulo ativo.
    assert!(matches!(
        runtime.reload_script(&guest_wrong_abi_namespace()),
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::ForbiddenImport { .. }
        })
    ));
    assert!(matches!(
        runtime.reload_script(&guest_wrong_abi_signature()),
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::ImportMismatch { .. }
        })
    ));
    assert!(matches!(
        runtime.reload_script(&guest_missing_on_tick()),
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::MissingExport { .. }
        })
    ));

    // O módulo anterior continua ativo e aplicando impulso 6.0 (dv = 3.0).
    runtime.step()?;
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [3.0, 0.0, 0.0]
    );

    // Troca válida substitui o módulo e passa a aplicar impulso 10.0 (dv = +5.0 -> 8.0).
    runtime.reload_script(&guest_apply_impulse(0, 10.0, false))?;
    runtime.step()?;
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [8.0, 0.0, 0.0]
    );
    Ok(())
}

/// Guest com global contador: incrementa o global a cada tick e aplica
/// impulso `(contador, 0, 0)` na entidade 0. Se `trap_on_first` for `true`,
/// executa `unreachable` depois do impulso quando o contador vale 1.
fn guest_counter_impulse(trap_on_first: bool) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0=(i32,f64,f64,f64)->i32, 1=(i32)->i32
    section(
        &mut out,
        1,
        &[
            2, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f,
        ],
    );
    let mut imports = vec![1];
    name(&mut imports, "engine_v1");
    name(&mut imports, "apply_impulse");
    imports.extend_from_slice(&[0x00, 0]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[1, 1]);
    // Global mutável i32 = 0.
    section(&mut out, 6, &[1, 0x7f, 0x01, 0x41, 0x00, 0x0b]);
    let mut exports = vec![1];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 1]);
    section(&mut out, 7, &exports);

    let mut code = vec![
        0x23, 0x00, // global.get 0
        0x41, 0x01, // i32.const 1
        0x6a, // i32.add
        0x24, 0x00, // global.set 0
        0x41, 0x00, // i32.const 0 (entidade)
        0x23, 0x00, // global.get 0
        0xb7, // f64.convert_i32_s
    ];
    push_f64_const(&mut code, 0.0);
    push_f64_const(&mut code, 0.0);
    code.extend_from_slice(&[0x10, 0x00, 0x1a]); // call apply_impulse; drop
    if trap_on_first {
        code.extend_from_slice(&[
            0x23, 0x00, // global.get 0
            0x41, 0x01, // i32.const 1
            0x46, // i32.eq
            0x04, 0x40, // if
            0x00, // unreachable
            0x0b, // end if
        ]);
    }
    code.extend_from_slice(&[0x41, 0x00]); // i32.const 0
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0);
    body.extend_from_slice(&code);
    body.push(0x0b);
    section(&mut out, 10, &body);
    out
}

#[test]
fn deadline_discards_candidate_without_partial_effect() -> Result<(), RuntimeError> {
    let mut runtime = Runtime::new(single_body_scene(), 15, 0.1)?;
    runtime.attach_script_with_limits(
        &guest_apply_then_spin(0, 10.0),
        ScriptLimits {
            max_memory_bytes: 64 * 1024,
            fuel_per_call: u64::MAX,
            timeout_ms: 20,
        },
    )?;
    let hash_before = runtime.state_hash();

    let err = runtime.step();
    assert!(matches!(
        err,
        Err(RuntimeError::ScriptFailed {
            error: ScriptError::Deadline { timeout_ms: 20 }
        })
    ));
    assert_eq!(runtime.tick(), 0);
    assert_eq!(runtime.state_hash(), hash_before);
    assert!(runtime.hash_history().is_empty());
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [0.0, 0.0, 0.0]
    );
    Ok(())
}

#[test]
fn trap_rolls_back_guest_global_state_so_retry_is_deterministic() -> Result<(), RuntimeError> {
    // O guest incrementa um global antes de trapar no primeiro tick. Sem
    // rollback da instância, a repetição do mesmo tick veria contador=2 e
    // não traparia: efeito parcial silencioso e retry não determinístico.
    let mut runtime = Runtime::new(single_body_scene(), 16, 0.1)?;
    runtime.attach_script(&guest_counter_impulse(true))?;
    let hash_before = runtime.state_hash();

    for _ in 0..2 {
        assert!(matches!(
            runtime.step(),
            Err(RuntimeError::ScriptFailed {
                error: ScriptError::Trap { .. }
            })
        ));
        assert_eq!(runtime.tick(), 0);
        assert_eq!(runtime.state_hash(), hash_before);
        assert!(runtime.hash_history().is_empty());
        assert_eq!(
            runtime.render_snapshot().bodies()[0].velocity(),
            [0.0, 0.0, 0.0]
        );
    }
    Ok(())
}

#[test]
fn post_hook_failure_rolls_back_script_state() -> Result<(), RuntimeError> {
    use engine_runtime::{HookError, PostTickHook, RenderSnapshot};
    use std::cell::Cell;

    struct FailOnce(Cell<bool>);
    impl PostTickHook for FailOnce {
        fn after_tick(&self, _snapshot: &RenderSnapshot) -> Result<(), HookError> {
            if self.0.replace(false) {
                Err(HookError::new("REJECTED_ONCE", "falha intencional"))
            } else {
                Ok(())
            }
        }
    }

    // Impulso = contador do guest (1 no primeiro tick). O hook pós-tick
    // rejeita o candidato; na repetição o script precisa voltar a emitir
    // impulso 1 (dv = 0.5 com m = 2), não 2.
    let mut runtime = Runtime::new(single_body_scene(), 17, 0.1)?;
    runtime.attach_script(&guest_counter_impulse(false))?;
    runtime.add_post_tick_hook(FailOnce(Cell::new(true)));

    assert!(matches!(
        runtime.step(),
        Err(RuntimeError::HookFailed { .. })
    ));
    assert_eq!(runtime.tick(), 0);
    assert!(runtime.hash_history().is_empty());

    runtime.step()?;
    assert_eq!(runtime.tick(), 1);
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [0.5, 0.0, 0.0]
    );
    Ok(())
}

/// Hook pós-tick que rejeita a primeira tentativa de um tick específico e
/// registra a velocidade do candidato em cada tentativa desse tick.
struct RejectTickOnce {
    tick: u64,
    armed: std::cell::Cell<bool>,
    velocities: std::rc::Rc<std::cell::RefCell<Vec<f64>>>,
}

impl engine_runtime::PostTickHook for RejectTickOnce {
    fn after_tick(
        &self,
        snapshot: &engine_runtime::RenderSnapshot,
    ) -> Result<(), engine_runtime::HookError> {
        if snapshot.tick() == self.tick {
            self.velocities
                .borrow_mut()
                .push(snapshot.bodies()[0].velocity()[0]);
            if self.armed.replace(false) {
                return Err(engine_runtime::HookError::new(
                    "REJECTED_ONCE",
                    "falha intencional",
                ));
            }
        }
        Ok(())
    }
}

#[test]
fn retry_after_confirmed_tick_preserves_guest_global_state() -> Result<(), RuntimeError> {
    // Regressão do PR #80: tick 1 confirmado deixa contador=1 no guest.
    // O hook rejeita o tick 2 (impulso 2, velocidade candidata 1.5); a
    // repetição precisa reproduzir exatamente o mesmo impulso/resultado,
    // não voltar ao contador inicial (impulso 1, velocidade 1.0).
    let velocities = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut runtime = Runtime::new(single_body_scene(), 18, 0.1)?;
    runtime.attach_script(&guest_counter_impulse(false))?;
    runtime.add_post_tick_hook(RejectTickOnce {
        tick: 2,
        armed: std::cell::Cell::new(true),
        velocities: std::rc::Rc::clone(&velocities),
    });

    runtime.step()?; // tick 1: impulso 1, dv = 0.5
    assert_eq!(runtime.tick(), 1);
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [0.5, 0.0, 0.0]
    );

    assert!(matches!(
        runtime.step(),
        Err(RuntimeError::HookFailed { .. })
    ));
    assert_eq!(runtime.tick(), 1);
    assert_eq!(runtime.hash_history().len(), 1);

    runtime.step()?; // repetição do tick 2: impulso 2 de novo, dv = 1.0
    assert_eq!(runtime.tick(), 2);
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [1.5, 0.0, 0.0]
    );
    // Tentativa rejeitada e repetição idênticas.
    assert_eq!(&*velocities.borrow(), &[1.5, 1.5]);
    Ok(())
}

/// Guest com global contador E região de estado declarada de 1 byte:
/// a cada tick incrementa ambos e aplica impulso `global * 10 + região`.
fn guest_counter_and_region_impulse() -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0=(i32,f64,f64,f64)->i32, 1=(i32)->i32, 2=()->i32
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
    // Funções: on_tick (tipo 1), engine_state_ptr (tipo 2), engine_state_len (tipo 2).
    section(&mut out, 3, &[3, 1, 2, 2]);
    // Memória: 1 página.
    section(&mut out, 5, &[1, 0x00, 0x01]);
    // Global mutável i32 = 0.
    section(&mut out, 6, &[1, 0x7f, 0x01, 0x41, 0x00, 0x0b]);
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
        0x23, 0x00, 0x41, 0x01, 0x6a, 0x24, 0x00, // global += 1
        0x41, 0x00, // endereço 0
        0x41, 0x00, 0x2d, 0x00, 0x00, // i32.load8_u [0]
        0x41, 0x01, 0x6a, // + 1
        0x3a, 0x00, 0x00, // i32.store8 [0]
        0x41, 0x00, // entidade 0
        0x23, 0x00, 0x41, 0x0a, 0x6c, // global * 10
        0x41, 0x00, 0x2d, 0x00, 0x00, // i32.load8_u [0]
        0x6a, // soma
        0xb7, // f64.convert_i32_s
    ];
    push_f64_const(&mut code, 0.0);
    push_f64_const(&mut code, 0.0);
    code.extend_from_slice(&[0x10, 0x00, 0x1a, 0x41, 0x00]); // call; drop; 0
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
fn retry_after_reload_replays_from_restored_region_base() -> Result<(), RuntimeError> {
    // Tick 1: global=1, região=1, impulso 11. Reload do mesmo módulo:
    // região restaurada (1), global do zero, histórico de replay zerado —
    // a base do replay passa a ser a região restaurada, não o zero.
    // Tick 2 confirmado: global=1, região=2, impulso 12.
    // Tick 3 rejeitado pelo hook: global=2, região=3, impulso 23; a
    // repetição precisa reproduzir 23 (replay do tick 2 sobre a base 1),
    // não 22 (replay sobre região zerada) nem 13 (global perdido).
    let velocities = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let wasm = guest_counter_and_region_impulse();
    let mut runtime = Runtime::new(single_body_scene(), 19, 0.1)?;
    runtime.attach_script(&wasm)?;
    runtime.add_post_tick_hook(RejectTickOnce {
        tick: 3,
        armed: std::cell::Cell::new(true),
        velocities: std::rc::Rc::clone(&velocities),
    });

    runtime.step()?; // impulso 11, dv = 5.5
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [5.5, 0.0, 0.0]
    );
    runtime.reload_script(&wasm)?;
    runtime.step()?; // impulso 12, dv = 6.0
    assert_eq!(runtime.tick(), 2);
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [11.5, 0.0, 0.0]
    );

    assert!(matches!(
        runtime.step(),
        Err(RuntimeError::HookFailed { .. })
    ));
    assert_eq!(runtime.tick(), 2);

    runtime.step()?; // repetição: impulso 23, dv = 11.5
    assert_eq!(runtime.tick(), 3);
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity(),
        [23.0, 0.0, 0.0]
    );
    assert_eq!(&*velocities.borrow(), &[23.0, 23.0]);
    Ok(())
}

#[test]
fn history_cap_folds_and_later_rollback_poisons_explicitly() -> Result<(), RuntimeError> {
    // B2: o histórico de contextos confirmados tem teto. Ao atingi-lo, ele
    // é dobrado na base e marcado truncado; ticks seguintes continuam
    // normalmente, mas um rollback posterior não pode garantir globais
    // fora da região declarada, então o script fica inválido com erro
    // explícito (nunca continuação silenciosa) até reload válido.
    use engine_runtime::SCRIPT_ROLLBACK_HISTORY_MAX_CONTEXTS;

    let wasm = guest_counter_impulse(false);
    let mut runtime = Runtime::new(single_body_scene(), 20, 0.1)?;
    runtime.attach_script(&wasm)?;

    // Preenche o histórico até a dobra e confirma mais um tick depois dela:
    // a dobra não quebra a simulação em andamento.
    let cap = u64::try_from(SCRIPT_ROLLBACK_HISTORY_MAX_CONTEXTS).unwrap_or(0);
    runtime.run(cap)?;
    assert_eq!(runtime.tick(), cap);
    runtime.step()?;
    assert_eq!(runtime.tick(), cap + 1);

    // Hook rejeita o próximo tick: o rollback não garante globais e
    // envenena o script. O erro deste passo é o do hook; os seguintes são
    // ScriptInvalid sem executar o guest nem avançar o tick.
    runtime.add_post_tick_hook(RejectTickOnce {
        tick: cap + 2,
        armed: std::cell::Cell::new(true),
        velocities: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
    });
    assert!(matches!(
        runtime.step(),
        Err(RuntimeError::HookFailed { .. })
    ));
    assert_eq!(runtime.tick(), cap + 1);

    let err = runtime.step();
    assert!(matches!(err, Err(RuntimeError::ScriptInvalid { .. })));
    if let Err(error) = &err {
        assert_eq!(error.code(), "RUNTIME_SCRIPT_INVALID");
    }
    assert_eq!(runtime.tick(), cap + 1);

    // Reload válido recupera: histórico e truncamento zeram, o guest novo
    // volta a aplicar impulso (contador do zero: impulso 1, dv = 0.5).
    let velocity_before = runtime.render_snapshot().bodies()[0].velocity()[0];
    runtime.reload_script(&wasm)?;
    runtime.step()?;
    assert_eq!(runtime.tick(), cap + 2);
    assert_eq!(
        runtime.render_snapshot().bodies()[0].velocity()[0],
        velocity_before + 0.5
    );
    Ok(())
}
