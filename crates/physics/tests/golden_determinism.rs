//! Bateria golden de determinismo (fatia 1 da #50): divergência nomeia a operação.
use engine_physics::{sha256_prefixed, Body, BodyId, DeterministicRng, PhysicsError, Vec3, World};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const FIXTURE: &str = include_str!("golden/x86_64-unknown-linux-gnu.fixtures");

fn ops() -> Result<BTreeMap<String, String>, PhysicsError> {
    let mut actual = BTreeMap::new();
    let mut world = World::new(Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 10, 0)?;
    world.insert_body(Body::new(
        BodyId::new("ball")?,
        Vec3::new(0.0, 100.0, 0.0),
        Vec3::ZERO,
        1.0,
    )?)?;
    actual.insert("free_fall_60t".into(), world.step(60)?.state_hash);
    let mut world = World::new(Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 4, 42)?;
    for (id, pos, mass) in [
        ("gamma", 10.0, 0.5),
        ("alpha", 2.0, 1.5),
        ("beta", 4.0, 3.0),
    ] {
        world.insert_body(Body::new(
            BodyId::new(id)?,
            Vec3::new(0.0, pos, 0.0),
            Vec3::ZERO,
            mass,
        )?)?;
        world.apply_seeded_impulse(&BodyId::new(id)?, 4.0)?;
    }
    actual.insert("seeded_world_120t".into(), world.step(120)?.state_hash);
    let mut rng = DeterministicRng::new(0x5eed);
    let mut buf = String::new();
    for i in 0..8 {
        let _ = writeln!(buf, "i={i} u={:016x}", rng.next_u64());
    }
    actual.insert("rng_splitmix64".into(), sha256_prefixed(buf.as_bytes()));
    Ok(actual)
}

#[test]
fn golden_hashes_match_fixture() -> Result<(), String> {
    let actual = ops().map_err(|e| e.to_string())?;
    for line in FIXTURE
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let (op, expected) = line.split_once('=').ok_or("fixture inválida")?;
        match actual.get(op) {
            Some(hash) if hash == expected => {}
            Some(hash) => {
                return Err(format!(
                    "op={op} status=DIVERGENT expected={expected} actual={hash}"
                ))
            }
            None => return Err(format!("op={op} status=MISSING expected={expected}")),
        }
    }
    Ok(())
}

#[test]
fn negative_zero_canonicalizes() -> Result<(), PhysicsError> {
    let mut a = World::new(Vec3::ZERO, 1.0 / 60.0, 1, 7)?;
    a.insert_body(Body::from_inv_mass(
        BodyId::new("s")?,
        Vec3::ZERO,
        Vec3::ZERO,
        0.0,
    )?)?;
    let mut b = World::new(Vec3::new(-0.0, -0.0, -0.0), 1.0 / 60.0, 1, 7)?;
    b.insert_body(Body::from_inv_mass(
        BodyId::new("s")?,
        Vec3::new(-0.0, -0.0, -0.0),
        Vec3::ZERO,
        -0.0,
    )?)?;
    assert_eq!(a.canonical_state(), b.canonical_state());
    assert_eq!(a.state_hash(), b.state_hash());
    Ok(())
}
