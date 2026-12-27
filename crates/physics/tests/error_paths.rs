//! Caminhos de erro e validação de `engine-physics` (issue #68, catraca).

use engine_physics::{Body, BodyId, PhysicsError, Vec3, World};

#[test]
fn error_display_covers_every_variant() {
    let cases: Vec<(PhysicsError, &str)> = vec![
        (
            PhysicsError::InvalidId { id: "1x".into() },
            "id inválido '1x'",
        ),
        (PhysicsError::InvalidDt { dt: 0.0 }, "dt inválido"),
        (
            PhysicsError::InvalidSubsteps { substeps: 0 },
            "substeps inválido (0)",
        ),
        (
            PhysicsError::InvalidTicks { ticks: 0 },
            "ticks inválido (0)",
        ),
        (
            PhysicsError::InvalidGravity {
                gravity: [0.0, f64::NAN, 0.0],
            },
            "gravidade inválida",
        ),
        (
            PhysicsError::NonFiniteVector {
                field: "position",
                value: [f64::INFINITY, 0.0, 0.0],
            },
            "campo 'position'",
        ),
        (PhysicsError::InvalidMass { mass: -1.0 }, "massa inválida"),
        (
            PhysicsError::InvalidInverseMass { inv_mass: -1.0 },
            "massa inversa inválida",
        ),
        (
            PhysicsError::InvalidMagnitude { magnitude: -1.0 },
            "magnitude inválida",
        ),
        (
            PhysicsError::DuplicateBody { id: "a".into() },
            "já existe no mundo",
        ),
        (
            PhysicsError::BodyNotFound { id: "a".into() },
            "não encontrado no mundo",
        ),
        (
            PhysicsError::SimulationHalted { tick: 7 },
            "interrompida após estado não-finito no tick 7",
        ),
        (
            PhysicsError::TickOverflow {
                tick: u64::MAX,
                requested: 1,
            },
            "overflow do contador de ticks",
        ),
        (
            PhysicsError::InvalidState {
                reason: "lixo".into(),
            },
            "estado canônico inválido: lixo",
        ),
    ];
    for (err, needle) in cases {
        let text = err.to_string();
        assert!(text.contains(needle), "{text} deveria conter {needle}");
        assert!(std::error::Error::source(&err).is_none());
    }
}

#[test]
fn body_rejects_non_finite_position_velocity_and_impulse() -> Result<(), PhysicsError> {
    let id = BodyId::new("corpo-1")?;
    assert_eq!(id.to_string(), "corpo-1");
    let nan = Vec3::new(f64::NAN, 0.0, 0.0);
    assert!(matches!(
        Body::new(id.clone(), nan, Vec3::ZERO, 1.0),
        Err(PhysicsError::NonFiniteVector {
            field: "position",
            ..
        })
    ));
    assert!(matches!(
        Body::new(id.clone(), Vec3::ZERO, nan, 1.0),
        Err(PhysicsError::NonFiniteVector {
            field: "velocity",
            ..
        })
    ));
    let mut body = Body::new(id, Vec3::ZERO, Vec3::new(f64::MAX, 0.0, 0.0), 1.0)?;
    assert!(matches!(
        body.apply_impulse(nan),
        Err(PhysicsError::NonFiniteVector {
            field: "impulse",
            ..
        })
    ));
    // Overflow do candidato não muta a velocidade.
    assert!(matches!(
        body.apply_impulse(Vec3::new(f64::MAX, 0.0, 0.0)),
        Err(PhysicsError::NonFiniteVector {
            field: "velocity",
            ..
        })
    ));
    assert_eq!(body.velocity(), Vec3::new(f64::MAX, 0.0, 0.0));
    Ok(())
}

#[test]
fn world_getters_and_seeded_impulse_errors() -> Result<(), PhysicsError> {
    let gravity = Vec3::new(0.0, -9.81, 0.0);
    let mut world = World::new(gravity, 1.0 / 60.0, 4, 42)?;
    assert_eq!(world.gravity(), gravity);
    assert_eq!(world.dt(), 1.0 / 60.0);
    assert_eq!(world.substeps(), 4);
    assert_eq!(world.seed(), 42);
    assert_eq!(world.body_count(), 0);
    assert!(world.bodies().is_empty());
    let _ = world.rng().state();

    let id = BodyId::new("alvo")?;
    assert!(matches!(
        world.apply_seeded_impulse(&id, -1.0),
        Err(PhysicsError::InvalidMagnitude { .. })
    ));
    assert!(matches!(
        world.apply_seeded_impulse(&id, 1.0),
        Err(PhysicsError::BodyNotFound { .. })
    ));

    world.insert_body(Body::new(
        id.clone(),
        Vec3::ZERO,
        Vec3::new(f64::MAX, 0.0, 0.0),
        1.0,
    )?)?;
    assert_eq!(world.body_count(), 1);
    assert!(world.bodies().contains_key(&id));
    assert!(matches!(
        world.insert_body(Body::new(id.clone(), Vec3::ZERO, Vec3::ZERO, 1.0)?),
        Err(PhysicsError::DuplicateBody { .. })
    ));
    // Magnitude extrema gera candidato não-finito sem avançar o RNG.
    let rng_before = world.rng().state();
    assert!(matches!(
        world.apply_seeded_impulse(&id, f64::MAX),
        Err(PhysicsError::NonFiniteVector {
            field: "velocity",
            ..
        })
    ));
    assert_eq!(world.rng().state(), rng_before);
    Ok(())
}
