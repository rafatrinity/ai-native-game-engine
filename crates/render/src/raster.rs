//! Rasterização CPU mínima e determinística (fatia 3 da #70).
//!
//! Projeção ortográfica sobre o plano XY: `x` cresce para a direita, `y`
//! cresce para cima (linha 0 do frame é o topo), `z` é ignorado. Cada corpo
//! vira o retângulo AABB `centro ± meia-extensões` nos eixos x/y; um pixel é
//! pintado quando seu centro cai dentro do retângulo (bordas inclusivas).
//! Corpos são pintados na ordem de entrada — o último fica por cima — sem
//! ordenação implícita: quem chama decide a ordem, o resultado é função pura
//! da entrada. Sem GPU, sem antialiasing, sem sombreamento: é o produtor de
//! frames do gate visual em CI CPU, não um renderer de jogo.
//!
//! Fatia da #48: produtor CPU dos passes de debug
//! ([`rasterize_debug_ortho`]) — color/albedo/normal/depth do mesmo
//! snapshot, com depth test pela face frontal (`z + half_extents[2]`,
//! câmera em `+z`), para o tier CPU não depender do backend Vulkan
//! (fatia 3 da #11) só para diagnosticar. LPIPS continua fora: exige
//! modelo pinado, que ainda não existe neste repo.

use crate::png::MAX_PNG_DIMENSION;
use crate::Rgba8Frame;

/// Tipo do corpo para cor fixa da rasterização.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotBodyKind {
    /// Corpo dinâmico (laranja).
    Dynamic,
    /// Corpo estático (cinza).
    Static,
}

/// Corpo de um snapshot: posição e meia-extensões em metros.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapshotBody {
    /// Centro do corpo `[x, y, z]` em metros (`z` ignorado na projeção).
    pub position: [f64; 3],
    /// Meia-extensões AABB `[x, y, z]` em metros, finitas e `>= 0`.
    pub half_extents: [f64; 3],
    /// Dinâmico ou estático (define a cor).
    pub kind: SnapshotBodyKind,
}

/// Vista ortográfica: dimensões do frame, escala e centro do mundo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrthoView {
    /// Largura do frame em pixels (`> 0`).
    pub width: u32,
    /// Altura do frame em pixels (`> 0`).
    pub height: u32,
    /// Escala em pixels por metro, finita e `> 0`.
    pub pixels_per_meter: f64,
    /// Centro do mundo `[x, y]` projetado no centro do frame.
    pub center: [f64; 2],
}

/// Vista dos passes de debug CPU: a vista ortográfica mais o intervalo
/// de profundidade que o pass `depth` codifica em cinza.
///
/// A câmera fica em `+z` olhando para `-z`: `depth_near_z` é o plano
/// próximo (maior `z`) e `depth_far_z` o distante (menor `z`), logo
/// `depth_near_z > depth_far_z`, ambos finitos. Face frontal fora do
/// intervalo é grampeada na codificação (perto = 255, longe = 0); o
/// depth test usa o `z` real, nunca o grampeado.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuDebugView {
    /// Vista ortográfica (dimensões, escala, centro).
    pub view: OrthoView,
    /// Plano próximo em `z` de mundo (perto da câmera, maior `z`).
    pub depth_near_z: f64,
    /// Plano distante em `z` de mundo (menor `z`).
    pub depth_far_z: f64,
}

/// Frames dos passes de debug CPU, todos RGBA8 no tamanho da vista.
///
/// `color` e `albedo` coincidem byte a byte neste produtor: o raster
/// CPU não sombreia, então a cor é o albedo (mesma relação declarada
/// no graph Vulkan, onde albedo é a cor base sem o sombreamento por
/// face). `normal` é a normal da face frontal `(0, 0, 1)` codificada
/// `RGB = (n * 0.5 + 0.5) * 255` = `[128, 128, 255]`, fundo preto.
/// `depth` é cinza (perto claro, fundo preto), como o readback da
/// fatia 2 da #11. Oclusão é por depth test da face frontal, não por
/// ordem de pintura: permutar a entrada não muda frame algum, exceto
/// empate exato de `z` frontal, em que o último corpo vence
/// (determinístico).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuDebugFrames {
    /// Cor (sem sombreamento neste produtor).
    pub color: Rgba8Frame,
    /// Albedo (cor base; igual a `color` sem sombreamento).
    pub albedo: Rgba8Frame,
    /// Normal da face frontal codificada, fundo preto.
    pub normal: Rgba8Frame,
    /// Profundidade em cinza (perto claro), fundo preto.
    pub depth: Rgba8Frame,
}

/// Normal da face frontal codificada `(0, 0, 1)`.
pub const FRONT_NORMAL_RGBA: [u8; 4] = [128, 128, 255, 255];
/// Fundo dos passes normal/depth (preto opaco, como no graph Vulkan).
pub const DEBUG_BACKGROUND_RGBA: [u8; 4] = [0, 0, 0, 255];

/// Cor de fundo (azul-marinho opaco).
pub const BACKGROUND_RGBA: [u8; 4] = [16, 24, 40, 255];
/// Cor de corpo dinâmico (laranja opaco).
pub const DYNAMIC_RGBA: [u8; 4] = [240, 140, 40, 255];
/// Cor de corpo estático (cinza opaco).
pub const STATIC_RGBA: [u8; 4] = [140, 150, 160, 255];

/// Falha de rasterização, sem panic e sem frame parcial.
#[derive(Debug, Clone, PartialEq)]
pub enum RasterError {
    /// Dimensões zero ou buffer resultante com overflow.
    InvalidDimensions {
        /// Largura pedida.
        width: u32,
        /// Altura pedida.
        height: u32,
    },
    /// Escala ou centro não-finito, ou escala `<= 0`.
    InvalidView,
    /// Checkpoint cooperativo pediu interrupção (deadline do chamador);
    /// nenhum frame parcial é devolvido.
    Cancelled,
    /// Corpo com posição/meia-extensão não-finita ou meia-extensão negativa.
    InvalidBody {
        /// Índice do corpo na entrada.
        index: usize,
    },
}

impl std::fmt::Display for RasterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "raster: dimensões inválidas {width}x{height}")
            }
            Self::InvalidView => write!(f, "raster: vista inválida (escala/centro)"),
            Self::Cancelled => write!(f, "raster: cancelado por checkpoint"),
            Self::InvalidBody { index } => write!(f, "raster: corpo {index} inválido"),
        }
    }
}
impl std::error::Error for RasterError {}

/// Valida vista/corpos e devolve o comprimento do buffer RGBA8.
fn validate(
    bodies: &[SnapshotBody],
    view: OrthoView,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<usize, RasterError> {
    // Mesmo teto do PNG (2^31-1 por eixo): frame maior nem codificaria, e
    // rejeitar aqui evita alocação hostil antes do checked_mul do buffer.
    if view.width == 0
        || view.height == 0
        || view.width > MAX_PNG_DIMENSION
        || view.height > MAX_PNG_DIMENSION
    {
        return Err(RasterError::InvalidDimensions {
            width: view.width,
            height: view.height,
        });
    }
    if !view.pixels_per_meter.is_finite()
        || view.pixels_per_meter <= 0.0
        || !view.center[0].is_finite()
        || !view.center[1].is_finite()
    {
        return Err(RasterError::InvalidView);
    }
    for (index, body) in bodies.iter().enumerate() {
        if index % 1024 == 0 && !checkpoint() {
            return Err(RasterError::Cancelled);
        }
        let valid = body.position.iter().all(|v| v.is_finite())
            && body.half_extents.iter().all(|v| v.is_finite() && *v >= 0.0);
        if !valid {
            return Err(RasterError::InvalidBody { index });
        }
    }
    (view.width as usize)
        .checked_mul(view.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(RasterError::InvalidDimensions {
            width: view.width,
            height: view.height,
        })
}

/// Buffer RGBA8 preenchido com uma cor, em blocos canceláveis.
fn filled(
    len: usize,
    color: [u8; 4],
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<Vec<u8>, RasterError> {
    let mut pixels = vec![0u8; len];
    for block in pixels.chunks_mut(256 * 1024) {
        if !checkpoint() {
            return Err(RasterError::Cancelled);
        }
        for chunk in block.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&color);
        }
    }
    Ok(pixels)
}

/// Cor fixa do corpo pelo tipo.
fn body_color(body: &SnapshotBody) -> [u8; 4] {
    match body.kind {
        SnapshotBodyKind::Dynamic => DYNAMIC_RGBA,
        SnapshotBodyKind::Static => STATIC_RGBA,
    }
}

/// Retângulo AABB do corpo no plano XY: `(min_x, max_x, min_y, max_y)`.
fn body_bounds(body: &SnapshotBody) -> (f64, f64, f64, f64) {
    (
        body.position[0] - body.half_extents[0],
        body.position[0] + body.half_extents[0],
        body.position[1] - body.half_extents[1],
        body.position[1] + body.half_extents[1],
    )
}

/// Rasteriza os corpos na vista ortográfica, produzindo um [`Rgba8Frame`]
/// opaco. Determinístico: mesma entrada, mesmos bytes, em qualquer máquina
/// (só aritmética `f64` de comparação, sem transcendentes).
///
/// # Errors
/// [`RasterError`] em vista/corpo inválido ou dimensão com overflow; nenhum
/// frame parcial é devolvido.
pub fn rasterize_ortho(
    bodies: &[SnapshotBody],
    view: OrthoView,
) -> Result<Rgba8Frame, RasterError> {
    rasterize_ortho_cancellable(bodies, view, &mut || true)
}

/// Como [`rasterize_ortho`], mas consultando `checkpoint` cooperativamente
/// durante o trabalho (preenchimento de fundo em blocos, validação e
/// pintura por corpo/blocos de linhas): retornar `false` interrompe com
/// [`RasterError::Cancelled`], sem frame parcial. É como o chamador impõe
/// deadline sem o núcleo ler relógio — quem decide é o checkpoint. Sem
/// cancelamento, a saída é byte a byte a de [`rasterize_ortho`].
///
/// # Errors
/// [`RasterError`] em vista/corpo inválido, dimensão com overflow ou
/// cancelamento pelo checkpoint.
pub fn rasterize_ortho_cancellable(
    bodies: &[SnapshotBody],
    view: OrthoView,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<Rgba8Frame, RasterError> {
    let len = validate(bodies, view, checkpoint)?;
    let mut pixels = filled(len, BACKGROUND_RGBA, checkpoint)?;
    let (width, height) = (view.width as usize, view.height as usize);
    let scale = view.pixels_per_meter;
    for body in bodies {
        if !checkpoint() {
            return Err(RasterError::Cancelled);
        }
        let color = body_color(body);
        let (min_x, max_x, min_y, max_y) = body_bounds(body);
        for row in 0..height {
            if row % 16 == 0 && !checkpoint() {
                return Err(RasterError::Cancelled);
            }
            // Centro do pixel em coordenadas de mundo (y para cima).
            let world_y = view.center[1] + (height as f64 / 2.0 - row as f64 - 0.5) / scale;
            if world_y < min_y || world_y > max_y {
                continue;
            }
            for col in 0..width {
                let world_x = view.center[0] + (col as f64 + 0.5 - width as f64 / 2.0) / scale;
                if world_x < min_x || world_x > max_x {
                    continue;
                }
                let i = (row * width + col) * 4;
                pixels[i..i + 4].copy_from_slice(&color);
            }
        }
    }
    Ok(Rgba8Frame {
        width: view.width,
        height: view.height,
        pixels,
    })
}

/// Codifica o `z` da face frontal em cinza de depth: perto
/// (`depth_near_z`) = 255, longe (`depth_far_z`) = 0, fora do
/// intervalo grampeado. Só aritmética `f64` básica e arredondamento
/// para o inteiro mais próximo — determinístico entre máquinas.
///
/// Sem overflow: grampeia antes de subtrair (face frontal pode ser
/// `+inf` por `z + meia-extensão` com ambos finitos) e, se alguma
/// diferença ainda transbordar (intervalo finito extremo, ex.
/// `near = f64::MAX`, `far = -f64::MAX`, em que `near - far` é
/// `inf` e `inf / inf` seria NaN), normaliza com os termos
/// divididos por 2 — escala exata em binário, diferenças finitas e
/// denominador positivo nesse ramo. Fora dele, a fórmula direta é
/// bit a bit a de antes.
fn depth_gray(front_z: f64, view: CpuDebugView) -> [u8; 4] {
    let clamped = front_z.clamp(view.depth_far_z, view.depth_near_z);
    let numerator = clamped - view.depth_far_z;
    let denominator = view.depth_near_z - view.depth_far_z;
    let t = if numerator.is_finite() && denominator.is_finite() {
        numerator / denominator
    } else {
        let scaled_numerator = clamped / 2.0 - view.depth_far_z / 2.0;
        let scaled_denominator = view.depth_near_z / 2.0 - view.depth_far_z / 2.0;
        scaled_numerator / scaled_denominator
    };
    let t = t.clamp(0.0, 1.0);
    let gray = (t * 255.0).round() as u8;
    [gray, gray, gray, 255]
}

/// Produz os passes de debug CPU (color/albedo/normal/depth) do
/// snapshot, com depth test pela face frontal. Determinístico: mesma
/// entrada, mesmos bytes, em qualquer máquina.
///
/// # Errors
/// [`RasterError`] em vista/corpo inválido, intervalo de profundidade
/// inválido (`InvalidView`: não-finito ou `depth_near_z <=
/// depth_far_z`) ou dimensão com overflow; nenhum frame parcial é
/// devolvido.
pub fn rasterize_debug_ortho(
    bodies: &[SnapshotBody],
    view: CpuDebugView,
) -> Result<CpuDebugFrames, RasterError> {
    rasterize_debug_ortho_cancellable(bodies, view, &mut || true)
}

/// Como [`rasterize_debug_ortho`], mas consultando `checkpoint`
/// cooperativamente (validação, preenchimentos e pintura por
/// corpo/blocos de linhas): retornar `false` interrompe com
/// [`RasterError::Cancelled`], sem frames parciais. Sem cancelamento,
/// a saída é byte a byte a de [`rasterize_debug_ortho`].
///
/// # Errors
/// [`RasterError`] em vista/corpo/intervalo inválido, dimensão com
/// overflow ou cancelamento pelo checkpoint.
pub fn rasterize_debug_ortho_cancellable(
    bodies: &[SnapshotBody],
    view: CpuDebugView,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<CpuDebugFrames, RasterError> {
    if !view.depth_near_z.is_finite()
        || !view.depth_far_z.is_finite()
        || view.depth_near_z <= view.depth_far_z
    {
        return Err(RasterError::InvalidView);
    }
    let ortho = view.view;
    let len = validate(bodies, ortho, checkpoint)?;
    let mut color = filled(len, BACKGROUND_RGBA, checkpoint)?;
    let mut normal = filled(len, DEBUG_BACKGROUND_RGBA, checkpoint)?;
    let mut depth = filled(len, DEBUG_BACKGROUND_RGBA, checkpoint)?;
    // `z` frontal vencedor por pixel; fundo é -inf (nenhum corpo).
    let pixel_count = len / 4;
    let mut best_z = vec![f64::NEG_INFINITY; pixel_count];
    let (width, height) = (ortho.width as usize, ortho.height as usize);
    let scale = ortho.pixels_per_meter;
    for body in bodies {
        if !checkpoint() {
            return Err(RasterError::Cancelled);
        }
        let body_rgba = body_color(body);
        let front_z = body.position[2] + body.half_extents[2];
        let depth_rgba = depth_gray(front_z, view);
        let (min_x, max_x, min_y, max_y) = body_bounds(body);
        for row in 0..height {
            if row % 16 == 0 && !checkpoint() {
                return Err(RasterError::Cancelled);
            }
            let world_y = ortho.center[1] + (height as f64 / 2.0 - row as f64 - 0.5) / scale;
            if world_y < min_y || world_y > max_y {
                continue;
            }
            for col in 0..width {
                let world_x = ortho.center[0] + (col as f64 + 0.5 - width as f64 / 2.0) / scale;
                if world_x < min_x || world_x > max_x {
                    continue;
                }
                let pixel = row * width + col;
                // Depth test: só vence quem está mais perto da câmera
                // (+z); empate exato fica com o último corpo.
                if front_z < best_z[pixel] {
                    continue;
                }
                best_z[pixel] = front_z;
                let i = pixel * 4;
                color[i..i + 4].copy_from_slice(&body_rgba);
                normal[i..i + 4].copy_from_slice(&FRONT_NORMAL_RGBA);
                depth[i..i + 4].copy_from_slice(&depth_rgba);
            }
        }
    }
    let frame = |pixels: Vec<u8>| Rgba8Frame {
        width: ortho.width,
        height: ortho.height,
        pixels,
    };
    Ok(CpuDebugFrames {
        albedo: frame(color.clone()),
        color: frame(color),
        normal: frame(normal),
        depth: frame(depth),
    })
}
