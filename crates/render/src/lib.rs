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
    /// Luminância média normalizada (Rec. 709) em [0,1].
    pub fn mean_luma(&self) -> f64 {
        if self.pixels.is_empty() {
            return 0.0;
        }
        let sum: f64 = self
            .pixels
            .chunks_exact(4)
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
            .chunks_exact(4)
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

#[cfg(test)]
mod tests {
    use super::{evaluate, reject_non_finite, ssim, CiTier, Rgba8Frame, Thresholds};

    fn frame(value: u8) -> Rgba8Frame {
        Rgba8Frame {
            width: 16,
            height: 16,
            pixels: vec![value, value, value, 255].repeat(256),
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
