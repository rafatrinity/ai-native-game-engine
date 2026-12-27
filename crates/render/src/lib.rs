//! Regression gates visuais CPU (fatia 1 da #48): black-frame, NaN e SSIM.
//!
//! Nível de CI declarado: **CPU**. Baseline versionado, nunca atualizado
//! automaticamente — mudança exige revisão explícita.

/// Nível de CI da evidência visual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiTier {
    /// CPU (sem GPU).
    Cpu,
    /// Vulkan software (lavapipe).
    Lavapipe,
    /// GPU física.
    Gpu,
}

/// Falha do gate visual, nomeando a métrica.
#[derive(Debug, Clone, PartialEq)]
pub struct GateFailure {
    /// Métrica que reprovou: black_frame, nan, ssim ou dimension.
    pub metric: &'static str,
    /// Valor observado.
    pub value: f64,
    /// Limiar exigido.
    pub threshold: f64,
}

impl std::fmt::Display for GateFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "visual gate: {} value={} threshold={}",
            self.metric, self.value, self.threshold
        )
    }
}
impl std::error::Error for GateFailure {}

/// Frame RGBA8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba8Frame {
    /// Largura em pixels.
    pub width: u32,
    /// Altura em pixels.
    pub height: u32,
    /// Pixels RGBA, `width*height*4` bytes.
    pub pixels: Vec<u8>,
}

impl Rgba8Frame {
    /// Buffer tem exatamente width*height*4 bytes.
    pub fn is_well_formed(&self) -> bool {
        self.pixels.len() == (self.width as usize) * (self.height as usize) * 4
    }

    /// Luminância média normalizada (Rec. 709) em [0,1].
    pub fn mean_luma(&self) -> f64 {
        if self.pixels.is_empty() {
            return 0.0;
        }
        let sum: f64 = self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
            .sum();
        sum / (self.pixels.len() / 4) as f64 / 255.0
    }
}

/// Conta valores não-finitos (NaN/inf) num frame float.
pub fn count_non_finite(values: &[f32]) -> usize {
    values.iter().filter(|v| !v.is_finite()).count()
}

/// SSIM global sobre luminância. Idêntico = 1.0.
pub fn ssim(a: &Rgba8Frame, b: &Rgba8Frame) -> Result<f64, GateFailure> {
    if a.width != b.width || a.height != b.height || a.pixels.len() != b.pixels.len() {
        return Err(GateFailure {
            metric: "dimension",
            value: f64::from(a.width) * f64::from(a.height),
            threshold: f64::from(b.width) * f64::from(b.height),
        });
    }
    let luma = |frame: &Rgba8Frame| -> Vec<f64> {
        frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                (0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
                    / 255.0
            })
            .collect()
    };
    let (x, y) = (luma(a), luma(b));
    let n = x.len() as f64;
    if n == 0.0 {
        return Ok(1.0);
    }
    let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let vx = x.iter().map(|v| (v - mx).powi(2)).sum::<f64>() / n;
    let vy = y.iter().map(|v| (v - my).powi(2)).sum::<f64>() / n;
    let cxy = x
        .iter()
        .zip(&y)
        .map(|(u, v)| (u - mx) * (v - my))
        .sum::<f64>()
        / n;
    let (c1, c2) = (0.0001, 0.0009);
    Ok(((2.0 * mx * my + c1) * (2.0 * cxy + c2)) / ((mx * mx + my * my + c1) * (vx + vy + c2)))
}

/// Limiares do gate.
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// Luminância média mínima (abaixo = black-frame).
    pub min_mean_luma: f64,
    /// SSIM mínimo contra o baseline.
    pub min_ssim: f64,
}

/// Evidência de um gate aprovado.
#[derive(Debug, Clone, Copy)]
pub struct Evidence {
    /// Nível de CI.
    pub ci_tier: CiTier,
    /// Luminância média observada.
    pub mean_luma: f64,
    /// SSIM observado.
    pub ssim: f64,
}

/// Avalia frame contra baseline. Frame preto ou SSIM baixo reprova
/// nomeando a métrica.
///
/// # Errors
/// [`GateFailure`] com a métrica divergente.
pub fn evaluate(
    frame: &Rgba8Frame,
    baseline: &Rgba8Frame,
    thresholds: Thresholds,
) -> Result<Evidence, GateFailure> {
    if !frame.is_well_formed() || !baseline.is_well_formed() {
        return Err(GateFailure {
            metric: "dimension",
            value: frame.pixels.len() as f64,
            threshold: (frame.width as usize * frame.height as usize * 4) as f64,
        });
    }
    let mean_luma = frame.mean_luma();
    if mean_luma < thresholds.min_mean_luma {
        return Err(GateFailure {
            metric: "black_frame",
            value: mean_luma,
            threshold: thresholds.min_mean_luma,
        });
    }
    let value = ssim(frame, baseline)?;
    if value < thresholds.min_ssim {
        return Err(GateFailure {
            metric: "ssim",
            value,
            threshold: thresholds.min_ssim,
        });
    }
    Ok(Evidence {
        ci_tier: CiTier::Cpu,
        mean_luma,
        ssim: value,
    })
}

/// Reprova frame float com qualquer NaN/inf.
///
/// # Errors
/// [`GateFailure`] métrica `nan`.
pub fn reject_non_finite(values: &[f32]) -> Result<(), GateFailure> {
    let count = count_non_finite(values);
    if count > 0 {
        Err(GateFailure {
            metric: "nan",
            value: count as f64,
            threshold: 0.0,
        })
    } else {
        Ok(())
    }
}

/// Parseia o baseline versionado (chave=valor), sem atualização automática.
///
/// # Errors
/// [`GateFailure`] métrica `baseline` em arquivo inválido.
pub fn parse_baseline(text: &str) -> Result<Thresholds, GateFailure> {
    let mut thresholds = Thresholds {
        min_mean_luma: f64::NAN,
        min_ssim: f64::NAN,
    };
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let Some((key, value)) = line.split_once('=') else {
            return Err(GateFailure {
                metric: "baseline",
                value: 0.0,
                threshold: 0.0,
            });
        };
        match key {
            "min_mean_luma" => thresholds.min_mean_luma = value.parse().unwrap_or(f64::NAN),
            "min_ssim" => thresholds.min_ssim = value.parse().unwrap_or(f64::NAN),
            "ci_tier" if value == "CPU" => {}
            _ => {
                return Err(GateFailure {
                    metric: "baseline",
                    value: 0.0,
                    threshold: 0.0,
                })
            }
        }
    }
    if thresholds.min_mean_luma.is_nan() || thresholds.min_ssim.is_nan() {
        return Err(GateFailure {
            metric: "baseline",
            value: 0.0,
            threshold: 0.0,
        });
    }
    Ok(thresholds)
}

#[cfg(test)]
mod tests {
    use super::{
        evaluate, parse_baseline, reject_non_finite, ssim, CiTier, Rgba8Frame, Thresholds,
    };

    fn frame(value: u8) -> Rgba8Frame {
        Rgba8Frame {
            width: 16,
            height: 16,
            pixels: [value, value, value, 255].repeat(256),
        }
    }

    #[test]
    fn smoke_passes_and_black_frame_fails() {
        let thresholds = Thresholds {
            min_mean_luma: 0.01,
            min_ssim: 0.98,
        };
        let evidence = evaluate(&frame(128), &frame(128), thresholds);
        assert!(evidence.is_ok());
        if let Ok(evidence) = evidence {
            assert_eq!(evidence.ci_tier, CiTier::Cpu);
            assert_eq!(evidence.ssim, 1.0);
        }
        let black = evaluate(&frame(0), &frame(128), thresholds);
        assert!(matches!(black, Err(f) if f.metric == "black_frame"));
    }

    #[test]
    fn baseline_file_is_parsed_and_buffer_validated() {
        let thresholds = parse_baseline(include_str!("../tests/golden/cpu_smoke_baseline.txt"));
        assert!(thresholds.is_ok());
        if let Ok(thresholds) = thresholds {
            assert_eq!(thresholds.min_ssim, 0.98);
        }
        assert!(parse_baseline("min_ssim=0.9").is_err());
        assert!(parse_baseline("linha-sem-igual").is_err());
        assert!(parse_baseline("desconhecido=1\nmin_mean_luma=0.01\nmin_ssim=0.98").is_err());
        assert!(parse_baseline("ci_tier=GPU\nmin_mean_luma=0.01\nmin_ssim=0.98").is_err());
        assert!(parse_baseline("min_mean_luma=abc\nmin_ssim=0.98").is_err());
        assert!(matches!(
            reject_non_finite(&[f32::INFINITY, f32::NEG_INFINITY]),
            Err(f) if f.metric == "nan" && f.value == 2.0
        ));
        let empty = Rgba8Frame {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        };
        assert_eq!(empty.mean_luma(), 0.0);
        assert_eq!(ssim(&empty, &empty), Ok(1.0));
        let mut truncated = frame(128);
        truncated.pixels.truncate(4);
        assert!(matches!(
            evaluate(&truncated, &frame(128), Thresholds { min_mean_luma: 0.01, min_ssim: 0.98 }),
            Err(f) if f.metric == "dimension"
        ));
    }

    #[test]
    fn nan_and_ssim_divergence_fail_naming_metric() {
        assert!(matches!(
            reject_non_finite(&[0.0, f32::NAN]),
            Err(f) if f.metric == "nan"
        ));
        assert!(reject_non_finite(&[0.0, 1.0]).is_ok());
        let thresholds = Thresholds {
            min_mean_luma: 0.01,
            min_ssim: 0.98,
        };
        let divergent = evaluate(&frame(200), &frame(50), thresholds);
        assert!(matches!(divergent, Err(f) if f.metric == "ssim"));
        let mut other = frame(128);
        other.width = 8;
        assert!(matches!(ssim(&frame(128), &other), Err(f) if f.metric == "dimension"));
    }
}
