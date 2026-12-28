//! Contrato de `World::apply_impulse` (fatia 2 da issue #69).

use engine_physics::{Body, BodyId, PhysicsError, Vec3, World};

fn world_with(body: Body) -> Result<World, PhysicsError> {
    let mut world = World::new(Vec3::ZERO, 1.0 / 60.0, 1, 69)?;
    world.insert_body(body)?;
    Ok(world)
}

#[test]
fn applies_impulse_scaled_by_inverse_mass_to_target_only() -> Result<(), PhysicsError> {
    let target = BodyId::new("alvo")?;
    let other = BodyId::new("outro")?;
    let mut world = world_with(Body::new(
        target.clone(),
        Vec3::new(1.0, 2.0, 3.0),
        Vec3::new(1.0, -1.0, 0.5),
        2.0,
    )?)?;
    world.insert_body(Body::new(
        other.clone(),
        Vec3::new(-1.0, 0.0, 0.0),
        Vec3::new(4.0, 5.0, 6.0),
        1.0,
    )?)?;
    let rng_before = world.rng().state();

    world.apply_impulse(&target, Vec3::new(4.0, -2.0, 1.0))?;

    assert_eq!(
        world.get_body(&target).map(Body::velocity),
        Some(Vec3::new(3.0, -2.0, 1.0))
    );
    assert_eq!(
        world.get_body(&target).map(Body::position),
        Some(Vec3::new(1.0, 2.0, 3.0))
    );
    assert_eq!(
        world.get_body(&other).map(Body::velocity),
        Some(Vec3::new(4.0, 5.0, 6.0))
    );
    assert_eq!(world.tick(), 0);
    assert_eq!(world.rng().state(), rng_before);
    Ok(())
}

#[test]
fn static_body_accepts_finite_impulse_without_moving() -> Result<(), PhysicsError> {
    let id = BodyId::new("parede")?;
    let mut world = world_with(Body::from_inv_mass(
        id.clone(),
        Vec3::new(2.0, 0.0, 0.0),
        Vec3::ZERO,
        0.0,
    )?)?;
    let before = world.canonical_state();

    world.apply_impulse(&id, Vec3::new(10.0, -5.0, 1.0))?;

    assert_eq!(world.canonical_state(), before);
    assert_eq!(world.get_body(&id).map(Body::velocity), Some(Vec3::ZERO));
    Ok(())
}

#[test]
fn missing_body_is_structured_and_changes_nothing() -> Result<(), PhysicsError> {
    let present = BodyId::new("presente")?;
    let missing = BodyId::new("ausente")?;
    let mut world = world_with(Body::new(present, Vec3::ZERO, Vec3::ZERO, 1.0)?)?;
    let before = world.canonical_state();

    assert_eq!(
        world.apply_impulse(&missing, Vec3::new(1.0, 0.0, 0.0)),
        Err(PhysicsError::BodyNotFound {
            id: "ausente".to_owned(),
        })
    );
    assert_eq!(world.canonical_state(), before);
    Ok(())
}

#[test]
fn non_finite_impulse_and_overflow_are_transactional() -> Result<(), PhysicsError> {
    let id = BodyId::new("rapido")?;
    let mut world = world_with(Body::new(
        id.clone(),
        Vec3::ZERO,
        Vec3::new(f64::MAX, 0.0, 0.0),
        1.0,
    )?)?;
    let before = world.canonical_state();

    for impulse in [
        Vec3::new(f64::NAN, 0.0, 0.0),
        Vec3::new(0.0, f64::INFINITY, 0.0),
        Vec3::new(0.0, 0.0, f64::NEG_INFINITY),
    ] {
        assert!(matches!(
            world.apply_impulse(&id, impulse),
            Err(PhysicsError::NonFiniteVector {
                field: "impulse",
                ..
            })
        ));
        assert_eq!(world.canonical_state(), before);
    }

    assert!(matches!(
        world.apply_impulse(&id, Vec3::new(f64::MAX, 0.0, 0.0)),
        Err(PhysicsError::NonFiniteVector {
            field: "velocity",
            ..
        })
    ));
    assert_eq!(world.canonical_state(), before);
    Ok(())
}

#[test]
fn halted_world_rejects_impulse_before_lookup() -> Result<(), PhysicsError> {
    let id = BodyId::new("fugitivo")?;
    let missing = BodyId::new("ausente")?;
    let mut world = World::new(Vec3::new(f64::MAX, 0.0, 0.0), 1.0, 1, 69)?;
    world.insert_body(Body::new(
        id.clone(),
        Vec3::ZERO,
        Vec3::new(f64::MAX, 0.0, 0.0),
        1.0,
    )?)?;
    let report = world.step(1)?;
    assert!(report.nan_detected);
    assert!(world.is_halted());
    assert_eq!(world.tick(), 1);
    let before = world.canonical_state();

    for body_id in [&id, &missing] {
        assert_eq!(
            world.apply_impulse(body_id, Vec3::new(1.0, 0.0, 0.0)),
            Err(PhysicsError::SimulationHalted { tick: 1 })
        );
        assert_eq!(world.canonical_state(), before);
    }
    Ok(())
}
