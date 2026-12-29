//! B1 (#91 fatia 2): checkpoints cooperativos interrompem raster/encode
//! longos no meio, sem mudar a saída determinística quando não cancela.

use engine_render::{
    decode_png, decode_png_cancellable, encode_png, encode_png_cancellable, evaluate_windowed,
    evaluate_windowed_cancellable, rasterize_ortho, rasterize_ortho_cancellable, ssim_windowed,
    ssim_windowed_cancellable, GateThresholds, OrthoView, PngError, RasterError, Rgba8Frame,
    SnapshotBody, SnapshotBodyKind,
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

#[test]
fn decode_checkpoint_expiring_midway_interrupts_and_preserves_frame() {
    // Fatia 3 da #91: decode longo (512x512) cancela no meio via
    // checkpoint — consultas > 1 e Cancelled sem frame parcial — e,
    // sem cancelamento, devolve o mesmo frame do decode histórico,
    // inclusive o mesmo erro para PNG inválido.
    let frame = Rgba8Frame {
        width: 512,
        height: 512,
        pixels: vec![170u8; 512 * 512 * 4],
    };
    let png = encode_png(&frame).unwrap_or_default();
    assert!(!png.is_empty());
    let mut calls = 0usize;
    let result = decode_png_cancellable(&png, &mut || {
        calls += 1;
        calls <= 4
    });
    assert_eq!(result.err(), Some(PngError::Cancelled));
    assert!(calls > 1, "checkpoint consultado durante o decode: {calls}");
    assert_eq!(decode_png(&png), decode_png_cancellable(&png, &mut || true));
    assert_eq!(decode_png(&png).ok(), Some(frame));
    assert_eq!(
        decode_png(b"not a png"),
        decode_png_cancellable(b"not a png", &mut || true)
    );

    // Varre o ponto de expiração: todo estágio cancela sem frame
    // parcial e expiração tardia completa com o mesmo frame.
    let (mut saw_cancelled, mut saw_ok) = (false, false);
    for budget in 0..400usize {
        let mut calls = 0usize;
        match decode_png_cancellable(&png, &mut || {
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
}

#[test]
fn ssim_and_gate_checkpoints_cancel_without_verdict() {
    // Fatia 3 da #91: SSIM/gate canceláveis interrompem por linha de
    // blocos com métrica `cancelled` — nunca aprovação nem reprovação
    // fingida — e sem cancelamento o relatório/evidência são os
    // mesmos das APIs históricas.
    let frame = Rgba8Frame {
        width: 256,
        height: 256,
        pixels: vec![128u8; 256 * 256 * 4],
    };
    let thresholds = GateThresholds {
        min_mean_luma: 0.01,
        min_ssim: 0.98,
        min_worst_block_ssim: 0.98,
    };
    let mut calls = 0usize;
    let result = ssim_windowed_cancellable(&frame, &frame, &mut || {
        calls += 1;
        calls <= 2
    });
    assert!(matches!(result, Err(f) if f.metric == "cancelled"));
    assert!(calls > 1, "checkpoint consultado durante o SSIM: {calls}");
    assert_eq!(
        ssim_windowed(&frame, &frame),
        ssim_windowed_cancellable(&frame, &frame, &mut || true)
    );

    // Gate: expiração em qualquer ponto é `cancelled`; tardia aprova
    // com a mesma evidência do gate histórico.
    let (mut saw_cancelled, mut saw_ok) = (false, false);
    for budget in 0..200usize {
        let mut calls = 0usize;
        match evaluate_windowed_cancellable(&frame, &frame, thresholds, &mut || {
            calls += 1;
            calls <= budget
        }) {
            Err(f) if f.metric == "cancelled" => saw_cancelled = true,
            Ok(evidence) => {
                saw_ok = true;
                let plain = evaluate_windowed(&frame, &frame, thresholds);
                assert!(matches!(plain, Ok(p) if p.ssim == evidence.ssim
                    && p.worst_block_ssim == evidence.worst_block_ssim
                    && p.mean_luma == evidence.mean_luma));
                break;
            }
            Err(other) => assert_eq!(other.metric, "cancelled", "erro inesperado"),
        }
    }
    assert!(saw_cancelled && saw_ok);
}
