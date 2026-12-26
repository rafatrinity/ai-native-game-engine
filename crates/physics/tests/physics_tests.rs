//! Testes de integração da simulação determinística (issue #6).

use engine_physics::{sha256_hex, sha256_prefixed, Body, BodyId, PhysicsError, Vec3, World};

#[test]
fn sha256_matches_fips_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );

    let prefixed = sha256_prefixed(b"abc");
    assert!(prefixed.starts_with("sha256:"));
    assert_eq!(prefixed.len(), 7 + 64);
    assert_ne!(sha256_prefixed(b"abc"), sha256_prefixed(b"abd"));
}

#[test]
fn determinism_same_seed_same_hash_different_seed_different_hash() -> Result<(), PhysicsError> {
    let run = |seed: u64| -> Result<String, PhysicsError> {
        let mut world = World::new(Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 4, seed)?;
        let id_a = BodyId::new("player-1")?;
        let id_b = BodyId::new("crate_01")?;
        world.insert_body(Body::new(
            id_a.clone(),
            Vec3::new(0.0, 5.0, 0.0),
            Vec3::ZERO,
            2.0,
        )?)?;
        world.insert_body(Body::new(
            id_b.clone(),
            Vec3::new(1.0, 3.0, -2.0),
            Vec3::ZERO,
            5.0,
        )?)?;

        world.apply_seeded_impulse(&id_a, 10.0)?;
        world.apply_seeded_impulse(&id_b, 4.0)?;

        let report = world.step(120)?;
        assert!(!report.nan_detected);
        assert_eq!(report.ticks_simulated, 120);
        assert!(report.diagnostics.is_empty());
        Ok(report.state_hash)
    };

    let h1 = run(42)?;
    let h2 = run(42)?;
    let h3 = run(43)?;

    assert_eq!(h1, h2);
    assert_ne!(h1, h3);
    Ok(())
}

#[test]
fn insertion_order_does_not_affect_state_hash() -> Result<(), PhysicsError> {
    let gravity = Vec3::new(0.0, -9.81, 0.0);
    let mut w_ab = World::new(gravity, 1.0 / 60.0, 2, 7)?;
    w_ab.insert_body(Body::new(
        BodyId::new("alpha")?,
        Vec3::new(1.0, 2.0, 3.0),
        Vec3::new(0.5, 0.0, -0.5),
        1.5,
    )?)?;
    w_ab.insert_body(Body::new(
        BodyId::new("beta")?,
        Vec3::new(-2.0, 4.0, 1.0),
        Vec3::new(0.0, 1.0, 0.25),
        3.0,
    )?)?;
    w_ab.insert_body(Body::new(
        BodyId::new("gamma")?,
        Vec3::new(0.0, 10.0, 0.0),
        Vec3::ZERO,
        0.5,
    )?)?;

    let mut w_ba = World::new(gravity, 1.0 / 60.0, 2, 7)?;
    w_ba.insert_body(Body::new(
        BodyId::new("gamma")?,
        Vec3::new(0.0, 10.0, 0.0),
        Vec3::ZERO,
        0.5,
    )?)?;
    w_ba.insert_body(Body::new(
        BodyId::new("alpha")?,
        Vec3::new(1.0, 2.0, 3.0),
        Vec3::new(0.5, 0.0, -0.5),
        1.5,
    )?)?;
    w_ba.insert_body(Body::new(
        BodyId::new("beta")?,
        Vec3::new(-2.0, 4.0, 1.0),
        Vec3::new(0.0, 1.0, 0.25),
        3.0,
    )?)?;

    let r_ab = w_ab.step(90)?;
    let r_ba = w_ba.step(90)?;
    assert_eq!(r_ab.state_hash, r_ba.state_hash);
    assert_eq!(w_ab.canonical_state(), w_ba.canonical_state());
    Ok(())
}

#[test]
fn free_fall_matches_analytical_within_euler_tolerance() -> Result<(), PhysicsError> {
    let g = -9.81_f64;
    let dt = 1.0 / 60.0;
    let ticks = 60_u64;
    let total_t = dt * (ticks as f64);
    let y0 = 100.0;

    let mut world = World::new(Vec3::new(0.0, g, 0.0), dt, 10, 0)?;
    let id = BodyId::new("ball")?;
    world.insert_body(Body::new(
        id.clone(),
        Vec3::new(0.0, y0, 0.0),
        Vec3::ZERO,
        1.0,
    )?)?;

    let report = world.step(ticks)?;
    assert!(!report.nan_detected);
    assert_eq!(report.ticks_simulated, ticks);

    let body = world
        .get_body(&id)
        .ok_or_else(|| PhysicsError::BodyNotFound {
            id: id.as_str().to_string(),
        })?;

    let expected_v = g * total_t;
    let expected_y = y0 + 0.5 * g * total_t * total_t;

    // Para Euler semi-implícito com passo efetivo h = dt / substeps:
    // velocidade é exata (a menos de arredondamento IEEE-754) e posição
    // apresenta erro analítico de 0.5 * g * h * total_t (~0.008175 m aqui).
    let v_err = (body.velocity().y - expected_v).abs();
    let y_err = (body.position().y - expected_y).abs();
    assert!(v_err < 1e-12, "erro de velocidade inesperado: {v_err}");
    assert!(
        y_err < 0.01,
        "erro de posição acima da tolerância de 0.01 m: {y_err}"
    );

    // Caso negativo: corpo estático (inv_mass = 0) não deve cair sob gravidade.
    let static_id = BodyId::new("floor")?;
    let mut static_world = World::new(Vec3::new(0.0, g, 0.0), dt, 10, 0)?;
    static_world.insert_body(Body::from_inv_mass(
        static_id.clone(),
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::ZERO,
        0.0,
    )?)?;
    let _ = static_world.step(ticks)?;
    let floor = static_world
        .get_body(&static_id)
        .ok_or_else(|| PhysicsError::BodyNotFound {
            id: static_id.as_str().to_string(),
        })?;
    assert_eq!(floor.position(), Vec3::ZERO);
    assert_eq!(floor.velocity(), Vec3::ZERO);
    Ok(())
}

#[test]
fn non_finite_state_is_detected_and_halts_simulation() -> Result<(), PhysicsError> {
    let mut world = World::new(Vec3::ZERO, 1.0, 1, 1)?;
    let id = BodyId::new("runaway")?;
    world.insert_body(Body::new(
        id.clone(),
        Vec3::new(0.0, f64::MAX, 0.0),
        Vec3::new(0.0, f64::MAX, 0.0),
        1.0,
    )?)?;

    let report = world.step(5)?;
    assert!(report.nan_detected);
    assert!(world.is_halted());
    assert_eq!(report.ticks_simulated, 1);
    assert!(!report.diagnostics.is_empty());
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.tick == 1 && d.body_id == "runaway" && d.field == "position.y"));

    // Chamada subsequente não deve avançar ticks silenciosamente.
    let second = world.step(3)?;
    assert!(second.nan_detected);
    assert_eq!(second.ticks_simulated, 0);
    assert_eq!(world.tick(), 1);
    assert_eq!(second.state_hash, report.state_hash);

    // Round-trip de estado interrompido preserva hash e flag halted.
    let serialized = world.canonical_state();
    let restored = World::from_canonical_state(&serialized)?;
    assert!(restored.is_halted());
    assert_eq!(restored.state_hash(), world.state_hash());
    Ok(())
}

#[test]
fn validation_rejects_invalid_inputs() -> Result<(), PhysicsError> {
    let g = Vec3::new(0.0, -9.81, 0.0);

    // dt inválido
    assert!(matches!(
        World::new(g, 0.0, 1, 0),
        Err(PhysicsError::InvalidDt { .. })
    ));
    assert!(matches!(
        World::new(g, -0.016, 1, 0),
        Err(PhysicsError::InvalidDt { .. })
    ));
    assert!(matches!(
        World::new(g, f64::NAN, 1, 0),
        Err(PhysicsError::InvalidDt { .. })
    ));
    assert!(matches!(
        World::new(g, f64::INFINITY, 1, 0),
        Err(PhysicsError::InvalidDt { .. })
    ));

    // substeps fora de 1..=64
    assert!(matches!(
        World::new(g, 1.0 / 60.0, 0, 0),
        Err(PhysicsError::InvalidSubsteps { substeps: 0 })
    ));
    assert!(matches!(
        World::new(g, 1.0 / 60.0, 65, 0),
        Err(PhysicsError::InvalidSubsteps { substeps: 65 })
    ));

    // gravidade não-finita
    assert!(matches!(
        World::new(Vec3::new(0.0, f64::NAN, 0.0), 1.0 / 60.0, 1, 0),
        Err(PhysicsError::InvalidGravity { .. })
    ));

    // ID inválido
    assert!(matches!(
        BodyId::new(""),
        Err(PhysicsError::InvalidId { .. })
    ));
    assert!(matches!(
        BodyId::new("Player"),
        Err(PhysicsError::InvalidId { .. })
    ));
    assert!(matches!(
        BodyId::new("1body"),
        Err(PhysicsError::InvalidId { .. })
    ));
    assert!(matches!(
        BodyId::new("bad id"),
        Err(PhysicsError::InvalidId { .. })
    ));
    let too_long = "a".repeat(65);
    assert!(matches!(
        BodyId::new(&too_long),
        Err(PhysicsError::InvalidId { .. })
    ));

    // Massa e massa inversa inválidas
    let id = BodyId::new("valid-body")?;
    assert!(matches!(
        Body::new(id.clone(), Vec3::ZERO, Vec3::ZERO, 0.0),
        Err(PhysicsError::InvalidMass { .. })
    ));
    assert!(matches!(
        Body::new(id.clone(), Vec3::ZERO, Vec3::ZERO, -2.0),
        Err(PhysicsError::InvalidMass { .. })
    ));
    assert!(matches!(
        Body::new(id.clone(), Vec3::ZERO, Vec3::ZERO, f64::NAN),
        Err(PhysicsError::InvalidMass { .. })
    ));
    assert!(matches!(
        Body::new(id.clone(), Vec3::ZERO, Vec3::ZERO, 1e-320),
        Err(PhysicsError::InvalidMass { .. })
    ));
    assert!(matches!(
        Body::from_inv_mass(id.clone(), Vec3::ZERO, Vec3::ZERO, -0.5),
        Err(PhysicsError::InvalidInverseMass { .. })
    ));
    assert!(matches!(
        Body::from_inv_mass(id.clone(), Vec3::ZERO, Vec3::ZERO, f64::INFINITY),
        Err(PhysicsError::InvalidInverseMass { .. })
    ));

    // ticks == 0 e corpo duplicado
    let mut world = World::new(g, 1.0 / 60.0, 1, 0)?;
    assert!(matches!(
        world.step(0),
        Err(PhysicsError::InvalidTicks { ticks: 0 })
    ));
    world.insert_body(Body::new(id.clone(), Vec3::ZERO, Vec3::ZERO, 1.0)?)?;
    assert!(matches!(
        world.insert_body(Body::new(id, Vec3::ZERO, Vec3::ZERO, 1.0)?),
        Err(PhysicsError::DuplicateBody { .. })
    ));
    Ok(())
}

#[test]
fn canonical_round_trip_preserves_hash_and_continuation() -> Result<(), PhysicsError> {
    let mut world = World::new(Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 4, 999)?;
    let id_a = BodyId::new("box-a")?;
    let id_b = BodyId::new("box-b")?;
    world.insert_body(Body::new(
        id_a.clone(),
        Vec3::new(-1.5, 4.2, 0.1),
        Vec3::ZERO,
        2.0,
    )?)?;
    world.insert_body(Body::new(
        id_b.clone(),
        Vec3::new(3.0, 7.5, -2.2),
        Vec3::ZERO,
        4.0,
    )?)?;
    // Corpo estático (inv_mass = 0) também precisa sobreviver ao round-trip.
    let id_static = BodyId::new("chao")?;
    let static_pos = Vec3::new(0.0, -1.0, 0.0);
    world.insert_body(Body::from_inv_mass(
        id_static.clone(),
        static_pos,
        Vec3::ZERO,
        0.0,
    )?)?;
    world.apply_seeded_impulse(&id_a, 5.0)?;
    let _ = world.step(30)?;

    let serialized = world.canonical_state();
    let hash_before = world.state_hash();

    let mut restored = World::from_canonical_state(&serialized)?;
    assert_eq!(restored.state_hash(), hash_before);
    assert_eq!(restored.canonical_state(), serialized);

    // Continuação pós-restauração deve permanecer idêntica, inclusive usando RNG.
    world.apply_seeded_impulse(&id_b, 3.0)?;
    restored.apply_seeded_impulse(&id_b, 3.0)?;
    let r1 = world.step(45)?;
    let r2 = restored.step(45)?;
    assert_eq!(r1.state_hash, r2.state_hash);

    // O corpo estático restaurado continua imóvel e com inv_mass == 0.
    for w in [&world, &restored] {
        let body = w.get_body(&id_static);
        assert!(body.is_some(), "corpo estático sumiu após round-trip");
        if let Some(body) = body {
            assert_eq!(body.position(), static_pos);
            assert_eq!(body.velocity(), Vec3::ZERO);
            assert_eq!(body.inv_mass(), 0.0);
        }
    }

    // Caso negativo: estado adulterado com cabeçalho errado é rejeitado.
    let corrupted = serialized.replacen("engine-physics-state-v1", "bad-header", 1);
    assert!(matches!(
        World::from_canonical_state(&corrupted),
        Err(PhysicsError::InvalidState { .. })
    ));

    // Caso negativo: corpos fora de ordem canônica são rejeitados.
    let mut lines: Vec<&str> = serialized.lines().collect();
    let len = lines.len();
    lines.swap(len - 2, len - 1);
    let out_of_order = lines.join("\n");
    assert!(matches!(
        World::from_canonical_state(&out_of_order),
        Err(PhysicsError::InvalidState { .. })
    ));
    Ok(())
}

#[test]
fn tick_overflow_is_rejected_without_mutating_state() -> Result<(), PhysicsError> {
    let mut world = World::new(Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 1, 7)?;
    let id = BodyId::new("box")?;
    world.insert_body(Body::new(id, Vec3::ZERO, Vec3::ZERO, 1.0)?)?;
    let serialized = world.canonical_state();
    let at_max = serialized.replacen("tick=0", &format!("tick={}", u64::MAX), 1);
    let mut restored = World::from_canonical_state(&at_max)?;
    let hash_before = restored.state_hash();
    assert!(matches!(
        restored.step(1),
        Err(PhysicsError::TickOverflow { .. })
    ));
    // Estado intacto: nem tick nem hash mudaram.
    assert_eq!(restored.tick(), u64::MAX);
    assert_eq!(restored.state_hash(), hash_before);
    Ok(())
}

#[test]
fn halted_state_without_non_finite_evidence_is_rejected() -> Result<(), PhysicsError> {
    let mut world = World::new(Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 1, 7)?;
    let id = BodyId::new("box")?;
    world.insert_body(Body::new(id, Vec3::ZERO, Vec3::ZERO, 1.0)?)?;
    let serialized = world.canonical_state();
    let inconsistent = serialized.replacen("halted=0", "halted=1", 1);
    assert!(matches!(
        World::from_canonical_state(&inconsistent),
        Err(PhysicsError::InvalidState { .. })
    ));
    // Representação não canônica (inteiro com zero à esquerda) também é rejeitada.
    let non_canonical = serialized.replacen("tick=0", "tick=00", 1);
    assert!(matches!(
        World::from_canonical_state(&non_canonical),
        Err(PhysicsError::InvalidState { .. })
    ));
    Ok(())
}

#[test]
fn subnormal_dt_with_zero_substep_is_rejected() {
    // dt = menor subnormal positivo; dividido por 64 underflow para 0.0.
    let dt = f64::from_bits(1);
    assert!(matches!(
        World::new(Vec3::ZERO, dt, 64, 0),
        Err(PhysicsError::InvalidDt { .. })
    ));
    // dt = 64 ulps com 64 substeps => sub_dt = 1 ulp, válido.
    let dt_ok = f64::from_bits(64);
    assert!(World::new(Vec3::ZERO, dt_ok, 64, 0).is_ok());
}

#[test]
fn sha256_padding_boundaries_match_known_vectors() {
    // Vetores conferidos contra implementação de referência (hashlib).
    let cases: [(usize, &str); 6] = [
        (
            55,
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
        ),
        (
            56,
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
        ),
        (
            63,
            "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34",
        ),
        (
            64,
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
        ),
        (
            65,
            "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0",
        ),
        (
            128,
            "6836cf13bac400e9105071cd6af47084dfacad4e5e302c94bfed24e013afb73e",
        ),
    ];
    for (len, expected) in cases {
        let data = vec![b'a'; len];
        assert_eq!(sha256_hex(&data), expected, "comprimento {len}");
    }
}

#[test]
fn body_id_length_boundaries() {
    assert!(BodyId::new("a").is_ok());
    assert!(BodyId::new(&"a".repeat(64)).is_ok());
    assert!(BodyId::new(&"a".repeat(65)).is_err());
    assert!(BodyId::new("").is_err());
}

#[test]
fn apply_impulse_overflow_is_transactional() -> Result<(), PhysicsError> {
    let id = BodyId::new("box")?;
    let mut body = Body::from_inv_mass(id, Vec3::ZERO, Vec3::new(f64::MAX, 0.0, 0.0), 1.0)?;
    assert!(matches!(
        body.apply_impulse(Vec3::new(f64::MAX, 0.0, 0.0)),
        Err(PhysicsError::NonFiniteVector { .. })
    ));
    assert_eq!(body.velocity(), Vec3::new(f64::MAX, 0.0, 0.0));
    Ok(())
}
