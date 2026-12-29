//! B1 (#91 fatia 2): checkpoints cooperativos interrompem raster/encode
//! longos no meio, sem mudar a saída determinística quando não cancela.

use engine_render::{
    encode_png, encode_png_cancellable, rasterize_ortho, rasterize_ortho_cancellable, OrthoView,
    PngError, RasterError, Rgba8Frame, SnapshotBody, SnapshotBodyKind,
};

fn body() -> SnapshotBody {
    SnapshotBody {
        position: [0.0, 0.0, 0.0],
        half_extents: [100.0, 100.0, 1.0],
        kind: SnapshotBodyKind::Dynamic,
    }
}

#[test]
fn raster_checkpoint_expiring_midway_interrupts_long_raster() {
    // Raster longo: 1024x1024 x 64 corpos. O checkpoint "expira" após
    // algumas consultas — prova interrupção durante o trabalho, não só
    // antes/depois: consultas > 1 e erro Cancelled sem frame parcial.
    let bodies = vec![body(); 64];
    let view = OrthoView {
        width: 1024,
        height: 1024,
        pixels_per_meter: 100.0,
        center: [0.0, 0.0],
    };
    let mut calls = 0usize;
    let result = rasterize_ortho_cancellable(&bodies, view, &mut || {
        calls += 1;
        calls <= 8
    });
    assert_eq!(result.err(), Some(RasterError::Cancelled));
    assert!(calls > 1, "checkpoint consultado durante o raster: {calls}");

    // Sem cancelamento, saída idêntica à API histórica.
    let plain = rasterize_ortho(&bodies[..2], view);
    let checked = rasterize_ortho_cancellable(&bodies[..2], view, &mut || true);
    assert_eq!(plain, checked);
}

#[test]
fn encode_checkpoint_expiring_midway_interrupts_and_preserves_bytes() {
    let frame = Rgba8Frame {
        width: 512,
        height: 512,
        pixels: vec![200u8; 512 * 512 * 4],
    };
    let mut calls = 0usize;
    let result = encode_png_cancellable(&frame, &mut || {
        calls += 1;
        calls <= 4
    });
    assert_eq!(result.err(), Some(PngError::Cancelled));
    assert!(calls > 1, "checkpoint consultado durante o encode: {calls}");

    let plain = encode_png(&frame);
    let checked = encode_png_cancellable(&frame, &mut || true);
    assert_eq!(plain, checked);
}

#[test]
fn cancellation_at_every_stage_and_error_messages() {
    // Varre o ponto de expiração: cada estágio (validação, fundo, corpo,
    // linhas / scanlines, stored, Adler, CRC) cancela sem saída parcial,
    // e expiração tardia o bastante completa com a mesma saída.
    let bodies = vec![body(); 3];
    let view = OrthoView {
        width: 256,
        height: 256,
        pixels_per_meter: 100.0,
        center: [0.0, 0.0],
    };
    let mut saw_cancelled = false;
    let mut saw_ok = false;
    for budget in 0..200usize {
        let mut calls = 0usize;
        match rasterize_ortho_cancellable(&bodies, view, &mut || {
            calls += 1;
            calls <= budget
        }) {
            Err(RasterError::Cancelled) => saw_cancelled = true,
            Ok(_) => {
                saw_ok = true;
                break;
            }
            Err(other) => assert_eq!(other, RasterError::Cancelled, "erro inesperado"),
        }
    }
    assert!(saw_cancelled && saw_ok);
    assert_eq!(
        RasterError::Cancelled.to_string(),
        "raster: cancelado por checkpoint"
    );

    let frame = Rgba8Frame {
        width: 256,
        height: 256,
        pixels: vec![90u8; 256 * 256 * 4],
    };
    let (mut saw_cancelled, mut saw_ok) = (false, false);
    for budget in 0..200usize {
        let mut calls = 0usize;
        match encode_png_cancellable(&frame, &mut || {
            calls += 1;
            calls <= budget
        }) {
            Err(PngError::Cancelled) => saw_cancelled = true,
            Ok(_) => {
                saw_ok = true;
                break;
            }
            Err(other) => assert_eq!(other, PngError::Cancelled, "erro inesperado"),
        }
    }
    assert!(saw_cancelled && saw_ok);
    assert_eq!(
        PngError::Cancelled.to_string(),
        "png: cancelado por checkpoint"
    );
}
