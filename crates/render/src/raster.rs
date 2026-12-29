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
    let len = (view.width as usize)
        .checked_mul(view.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(RasterError::InvalidDimensions {
            width: view.width,
            height: view.height,
        })?;
    let mut pixels = vec![0u8; len];
    for block in pixels.chunks_mut(256 * 1024) {
        if !checkpoint() {
            return Err(RasterError::Cancelled);
        }
        for chunk in block.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&BACKGROUND_RGBA);
        }
    }
    let (width, height) = (view.width as usize, view.height as usize);
    let scale = view.pixels_per_meter;
    for body in bodies {
        if !checkpoint() {
            return Err(RasterError::Cancelled);
        }
        let color = match body.kind {
            SnapshotBodyKind::Dynamic => DYNAMIC_RGBA,
            SnapshotBodyKind::Static => STATIC_RGBA,
        };
        let (min_x, max_x) = (
            body.position[0] - body.half_extents[0],
            body.position[0] + body.half_extents[0],
        );
        let (min_y, max_y) = (
            body.position[1] - body.half_extents[1],
            body.position[1] + body.half_extents[1],
        );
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
