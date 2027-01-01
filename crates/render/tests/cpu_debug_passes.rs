//! Passes de debug CPU (fatia da #48): color/albedo/normal/depth do
//! snapshot ortográfico com depth test pela face frontal, sem GPU.
//! Nível de CI declarado: CPU.

use engine_render::{
    rasterize_debug_ortho, rasterize_debug_ortho_cancellable, CpuDebugView, OrthoView, RasterError,
    Rgba8Frame, SnapshotBody, SnapshotBodyKind, BACKGROUND_RGBA, DEBUG_BACKGROUND_RGBA,
    DYNAMIC_RGBA, FRONT_NORMAL_RGBA, STATIC_RGBA,
};

fn view() -> CpuDebugView {
    CpuDebugView {
        view: OrthoView {
            width: 16,
            height: 16,
            pixels_per_meter: 8.0,
            center: [0.0, 0.0],
        },
        depth_near_z: 5.0,
        depth_far_z: -5.0,
    }
}

fn body(position: [f64; 3], kind: SnapshotBodyKind) -> SnapshotBody {
    SnapshotBody {
        position,
        half_extents: [0.5, 0.5, 0.5],
        kind,
    }
}

fn pixel(frame: &Rgba8Frame, col: usize, row: usize) -> [u8; 4] {
    let i = (row * frame.width as usize + col) * 4;
    frame.pixels[i..i + 4].try_into().unwrap_or([0; 4])
}

/// Centro do frame (8, 8) cai dentro de um corpo 1×1 centrado na origem.
#[test]
fn debug_passes_encode_albedo_normal_and_depth() -> Result<(), RasterError> {
    let frames =
        rasterize_debug_ortho(&[body([0.0, 0.0, 0.0], SnapshotBodyKind::Dynamic)], view())?;
    assert_eq!(pixel(&frames.color, 8, 8), DYNAMIC_RGBA);
    // Sem sombreamento no produtor CPU: albedo é a própria cor.
    assert_eq!(frames.albedo, frames.color);
    assert_eq!(pixel(&frames.normal, 8, 8), FRONT_NORMAL_RGBA);
    // Face frontal em z=0.5 no intervalo [-5, 5]: t=0.55, cinza 140.
    assert_eq!(pixel(&frames.depth, 8, 8), [140, 140, 140, 255]);
    // Fundo: color/albedo azul-marinho, normal/depth pretos.
    assert_eq!(pixel(&frames.color, 0, 0), BACKGROUND_RGBA);
    assert_eq!(pixel(&frames.albedo, 0, 0), BACKGROUND_RGBA);
    assert_eq!(pixel(&frames.normal, 0, 0), DEBUG_BACKGROUND_RGBA);
    assert_eq!(pixel(&frames.depth, 0, 0), DEBUG_BACKGROUND_RGBA);
    for frame in [&frames.color, &frames.albedo, &frames.normal, &frames.depth] {
        assert_eq!((frame.width, frame.height), (16, 16));
        assert!(frame.is_well_formed());
    }
    Ok(())
}

#[test]
fn depth_test_occludes_regardless_of_input_order() -> Result<(), RasterError> {
    let near = body([0.0, 0.0, 2.0], SnapshotBodyKind::Dynamic);
    let far = body([0.0, 0.0, -2.0], SnapshotBodyKind::Static);
    let forward = rasterize_debug_ortho(&[far, near], view())?;
    let reversed = rasterize_debug_ortho(&[near, far], view())?;
    assert_eq!(forward, reversed, "oclusão é do depth test, não da ordem");
    assert_eq!(pixel(&forward.color, 8, 8), DYNAMIC_RGBA);
    // Face frontal perto em z=2.5: t=0.75, cinza 191.
    assert_eq!(pixel(&forward.depth, 8, 8), [191, 191, 191, 255]);

    // Empate exato de z frontal: o último corpo vence, determinístico.
    let tie = rasterize_debug_ortho(
        &[
            body([0.0, 0.0, 0.0], SnapshotBodyKind::Dynamic),
            body([0.0, 0.0, 0.0], SnapshotBodyKind::Static),
        ],
        view(),
    )?;
    assert_eq!(pixel(&tie.color, 8, 8), STATIC_RGBA);
    Ok(())
}

#[test]
fn depth_encoding_clamps_outside_the_interval() -> Result<(), RasterError> {
    let beyond_near = rasterize_debug_ortho(
        &[body([0.0, 0.0, 100.0], SnapshotBodyKind::Dynamic)],
        view(),
    )?;
    assert_eq!(pixel(&beyond_near.depth, 8, 8), [255, 255, 255, 255]);
    let beyond_far = rasterize_debug_ortho(
        &[body([0.0, 0.0, -100.0], SnapshotBodyKind::Dynamic)],
        view(),
    )?;
    assert_eq!(pixel(&beyond_far.depth, 8, 8), [0, 0, 0, 255]);
    // Grampeado na codificação, mas o corpo continua desenhado.
    assert_eq!(pixel(&beyond_far.color, 8, 8), DYNAMIC_RGBA);
    assert_eq!(pixel(&beyond_far.normal, 8, 8), FRONT_NORMAL_RGBA);
    Ok(())
}

#[test]
fn depth_encoding_survives_extreme_finite_interval() -> Result<(), RasterError> {
    // Intervalo finito máximo: `near - far` transborda para `inf` na
    // fórmula direta e `inf / inf` viraria NaN (cinza 0). A
    // normalização tem de escalar antes de subtrair.
    let mut extreme = view();
    extreme.depth_near_z = f64::MAX;
    extreme.depth_far_z = -f64::MAX;
    // Meio do intervalo: t = 0.5, cinza 128 (não 0 do NaN).
    let middle = rasterize_debug_ortho(
        &[body([0.0, 0.0, 0.0], SnapshotBodyKind::Dynamic)],
        extreme,
    )?;
    assert_eq!(pixel(&middle.depth, 8, 8), [128, 128, 128, 255]);
    // Face frontal além do near (z + meia-extensão transborda para
    // +inf): grampeia em 255, nunca NaN.
    let beyond = rasterize_debug_ortho(
        &[body([0.0, 0.0, f64::MAX], SnapshotBodyKind::Dynamic)],
        extreme,
    )?;
    assert_eq!(pixel(&beyond.depth, 8, 8), [255, 255, 255, 255]);
    // Extremo distante: 0, com o corpo ainda desenhado.
    let far = rasterize_debug_ortho(
        &[body([0.0, 0.0, -f64::MAX], SnapshotBodyKind::Dynamic)],
        extreme,
    )?;
    assert_eq!(pixel(&far.depth, 8, 8), [0, 0, 0, 255]);
    assert_eq!(pixel(&far.color, 8, 8), DYNAMIC_RGBA);
    Ok(())
}

#[test]
fn empty_scene_is_all_background() -> Result<(), RasterError> {
    let frames = rasterize_debug_ortho(&[], view())?;
    assert!(frames
        .color
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == BACKGROUND_RGBA));
    assert!(frames
        .depth
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == DEBUG_BACKGROUND_RGBA));
    Ok(())
}

#[test]
fn invalid_depth_interval_and_bodies_fail_closed() -> Result<(), RasterError> {
    let bodies = [body([0.0, 0.0, 0.0], SnapshotBodyKind::Dynamic)];
    for (near, far) in [
        (5.0, 5.0),
        (-5.0, 5.0),
        (f64::NAN, -5.0),
        (5.0, f64::INFINITY),
    ] {
        let mut invalid = view();
        invalid.depth_near_z = near;
        invalid.depth_far_z = far;
        assert_eq!(
            rasterize_debug_ortho(&bodies, invalid).err(),
            Some(RasterError::InvalidView),
            "intervalo {near}/{far} deveria reprovar"
        );
    }
    let mut invalid_body = body([0.0, 0.0, f64::NAN], SnapshotBodyKind::Dynamic);
    assert_eq!(
        rasterize_debug_ortho(&[invalid_body], view()).err(),
        Some(RasterError::InvalidBody { index: 0 })
    );
    invalid_body.position = [0.0, 0.0, 0.0];
    invalid_body.half_extents = [0.5, 0.5, -0.5];
    assert_eq!(
        rasterize_debug_ortho(&[invalid_body], view()).err(),
        Some(RasterError::InvalidBody { index: 0 })
    );
    let mut invalid_view = view();
    invalid_view.view.width = 0;
    assert!(matches!(
        rasterize_debug_ortho(&bodies, invalid_view).err(),
        Some(RasterError::InvalidDimensions { .. })
    ));
    Ok(())
}

#[test]
fn cancellable_variant_cancels_and_matches_uncancelled() -> Result<(), RasterError> {
    let bodies = [body([0.0, 0.0, 0.0], SnapshotBodyKind::Dynamic)];
    assert_eq!(
        rasterize_debug_ortho_cancellable(&bodies, view(), &mut || false).err(),
        Some(RasterError::Cancelled)
    );
    let mut calls = 0;
    let cancelled_midway = rasterize_debug_ortho_cancellable(&bodies, view(), &mut || {
        calls += 1;
        calls < 4
    });
    assert_eq!(cancelled_midway.err(), Some(RasterError::Cancelled));
    let plain = rasterize_debug_ortho(&bodies, view())?;
    let cancellable = rasterize_debug_ortho_cancellable(&bodies, view(), &mut || true)?;
    assert_eq!(plain, cancellable);
    // Determinismo: mesma entrada, mesmos bytes.
    assert_eq!(plain, rasterize_debug_ortho(&bodies, view())?);
    Ok(())
}
