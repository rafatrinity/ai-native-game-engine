//! Colisão mínima dinâmico×estático AABB (#70, fatia 2).

use engine_physics::{
    build_world, Body, BodyId, BodyKind, BodySpec, PhysicsError, Vec3, World, WorldConfig,
};

fn spec(id: &str, position: Vec3, kind: BodyKind, half: Option<Vec3>) -> BodySpec {
    BodySpec {
        id: id.to_owned(),
        position,
        kind,
        mass_kg: Some(1.0),
        half_extents: half,
    }
}

/// Chão estático com topo em y=0 (centro y=-0.5, half y=0.5).
fn floor() -> BodySpec {
    spec(
        "floor",
        Vec3::new(0.0, -0.5, 0.0),
        BodyKind::Static,
        Some(Vec3::new(10.0, 0.5, 10.0)),
    )
}

fn gravity_world(bodies: &[BodySpec]) -> Result<World, Box<dyn std::error::Error>> {
    let config = WorldConfig::new(1.0 / 60.0, 7)
        .with_gravity(Vec3::new(0.0, -9.81, 0.0))
        .with_substeps(4);
    Ok(build_world(&config, bodies)?)
}

fn body<'a>(world: &'a World, id: &str) -> Result<&'a Body, String> {
    world
        .bodies()
        .values()
        .find(|b| b.id().as_str() == id)
        .ok_or_else(|| format!("corpo {id} ausente"))
}

#[test]
fn box_falls_and_rests_stable_for_120_ticks() -> Result<(), Box<dyn std::error::Error>> {
    let hero = spec(
        "hero",
        Vec3::new(0.0, 2.0, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), hero])?;
    assert!(world.step(120).is_ok());
    let rest = body(&world, "hero")?.position();
    assert_eq!(rest.y, 0.5, "caixa 1m repousa com centro em y=0.5");
    assert_eq!(body(&world, "hero")?.velocity().y, 0.0);
    // Sem jitter: mais 120 ticks, posição bit a bit igual.
    assert!(world.step(120).is_ok());
    assert_eq!(body(&world, "hero")?.position(), rest);
    Ok(())
}

#[test]
fn sphere_and_capsule_rest_at_expected_height() -> Result<(), Box<dyn std::error::Error>> {
    // Esfera r=0.5 e cápsula r=0.35/h=1.8 (half y = 0.9+0.35) via
    // half-extents já convertidos, como runtime/MCP fazem.
    for (half, expected_y) in [
        (Vec3::new(0.5, 0.5, 0.5), 0.5),
        (Vec3::new(0.35, 1.25, 0.35), 1.25),
    ] {
        let hero = spec(
            "hero",
            Vec3::new(0.0, 3.0, 0.0),
            BodyKind::Dynamic,
            Some(half),
        );
        let mut world = gravity_world(&[floor(), hero])?;
        assert!(world.step(180).is_ok());
        assert_eq!(body(&world, "hero")?.position().y, expected_y);
    }
    Ok(())
}

#[test]
fn collision_is_deterministic() -> Result<(), Box<dyn std::error::Error>> {
    let run = || -> Result<String, Box<dyn std::error::Error>> {
        let hero = spec(
            "hero",
            Vec3::new(0.25, 2.0, -0.5),
            BodyKind::Dynamic,
            Some(Vec3::new(0.5, 0.5, 0.5)),
        );
        let mut world = gravity_world(&[floor(), hero])?;
        assert!(world.step(90).is_ok());
        Ok(world.state_hash())
    };
    assert_eq!(run()?, run()?);
    Ok(())
}

#[test]
fn shape_is_outside_canonical_hash() -> Result<(), Box<dyn std::error::Error>> {
    let with_shape = gravity_world(&[spec(
        "hero",
        Vec3::new(0.0, 1.0, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    )])?;
    let point = gravity_world(&[spec(
        "hero",
        Vec3::new(0.0, 1.0, 0.0),
        BodyKind::Dynamic,
        None,
    )])?;
    assert_eq!(with_shape.canonical_state(), point.canonical_state());
    assert_eq!(with_shape.state_hash(), point.state_hash());
    Ok(())
}

#[test]
fn free_fall_without_static_collider_is_unchanged() -> Result<(), Box<dyn std::error::Error>> {
    // Dinâmico com forma, sem estático com forma: queda livre idêntica
    // ao ponto (golden intactos).
    let mut shaped = gravity_world(&[
        spec("wall", Vec3::new(3.0, 0.0, 0.0), BodyKind::Static, None),
        spec(
            "hero",
            Vec3::new(0.0, 2.0, 0.0),
            BodyKind::Dynamic,
            Some(Vec3::new(0.5, 0.5, 0.5)),
        ),
    ])?;
    let mut point = gravity_world(&[
        spec("wall", Vec3::new(3.0, 0.0, 0.0), BodyKind::Static, None),
        spec("hero", Vec3::new(0.0, 2.0, 0.0), BodyKind::Dynamic, None),
    ])?;
    assert!(shaped.step(60).is_ok() && point.step(60).is_ok());
    assert_eq!(shaped.state_hash(), point.state_hash());
    assert!(body(&shaped, "hero")?.position().y < 0.0, "caiu através");
    Ok(())
}

#[test]
fn invalid_half_extents_are_rejected() {
    for half in [
        Vec3::new(-0.5, 0.5, 0.5),
        Vec3::new(f64::NAN, 0.5, 0.5),
        Vec3::new(f64::INFINITY, 0.5, 0.5),
    ] {
        let result = gravity_world_result(half);
        assert!(
            matches!(
                result,
                Err(engine_physics::BuildWorldError::Body {
                    source: PhysicsError::InvalidHalfExtents { .. },
                    ..
                })
            ),
            "{half:?}"
        );
    }
    // Zero é válido (degenerado).
    assert!(gravity_world_result(Vec3::ZERO).is_ok());
}

fn gravity_world_result(half: Vec3) -> Result<World, engine_physics::BuildWorldError> {
    let config = WorldConfig::new(1.0 / 60.0, 7);
    build_world(
        &config,
        &[spec(
            "hero",
            Vec3::new(0.0, 1.0, 0.0),
            BodyKind::Dynamic,
            Some(half),
        )],
    )
}

#[test]
fn high_velocity_does_not_tunnel_through_thin_floor() -> Result<(), Box<dyn std::error::Error>> {
    // Chão fino (topo y=0, half y=0.05) e queda de 50 m: sem
    // anti-tunneling o substep atravessa o AABB expandido.
    let thin_floor = spec(
        "floor",
        Vec3::new(0.0, -0.05, 0.0),
        BodyKind::Static,
        Some(Vec3::new(10.0, 0.05, 10.0)),
    );
    let hero = spec(
        "hero",
        Vec3::new(0.0, 50.0, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[thin_floor, hero])?;
    for _ in 0..240 {
        assert!(world.step(1).is_ok());
        assert!(
            body(&world, "hero")?.position().y >= 0.5,
            "tunneling no tick {}: y={}",
            world.tick(),
            body(&world, "hero")?.position().y
        );
    }
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    Ok(())
}

#[test]
fn body_starting_inside_static_is_pushed_to_nearest_face() -> Result<(), Box<dyn std::error::Error>>
{
    // Centro dentro do chão, mais perto do topo: sai pelo topo.
    let hero = spec(
        "hero",
        Vec3::new(0.0, -0.2, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), hero])?;
    assert!(world.step(1).is_ok());
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    Ok(())
}

#[test]
fn corner_of_two_statics_resolves_without_jitter() -> Result<(), Box<dyn std::error::Error>> {
    // Chão + parede em x=1 (face x=0.5): caixa cai no canto e repousa
    // encostada nos dois, estável.
    let wall = spec(
        "wall",
        Vec3::new(1.0, 0.5, 0.0),
        BodyKind::Static,
        Some(Vec3::new(0.5, 1.0, 10.0)),
    );
    let hero = spec(
        "hero",
        Vec3::new(0.0, 2.0, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), wall, hero])?;
    assert!(world.step(180).is_ok());
    let rest = body(&world, "hero")?.position();
    assert_eq!(rest.y, 0.5);
    assert!(rest.x <= 0.0, "não penetra a parede: x={}", rest.x);
    assert!(world.step(60).is_ok());
    assert_eq!(body(&world, "hero")?.position(), rest);
    Ok(())
}

#[test]
fn impulse_into_floor_is_absorbed_by_collision() -> Result<(), Box<dyn std::error::Error>> {
    let hero = spec(
        "hero",
        Vec3::new(0.0, 0.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), hero])?;
    let id = BodyId::new("hero")?;
    assert!(world.apply_impulse(&id, Vec3::new(0.0, -5.0, 0.0)).is_ok());
    assert!(world.step(30).is_ok());
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    assert_eq!(body(&world, "hero")?.velocity().y, 0.0);
    // Impulso lateral desliza sem atrito (declarado no warning).
    assert!(world.apply_impulse(&id, Vec3::new(2.0, 0.0, 0.0)).is_ok());
    assert!(world.step(30).is_ok());
    assert!(body(&world, "hero")?.position().x > 0.5);
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    Ok(())
}

#[test]
fn dynamic_dynamic_collision_is_ignored_as_declared() -> Result<(), Box<dyn std::error::Error>> {
    // Dois dinâmicos sobrepostos caem um através do outro até o chão:
    // limitação declarada do C1, não comportamento silencioso novo.
    let a = spec(
        "a_hero",
        Vec3::new(0.0, 2.0, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let b = spec(
        "b_hero",
        Vec3::new(0.0, 2.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), a, b])?;
    assert!(world.step(180).is_ok());
    assert_eq!(body(&world, "a_hero")?.position().y, 0.5);
    assert_eq!(body(&world, "b_hero")?.position().y, 0.5);
    Ok(())
}

#[test]
fn resting_body_strong_downward_impulse_does_not_tunnel() -> Result<(), Box<dyn std::error::Error>>
{
    // Regressão: corpo em repouso sobre a face (contato na fronteira
    // da caixa expandida) recebendo impulso descendente forte
    // atravessava o chão inteiro num substep, porque o anti-tunneling
    // tratava fronteira como "já dentro" e a resolução discreta não
    // via sobreposição no fim do segmento.
    let hero = spec(
        "hero",
        Vec3::new(0.0, 0.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), hero])?;
    assert!(world.step(30).is_ok());
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    let id = BodyId::new("hero")?;
    assert!(world
        .apply_impulse(&id, Vec3::new(0.0, -1000.0, 0.0))
        .is_ok());
    assert!(world.step(1).is_ok());
    assert_eq!(body(&world, "hero")?.position().y, 0.5, "não atravessa");
    assert_eq!(body(&world, "hero")?.velocity().y, 0.0, "normal zerada");
    assert!(world.step(30).is_ok());
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    Ok(())
}

#[test]
fn lateral_contact_clamps_normal_and_preserves_tangential() -> Result<(), Box<dyn std::error::Error>>
{
    // Contato lateral com parede (face x=0.5, centro do hero em x=0):
    // impulso forte para dentro da parede grampeia x e zera vx, sem
    // travar o movimento tangencial.
    let wall = spec(
        "wall",
        Vec3::new(1.0, 0.0, 0.0),
        BodyKind::Static,
        Some(Vec3::new(0.5, 10.0, 10.0)),
    );
    let hero = spec(
        "hero",
        Vec3::new(0.0, 0.0, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let config = WorldConfig::new(1.0 / 60.0, 7).with_substeps(4);
    let mut world = build_world(&config, &[wall, hero])?;
    let id = BodyId::new("hero")?;
    assert!(world
        .apply_impulse(&id, Vec3::new(1000.0, 10.0, 0.0))
        .is_ok());
    assert!(world.step(1).is_ok());
    assert_eq!(body(&world, "hero")?.position().x, 0.0, "grampeado na face");
    assert_eq!(body(&world, "hero")?.velocity().x, 0.0);
    assert!(
        body(&world, "hero")?.position().y > 0.1,
        "tangencial preservado: y={}",
        body(&world, "hero")?.position().y
    );
    Ok(())
}

#[test]
fn contact_moving_away_does_not_stick() -> Result<(), Box<dyn std::error::Error>> {
    // Em repouso sobre o chão, impulso para cima/lateral afasta sem
    // grudar na face nem teleportar de volta.
    let hero = spec(
        "hero",
        Vec3::new(0.0, 0.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), hero])?;
    assert!(world.step(30).is_ok());
    let id = BodyId::new("hero")?;
    assert!(world.apply_impulse(&id, Vec3::new(2.0, 5.0, 0.0)).is_ok());
    assert!(world.step(1).is_ok());
    assert!(body(&world, "hero")?.position().y > 0.5, "afastou do chão");
    assert!(body(&world, "hero")?.position().x > 0.0, "deslizou lateral");
    assert!(body(&world, "hero")?.velocity().y > 0.0);
    Ok(())
}

#[test]
fn corner_contact_diagonal_inward_clamps_both_faces() -> Result<(), Box<dyn std::error::Error>> {
    // Canto chão+parede: impulso diagonal forte para dentro do canto
    // grampeia os dois eixos normais, sem atravessar nenhum.
    let wall = spec(
        "wall",
        Vec3::new(1.0, 0.5, 0.0),
        BodyKind::Static,
        Some(Vec3::new(0.5, 1.0, 10.0)),
    );
    let hero = spec(
        "hero",
        Vec3::new(0.0, 0.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), wall, hero])?;
    assert!(world.step(30).is_ok());
    let id = BodyId::new("hero")?;
    assert!(world
        .apply_impulse(&id, Vec3::new(1000.0, -1000.0, 0.0))
        .is_ok());
    assert!(world.step(1).is_ok());
    assert_eq!(body(&world, "hero")?.position().x, 0.0);
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    assert_eq!(body(&world, "hero")?.velocity().x, 0.0);
    assert_eq!(body(&world, "hero")?.velocity().y, 0.0);
    Ok(())
}

#[test]
fn corner_contact_moving_outward_and_down_falls_past_edge() -> Result<(), Box<dyn std::error::Error>>
{
    // Na quina do chão (contato em x e y), movimento para fora e para
    // baixo não entra no interior: não pode grudar na face superior.
    let hero = spec(
        "hero",
        Vec3::new(10.5, 0.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), hero])?;
    let id = BodyId::new("hero")?;
    assert!(world
        .apply_impulse(&id, Vec3::new(10.0, -1000.0, 0.0))
        .is_ok());
    assert!(world.step(1).is_ok());
    assert!(body(&world, "hero")?.position().x > 10.5, "saiu pela quina");
    assert!(
        body(&world, "hero")?.position().y < 0.5,
        "caiu além da quina: y={}",
        body(&world, "hero")?.position().y
    );
    Ok(())
}

#[test]
fn corner_contact_straight_down_impulse_does_not_tunnel() -> Result<(), Box<dyn std::error::Error>>
{
    // Canto chão+parede com impulso reto para baixo (sem movimento no
    // eixo do contato lateral): o contato em x não pode impedir o
    // grampo em y.
    let wall = spec(
        "wall",
        Vec3::new(1.0, 0.5, 0.0),
        BodyKind::Static,
        Some(Vec3::new(0.5, 1.0, 10.0)),
    );
    let hero = spec(
        "hero",
        Vec3::new(0.0, 0.5, 0.0),
        BodyKind::Dynamic,
        Some(Vec3::new(0.5, 0.5, 0.5)),
    );
    let mut world = gravity_world(&[floor(), wall, hero])?;
    assert!(world.step(30).is_ok());
    let id = BodyId::new("hero")?;
    assert!(world
        .apply_impulse(&id, Vec3::new(0.0, -1000.0, 0.0))
        .is_ok());
    assert!(world.step(1).is_ok());
    assert_eq!(body(&world, "hero")?.position().y, 0.5);
    assert_eq!(body(&world, "hero")?.velocity().y, 0.0);
    assert_eq!(body(&world, "hero")?.position().x, 0.0);
    Ok(())
}
