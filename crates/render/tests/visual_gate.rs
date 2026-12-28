//! Fatia 1 da #70: SSIM por janela/canal reprova o que o global aprovava.

use engine_render::{
    evaluate, evaluate_windowed, parse_baseline, parse_baseline_v2, ssim, ssim_windowed, CiTier,
    Evidence, GateThresholds, Rgba8Frame, Thresholds,
};

fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Rgba8Frame {
    Rgba8Frame {
        width,
        height,
        pixels: rgba.repeat((width * height) as usize),
    }
}

fn thresholds() -> Thresholds {
    Thresholds {
        min_mean_luma: 0.01,
        min_ssim: 0.98,
    }
}

#[test]
fn identical_patterned_frame_passes_with_worst_block_evidence() {
    let mut frame = solid(24, 16, [90, 140, 200, 255]);
    for (i, px) in frame.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = (i % 251) as u8;
        px[1] = ((i * 7) % 251) as u8;
    }
    let evidence = evaluate(&frame, &frame.clone(), thresholds());
    assert!(evidence.is_ok());
    if let Ok(evidence) = evidence {
        assert_eq!(evidence.ci_tier, CiTier::Cpu);
        assert_eq!(evidence.ssim, 1.0);
    }
    // Detalhe por janela vive na evidência separada de evaluate_windowed.
    let detailed = evaluate_windowed(&frame, &frame.clone(), GateThresholds::from(thresholds()));
    assert!(detailed.is_ok());
    if let Ok(detailed) = detailed {
        assert_eq!(detailed.ci_tier, CiTier::Cpu);
        assert_eq!(detailed.ssim, 1.0);
        assert_eq!(detailed.worst_block_ssim, 1.0);
        assert_eq!(detailed.channel_ssim, [1.0; 4]);
    }
    assert_eq!(ssim(&frame, &frame.clone()), Ok(1.0));
}

#[test]
fn equiluminant_color_swap_fails_per_channel() {
    // Vermelho puro e verde de mesma luminância Rec. 709 (54.2 vs 54.4):
    // o SSIM global sobre luminância aprovava (~1.0); por canal reprova.
    let red = solid(16, 16, [255, 0, 0, 255]);
    let green = solid(16, 16, [0, 76, 0, 255]);
    assert!((red.mean_luma() - green.mean_luma()).abs() < 0.001);
    let report = ssim_windowed(&red, &green);
    assert!(report.is_ok());
    if let Ok(report) = report {
        assert!(report.mean_ssim < 0.6, "mean={}", report.mean_ssim);
        assert!(report.channel_ssim[0] < 0.01);
        assert!(report.channel_ssim[1] < 0.01);
        assert_eq!(report.channel_ssim[2], 1.0);
        assert_eq!(report.channel_ssim[3], 1.0);
        assert!(report.worst_channel <= 1);
    }
    let verdict = evaluate(&green, &red, thresholds());
    assert!(matches!(verdict, Err(f) if f.metric == "ssim"));
}

#[test]
fn small_object_removed_fails_worst_block_while_mean_passes() {
    // Objeto branco 8x8 num fundo cinza 64x64: média aprova (>0.98),
    // pior bloco reprova — era o furo do SSIM global.
    let baseline = solid(64, 64, [128, 128, 128, 255]);
    let mut with_object = baseline.clone();
    for row in 16..24usize {
        for col in 24..32usize {
            let i = (row * 64 + col) * 4;
            with_object.pixels[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    let report = ssim_windowed(&baseline, &with_object);
    assert!(report.is_ok());
    if let Ok(report) = report {
        assert_eq!(report.blocks, 64);
        assert!(report.mean_ssim > 0.98, "mean={}", report.mean_ssim);
        assert!(
            report.worst_block_ssim < 0.9,
            "worst={}",
            report.worst_block_ssim
        );
        assert_eq!(report.worst_block, (24, 16));
    }
    let verdict = evaluate(&baseline, &with_object, thresholds());
    assert!(matches!(verdict, Err(f) if f.metric == "ssim_worst_block"));
}

#[test]
fn alpha_only_change_fails() {
    let opaque = solid(16, 16, [120, 120, 120, 255]);
    let transparent = solid(16, 16, [120, 120, 120, 0]);
    let report = ssim_windowed(&opaque, &transparent);
    assert!(report.is_ok());
    if let Ok(report) = report {
        assert_eq!(report.channel_ssim[..3], [1.0; 3]);
        assert!(report.channel_ssim[3] < 0.01);
        assert_eq!(report.worst_channel, 3);
    }
    assert!(evaluate(&transparent, &opaque, thresholds()).is_err());
}

#[test]
fn overflow_dimensions_rejected_without_panic() {
    let huge = Rgba8Frame {
        width: u32::MAX,
        height: u32::MAX,
        pixels: vec![0; 16],
    };
    assert_eq!(huge.expected_len(), None);
    assert!(!huge.is_well_formed());
    assert_eq!(huge.mean_luma(), 0.0);
    assert!(matches!(
        ssim_windowed(&huge, &huge.clone()),
        Err(f) if f.metric == "dimension"
    ));
    assert!(matches!(
        evaluate(&huge, &huge.clone(), thresholds()),
        Err(f) if f.metric == "dimension"
    ));
    // Dimensão grande mas sem overflow, buffer curto: também dimension.
    let short = Rgba8Frame {
        width: 65_536,
        height: 65_536,
        pixels: vec![0; 4],
    };
    assert_eq!(short.expected_len(), Some(1usize << 34));
    assert!(!short.is_well_formed());
    assert!(ssim(&short, &short.clone()).is_err());
}

#[test]
fn malformed_buffer_with_remainder_is_rejected_not_truncated() {
    let good = solid(8, 8, [128, 128, 128, 255]);
    let mut remainder = good.clone();
    remainder.pixels.extend_from_slice(&[1, 2]);
    assert!(!remainder.is_well_formed());
    assert_eq!(remainder.mean_luma(), 0.0);
    assert!(matches!(
        ssim_windowed(&remainder, &good),
        Err(f) if f.metric == "dimension"
    ));
    assert!(matches!(
        evaluate(&remainder, &good, thresholds()),
        Err(f) if f.metric == "dimension"
    ));
    // Baseline malformado também reprova antes de ler pixels.
    assert!(matches!(
        evaluate(&good, &remainder, thresholds()),
        Err(f) if f.metric == "dimension"
    ));
}

#[test]
fn edge_blocks_and_empty_frames() {
    // 10x6: blocos de borda 2px e 6px entram na conta.
    let a = solid(10, 6, [200, 30, 30, 255]);
    let b = solid(10, 6, [30, 30, 200, 255]);
    let report = ssim_windowed(&a, &b);
    assert!(report.is_ok());
    if let Ok(report) = report {
        assert_eq!(report.blocks, 2);
        assert!(report.mean_ssim < 0.98);
    }
    assert_eq!(ssim(&a, &a.clone()), Ok(1.0));
    let empty = Rgba8Frame {
        width: 0,
        height: 5,
        pixels: Vec::new(),
    };
    let report = ssim_windowed(&empty, &empty.clone());
    assert!(report.is_ok());
    if let Ok(report) = report {
        assert_eq!(report.mean_ssim, 1.0);
        assert_eq!(report.worst_block_ssim, 1.0);
        assert_eq!(report.blocks, 0);
    }
}

#[test]
fn baseline_v2_parses_and_windowed_thresholds_apply() {
    let parsed = parse_baseline_v2(include_str!("golden/cpu_smoke_baseline_v2.txt"));
    assert!(parsed.is_ok());
    if let Ok(parsed) = parsed {
        assert_eq!(parsed.min_mean_luma, 0.01);
        assert_eq!(parsed.min_ssim, 0.98);
        assert_eq!(parsed.min_worst_block_ssim, 0.98);
    }
    // Sem version=2, sem pior bloco, chave desconhecida, valor inválido.
    assert!(
        parse_baseline_v2("min_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim=0.9").is_err()
    );
    assert!(parse_baseline_v2("version=2\nmin_mean_luma=0.01\nmin_ssim=0.98").is_err());
    assert!(parse_baseline_v2(
        "version=2\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim=0.9\nextra=1"
    )
    .is_err());
    assert!(parse_baseline_v2(
        "version=2\nmin_mean_luma=abc\nmin_ssim=0.98\nmin_worst_block_ssim=0.9"
    )
    .is_err());
    assert!(parse_baseline_v2(
        "version=1\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim=0.9"
    )
    .is_err());
    assert!(parse_baseline_v2("linha-sem-igual").is_err());
    assert!(parse_baseline_v2(
        "version=2\nci_tier=GPU\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim=0.9"
    )
    .is_err());

    // Limiar de pior bloco mais frouxo que a média aprova objeto pequeno.
    let baseline = solid(64, 64, [128, 128, 128, 255]);
    let mut with_object = baseline.clone();
    for row in 0..8usize {
        for col in 0..8usize {
            let i = (row * 64 + col) * 4;
            with_object.pixels[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    let loose = GateThresholds {
        min_mean_luma: 0.01,
        min_ssim: 0.98,
        min_worst_block_ssim: 0.5,
    };
    assert!(evaluate_windowed(&baseline, &with_object, loose).is_ok());
    // Conversão v1 herda o limiar médio no pior bloco.
    let inherited = GateThresholds::from(thresholds());
    assert_eq!(inherited.min_worst_block_ssim, 0.98);
    assert!(matches!(
        evaluate_windowed(&baseline, &with_object, inherited),
        Err(f) if f.metric == "ssim_worst_block"
    ));
    // Black-frame continua nomeando a métrica no caminho v2.
    assert!(matches!(
        evaluate_windowed(&solid(8, 8, [0, 0, 0, 255]), &baseline, loose),
        Err(f) if f.metric == "black_frame"
    ));
}

#[test]
fn evidence_keeps_historical_literal_shape() {
    // B2: construção literal antiga (três campos) continua compilando.
    let evidence = Evidence {
        ci_tier: CiTier::Cpu,
        mean_luma: 0.5,
        ssim: 0.99,
    };
    assert_eq!(evidence.ci_tier, CiTier::Cpu);
    assert_eq!(evidence.mean_luma, 0.5);
    assert_eq!(evidence.ssim, 0.99);
    // E a detalhada converte para a histórica sem perder os três campos.
    let frame = solid(8, 8, [128, 128, 128, 255]);
    let detailed = evaluate_windowed(&frame, &frame.clone(), GateThresholds::from(thresholds()));
    assert!(detailed.is_ok());
    if let Ok(detailed) = detailed {
        let historical = Evidence::from(detailed);
        assert_eq!(historical.ci_tier, detailed.ci_tier);
        assert_eq!(historical.mean_luma, detailed.mean_luma);
        assert_eq!(historical.ssim, detailed.ssim);
    }
}

#[test]
fn invalid_thresholds_fail_closed_in_baselines() {
    // B1: -inf aprovaria qualquer frame e NaN nunca reprovaria numa
    // comparação direta; baseline com qualquer um deles é inválido.
    for bad in ["-inf", "inf", "-0.1", "1.1", "NaN"] {
        let v2 = format!("version=2\nmin_mean_luma=0.01\nmin_ssim={bad}\nmin_worst_block_ssim=0.9");
        assert!(
            matches!(parse_baseline_v2(&v2), Err(f) if f.metric == "baseline"),
            "v2 min_ssim={bad} deveria reprovar"
        );
        let v2_luma =
            format!("version=2\nmin_mean_luma={bad}\nmin_ssim=0.98\nmin_worst_block_ssim=0.9");
        assert!(parse_baseline_v2(&v2_luma).is_err(), "v2 luma={bad}");
        let v2_worst =
            format!("version=2\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim={bad}");
        assert!(parse_baseline_v2(&v2_worst).is_err(), "v2 worst={bad}");
        let v1 = format!("min_mean_luma=0.01\nmin_ssim={bad}");
        assert!(parse_baseline(&v1).is_err(), "v1 min_ssim={bad}");
        let v1_luma = format!("min_mean_luma={bad}\nmin_ssim=0.98");
        assert!(parse_baseline(&v1_luma).is_err(), "v1 luma={bad}");
    }
    // Fronteiras do intervalo são válidas.
    assert!(parse_baseline("min_mean_luma=0\nmin_ssim=1").is_ok());
    assert!(
        parse_baseline_v2("version=2\nmin_mean_luma=0\nmin_ssim=1\nmin_worst_block_ssim=1").is_ok()
    );
}

#[test]
fn duplicate_baseline_keys_are_rejected() {
    // Última ocorrência nunca sobrescreve: duplicada reprova, mesmo que a
    // segunda seja frouxa ou a primeira seja inválida.
    assert!(parse_baseline_v2(
        "version=2\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_ssim=0\nmin_worst_block_ssim=0.9"
    )
    .is_err());
    assert!(parse_baseline_v2(
        "version=2\nversion=2\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim=0.9"
    )
    .is_err());
    assert!(parse_baseline_v2(
        "version=2\nci_tier=CPU\nci_tier=CPU\nmin_mean_luma=0.01\nmin_ssim=0.98\nmin_worst_block_ssim=0.9"
    )
    .is_err());
    assert!(parse_baseline_v2(
        "version=2\nmin_mean_luma=0.01\nmin_mean_luma=0\nmin_ssim=0.98\nmin_worst_block_ssim=0.9"
    )
    .is_err());
    assert!(parse_baseline("min_mean_luma=0.01\nmin_ssim=0.98\nmin_ssim=0").is_err());
    assert!(parse_baseline("ci_tier=CPU\nci_tier=CPU\nmin_mean_luma=0.01\nmin_ssim=0.98").is_err());
    assert!(parse_baseline("min_mean_luma=-inf\nmin_mean_luma=0.01\nmin_ssim=0.98").is_err());
}

#[test]
fn directly_constructed_invalid_thresholds_never_approve() {
    // Frame idêntico aprovaria com limiar válido; com limiar inválido
    // construído direto reprova nomeando o limiar, em qualquer campo.
    let frame = solid(8, 8, [128, 128, 128, 255]);
    let valid = GateThresholds {
        min_mean_luma: 0.01,
        min_ssim: 0.98,
        min_worst_block_ssim: 0.98,
    };
    assert!(evaluate_windowed(&frame, &frame.clone(), valid).is_ok());
    for bad in [f64::NEG_INFINITY, f64::INFINITY, -0.1, 1.1, f64::NAN] {
        for (metric, gate) in [
            (
                "min_mean_luma",
                GateThresholds {
                    min_mean_luma: bad,
                    ..valid
                },
            ),
            (
                "min_ssim",
                GateThresholds {
                    min_ssim: bad,
                    ..valid
                },
            ),
            (
                "min_worst_block_ssim",
                GateThresholds {
                    min_worst_block_ssim: bad,
                    ..valid
                },
            ),
        ] {
            let verdict = evaluate_windowed(&frame, &frame.clone(), gate);
            assert!(
                matches!(&verdict, Err(f) if f.metric == metric),
                "{metric}={bad} deveria reprovar nomeando o limiar: {verdict:?}"
            );
        }
        // Caminho v1 (evaluate) idem, nos dois limiares.
        let v1_luma = evaluate(
            &frame,
            &frame.clone(),
            Thresholds {
                min_mean_luma: bad,
                min_ssim: 0.98,
            },
        );
        assert!(matches!(v1_luma, Err(f) if f.metric == "min_mean_luma"));
        let v1_ssim = evaluate(
            &frame,
            &frame.clone(),
            Thresholds {
                min_mean_luma: 0.01,
                min_ssim: bad,
            },
        );
        assert!(matches!(v1_ssim, Err(f) if f.metric == "min_ssim"));
    }
    // Nem frame preto mascara limiar inválido: validação vem primeiro.
    let black = solid(8, 8, [0, 0, 0, 255]);
    let nan_gate = GateThresholds {
        min_ssim: f64::NAN,
        ..valid
    };
    assert!(matches!(
        evaluate_windowed(&black, &frame, nan_gate),
        Err(f) if f.metric == "min_ssim"
    ));
    // Fronteiras válidas aprovam frame idêntico.
    let bounds = GateThresholds {
        min_mean_luma: 0.0,
        min_ssim: 1.0,
        min_worst_block_ssim: 1.0,
    };
    assert!(evaluate_windowed(&frame, &frame.clone(), bounds).is_ok());
}
