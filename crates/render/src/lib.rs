//! Regression gates visuais CPU: black-frame, NaN e SSIM por janela/canal.
//!
//! Nível de CI declarado: **CPU**. Baseline versionado, nunca atualizado
//! automaticamente — mudança exige revisão explícita.
//!
//! Fatia 1 da #70: o SSIM deixou de ser global sobre luminância (aprovava
//! troca de cor equiluminante e objeto pequeno removido) e passou a ser
//! calculado por bloco de [`SSIM_BLOCK`]×[`SSIM_BLOCK`] e por canal RGBA
//! (alpha incluído), com a métrica de pior bloco na evidência. A API evolui
//! de forma aditiva: [`ssim`] mantém a assinatura e passa a devolver a média
//! janela/canal; [`ssim_windowed`], [`GateThresholds`],
//! [`evaluate_windowed`] e [`parse_baseline_v2`] expõem o relatório completo
//! e o limiar próprio do pior bloco. [`evaluate`] aplica o limiar de SSIM
//! também ao pior bloco. [`Evidence`] mantém a forma histórica
//! (`ci_tier`, `mean_luma`, `ssim`); o detalhe por janela vive em
//! [`WindowedEvidence`]. Limiares são fail-closed: qualquer valor não-finito
//! ou fora de `[0, 1]`, venha do baseline ou construído direto, reprova com
//! erro estruturado em vez de aprovar em silêncio.
//!
//! Fatia 3 da #70: produtor de frames em CPU — rasterização ortográfica
//! determinística ([`rasterize_ortho`]) e PNG próprio sem dependência
//! ([`encode_png`]/[`decode_png`], subconjunto stored) para golden frame
//! versionado avaliado por este gate. Procedimento de atualização do golden
//! em `docs/architecture/07-visual-gate.md`; teste nunca atualiza golden.
//!
//! Fatia 3 da #91: variantes cooperativamente canceláveis do decode e
//! do gate ([`decode_png_cancellable`], [`ssim_windowed_cancellable`],
//! [`evaluate_windowed_cancellable`]) para o `regression_diff` impor
//! deadline dentro do trabalho, sem o núcleo ler relógio e sem mudar
//! resultado algum quando não cancela.
//!
//! Fatias 1-3 da #11: backend Vulkan headless offscreen atrás da feature
//! `vulkan` (desligada por padrão) — mesmo snapshot/projeção/cores do
//! raster CPU, adapter fallback (lavapipe, nível [`CiTier::Lavapipe`]),
//! SPIR-V do pipeline Slang pinado. Fatia 2: render graph Color+Depth sob
//! perspectiva. Fatia 3: passes de debug sobre o graph (MRT
//! color/albedo/normal + depth, heatmap derivado na CPU do depth lido).
//! Sem a feature, nada muda no gate CPU.
//!
//! Fatia 1 da #127: raster CPU de malhas glTF importadas com PBR por
//! fatores ([`render_meshes_ortho`]) — o consumidor gráfico do
//! `engine-assets` no tier CPU, base da integração vertical até o
//! player. Perspectiva CPU na fatia 4 da #139 ([`render_meshes_perspective`]).
//!
//! Fatia da #48: produtor CPU dos passes de debug
//! ([`rasterize_debug_ortho`], color/albedo/normal/depth com depth
//! test pela face frontal) para o tier CPU diagnosticar sem Vulkan.
//! LPIPS segue fora até haver modelo pinado neste repo.

pub mod mesh;
pub mod png;
pub mod raster;
/// Backend Vulkan headless (feature `vulkan`): ver o módulo.
#[cfg(feature = "vulkan")]
pub mod vulkan;

pub use mesh::{
    asset_camera_view, asset_lights, build_mesh_pbr_scene_perspective,
    build_mesh_vertices_perspective, render_meshes_camera_view, render_meshes_ortho,
    render_meshes_ortho_with_lights, render_meshes_perspective,
    render_meshes_perspective_with_lights, MeshAnimation, MeshCameraView, MeshDraw, MeshLight,
    MeshLightKind, MeshPbrBatch, MeshPbrLight, MeshPbrMaterial, MeshPbrScene, MeshPbrShadow,
    MeshPbrTexture, MeshPbrVertex, MeshPerspectiveView, MeshRender, MeshRenderError, MeshVertex,
    MeshView, MAX_MESH_LIGHTS, MAX_MESH_PBR_TEXTURE_DIMENSION, MAX_MESH_PBR_TEXTURE_PIXELS,
    MAX_MESH_PIXELS, MAX_MESH_TRIANGLES, MESH_LIGHT_DIR, MESH_SHADOW_RESOLUTION,
};
pub use png::{decode_png, decode_png_cancellable, encode_png, encode_png_cancellable, PngError};
pub use raster::{
    rasterize_debug_ortho, rasterize_debug_ortho_cancellable, rasterize_ortho,
    rasterize_ortho_cancellable, CpuDebugFrames, CpuDebugView, OrthoView, RasterError,
    SnapshotBody, SnapshotBodyKind, BACKGROUND_RGBA, DEBUG_BACKGROUND_RGBA, DYNAMIC_RGBA,
    FRONT_NORMAL_RGBA, STATIC_RGBA,
};
#[cfg(feature = "vulkan")]
pub use vulkan::{
    build_debug_vertices, compile_debug_shaders, compile_graph_shaders, compile_mesh_pbr_shaders,
    compile_reference_shaders, debug_render_graph, default_render_graph, depth_heatmap_rgba,
    describe_fallback_adapter, render_bodies_vulkan, render_debug_graph_vulkan,
    render_debug_graph_vulkan_with_passes, render_graph_vulkan, render_graph_vulkan_with_passes,
    render_meshes_vulkan, render_meshes_vulkan_pbr, validate_render_graph, DebugFrames,
    DebugVertex, GraphFrames, GraphOperation, GraphPass, GraphResource, PerspectiveView,
    VulkanError, MESH_PBR_FRAGMENT_SLANG, MESH_PBR_VERTEX_SLANG,
};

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
    /// Métrica que reprovou: black_frame, nan, ssim, ssim_worst_block,
    /// dimension, baseline, o nome do limiar inválido (`min_mean_luma`,
    /// `min_ssim`, `min_worst_block_ssim`) ou `cancelled` (checkpoint
    /// cooperativo das variantes `_cancellable` pediu interrupção; não
    /// é reprovação do gate, é deadline do chamador).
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
    /// Bytes esperados `width*height*4`, ou `None` se as dimensões
    /// transbordam `usize` (nunca panica nem dá wrap).
    pub fn expected_len(&self) -> Option<usize> {
        (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
    }

    /// Buffer tem exatamente width*height*4 bytes, sem overflow.
    pub fn is_well_formed(&self) -> bool {
        self.expected_len() == Some(self.pixels.len())
    }

    /// Luminância média normalizada (Rec. 709) em [0,1].
    ///
    /// Frame malformado (buffer divergente das dimensões, resto incluído)
    /// retorna 0.0 sem ler pixel algum; quem avalia deve reprovar antes via
    /// [`Rgba8Frame::is_well_formed`], como [`evaluate`] faz.
    pub fn mean_luma(&self) -> f64 {
        if !self.is_well_formed() || self.pixels.is_empty() {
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

/// Lado da janela (bloco) do SSIM, em pixels. Blocos de borda são menores.
pub const SSIM_BLOCK: u32 = 8;

/// Relatório completo do SSIM por janela e canal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SsimReport {
    /// Média **não ponderada** sobre blocos×canais RGBA: cada bloco×canal
    /// pesa igual, inclusive blocos de borda menores que
    /// [`SSIM_BLOCK`]×[`SSIM_BLOCK`] (contrato da métrica; ponderar por área
    /// mudaria o valor e exigiria baseline novo). Idêntico = 1.0.
    pub mean_ssim: f64,
    /// Pior SSIM bloco×canal: objeto pequeno removido reprova aqui mesmo
    /// quando a média aprova.
    pub worst_block_ssim: f64,
    /// Origem `(x, y)` do pior bloco, em pixels.
    pub worst_block: (u32, u32),
    /// Canal do pior bloco: 0=R, 1=G, 2=B, 3=A.
    pub worst_channel: usize,
    /// SSIM médio por canal RGBA (alpha incluído), também não ponderado:
    /// média simples dos blocos do canal, borda pesando igual a bloco cheio.
    pub channel_ssim: [f64; 4],
    /// Número de blocos avaliados.
    pub blocks: usize,
}

fn dimension_failure(a: &Rgba8Frame, b: &Rgba8Frame) -> GateFailure {
    GateFailure {
        metric: "dimension",
        value: f64::from(a.width) * f64::from(a.height),
        threshold: f64::from(b.width) * f64::from(b.height),
    }
}

/// SSIM por janela de [`SSIM_BLOCK`]×[`SSIM_BLOCK`] e por canal RGBA.
///
/// Ambos os frames são validados well-formed (com `checked_mul` nas
/// dimensões) antes de qualquer leitura de pixel: buffer com resto, buffer
/// curto ou dimensão com overflow reprova com métrica `dimension`, sem
/// descartar byte algum em silêncio e sem panic.
///
/// Contrato da média: **não ponderada por área** — cada bloco×canal entra
/// com peso 1 em `mean_ssim` e cada bloco com peso 1 em `channel_ssim`,
/// mesmo blocos de borda com menos pixels. É a definição vigente da
/// métrica contra a qual os baselines foram calibrados.
///
/// # Errors
/// [`GateFailure`] métrica `dimension` em divergência de tamanho/formato.
pub fn ssim_windowed(a: &Rgba8Frame, b: &Rgba8Frame) -> Result<SsimReport, GateFailure> {
    ssim_windowed_cancellable(a, b, &mut || true)
}

/// Como [`ssim_windowed`], mas consultando `checkpoint` a cada linha de
/// blocos: retornar `false` interrompe com [`GateFailure`] métrica
/// `cancelled`, sem relatório parcial. É como o chamador impõe deadline
/// sem o núcleo ler relógio (fatia 3 da #91). Sem cancelamento, o
/// relatório é idêntico ao de [`ssim_windowed`].
///
/// # Errors
/// [`GateFailure`] métrica `dimension` em divergência de tamanho/formato
/// ou `cancelled` se o checkpoint interromper.
pub fn ssim_windowed_cancellable(
    a: &Rgba8Frame,
    b: &Rgba8Frame,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<SsimReport, GateFailure> {
    if a.width != b.width || a.height != b.height || !a.is_well_formed() || !b.is_well_formed() {
        return Err(dimension_failure(a, b));
    }
    let (width, height) = (a.width as usize, a.height as usize);
    let mut report = SsimReport {
        mean_ssim: 1.0,
        worst_block_ssim: 1.0,
        worst_block: (0, 0),
        worst_channel: 0,
        channel_ssim: [1.0; 4],
        blocks: 0,
    };
    if width == 0 || height == 0 {
        return Ok(report);
    }
    // Constantes clássicas K1=0.01, K2=0.03 sobre faixa dinâmica L=1.
    let (c1, c2) = (0.0001, 0.0009);
    let block = SSIM_BLOCK as usize;
    let mut channel_sum = [0.0f64; 4];
    let mut total = 0.0f64;
    let mut by = 0usize;
    while by < height {
        if !checkpoint() {
            return Err(GateFailure {
                metric: "cancelled",
                value: 0.0,
                threshold: 0.0,
            });
        }
        let bh = block.min(height - by);
        let mut bx = 0usize;
        while bx < width {
            let bw = block.min(width - bx);
            let n = (bw * bh) as f64;
            // Uma passada por bloco: somas por canal dos dois frames.
            let (mut sx, mut sy) = ([0.0f64; 4], [0.0f64; 4]);
            let (mut sxx, mut syy, mut sxy) = ([0.0f64; 4], [0.0f64; 4], [0.0f64; 4]);
            for row in by..by + bh {
                let base = (row * width + bx) * 4;
                for col in 0..bw {
                    let i = base + col * 4;
                    for ch in 0..4 {
                        let x = f64::from(a.pixels[i + ch]) / 255.0;
                        let y = f64::from(b.pixels[i + ch]) / 255.0;
                        sx[ch] += x;
                        sy[ch] += y;
                        sxx[ch] += x * x;
                        syy[ch] += y * y;
                        sxy[ch] += x * y;
                    }
                }
            }
            for ch in 0..4 {
                let (mx, my) = (sx[ch] / n, sy[ch] / n);
                let vx = sxx[ch] / n - mx * mx;
                let vy = syy[ch] / n - my * my;
                let cxy = sxy[ch] / n - mx * my;
                let value = (((2.0 * mx * my + c1) * (2.0 * cxy + c2))
                    / ((mx * mx + my * my + c1) * (vx + vy + c2)))
                    .clamp(-1.0, 1.0);
                channel_sum[ch] += value;
                total += value;
                if value < report.worst_block_ssim {
                    report.worst_block_ssim = value;
                    report.worst_block = (bx as u32, by as u32);
                    report.worst_channel = ch;
                }
            }
            report.blocks += 1;
            bx += block;
        }
        by += block;
    }
    let blocks = report.blocks as f64;
    report.mean_ssim = total / (blocks * 4.0);
    for ch in 0..4 {
        report.channel_ssim[ch] = channel_sum[ch] / blocks;
    }
    Ok(report)
}

/// SSIM médio por janela/canal (ver [`ssim_windowed`]). Idêntico = 1.0.
///
/// # Errors
/// [`GateFailure`] métrica `dimension` em divergência de tamanho/formato.
pub fn ssim(a: &Rgba8Frame, b: &Rgba8Frame) -> Result<f64, GateFailure> {
    Ok(ssim_windowed(a, b)?.mean_ssim)
}

/// Limiares do gate (baseline v1).
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// Luminância média mínima (abaixo = black-frame).
    pub min_mean_luma: f64,
    /// SSIM médio mínimo contra o baseline. Em [`evaluate`], o mesmo limiar
    /// vale para o pior bloco; limiar próprio exige [`GateThresholds`].
    pub min_ssim: f64,
}

/// Limiares do gate com pior bloco próprio (baseline v2, fatia 1 da #70).
#[derive(Debug, Clone, Copy)]
pub struct GateThresholds {
    /// Luminância média mínima (abaixo = black-frame).
    pub min_mean_luma: f64,
    /// SSIM médio mínimo contra o baseline.
    pub min_ssim: f64,
    /// SSIM mínimo do pior bloco×canal.
    pub min_worst_block_ssim: f64,
}

impl From<Thresholds> for GateThresholds {
    /// Pior bloco herda o limiar médio: comportamento de [`evaluate`].
    fn from(thresholds: Thresholds) -> Self {
        Self {
            min_mean_luma: thresholds.min_mean_luma,
            min_ssim: thresholds.min_ssim,
            min_worst_block_ssim: thresholds.min_ssim,
        }
    }
}

/// Evidência de um gate aprovado (forma histórica, compatível: construção
/// literal com estes três campos continua compilando).
#[derive(Debug, Clone, Copy)]
pub struct Evidence {
    /// Nível de CI em que a evidência foi produzida.
    pub ci_tier: CiTier,
    /// Luminância média observada.
    pub mean_luma: f64,
    /// SSIM médio janela/canal observado.
    pub ssim: f64,
}

/// Evidência detalhada de um gate aprovado por [`evaluate_windowed`]:
/// a [`Evidence`] histórica mais o detalhe por janela/canal.
#[derive(Debug, Clone, Copy)]
pub struct WindowedEvidence {
    /// Nível de CI em que a evidência foi produzida.
    pub ci_tier: CiTier,
    /// Luminância média observada.
    pub mean_luma: f64,
    /// SSIM médio janela/canal observado (média não ponderada por área).
    pub ssim: f64,
    /// Pior SSIM bloco×canal observado.
    pub worst_block_ssim: f64,
    /// Origem `(x, y)` do pior bloco, em pixels.
    pub worst_block: (u32, u32),
    /// Canal do pior bloco: 0=R, 1=G, 2=B, 3=A.
    pub worst_channel: usize,
    /// SSIM médio por canal RGBA (não ponderado por área).
    pub channel_ssim: [f64; 4],
}

impl From<WindowedEvidence> for Evidence {
    fn from(detailed: WindowedEvidence) -> Self {
        Self {
            ci_tier: detailed.ci_tier,
            mean_luma: detailed.mean_luma,
            ssim: detailed.ssim,
        }
    }
}

/// Limiar válido: finito e em `[0, 1]`. NaN/inf/fora do intervalo nunca
/// aprova — comparação com NaN é sempre falsa e `-inf` aprovaria qualquer
/// frame, então a validação é explícita e anterior a qualquer métrica.
fn valid_threshold(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn threshold_failure(metric: &'static str, value: f64) -> GateFailure {
    GateFailure {
        metric,
        value,
        // Limite do intervalo violado (NaN cai no piso).
        threshold: if value > 1.0 { 1.0 } else { 0.0 },
    }
}

fn validate_thresholds(thresholds: &GateThresholds) -> Result<(), GateFailure> {
    for (metric, value) in [
        ("min_mean_luma", thresholds.min_mean_luma),
        ("min_ssim", thresholds.min_ssim),
        ("min_worst_block_ssim", thresholds.min_worst_block_ssim),
    ] {
        if !valid_threshold(value) {
            return Err(threshold_failure(metric, value));
        }
    }
    Ok(())
}

/// Avalia frame contra baseline com limiares v2. Frame preto, SSIM médio
/// baixo ou pior bloco baixo reprova nomeando a métrica (`black_frame`,
/// `ssim`, `ssim_worst_block` ou `dimension`).
///
/// Fail-closed: limiar não-finito ou fora de `[0, 1]` — mesmo construído
/// direto em [`GateThresholds`], sem passar pelo baseline — reprova antes
/// de qualquer métrica, com `metric` igual ao nome do limiar inválido.
///
/// # Errors
/// [`GateFailure`] com a métrica divergente ou o limiar inválido.
pub fn evaluate_windowed(
    frame: &Rgba8Frame,
    baseline: &Rgba8Frame,
    thresholds: GateThresholds,
) -> Result<WindowedEvidence, GateFailure> {
    evaluate_windowed_cancellable(frame, baseline, thresholds, &mut || true)
}

/// Como [`evaluate_windowed`], mas com checkpoint cooperativo antes da
/// luminância média e dentro do SSIM (por linha de blocos): retornar
/// `false` interrompe com [`GateFailure`] métrica `cancelled`, sem
/// evidência parcial — cancelamento nunca vira aprovação nem reprovação
/// do gate. Sem cancelamento, o resultado é idêntico ao de
/// [`evaluate_windowed`].
///
/// # Errors
/// [`GateFailure`] com a métrica divergente, o limiar inválido ou
/// `cancelled` se o checkpoint interromper.
pub fn evaluate_windowed_cancellable(
    frame: &Rgba8Frame,
    baseline: &Rgba8Frame,
    thresholds: GateThresholds,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<WindowedEvidence, GateFailure> {
    validate_thresholds(&thresholds)?;
    if !checkpoint() {
        return Err(GateFailure {
            metric: "cancelled",
            value: 0.0,
            threshold: 0.0,
        });
    }
    if !frame.is_well_formed() || !baseline.is_well_formed() {
        return Err(GateFailure {
            metric: "dimension",
            value: frame.pixels.len() as f64,
            threshold: frame.expected_len().unwrap_or(usize::MAX) as f64,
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
    let report = ssim_windowed_cancellable(frame, baseline, checkpoint)?;
    if report.mean_ssim < thresholds.min_ssim {
        return Err(GateFailure {
            metric: "ssim",
            value: report.mean_ssim,
            threshold: thresholds.min_ssim,
        });
    }
    if report.worst_block_ssim < thresholds.min_worst_block_ssim {
        return Err(GateFailure {
            metric: "ssim_worst_block",
            value: report.worst_block_ssim,
            threshold: thresholds.min_worst_block_ssim,
        });
    }
    Ok(WindowedEvidence {
        ci_tier: CiTier::Cpu,
        mean_luma,
        ssim: report.mean_ssim,
        worst_block_ssim: report.worst_block_ssim,
        worst_block: report.worst_block,
        worst_channel: report.worst_channel,
        channel_ssim: report.channel_ssim,
    })
}

/// Avalia frame contra baseline (limiares v1; pior bloco herda `min_ssim`).
/// Mesma validação fail-closed de [`evaluate_windowed`]: limiar não-finito
/// ou fora de `[0, 1]` reprova nomeando o limiar, nunca aprova.
///
/// # Errors
/// [`GateFailure`] com a métrica divergente ou o limiar inválido.
pub fn evaluate(
    frame: &Rgba8Frame,
    baseline: &Rgba8Frame,
    thresholds: Thresholds,
) -> Result<Evidence, GateFailure> {
    Ok(Evidence::from(evaluate_windowed(
        frame,
        baseline,
        GateThresholds::from(thresholds),
    )?))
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

fn baseline_failure() -> GateFailure {
    GateFailure {
        metric: "baseline",
        value: 0.0,
        threshold: 0.0,
    }
}

/// Valor de limiar do baseline: só aceita finito em `[0, 1]`. `inf`,
/// `-inf` e `NaN` parseiam como `f64`, então a faixa é checada aqui —
/// baseline adulterado nunca vira aprovação automática.
fn parse_threshold(value: &str) -> Result<f64, GateFailure> {
    match value.parse::<f64>() {
        Ok(parsed) if valid_threshold(parsed) => Ok(parsed),
        _ => Err(baseline_failure()),
    }
}

/// Parseia o baseline versionado (chave=valor), sem atualização automática.
/// Fail-closed: chave duplicada, limiar ausente, não-finito ou fora de
/// `[0, 1]` reprova — a última ocorrência nunca sobrescreve a anterior.
///
/// # Errors
/// [`GateFailure`] métrica `baseline` em arquivo inválido.
pub fn parse_baseline(text: &str) -> Result<Thresholds, GateFailure> {
    let (mut min_mean_luma, mut min_ssim, mut ci_tier_seen) = (None, None, false);
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let Some((key, value)) = line.split_once('=') else {
            return Err(baseline_failure());
        };
        match key {
            "min_mean_luma" if min_mean_luma.is_none() => {
                min_mean_luma = Some(parse_threshold(value)?);
            }
            "min_ssim" if min_ssim.is_none() => {
                min_ssim = Some(parse_threshold(value)?);
            }
            "ci_tier" if value == "CPU" && !ci_tier_seen => ci_tier_seen = true,
            _ => return Err(baseline_failure()),
        }
    }
    match (min_mean_luma, min_ssim) {
        (Some(min_mean_luma), Some(min_ssim)) => Ok(Thresholds {
            min_mean_luma,
            min_ssim,
        }),
        _ => Err(baseline_failure()),
    }
}

/// Parseia o baseline v2 (chave=valor com `version=2` e
/// `min_worst_block_ssim`), sem atualização automática. Baseline v1 continua
/// em [`parse_baseline`]. Fail-closed como o v1: chave duplicada (inclusive
/// `version`/`ci_tier`), chave desconhecida, limiar ausente, não-finito ou
/// fora de `[0, 1]` reprova.
///
/// # Errors
/// [`GateFailure`] métrica `baseline` em arquivo inválido.
pub fn parse_baseline_v2(text: &str) -> Result<GateThresholds, GateFailure> {
    let (mut min_mean_luma, mut min_ssim, mut min_worst_block_ssim) = (None, None, None);
    let (mut version_seen, mut ci_tier_seen) = (false, false);
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let Some((key, value)) = line.split_once('=') else {
            return Err(baseline_failure());
        };
        match key {
            "version" if value == "2" && !version_seen => version_seen = true,
            "min_mean_luma" if min_mean_luma.is_none() => {
                min_mean_luma = Some(parse_threshold(value)?);
            }
            "min_ssim" if min_ssim.is_none() => {
                min_ssim = Some(parse_threshold(value)?);
            }
            "min_worst_block_ssim" if min_worst_block_ssim.is_none() => {
                min_worst_block_ssim = Some(parse_threshold(value)?);
            }
            "ci_tier" if value == "CPU" && !ci_tier_seen => ci_tier_seen = true,
            _ => return Err(baseline_failure()),
        }
    }
    match (version_seen, min_mean_luma, min_ssim, min_worst_block_ssim) {
        (true, Some(min_mean_luma), Some(min_ssim), Some(min_worst_block_ssim)) => {
            Ok(GateThresholds {
                min_mean_luma,
                min_ssim,
                min_worst_block_ssim,
            })
        }
        _ => Err(baseline_failure()),
    }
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
