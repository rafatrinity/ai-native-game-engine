//! Raster CPU de malhas glTF importadas com sombreamento PBR por
//! fatores (fatia 1 da #127, integração vertical gráfica).
//!
//! Consome o [`ImportedAsset`] do `engine-assets` (geometria
//! triangular e materiais metallic-roughness) com o [`Transform`] da
//! entidade da cena e produz um frame ortográfico determinístico:
//! depth test por pixel (pose da câmera em [`MeshView`]; identidade =
//! câmera em `+z` olhando `-z`), backface culling respeitando
//! `doubleSided`, normais interpoladas com inversa-transposta sob
//! escala não-uniforme (fallback: normal da face) e sombreamento PBR por
//! fatores e texturas PNG/JPEG amostradas (fatia 2 da #135, JPEG na fatia 10 da #151: baseColor,
//! metallicRoughness, emissive e occlusion com UV0 interpolado,
//! nearest/bilinear e wrap do sampler; difuso Lambert escalado por
//! `1 - metallic`, especular GGX simplificado, `alphaMode`
//! opaque/mask/blend, blend ordenado por profundidade sem escrever
//! depth). Luz direcional fixa declarada em [`MESH_LIGHT_DIR`].
//!
//! Normal mapping tangente-espaço (fatia 3 da #137): TBN por vértice
//! com handedness, `scale` do slot, RGB linear. Fora desta fatia
//! (explícito, nunca silencioso): `texCoord != 0`, KTX2,
//! normal map sem TANGENT/UV0 — geram warning em
//! [`MeshRender::warnings`] e sombreiam só pelos fatores nesses
//! slots —, mipmaps, sombras e nós do
//! documento glTF (todas as malhas do asset são desenhadas com o
//! transform da entidade).

use std::rc::Rc;

use engine_assets::{
    AlphaMode, AnimationInterpolation, AnimationPath, CameraProjection, DecodedImage, FilterMode,
    ImportedAsset, PbrMaterial, PunctualLight, PunctualLightKind, Sampler, TextureImage,
    TextureRef, WrapMode, MAX_MORPH_TARGETS,
};
use engine_scene::AffineTransform;

use crate::png::MAX_PNG_DIMENSION;
use crate::raster::{OrthoView, BACKGROUND_RGBA};
use crate::Rgba8Frame;

/// Direção da luz direcional fixa (da superfície para a luz),
/// normalizada no uso. Declarada para o frame ser reproduzível e o
/// sombreamento auditável; usada só sem luz declarada na cena (fatia 7 da #145).
pub const MESH_LIGHT_DIR: [f64; 3] = [-0.45, 0.75, 0.65];

/// Teto de triângulos por frame (protege contra asset hostil forçando
/// trabalho ilimitado no tier CPU).
pub const MAX_MESH_TRIANGLES: usize = 2_000_000;

/// Teto de pixels do frame CPU (mesmo do `render_capture`): frame
/// RGBA8 + depth `f64` acima disso reprova antes de alocar.
pub const MAX_MESH_PIXELS: usize = 8_388_608;

/// Resolução (quadrada) dos shadow maps CPU compartilhados com o
/// caminho PBR por fragmento (fatia 18 da #167).
pub const MESH_SHADOW_RESOLUTION: usize = 256;

/// Teto de pixels de textura somados por cena PBR GPU (64 MiB em
/// RGBA8): acima disso a preparação reprova antes de qualquer upload.
pub const MAX_MESH_PBR_TEXTURE_PIXELS: u64 = 16_777_216;

/// Maior dimensão de textura aceita no upload GPU (limite padrão de
/// textura 2D do wgpu).
pub const MAX_MESH_PBR_TEXTURE_DIMENSION: u32 = 8192;

/// Vista de malha: ortográfica + pose da câmera. A orientação gira o
/// mundo para o espaço da câmera (`R⁻¹·(p − posição)`); identidade =
/// câmera em `+z` olhando `-z`, `x` direita, `y` cima. `view.center`
/// é o centro em espaço de câmera projetado no centro do frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshView {
    /// Dimensões/escala/centro ortográficos.
    pub view: OrthoView,
    /// Posição da câmera no mundo, finita.
    pub camera_position: [f64; 3],
    /// Orientação da câmera, quaternion `[x, y, z, w]` não-nulo.
    pub camera_rotation: [f64; 4],
}

/// Vista perspectiva: FOV vertical + near/far + pose da câmera.
/// Câmera olha `-z` no seu espaço; visível é `near <= -z <= far`,
/// com clipping determinístico e interpolação perspective-correct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshPerspectiveView {
    /// Largura do frame.
    pub width: u32,
    /// Altura do frame.
    pub height: u32,
    /// FOV vertical em graus, em `(0, 180)`.
    pub fov_deg: f64,
    /// Plano próximo, `> 0`.
    pub near: f64,
    /// Plano distante, `> near`.
    pub far: f64,
    /// Posição da câmera no mundo, finita.
    pub camera_position: [f64; 3],
    /// Orientação da câmera, quaternion `[x, y, z, w]` não-nulo.
    pub camera_rotation: [f64; 4],
}

/// Vista resolvida de uma câmera glTF (fatia 15 da #161): pose de
/// mundo + projeção declarada, pronta para
/// [`render_meshes_camera_view`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MeshCameraView {
    /// Ortográfica: semi-extensões positivas conforme glTF 2.0.
    Orthographic {
        /// Largura do frame.
        width: u32,
        /// Altura do frame.
        height: u32,
        /// Semi-largura em metros de mundo, `> 0`.
        xmag: f64,
        /// Semi-altura em metros de mundo, `> 0`.
        ymag: f64,
        /// Plano próximo `>= 0`.
        near: f64,
        /// Plano distante `> near`.
        far: f64,
        /// Posição da câmera no mundo.
        camera_position: [f64; 3],
        /// Orientação quaternion `[x, y, z, w]`.
        camera_rotation: [f64; 4],
    },
    /// Perspectiva: FOV vertical em radianos.
    Perspective {
        /// Largura do frame.
        width: u32,
        /// Altura do frame.
        height: u32,
        /// FOV vertical em radianos `(0, π)`.
        yfov_rad: f64,
        /// Aspecto declarado; `None` usa o aspecto do frame.
        aspect_ratio: Option<f64>,
        /// Plano próximo `> 0`.
        near: f64,
        /// Plano distante opcional; `None` sem clipping distante.
        far: Option<f64>,
        /// Posição da câmera no mundo.
        camera_position: [f64; 3],
        /// Orientação quaternion `[x, y, z, w]`.
        camera_rotation: [f64; 4],
    },
}

impl MeshCameraView {
    /// Converte para a vista perspectiva do backend Vulkan PBR
    /// (fatia 19 da #169). `None` quando a câmera é ortográfica,
    /// não declara `far` finito ou declara aspecto diferente do
    /// frame — o chamador reprova estruturado, sem inventar vista
    /// nem mudar o enquadramento em silêncio.
    #[must_use]
    pub fn perspective_view(&self) -> Option<MeshPerspectiveView> {
        match *self {
            Self::Perspective {
                width,
                height,
                yfov_rad,
                aspect_ratio,
                near,
                far: Some(far),
                camera_position,
                camera_rotation,
            } if height > 0
                && aspect_ratio.is_none_or(|aspect| {
                    (aspect - f64::from(width) / f64::from(height)).abs() <= 1e-9
                }) =>
            {
                Some(MeshPerspectiveView {
                    width,
                    height,
                    fov_deg: yfov_rad.to_degrees(),
                    near,
                    far,
                    camera_position,
                    camera_rotation,
                })
            }
            _ => None,
        }
    }
}

/// Tipo de luz de cena (espelha IR v1, sem depender do schema).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshLightKind {
    /// Direcional: direção de emissão.
    Directional,
    /// Pontual: posição + atenuação.
    Point,
    /// Spot: posição, direção e cone.
    Spot,
}
/// Luz de cena em pose de mundo. Direção é a de emissão (local `-z`
/// da entidade); cor linear RGB; `range`/`angle_deg` conforme IR.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshLight {
    /// Tipo.
    pub kind: MeshLightKind,
    /// Posição de mundo (point/spot).
    pub position: [f64; 3],
    /// Direção de emissão de mundo (directional/spot).
    pub direction: [f64; 3],
    /// Cor linear RGB não-negativa.
    pub color: [f64; 3],
    /// Intensidade não-negativa.
    pub intensity: f64,
    /// Alcance em metros (point/spot).
    pub range: Option<f64>,
    /// Ângulo total do cone em graus (spot; default 45).
    pub angle_deg: Option<f64>,
    /// Ângulo total interno do cone em graus (spot glTF, fatia 16
    /// da #163); `None` = falloff legado a partir de `angle_deg / 2`.
    pub inner_angle_deg: Option<f64>,
    /// Shadow map CPU (direcional/spot); point gera warning.
    pub cast_shadow: bool,
}
/// Teto de luzes por frame CPU.
pub const MAX_MESH_LIGHTS: usize = 64;

/// Animação selecionada para um draw: índice em `asset.animations`
/// e tempo em segundos (clampado ao intervalo dos samplers).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshAnimation {
    /// Índice da animação no asset.
    pub index: usize,
    /// Tempo em segundos, finito e >= 0.
    pub time_seconds: f64,
}

/// Uma malha importada posicionada pelo transform da entidade.
#[derive(Debug, Clone, Copy)]
pub struct MeshDraw<'a> {
    /// Asset importado (todas as malhas/primitivas são desenhadas).
    pub asset: &'a ImportedAsset,
    /// Transform afim de mundo da entidade (hierarquia composta).
    pub transform: AffineTransform,
    /// Animação aplicada à hierarquia/skinning; `None` = pose de repouso.
    pub animation: Option<MeshAnimation>,
}

/// Frame produzido + contagem e warnings explícitos.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshRender {
    /// Frame RGBA8 opaco no tamanho da vista.
    pub frame: Rgba8Frame,
    /// Triângulos que passaram no culling e foram rasterizados.
    pub triangles_drawn: usize,
    /// Limitações aplicadas (ex.: textura declarada não amostrada).
    pub warnings: Vec<String>,
}

/// Falha de render de malha, sem panic e sem frame parcial.
#[derive(Debug, Clone, PartialEq)]
pub enum MeshRenderError {
    /// Dimensões zero/acima do teto ou buffer com overflow.
    InvalidDimensions {
        /// Largura pedida.
        width: u32,
        /// Altura pedida.
        height: u32,
    },
    /// Escala/centro da vista inválidos.
    InvalidView,
    /// Draw inválido (transform/geometria/material fora do contrato).
    InvalidDraw {
        /// Índice do draw na entrada.
        index: usize,
        /// Motivo factual.
        reason: String,
    },
    /// Triângulos acima de [`MAX_MESH_TRIANGLES`].
    TooManyTriangles {
        /// Contagem declarada.
        count: usize,
    },
    /// Textura de material acima da dimensão máxima de upload GPU
    /// (fatia 18 da #167).
    InvalidTexture {
        /// Largura declarada.
        width: u32,
        /// Altura declarada.
        height: u32,
    },
    /// Pixels de textura somados acima de
    /// [`MAX_MESH_PBR_TEXTURE_PIXELS`] (fatia 18 da #167).
    TooManyTexturePixels {
        /// Total de pixels declarado.
        pixels: u64,
    },
}

impl std::fmt::Display for MeshRenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "mesh render: dimensões inválidas {width}x{height}")
            }
            Self::InvalidView => write!(f, "mesh render: vista inválida (escala/centro)"),
            Self::InvalidDraw { index, reason } => {
                write!(f, "mesh render: draw {index} inválido: {reason}")
            }
            Self::TooManyTriangles { count } => {
                write!(f, "mesh render: {count} triângulos acima do teto")
            }
            Self::InvalidTexture { width, height } => {
                write!(f, "mesh render: textura {width}x{height} acima do teto GPU")
            }
            Self::TooManyTexturePixels { pixels } => {
                write!(f, "mesh render: {pixels} pixels de textura acima do teto")
            }
        }
    }
}
impl std::error::Error for MeshRenderError {}

type V3 = [f64; 3];

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalize(a: V3) -> Option<V3> {
    let len = dot(a, a).sqrt();
    if len.is_finite() && len > 0.0 {
        Some(scale(a, 1.0 / len))
    } else {
        None
    }
}

/// Rotaciona `v` pelo quaternion `[x, y, z, w]` (normalizado no uso).
fn rotate(q: [f64; 4], v: V3) -> V3 {
    let [x, y, z, w] = q;
    let u = [x, y, z];
    // v' = v + 2 * cross(u, cross(u, v) + w*v)
    add(v, scale(cross(u, add(cross(u, v), scale(v, w))), 2.0))
}

fn transform_normal(t: &AffineTransform, n: [f32; 3]) -> V3 {
    normalize(t.transform_normal(n.map(f64::from))).unwrap_or([0.0, 0.0, 1.0])
}

/// Mundo -> espaço de câmera: `R⁻¹·(p − posição)` (quaternion unitário).
fn to_camera(camera_position: V3, inv_rotation: [f64; 4], p: V3) -> V3 {
    rotate(inv_rotation, sub(p, camera_position))
}

/// Instância resolvida: mesh + transform de mundo + matrizes de junta
/// (vazias sem skin) + pesos morph resolvidos (default da mesh,
/// override do nó ou canal `weights` amostrado; fatia 14 da #159).
struct Instance {
    mesh: usize,
    transform: AffineTransform,
    joint_matrices: Vec<AffineTransform>,
    morph_weights: Vec<f64>,
}

/// Número de morph targets da mesh (0 sem morph/sem primitivas;
/// consistência entre primitivas é validada em `validate_draw`).
fn mesh_morph_target_count(asset: &ImportedAsset, mesh: usize) -> usize {
    asset
        .meshes
        .get(mesh)
        .and_then(|mesh| mesh.primitives.first())
        .map_or(0, |primitive| primitive.morph_targets.len())
}

/// Pesos morph default da mesh como `f64` (zeros sem declaração).
fn default_morph_weights(asset: &ImportedAsset, mesh: usize) -> Vec<f64> {
    let count = mesh_morph_target_count(asset, mesh);
    match asset.meshes.get(mesh) {
        Some(mesh) if mesh.morph_weights.len() == count => {
            mesh.morph_weights.iter().map(|w| f64::from(*w)).collect()
        }
        _ => vec![0.0; count],
    }
}

fn trs_affine(
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
) -> Option<AffineTransform> {
    let len = rotation.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !translation.iter().chain(&scale).all(|v| v.is_finite()) || !len.is_finite() || len <= 0.0 {
        return None;
    }
    let [x, y, z, w] = rotation.map(|v| v / len);
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let mut matrix = [[0.0; 4]; 3];
    for i in 0..3 {
        for j in 0..3 {
            matrix[i][j] = r[i][j] * scale[j];
        }
        matrix[i][3] = translation[i];
    }
    let affine = AffineTransform { matrix };
    affine.is_valid().then_some(affine)
}

fn slerp(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
    let dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let (b, dot) = if dot < 0.0 {
        (b.map(|v| -v), -dot)
    } else {
        (b, dot)
    };
    if dot > 0.9995 {
        let out: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x + t * (y - x)).collect();
        let len = out.iter().map(|v| v * v).sum::<f64>().sqrt();
        return [out[0] / len, out[1] / len, out[2] / len, out[3] / len];
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin = theta.sin();
    let wa = ((1.0 - t) * theta).sin() / sin;
    let wb = (t * theta).sin() / sin;
    [
        wa * a[0] + wb * b[0],
        wa * a[1] + wb * b[1],
        wa * a[2] + wb * b[2],
        wa * a[3] + wb * b[3],
    ]
}

/// Amostra um sampler no tempo (clamp nas pontas). `None` = dados inválidos.
fn sample_sampler(
    sampler: &engine_assets::AnimationSampler,
    time: f64,
    rotation: bool,
) -> Option<[f64; 4]> {
    if sampler.times.is_empty()
        || !(3..=4).contains(&sampler.components)
        || sampler.times.iter().any(|t| !t.is_finite() || *t < 0.0)
        || sampler.times.windows(2).any(|w| w[1] <= w[0])
        || sampler.values.iter().flatten().any(|v| !v.is_finite())
    {
        return None;
    }
    let expected = if sampler.interpolation == AnimationInterpolation::CubicSpline {
        sampler.times.len() * 3
    } else {
        sampler.times.len()
    };
    if sampler.values.len() != expected {
        return None;
    }
    let value_at = |key: usize| -> [f64; 4] {
        let raw = if sampler.interpolation == AnimationInterpolation::CubicSpline {
            sampler.values[key * 3 + 1]
        } else {
            sampler.values[key]
        };
        raw.map(f64::from)
    };
    let finish = |value: [f64; 4]| {
        if rotation {
            normalize_quaternion(value)
        } else {
            Some(value)
        }
    };
    if time <= f64::from(sampler.times[0]) {
        return finish(value_at(0));
    }
    let last = sampler.times.len() - 1;
    if time >= f64::from(sampler.times[last]) {
        return finish(value_at(last));
    }
    let upper = sampler.times.partition_point(|t| f64::from(*t) <= time);
    let (i0, i1) = (upper - 1, upper);
    let (t0, t1) = (f64::from(sampler.times[i0]), f64::from(sampler.times[i1]));
    let t = (time - t0) / (t1 - t0);
    match sampler.interpolation {
        AnimationInterpolation::Step => finish(value_at(i0)),
        AnimationInterpolation::Linear => {
            let (a, b) = (value_at(i0), value_at(i1));
            if rotation {
                Some(slerp(normalize_quaternion(a)?, normalize_quaternion(b)?, t))
            } else {
                Some([0, 1, 2, 3].map(|i| a[i] + t * (b[i] - a[i])))
            }
        }
        AnimationInterpolation::CubicSpline => {
            // Hermite: valor + tangentes escaladas pelo dt do segmento.
            let dt = t1 - t0;
            let p0 = sampler.values[i0 * 3 + 1].map(f64::from);
            let m0 = sampler.values[i0 * 3 + 2].map(f64::from);
            let p1 = sampler.values[i1 * 3 + 1].map(f64::from);
            let m1 = sampler.values[i1 * 3].map(f64::from);
            let (t2, t3) = (t * t, t * t * t);
            let mut out = [0.0; 4];
            for i in 0..4 {
                out[i] = (2.0 * t3 - 3.0 * t2 + 1.0) * p0[i]
                    + (t3 - 2.0 * t2 + t) * dt * m0[i]
                    + (-2.0 * t3 + 3.0 * t2) * p1[i]
                    + (t3 - t2) * dt * m1[i];
            }
            finish(out)
        }
    }
}

/// Amostra um sampler `weights` no tempo (clamp nas pontas): um
/// escalar por target/keyframe (3x em cubic spline, Hermite por
/// escalar). `None` = dados inválidos para `target_count` targets.
fn sample_weights_sampler(
    sampler: &engine_assets::AnimationSampler,
    time: f64,
    target_count: usize,
) -> Option<Vec<f64>> {
    if target_count == 0
        || sampler.components != target_count
        || !sampler.values.is_empty()
        || sampler.times.is_empty()
        || sampler.times.iter().any(|t| !t.is_finite() || *t < 0.0)
        || sampler.times.windows(2).any(|w| w[1] <= w[0])
        || sampler.scalar_values.iter().any(|v| !v.is_finite())
    {
        return None;
    }
    let cubic = sampler.interpolation == AnimationInterpolation::CubicSpline;
    let expected = sampler.times.len() * target_count * if cubic { 3 } else { 1 };
    if sampler.scalar_values.len() != expected {
        return None;
    }
    let value_at = |key: usize| -> Vec<f64> {
        let start = if cubic {
            (key * 3 + 1) * target_count
        } else {
            key * target_count
        };
        sampler.scalar_values[start..start + target_count]
            .iter()
            .map(|v| f64::from(*v))
            .collect()
    };
    if time <= f64::from(sampler.times[0]) {
        return Some(value_at(0));
    }
    let last = sampler.times.len() - 1;
    if time >= f64::from(sampler.times[last]) {
        return Some(value_at(last));
    }
    let upper = sampler.times.partition_point(|t| f64::from(*t) <= time);
    let (i0, i1) = (upper - 1, upper);
    let (t0, t1) = (f64::from(sampler.times[i0]), f64::from(sampler.times[i1]));
    let t = (time - t0) / (t1 - t0);
    match sampler.interpolation {
        AnimationInterpolation::Step => Some(value_at(i0)),
        AnimationInterpolation::Linear => {
            let (a, b) = (value_at(i0), value_at(i1));
            Some(a.iter().zip(&b).map(|(a, b)| a + t * (b - a)).collect())
        }
        AnimationInterpolation::CubicSpline => {
            let dt = t1 - t0;
            let (t2, t3) = (t * t, t * t * t);
            let scalar = |key: usize, slot: usize, target: usize| {
                f64::from(sampler.scalar_values[(key * 3 + slot) * target_count + target])
            };
            Some(
                (0..target_count)
                    .map(|target| {
                        (2.0 * t3 - 3.0 * t2 + 1.0) * scalar(i0, 1, target)
                            + (t3 - 2.0 * t2 + t) * dt * scalar(i0, 2, target)
                            + (-2.0 * t3 + 3.0 * t2) * scalar(i1, 1, target)
                            + (t3 - t2) * dt * scalar(i1, 0, target)
                    })
                    .collect(),
            )
        }
    }
}

/// Instâncias do draw com pose (animação opcional) e skinning resolvidos.
/// Sem nós: legado (todas as meshes, sem skin/animação — declarar
/// animação sem nós reprova). Grafo/skin/animação inválidos reprovam.
fn resolve_instances(index: usize, draw: &MeshDraw<'_>) -> Result<Vec<Instance>, MeshRenderError> {
    resolve_draw(index, draw).map(|(instances, _world)| instances)
}

fn resolve_draw(
    index: usize,
    draw: &MeshDraw<'_>,
) -> Result<(Vec<Instance>, Vec<Option<AffineTransform>>), MeshRenderError> {
    let invalid = |reason: &str| MeshRenderError::InvalidDraw {
        index,
        reason: reason.to_owned(),
    };
    let asset = draw.asset;
    if asset.nodes.is_empty() {
        if !asset.scene_roots.is_empty() {
            return Err(invalid("scene_roots sem nós"));
        }
        if draw.animation.is_some() {
            return Err(invalid("animação sem nós"));
        }
        return Ok((
            (0..asset.meshes.len())
                .map(|mesh| Instance {
                    mesh,
                    transform: draw.transform,
                    joint_matrices: Vec::new(),
                    morph_weights: default_morph_weights(asset, mesh),
                })
                .collect(),
            Vec::new(),
        ));
    }
    let mut parent = vec![usize::MAX; asset.nodes.len()];
    for (i, node) in asset.nodes.iter().enumerate() {
        if !(AffineTransform {
            matrix: node.transform,
        })
        .is_valid()
        {
            return Err(invalid("transform de nó inválido"));
        }
        if node.mesh.is_some_and(|m| m >= asset.meshes.len()) {
            return Err(invalid("mesh de nó fora da lista"));
        }
        if node.skin.is_some_and(|s| s >= asset.skins.len()) {
            return Err(invalid("skin de nó fora da lista"));
        }
        if node.camera.is_some_and(|c| c >= asset.cameras.len()) {
            return Err(invalid("câmera de nó fora da lista"));
        }
        if node.light.is_some_and(|l| l >= asset.lights.len()) {
            return Err(invalid("luz de nó fora da lista"));
        }
        if let Some(weights) = &node.morph_weights {
            let target_count = node
                .mesh
                .map_or(0, |mesh| mesh_morph_target_count(asset, mesh));
            if target_count == 0
                || weights.len() != target_count
                || weights.iter().any(|w| !w.is_finite())
            {
                return Err(invalid("weights morph de nó divergentes/inválidos"));
            }
        }
        for child in &node.children {
            if *child >= asset.nodes.len() || parent[*child] != usize::MAX {
                return Err(invalid("filho de nó inválido/duplicado"));
            }
            parent[*child] = i;
        }
    }
    let mut color = vec![0u8; asset.nodes.len()];
    for start in 0..asset.nodes.len() {
        if color[start] != 0 {
            continue;
        }
        let mut stack = vec![(start, false)];
        while let Some((node_index, closing)) = stack.pop() {
            if closing {
                color[node_index] = 2;
                continue;
            }
            if color[node_index] == 1 {
                return Err(invalid("ciclo na hierarquia de nós"));
            }
            if color[node_index] == 2 {
                continue;
            }
            color[node_index] = 1;
            stack.push((node_index, true));
            for child in asset.nodes[node_index].children.iter().rev() {
                stack.push((*child, false));
            }
        }
    }
    // Pose local: repouso ou animação amostrada sobre o TRS.
    let mut locals: Vec<AffineTransform> = asset
        .nodes
        .iter()
        .map(|n| AffineTransform {
            matrix: n.transform,
        })
        .collect();
    // Pesos morph por nó: override do nó ou default da mesh; canal
    // `weights` amostrado substitui os dois.
    let mut node_morph_weights: Vec<Vec<f64>> = asset
        .nodes
        .iter()
        .map(|node| match (&node.morph_weights, node.mesh) {
            (Some(weights), _) => weights.iter().map(|w| f64::from(*w)).collect(),
            (None, Some(mesh)) => default_morph_weights(asset, mesh),
            (None, None) => Vec::new(),
        })
        .collect();
    if let Some(selection) = draw.animation {
        if !selection.time_seconds.is_finite() || selection.time_seconds < 0.0 {
            return Err(invalid("tempo de animação inválido"));
        }
        let animation = asset
            .animations
            .get(selection.index)
            .ok_or_else(|| invalid("animação fora da lista"))?;
        let mut trs: Vec<([f64; 3], [f64; 4], [f64; 3])> = asset
            .nodes
            .iter()
            .map(|n| (n.translation, n.rotation, n.scale))
            .collect();
        let mut channel_targets: Vec<(usize, AnimationPath)> = Vec::new();
        let mut trs_targets = vec![false; asset.nodes.len()];
        for channel in &animation.channels {
            let node = asset
                .nodes
                .get(channel.node)
                .ok_or_else(|| invalid("canal de animação sem nó"))?;
            if channel_targets.contains(&(channel.node, channel.path)) {
                return Err(invalid("canal duplicado para o mesmo nó e path"));
            }
            channel_targets.push((channel.node, channel.path));
            let sampler = animation
                .samplers
                .get(channel.sampler)
                .ok_or_else(|| invalid("canal sem sampler"))?;
            if channel.path == AnimationPath::Weights {
                // `matrix` não bloqueia pesos morph.
                let target_count = node
                    .mesh
                    .map_or(0, |mesh| mesh_morph_target_count(asset, mesh));
                if target_count == 0 {
                    return Err(invalid("canal weights sem mesh morph no nó"));
                }
                node_morph_weights[channel.node] =
                    sample_weights_sampler(sampler, selection.time_seconds, target_count)
                        .ok_or_else(|| invalid("sampler weights inválido"))?;
                continue;
            }
            if node.has_matrix {
                return Err(invalid("animação TRS em nó com matrix"));
            }
            trs_targets[channel.node] = true;
            let expected = if channel.path == AnimationPath::Rotation {
                4
            } else {
                3
            };
            if sampler.components != expected || !sampler.scalar_values.is_empty() {
                return Err(invalid("sampler incompatível com o path"));
            }
            let value = sample_sampler(
                sampler,
                selection.time_seconds,
                channel.path == AnimationPath::Rotation,
            )
            .ok_or_else(|| invalid("sampler de animação inválido"))?;
            match channel.path {
                AnimationPath::Translation => trs[channel.node].0 = [value[0], value[1], value[2]],
                AnimationPath::Rotation => trs[channel.node].1 = value,
                AnimationPath::Scale => trs[channel.node].2 = [value[0], value[1], value[2]],
                // Weights já tratado e com `continue` acima.
                AnimationPath::Weights => {}
            }
        }
        for (i, (t, r, s)) in trs.iter().enumerate() {
            // Só nós alvo de TRS mudam; os demais mantêm o transform
            // importado (matrix inclusa, canal weights idem).
            // Recalcular todos exigiria TRS de matrix.
            if trs_targets[i] {
                locals[i] =
                    trs_affine(*t, *r, *s).ok_or_else(|| invalid("pose animada inválida"))?;
            }
        }
    }
    // Mundo de todos os nós (juntas podem estar fora da cena default).
    let mut world: Vec<Option<AffineTransform>> = vec![None; asset.nodes.len()];
    for start in 0..asset.nodes.len() {
        let mut chain = Vec::new();
        let mut current = start;
        while world[current].is_none() {
            chain.push(current);
            if parent[current] == usize::MAX {
                break;
            }
            current = parent[current];
        }
        let top = *chain.last().ok_or_else(|| invalid("cadeia de nós vazia"))?;
        let mut acc = if parent[top] == usize::MAX {
            draw.transform
        } else {
            world[parent[top]].ok_or_else(|| invalid("pai de nó sem mundo resolvido"))?
        };
        for node_index in chain.iter().rev() {
            acc = locals[*node_index].then(acc);
            if !acc.is_valid() {
                return Err(invalid("transform de mundo do nó inválido"));
            }
            world[*node_index] = Some(acc);
        }
    }
    let mut out = Vec::new();
    let mut visited = vec![false; asset.nodes.len()];
    for root in &asset.scene_roots {
        if *root >= asset.nodes.len() || parent[*root] != usize::MAX || visited[*root] {
            return Err(invalid("raiz de cena inválida/duplicada"));
        }
        let mut stack = vec![*root];
        while let Some(i) = stack.pop() {
            if visited[i] {
                return Err(invalid("ciclo de nós"));
            }
            visited[i] = true;
            if let Some(mesh) = asset.nodes[i].mesh {
                let joint_matrices = match asset.nodes[i].skin {
                    None => Vec::new(),
                    Some(skin_index) => {
                        let skin = &asset.skins[skin_index];
                        if skin.joints.len() != skin.inverse_bind_matrices.len()
                            || skin.joints.is_empty()
                        {
                            return Err(invalid("skin divergente"));
                        }
                        let mut matrices = Vec::with_capacity(skin.joints.len());
                        for (joint, inverse) in skin.joints.iter().zip(&skin.inverse_bind_matrices)
                        {
                            let joint_world = world
                                .get(*joint)
                                .copied()
                                .flatten()
                                .ok_or_else(|| invalid("junta fora dos nós"))?;
                            let inverse = AffineTransform { matrix: *inverse };
                            if !inverse.is_valid() {
                                return Err(invalid(
                                    "inverse bind não-finita, singular ou determinante <= 0",
                                ));
                            }
                            let joint_matrix = inverse.then(joint_world);
                            if !joint_matrix.is_valid() {
                                return Err(invalid(
                                    "matriz de junta não-finita, singular ou determinante <= 0",
                                ));
                            }
                            matrices.push(joint_matrix);
                        }
                        matrices
                    }
                };
                out.push(Instance {
                    mesh,
                    transform: world[i].ok_or_else(|| invalid("nó sem mundo resolvido"))?,
                    joint_matrices,
                    morph_weights: node_morph_weights[i].clone(),
                });
            }
            for child in asset.nodes[i].children.iter().rev() {
                stack.push(*child);
            }
        }
    }
    Ok((out, world))
}

fn camera_projection_valid(projection: &CameraProjection) -> bool {
    match *projection {
        CameraProjection::Perspective {
            aspect_ratio,
            yfov,
            zfar,
            znear,
        } => {
            aspect_ratio.is_none_or(|v| v.is_finite() && v > 0.0)
                && yfov.is_finite()
                && yfov > 0.0
                && yfov < std::f64::consts::PI
                && znear.is_finite()
                && znear > 0.0
                && zfar.is_none_or(|v| v.is_finite() && v > znear)
        }
        CameraProjection::Orthographic {
            xmag,
            ymag,
            zfar,
            znear,
        } => {
            xmag.is_finite()
                && xmag > 0.0
                && ymag.is_finite()
                && ymag > 0.0
                && znear.is_finite()
                && znear >= 0.0
                && zfar.is_finite()
                && zfar > znear
        }
    }
}

/// Extrai a pose da câmera removendo a escala global, como exige
/// glTF 2.0 §3.10.2. Shear (base não ortogonal) não admite essa
/// decomposição e reprova; escala não-uniforme em eixos ortogonais é ignorada.
fn camera_pose(transform: AffineTransform) -> Option<([f64; 3], [f64; 4])> {
    if !transform.is_valid() {
        return None;
    }
    let m = transform.matrix;
    let columns = [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ];
    // Normalização por eixo: escala não-uniforme não participa da
    // matriz de visualização. hypot evita overflow intermediário.
    let lengths = columns.map(|c| c[0].hypot(c[1]).hypot(c[2]));
    if lengths.iter().any(|len| !len.is_finite() || *len <= 0.0) {
        return None;
    }
    let basis = [
        scale_vec(columns[0], 1.0 / lengths[0]),
        scale_vec(columns[1], 1.0 / lengths[1]),
        scale_vec(columns[2], 1.0 / lengths[2]),
    ];
    // Tolerância relativa: TRS composto pode acumular pequeno erro f64;
    // shear real não é uma rotação e não pode virar pose de câmera.
    if dot(basis[0], basis[1]).abs() > 1e-9
        || dot(basis[0], basis[2]).abs() > 1e-9
        || dot(basis[1], basis[2]).abs() > 1e-9
    {
        return None;
    }
    // Uma base ortonormal ainda pode ser uma reflexão (det = -1).
    // Quaternion representa apenas rotações próprias: exige det(R) = +1.
    let handedness = dot(cross(basis[0], basis[1]), basis[2]);
    if !handedness.is_finite() || (handedness - 1.0).abs() > 1e-9 {
        return None;
    }
    // Linhas da rotação para a conversão matriz -> quaternion.
    let r = [
        [basis[0][0], basis[1][0], basis[2][0]],
        [basis[0][1], basis[1][1], basis[2][1]],
        [basis[0][2], basis[1][2], basis[2][2]],
    ];
    let trace = r[0][0] + r[1][1] + r[2][2];
    let quaternion = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (r[2][1] - r[1][2]) / s,
            (r[0][2] - r[2][0]) / s,
            (r[1][0] - r[0][1]) / s,
            0.25 * s,
        ]
    } else if r[0][0] > r[1][1] && r[0][0] > r[2][2] {
        let s = (1.0 + r[0][0] - r[1][1] - r[2][2]).sqrt() * 2.0;
        [
            0.25 * s,
            (r[0][1] + r[1][0]) / s,
            (r[0][2] + r[2][0]) / s,
            (r[2][1] - r[1][2]) / s,
        ]
    } else if r[1][1] > r[2][2] {
        let s = (1.0 + r[1][1] - r[0][0] - r[2][2]).sqrt() * 2.0;
        [
            (r[0][1] + r[1][0]) / s,
            0.25 * s,
            (r[1][2] + r[2][1]) / s,
            (r[0][2] - r[2][0]) / s,
        ]
    } else {
        let s = (1.0 + r[2][2] - r[0][0] - r[1][1]).sqrt() * 2.0;
        [
            (r[0][2] + r[2][0]) / s,
            (r[1][2] + r[2][1]) / s,
            0.25 * s,
            (r[1][0] - r[0][1]) / s,
        ]
    };
    let quaternion = normalize_quaternion(quaternion)?;
    Some((transform.transform_point([0.0, 0.0, 0.0]), quaternion))
}

fn normalize_quaternion(q: [f64; 4]) -> Option<[f64; 4]> {
    if !q.iter().all(|v| v.is_finite()) {
        return None;
    }
    // Escala pelo maior componente antes de elevar ao quadrado: asset
    // construído direto pode trazer magnitude extrema sem overflow.
    let scale = q.iter().map(|v| v.abs()).fold(0.0, f64::max);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let scaled = q.map(|v| v / scale);
    let len = scaled.iter().map(|v| v * v).sum::<f64>().sqrt();
    (len.is_finite() && len > 0.0).then(|| scaled.map(|v| v / len))
}

fn scale_vec(v: V3, factor: f64) -> V3 {
    [v[0] * factor, v[1] * factor, v[2] * factor]
}

/// Resolve a primeira câmera alcançável da cena default do asset
/// (DFS determinística raízes/filhos, fatia 15 da #161), com pose
/// entidade × cadeia de nós e animação selecionada amostrada.
/// `Ok(None)` sem câmera alcançável; asset direto inválido reprova.
///
/// # Errors
/// [`MeshRenderError`] em draw/câmera/pose inválidos.
pub fn asset_camera_view(
    index: usize,
    draw: &MeshDraw<'_>,
    width: u32,
    height: u32,
) -> Result<Option<MeshCameraView>, MeshRenderError> {
    let invalid = |reason: &str| MeshRenderError::InvalidDraw {
        index,
        reason: reason.to_owned(),
    };
    if width == 0 || height == 0 {
        return Err(invalid("dimensões do frame devem ser positivas"));
    }
    if draw
        .asset
        .cameras
        .iter()
        .any(|camera| !camera_projection_valid(&camera.projection))
    {
        return Err(invalid("câmera glTF fora do contrato"));
    }
    if draw.asset.nodes.is_empty() {
        // Câmera sem nó não é alcançável; legado sem nós intacto,
        // mas animação/raízes inválidas seguem reprovando.
        resolve_draw(index, draw)?;
        return Ok(None);
    }
    let (_instances, world) = resolve_draw(index, draw)?;
    let mut visited = vec![false; draw.asset.nodes.len()];
    for root in &draw.asset.scene_roots {
        let mut stack = vec![*root];
        while let Some(node_index) = stack.pop() {
            if visited[node_index] {
                return Err(invalid("ciclo de nós"));
            }
            visited[node_index] = true;
            let node = &draw.asset.nodes[node_index];
            if let Some(camera_index) = node.camera {
                let camera = &draw.asset.cameras[camera_index];
                let transform =
                    world[node_index].ok_or_else(|| invalid("nó de câmera sem mundo resolvido"))?;
                let (camera_position, camera_rotation) =
                    camera_pose(transform).ok_or_else(|| invalid("pose de câmera com shear"))?;
                let view = match camera.projection {
                    CameraProjection::Perspective {
                        aspect_ratio,
                        yfov,
                        zfar,
                        znear,
                    } => MeshCameraView::Perspective {
                        width,
                        height,
                        yfov_rad: yfov,
                        aspect_ratio,
                        near: znear,
                        far: zfar,
                        camera_position,
                        camera_rotation,
                    },
                    CameraProjection::Orthographic {
                        xmag,
                        ymag,
                        zfar,
                        znear,
                    } => MeshCameraView::Orthographic {
                        width,
                        height,
                        xmag,
                        ymag,
                        near: znear,
                        far: zfar,
                        camera_position,
                        camera_rotation,
                    },
                };
                let finite = match view {
                    MeshCameraView::Perspective { near, far, .. } => {
                        near.is_finite() && far.is_none_or(|far| far.is_finite() && far > near)
                    }
                    MeshCameraView::Orthographic {
                        xmag,
                        ymag,
                        near,
                        far,
                        ..
                    } => {
                        xmag.is_finite()
                            && ymag.is_finite()
                            && near.is_finite()
                            && far.is_finite()
                            && far > near
                    }
                };
                if !finite {
                    return Err(invalid("planos de câmera não-finitos após escala"));
                }
                return Ok(Some(view));
            }
            for child in node.children.iter().rev() {
                stack.push(*child);
            }
        }
    }
    Ok(None)
}

fn punctual_light_valid(light: &PunctualLight) -> bool {
    let cone = match light.kind {
        PunctualLightKind::Spot => match (light.inner_cone_angle, light.outer_cone_angle) {
            (Some(inner), Some(outer)) => {
                inner.is_finite()
                    && outer.is_finite()
                    && 0.0 <= inner
                    && inner < outer
                    && outer <= std::f64::consts::FRAC_PI_2
            }
            _ => false,
        },
        _ => light.inner_cone_angle.is_none() && light.outer_cone_angle.is_none(),
    };
    light.color.iter().all(|v| v.is_finite() && *v >= 0.0)
        && light.intensity.is_finite()
        && light.intensity >= 0.0
        && match light.kind {
            PunctualLightKind::Directional => light.range.is_none(),
            _ => light.range.is_none_or(|v| v.is_finite() && v > 0.0),
        }
        && cone
}

/// Resolve todas as luzes `KHR_lights_punctual` alcançáveis da cena
/// default do asset (DFS determinística raízes/filhos, fatia 16 da
/// #163), com pose entidade × cadeia de nós e animação selecionada.
/// Direção é o `-Z` local; escala herdada não altera direção
/// normalizada, range, intensidade ou cone. Luz glTF não projeta
/// sombra (`cast_shadow` não existe na extensão).
///
/// # Errors
/// [`MeshRenderError`] em draw/luz/pose inválidos.
pub fn asset_lights(index: usize, draw: &MeshDraw<'_>) -> Result<Vec<MeshLight>, MeshRenderError> {
    let invalid = |reason: &str| MeshRenderError::InvalidDraw {
        index,
        reason: reason.to_owned(),
    };
    if draw.asset.lights.iter().any(|l| !punctual_light_valid(l)) {
        return Err(invalid("luz glTF fora do contrato"));
    }
    if draw.asset.nodes.is_empty() {
        // Luz sem nó não é alcançável; legado sem nós intacto, mas
        // animação/raízes inválidas seguem reprovando.
        resolve_draw(index, draw)?;
        return Ok(Vec::new());
    }
    let (_instances, world) = resolve_draw(index, draw)?;
    let mut out = Vec::new();
    let mut visited = vec![false; draw.asset.nodes.len()];
    for root in &draw.asset.scene_roots {
        let mut stack = vec![*root];
        while let Some(node_index) = stack.pop() {
            if visited[node_index] {
                return Err(invalid("ciclo de nós"));
            }
            visited[node_index] = true;
            let node = &draw.asset.nodes[node_index];
            if let Some(light_index) = node.light {
                let light = &draw.asset.lights[light_index];
                let transform =
                    world[node_index].ok_or_else(|| invalid("nó de luz sem mundo resolvido"))?;
                let position = transform.transform_point([0.0, 0.0, 0.0]);
                if !position.iter().all(|v| v.is_finite()) {
                    return Err(invalid("posição de luz não-finita"));
                }
                let direction = if light.kind == PunctualLightKind::Point {
                    [0.0, 0.0, -1.0]
                } else {
                    // Mesma extração de pose da câmera: escala removida
                    // por eixo, shear/reflexão sem decomposição reprova.
                    let (_pos, rotation) =
                        camera_pose(transform).ok_or_else(|| invalid("pose de luz com shear"))?;
                    let direction = rotate(rotation, [0.0, 0.0, -1.0]);
                    normalize(direction).ok_or_else(|| invalid("direção de luz inválida"))?
                };
                out.push(MeshLight {
                    kind: match light.kind {
                        PunctualLightKind::Directional => MeshLightKind::Directional,
                        PunctualLightKind::Point => MeshLightKind::Point,
                        PunctualLightKind::Spot => MeshLightKind::Spot,
                    },
                    position,
                    direction,
                    color: light.color,
                    intensity: light.intensity,
                    range: light.range,
                    angle_deg: light.outer_cone_angle.map(|v| v.to_degrees() * 2.0),
                    inner_angle_deg: light.inner_cone_angle.map(|v| v.to_degrees() * 2.0),
                    cast_shadow: false,
                });
            }
            for child in node.children.iter().rev() {
                stack.push(*child);
            }
        }
    }
    Ok(out)
}

fn validate_draw(index: usize, draw: &MeshDraw<'_>) -> Result<usize, MeshRenderError> {
    let invalid = |reason: &str| MeshRenderError::InvalidDraw {
        index,
        reason: reason.to_owned(),
    };
    let t = &draw.transform;
    if !t.is_valid() {
        return Err(invalid("transform afim não-finito ou determinante <= 0"));
    }
    if draw
        .asset
        .cameras
        .iter()
        .any(|camera| !camera_projection_valid(&camera.projection))
    {
        return Err(invalid("câmera glTF fora do contrato"));
    }
    if draw.asset.lights.iter().any(|l| !punctual_light_valid(l)) {
        return Err(invalid("luz glTF fora do contrato"));
    }
    let instances = resolve_instances(index, draw)?;
    let mut triangles = 0usize;
    for instance in &instances {
        let mesh = &draw.asset.meshes[instance.mesh];
        // Morph direto inválido reprova sem panic (fatia 14 da #159):
        // contagem consistente entre primitivas, teto, pesos da
        // mesh/instância finitos e na contagem de targets.
        let target_count = mesh
            .primitives
            .first()
            .map_or(0, |prim| prim.morph_targets.len());
        if target_count > MAX_MORPH_TARGETS
            || mesh
                .primitives
                .iter()
                .any(|prim| prim.morph_targets.len() != target_count)
            || (!mesh.morph_weights.is_empty() && mesh.morph_weights.len() != target_count)
            || mesh.morph_weights.iter().any(|w| !w.is_finite())
            || instance.morph_weights.len() != target_count
            || instance.morph_weights.iter().any(|w| !w.is_finite())
        {
            return Err(invalid("morph targets/pesos divergentes ou inválidos"));
        }
        for prim in &mesh.primitives {
            let mut attribute_set: Option<(bool, bool, bool)> = None;
            for target in &prim.morph_targets {
                let set = (
                    target.positions.is_some(),
                    target.normals.is_some(),
                    target.tangents.is_some(),
                );
                if set == (false, false, false)
                    || attribute_set.is_some_and(|expected| expected != set)
                    || (target.normals.is_some() && prim.normals.is_none())
                    || (target.tangents.is_some() && prim.tangents.is_none())
                {
                    return Err(invalid("morph target divergente da primitiva"));
                }
                attribute_set = Some(set);
                for delta in [&target.positions, &target.normals, &target.tangents]
                    .into_iter()
                    .flatten()
                {
                    if delta.len() != prim.positions.len()
                        || delta.iter().flatten().any(|v| !v.is_finite())
                    {
                        return Err(invalid("delta morph divergente/não-finito"));
                    }
                }
            }
            if prim.indices.len() % 3 != 0 {
                return Err(invalid("índices não múltiplos de 3"));
            }
            if prim.positions.iter().flatten().any(|v| !v.is_finite()) {
                return Err(invalid("posição não-finita"));
            }
            if let Some(normals) = &prim.normals {
                if normals.len() != prim.positions.len()
                    || normals.iter().flatten().any(|v| !v.is_finite())
                {
                    return Err(invalid("normais divergentes/não-finitas"));
                }
            }
            if let Some(tangents) = &prim.tangents {
                if tangents.len() != prim.positions.len()
                    || tangents.iter().any(|t| {
                        !t.iter().all(|v| v.is_finite())
                            || t[..3].iter().all(|v| *v == 0.0)
                            // glTF 2.0: handedness exatamente ±1, mesmo
                            // para asset construído direto (sem import).
                            || !(t[3] == 1.0 || t[3] == -1.0)
                    })
                {
                    return Err(invalid("tangentes divergentes/inválidas"));
                }
            }
            match (&prim.joints, &prim.weights) {
                (None, None) => {
                    if !instance.joint_matrices.is_empty() {
                        return Err(invalid("mesh skinned sem JOINTS_0/WEIGHTS_0"));
                    }
                }
                (Some(joints), Some(weights)) => {
                    if instance.joint_matrices.is_empty() {
                        return Err(invalid("JOINTS_0/WEIGHTS_0 sem skin no nó"));
                    }
                    if joints.len() != prim.positions.len()
                        || weights.len() != prim.positions.len()
                        || joints
                            .iter()
                            .flatten()
                            .any(|j| usize::from(*j) >= instance.joint_matrices.len())
                        || weights.iter().any(|w| {
                            !w.iter().all(|v| v.is_finite() && *v >= 0.0)
                                || !(0.99..=1.01).contains(&w.iter().sum::<f32>())
                        })
                    {
                        return Err(invalid("juntas/pesos divergentes ou inválidos"));
                    }
                }
                _ => return Err(invalid("JOINTS_0 e WEIGHTS_0 devem vir juntos")),
            }
            if let Some(uvs) = &prim.tex_coords {
                if uvs.len() != prim.positions.len() || uvs.iter().flatten().any(|v| !v.is_finite())
                {
                    return Err(invalid("UV divergente/não-finito"));
                }
            }
            if prim
                .indices
                .iter()
                .any(|i| (*i as usize) >= prim.positions.len())
            {
                return Err(invalid("índice fora das posições"));
            }
            if let Some(m) = prim.material {
                if m >= draw.asset.materials.len() {
                    return Err(invalid("material fora da lista"));
                }
            }
            triangles += prim.indices.len() / 3;
        }
    }
    for texture in &draw.asset.textures {
        if let TextureImage::Decoded(image) = &texture.image {
            let expected = (image.width as usize)
                .checked_mul(image.height as usize)
                .and_then(|p| p.checked_mul(4));
            if image.width == 0 || image.height == 0 || expected != Some(image.pixels.len()) {
                return Err(invalid("imagem decodificada divergente das dimensões"));
            }
        }
    }
    for material in &draw.asset.materials {
        let factors_ok = material.base_color_factor.iter().all(|v| v.is_finite())
            && material.emissive_factor.iter().all(|v| v.is_finite())
            && material.metallic_factor.is_finite()
            && material.roughness_factor.is_finite()
            && material.alpha_cutoff.is_finite()
            && material.emissive_strength.is_finite()
            && material.emissive_strength >= 0.0
            && material.ior.is_finite()
            && material.ior >= 0.0
            && material.specular_factor.is_finite()
            && (0.0..=1.0).contains(&material.specular_factor)
            && material
                .specular_color_factor
                .iter()
                .all(|v| v.is_finite() && *v >= 0.0)
            && material.clearcoat_factor.is_finite()
            && (0.0..=1.0).contains(&material.clearcoat_factor)
            && material.clearcoat_roughness_factor.is_finite()
            && (0.0..=1.0).contains(&material.clearcoat_roughness_factor)
            && material
                .clearcoat_normal_texture
                .is_none_or(|t| t.scale.is_none_or(|v| v.is_finite()))
            && material
                .sheen_color_factor
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && material.sheen_roughness_factor.is_finite()
            && (0.0..=1.0).contains(&material.sheen_roughness_factor)
            && material.transmission_factor.is_finite()
            && (0.0..=1.0).contains(&material.transmission_factor)
            && material.thickness_factor.is_finite()
            && material.thickness_factor >= 0.0
            && material
                .attenuation_distance
                .is_none_or(|v| v.is_finite() && v > 0.0)
            && material
                .attenuation_color
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && material.anisotropy_strength.is_finite()
            && (0.0..=1.0).contains(&material.anisotropy_strength)
            && material.anisotropy_rotation.is_finite()
            && material.iridescence_factor.is_finite()
            && (0.0..=1.0).contains(&material.iridescence_factor)
            && material.iridescence_ior.is_finite()
            && material.iridescence_ior >= 1.0
            && material.iridescence_thickness_minimum.is_finite()
            && material.iridescence_thickness_minimum >= 0.0
            && material.iridescence_thickness_maximum.is_finite()
            && material.iridescence_thickness_maximum
                >= material.iridescence_thickness_minimum
            && material.diffuse_transmission_factor.is_finite()
            && (0.0..=1.0).contains(&material.diffuse_transmission_factor)
            && material
                .diffuse_transmission_color_factor
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && material.dispersion_factor.is_finite()
            && material.dispersion_factor >= 0.0
            && material
                .specular_glossiness_diffuse_factor
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && material
                .specular_glossiness_specular_factor
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && material.specular_glossiness_glossiness_factor.is_finite()
            && (0.0..=1.0).contains(&material.specular_glossiness_glossiness_factor)
            // The importer preserves extension presence separately from
            // thickness because a valid volume may have thicknessFactor=0.
            && (!(material.dispersion_extension_present || material.dispersion_factor > 0.0)
                || material.volume_extension_present)
            // KHR_materials_pbrSpecularGlossiness: a presença da
            // extensão é o que troca o workflow (mesmo com defaults);
            // campo SG não-default/textura sem a flag é metadado
            // inconsistente e reprova, nunca ativa em silêncio.
            && (material.specular_glossiness_extension_present
                || (material.specular_glossiness_diffuse_factor == [1.0, 1.0, 1.0, 1.0]
                    && material.specular_glossiness_diffuse_texture.is_none()
                    && material.specular_glossiness_specular_factor == [1.0, 1.0, 1.0]
                    && material.specular_glossiness_glossiness_factor == 1.0
                    && material.specular_glossiness_texture.is_none()))
            // SG não combina com unlit nem com as extensões do
            // workflow metallic-roughness avançado (ior/specular/
            // clearcoat/sheen/transmission/volume/anisotropy/
            // iridescence/diffuse_transmission/dispersion), mesma
            // exclusão do importador; presença detectada por campo
            // não-default/textura/flag, como no check de unlit.
            // Emissive/emissive_strength/normal/occlusion/alphaMode
            // e o fallback MR coexistem (MR ignorado no shading).
            && !(material.specular_glossiness_extension_present
                && (material.unlit
                    || material.ior != 1.5
                    || material.specular_factor != 1.0
                    || material.specular_color_factor != [1.0, 1.0, 1.0]
                    || material.specular_texture.is_some()
                    || material.specular_color_texture.is_some()
                    || material.clearcoat_factor != 0.0
                    || material.clearcoat_texture.is_some()
                    || material.clearcoat_roughness_factor != 0.0
                    || material.clearcoat_roughness_texture.is_some()
                    || material.clearcoat_normal_texture.is_some()
                    || material.sheen_color_factor != [0.0, 0.0, 0.0]
                    || material.sheen_color_texture.is_some()
                    || material.sheen_roughness_factor != 0.0
                    || material.sheen_roughness_texture.is_some()
                    || material.transmission_factor != 0.0
                    || material.transmission_texture.is_some()
                    || material.volume_extension_present
                    || material.thickness_factor != 0.0
                    || material.thickness_texture.is_some()
                    || material.attenuation_distance.is_some()
                    || material.attenuation_color != [1.0, 1.0, 1.0]
                    || material.anisotropy_strength != 0.0
                    || material.anisotropy_rotation != 0.0
                    || material.anisotropy_texture.is_some()
                    || material.iridescence_factor != 0.0
                    || material.iridescence_texture.is_some()
                    || material.iridescence_ior != 1.3
                    || material.iridescence_thickness_minimum != 100.0
                    || material.iridescence_thickness_maximum != 400.0
                    || material.iridescence_thickness_texture.is_some()
                    || material.diffuse_transmission_factor != 0.0
                    || material.diffuse_transmission_texture.is_some()
                    || material.diffuse_transmission_color_factor != [1.0, 1.0, 1.0]
                    || material.diffuse_transmission_color_texture.is_some()
                    || material.dispersion_factor != 0.0
                    || material.dispersion_extension_present))
            // KHR_materials_specular is incompatible with unlit. An
            // ImportedAsset can be constructed directly, bypassing the
            // glTF validator, so enforce the same exclusion here too.
            && !(material.unlit
                && (material.clearcoat_factor != 0.0
                    || material.clearcoat_texture.is_some()
                    || material.clearcoat_roughness_factor != 0.0
                    || material.clearcoat_roughness_texture.is_some()
                    || material.clearcoat_normal_texture.is_some()
                    || material.ior != 1.5
                    || material.specular_factor != 1.0
                    || material.specular_color_factor != [1.0, 1.0, 1.0]
                    || material.specular_texture.is_some()
                    || material.specular_color_texture.is_some()
                    || material.sheen_color_factor != [0.0, 0.0, 0.0]
                    || material.sheen_color_texture.is_some()
                    || material.sheen_roughness_factor != 0.0
                    || material.sheen_roughness_texture.is_some()
                    || material.transmission_factor != 0.0
                    || material.transmission_texture.is_some()
                    || material.thickness_factor != 0.0
                    || material.thickness_texture.is_some()
                    || material.attenuation_distance.is_some()
                    || material.attenuation_color != [1.0, 1.0, 1.0]
                    || material.anisotropy_strength != 0.0
                    || material.anisotropy_rotation != 0.0
                    || material.anisotropy_texture.is_some()
                    || material.iridescence_factor != 0.0
                    || material.iridescence_texture.is_some()
                    || material.iridescence_ior != 1.3
                    || material.iridescence_thickness_minimum != 100.0
                    || material.iridescence_thickness_maximum != 400.0
                    || material.iridescence_thickness_texture.is_some()
                    || material.diffuse_transmission_factor != 0.0
                    || material.diffuse_transmission_texture.is_some()
                    || material.diffuse_transmission_color_factor != [1.0, 1.0, 1.0]
                    || material.diffuse_transmission_color_texture.is_some()
                    || material.dispersion_factor != 0.0
                    || material.dispersion_extension_present
                    || material.specular_glossiness_extension_present))
            && material
                .normal_texture
                .is_none_or(|t| t.scale.is_none_or(|v| v.is_finite()));
        if !factors_ok {
            return Err(invalid("fator de material não-finito"));
        }
    }
    Ok(triangles)
}

fn default_material() -> PbrMaterial {
    PbrMaterial {
        name: None,
        base_color_factor: [1.0, 1.0, 1.0, 1.0],
        metallic_factor: 0.0,
        roughness_factor: 1.0,
        emissive_factor: [0.0, 0.0, 0.0],
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        double_sided: false,
        base_color_texture: None,
        metallic_roughness_texture: None,
        normal_texture: None,
        occlusion_texture: None,
        emissive_texture: None,
        emissive_strength: 1.0,
        unlit: false,
        ior: 1.5,
        specular_factor: 1.0,
        specular_color_factor: [1.0, 1.0, 1.0],
        specular_texture: None,
        specular_color_texture: None,
        clearcoat_factor: 0.0,
        clearcoat_texture: None,
        clearcoat_roughness_factor: 0.0,
        clearcoat_roughness_texture: None,
        clearcoat_normal_texture: None,
        sheen_color_factor: [0.0, 0.0, 0.0],
        sheen_color_texture: None,
        sheen_roughness_factor: 0.0,
        sheen_roughness_texture: None,
        transmission_factor: 0.0,
        transmission_texture: None,
        thickness_factor: 0.0,
        thickness_texture: None,
        attenuation_distance: None,
        attenuation_color: [1.0, 1.0, 1.0],
        anisotropy_strength: 0.0,
        anisotropy_rotation: 0.0,
        anisotropy_texture: None,
        iridescence_factor: 0.0,
        iridescence_texture: None,
        iridescence_ior: 1.3,
        iridescence_thickness_minimum: 100.0,
        iridescence_thickness_maximum: 400.0,
        iridescence_thickness_texture: None,
        diffuse_transmission_factor: 0.0,
        diffuse_transmission_texture: None,
        diffuse_transmission_color_factor: [1.0, 1.0, 1.0],
        volume_extension_present: false,
        diffuse_transmission_color_texture: None,
        dispersion_extension_present: false,
        dispersion_factor: 0.0,
        specular_glossiness_extension_present: false,
        specular_glossiness_diffuse_factor: [1.0, 1.0, 1.0, 1.0],
        specular_glossiness_diffuse_texture: None,
        specular_glossiness_specular_factor: [1.0, 1.0, 1.0],
        specular_glossiness_glossiness_factor: 1.0,
        specular_glossiness_texture: None,
    }
}

type Sampled = Option<(Rc<DecodedImage>, Sampler)>;

/// Material resolvido uma vez por draw: slots amostrados com imagem
/// compartilhada (`Rc`), sem clonar pixels por triângulo.
struct ResolvedMaterial {
    material: PbrMaterial,
    base_color: Sampled,
    metallic_roughness: Sampled,
    emissive: Sampled,
    specular: Sampled,
    specular_color: Sampled,
    clearcoat: Sampled,
    clearcoat_roughness: Sampled,
    sheen_color: Sampled,
    sheen_roughness: Sampled,
    transmission: Sampled,
    thickness: Sampled,
    anisotropy: Sampled,
    iridescence: Sampled,
    iridescence_thickness: Sampled,
    diffuse_transmission: Sampled,
    diffuse_transmission_color: Sampled,
    diffuse: Sampled,
    specular_glossiness: Sampled,
    occlusion: Option<(Rc<DecodedImage>, Sampler, f32)>,
    normal: Option<(Rc<DecodedImage>, Sampler, f32)>,
    clearcoat_normal: Option<(Rc<DecodedImage>, Sampler, f32)>,
}

fn resolve_slot(
    asset: &ImportedAsset,
    slot: Option<TextureRef>,
    material_index: usize,
    slot_name: &str,
    warnings: &mut Vec<String>,
) -> Sampled {
    let texture_ref = slot?;
    if texture_ref.tex_coord != 0 {
        warnings.push(format!(
            "material {material_index} slot {slot_name} usa texCoord {}; só UV0 amostrado, sombreado só pelos fatores",
            texture_ref.tex_coord
        ));
        return None;
    }
    match asset.textures.get(texture_ref.texture) {
        Some(texture) => match &texture.image {
            TextureImage::Decoded(image) => Some((Rc::new(image.clone()), texture.sampler)),
            TextureImage::Unsupported { format } => {
                warnings.push(format!(
                    "material {material_index} slot {slot_name} textura {format} não decodificada nesta fatia (normal map incluso), sombreado só pelos fatores"
                ));
                None
            }
        },
        None => {
            warnings.push(format!(
                "material {material_index} slot {slot_name} textura {} ausente no asset, sombreado só pelos fatores",
                texture_ref.texture
            ));
            None
        }
    }
}

fn resolve_material(
    asset: &ImportedAsset,
    material_index: usize,
    material: &PbrMaterial,
    warnings: &mut Vec<String>,
) -> Rc<ResolvedMaterial> {
    let normal = resolve_slot(
        asset,
        material.normal_texture,
        material_index,
        "normal",
        warnings,
    )
    .map(|(image, sampler)| {
        (
            image,
            sampler,
            material.normal_texture.and_then(|t| t.scale).unwrap_or(1.0),
        )
    });
    let clearcoat_normal = resolve_slot(
        asset,
        material.clearcoat_normal_texture,
        material_index,
        "clearcoatNormal",
        warnings,
    )
    .map(|(image, sampler)| {
        (
            image,
            sampler,
            material
                .clearcoat_normal_texture
                .and_then(|t| t.scale)
                .unwrap_or(1.0),
        )
    });
    let occlusion = resolve_slot(
        asset,
        material.occlusion_texture,
        material_index,
        "occlusion",
        warnings,
    )
    .map(|(image, sampler)| {
        (
            image,
            sampler,
            material
                .occlusion_texture
                .and_then(|t| t.strength)
                .unwrap_or(1.0),
        )
    });
    Rc::new(ResolvedMaterial {
        material: material.clone(),
        base_color: resolve_slot(
            asset,
            material.base_color_texture,
            material_index,
            "baseColor",
            warnings,
        ),
        metallic_roughness: resolve_slot(
            asset,
            material.metallic_roughness_texture,
            material_index,
            "metallicRoughness",
            warnings,
        ),
        emissive: resolve_slot(
            asset,
            material.emissive_texture,
            material_index,
            "emissive",
            warnings,
        ),
        specular: resolve_slot(
            asset,
            material.specular_texture,
            material_index,
            "specular",
            warnings,
        ),
        specular_color: resolve_slot(
            asset,
            material.specular_color_texture,
            material_index,
            "specularColor",
            warnings,
        ),
        clearcoat: resolve_slot(
            asset,
            material.clearcoat_texture,
            material_index,
            "clearcoat",
            warnings,
        ),
        clearcoat_roughness: resolve_slot(
            asset,
            material.clearcoat_roughness_texture,
            material_index,
            "clearcoatRoughness",
            warnings,
        ),
        sheen_color: resolve_slot(
            asset,
            material.sheen_color_texture,
            material_index,
            "sheenColor",
            warnings,
        ),
        sheen_roughness: resolve_slot(
            asset,
            material.sheen_roughness_texture,
            material_index,
            "sheenRoughness",
            warnings,
        ),
        transmission: resolve_slot(
            asset,
            material.transmission_texture,
            material_index,
            "transmission",
            warnings,
        ),
        thickness: resolve_slot(
            asset,
            material.thickness_texture,
            material_index,
            "thickness",
            warnings,
        ),
        anisotropy: resolve_slot(
            asset,
            material.anisotropy_texture,
            material_index,
            "anisotropy",
            warnings,
        ),
        iridescence: resolve_slot(
            asset,
            material.iridescence_texture,
            material_index,
            "iridescence",
            warnings,
        ),
        iridescence_thickness: resolve_slot(
            asset,
            material.iridescence_thickness_texture,
            material_index,
            "iridescenceThickness",
            warnings,
        ),
        diffuse_transmission: resolve_slot(
            asset,
            material.diffuse_transmission_texture,
            material_index,
            "diffuseTransmission",
            warnings,
        ),
        diffuse_transmission_color: resolve_slot(
            asset,
            material.diffuse_transmission_color_texture,
            material_index,
            "diffuseTransmissionColor",
            warnings,
        ),
        diffuse: resolve_slot(
            asset,
            material.specular_glossiness_diffuse_texture,
            material_index,
            "diffuse",
            warnings,
        ),
        specular_glossiness: resolve_slot(
            asset,
            material.specular_glossiness_texture,
            material_index,
            "specularGlossiness",
            warnings,
        ),
        occlusion,
        normal,
        clearcoat_normal,
    })
}

fn wrap_index(index: i64, dimension: i64, wrap: WrapMode) -> usize {
    let wrapped = match wrap {
        WrapMode::Repeat => index.rem_euclid(dimension),
        WrapMode::ClampToEdge => index.clamp(0, dimension - 1),
        WrapMode::MirroredRepeat => {
            let period = dimension * 2;
            let m = index.rem_euclid(period);
            if m < dimension {
                m
            } else {
                period - 1 - m
            }
        }
    };
    wrapped as usize
}

/// Amostra RGBA em `0..=1`: nearest ou bilinear conforme o filtro
/// do regime — footprint UV (derivadas por pixel, em texels) > 1 é
/// minificação e usa `minFilter`; senão `magFilter`. Sem mipmaps:
/// minificação amostra o nível base com o filtro declarado.
/// `srgb` converte RGB por texel para linear ANTES de interpolar
/// (alpha nunca converte); slots de dados amostram crus.
/// Wrap por eixo. Origem UV glTF: `v = 0` é o topo (linha 0).
fn sample(
    image: &DecodedImage,
    sampler: Sampler,
    uv: [f64; 2],
    uv_derivs: [[f64; 2]; 2],
    srgb: bool,
) -> [f64; 4] {
    let (w, h) = (i64::from(image.width), i64::from(image.height));
    let texel = |x: i64, y: i64| -> [f64; 4] {
        let xi = wrap_index(x, w, sampler.wrap_s);
        let yi = wrap_index(y, h, sampler.wrap_t);
        let i = (yi * image.width as usize + xi) * 4;
        let mut rgba = [
            f64::from(image.pixels[i]) / 255.0,
            f64::from(image.pixels[i + 1]) / 255.0,
            f64::from(image.pixels[i + 2]) / 255.0,
            f64::from(image.pixels[i + 3]) / 255.0,
        ];
        if srgb {
            for channel in &mut rgba[..3] {
                *channel = srgb_to_linear(*channel);
            }
        }
        rgba
    };
    // Footprint em texels/pixel: maior eixo das derivadas UV.
    let rho = uv_derivs
        .iter()
        .map(|d| ((d[0] * w as f64).powi(2) + (d[1] * h as f64).powi(2)).sqrt())
        .fold(0.0f64, f64::max);
    let filter = if rho > 1.0 {
        sampler.min_filter
    } else {
        sampler.mag_filter
    };
    match filter {
        FilterMode::Nearest => texel(
            (uv[0] * w as f64).floor() as i64,
            (uv[1] * h as f64).floor() as i64,
        ),
        FilterMode::Linear => {
            let x = uv[0] * w as f64 - 0.5;
            let y = uv[1] * h as f64 - 0.5;
            let (x0, y0) = (x.floor() as i64, y.floor() as i64);
            let (fx, fy) = (x - x0 as f64, y - y0 as f64);
            let corners = [
                texel(x0, y0),
                texel(x0 + 1, y0),
                texel(x0, y0 + 1),
                texel(x0 + 1, y0 + 1),
            ];
            let weights = [
                (1.0 - fx) * (1.0 - fy),
                fx * (1.0 - fy),
                (1.0 - fx) * fy,
                fx * fy,
            ];
            let mut out = [0.0; 4];
            for (corner, weight) in corners.iter().zip(weights) {
                for (channel, value) in out.iter_mut().zip(corner) {
                    *channel += value * weight;
                }
            }
            out
        }
    }
}

fn srgb_to_linear(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// Sombreamento PBR: fatores × texturas amostradas. Devolve RGB
/// linear + alpha.
struct ResolvedLight {
    kind: MeshLightKind,
    position: V3,
    direction: V3,
    radiance: [f64; 3],
    range: Option<f64>,
    cos_outer: f64,
    cos_inner: f64,
    cast_shadow: bool,
    shadow: Option<ShadowMap>,
}

/// Shadow map CPU determinístico (resolução fixa). Direcional:
/// projeção ortográfica nos bounds da geometria, depth = distância
/// ao longo da emissão (menor vence). Spot: perspectiva pelo cone,
/// depth = 1/t (maior vence, linear na tela).
struct ShadowMap {
    right: V3,
    up: V3,
    forward: V3,
    origin: V3,
    min: [f64; 2],
    extent: [f64; 2],
    depth: Vec<f64>,
    bias: f64,
    perspective: bool,
    tan_half: f64,
}
const SHADOW_RESOLUTION: usize = MESH_SHADOW_RESOLUTION;
impl ShadowMap {
    fn project(&self, point: V3) -> Option<([f64; 2], f64)> {
        let rel = sub(point, self.origin);
        let t = dot(rel, self.forward);
        if self.perspective {
            if t <= 1e-9 {
                return None;
            }
            Some((
                [
                    dot(rel, self.right) / (t * self.tan_half),
                    dot(rel, self.up) / (t * self.tan_half),
                ],
                1.0 / t,
            ))
        } else {
            Some(([dot(rel, self.right), dot(rel, self.up)], t))
        }
    }
    fn occluded(&self, fragment: V3) -> bool {
        let Some((uv, depth)) = self.project(fragment) else {
            return false;
        };
        let x = ((uv[0] - self.min[0]) / self.extent[0] * SHADOW_RESOLUTION as f64).floor();
        let y = ((uv[1] - self.min[1]) / self.extent[1] * SHADOW_RESOLUTION as f64).floor();
        if !(0.0..SHADOW_RESOLUTION as f64).contains(&x)
            || !(0.0..SHADOW_RESOLUTION as f64).contains(&y)
        {
            return false;
        }
        let stored = self.depth[y as usize * SHADOW_RESOLUTION + x as usize];
        if self.perspective {
            stored.is_finite() && depth < stored - self.bias * stored
        } else {
            stored.is_finite() && depth > stored + self.bias
        }
    }
}
/// Clip a polygon against a linear half-space, preserving intersections.
fn clip_shadow_polygon(polygon: Vec<V3>, signed_distance: impl Fn(V3) -> f64) -> Vec<V3> {
    if polygon.is_empty() {
        return polygon;
    }
    let mut clipped = Vec::with_capacity(polygon.len() + 1);
    for i in 0..polygon.len() {
        let current = polygon[i];
        let previous = polygon[(i + polygon.len() - 1) % polygon.len()];
        let current_distance = signed_distance(current);
        let previous_distance = signed_distance(previous);
        let current_inside = current_distance >= 0.0;
        let previous_inside = previous_distance >= 0.0;
        if current_inside != previous_inside {
            let denominator = previous_distance - current_distance;
            if denominator.is_finite() && denominator.abs() > f64::EPSILON {
                let amount = (previous_distance / denominator).clamp(0.0, 1.0);
                clipped.push(add(previous, scale(sub(current, previous), amount)));
            }
        }
        if current_inside {
            clipped.push(current);
        }
    }
    clipped
}

/// Clip a caster to the spot light near/far and four cone planes.
/// A triangle crossing a plane is clipped, not discarded wholesale.
fn clip_spot_triangle_frustum(
    points: [V3; 3],
    origin: V3,
    forward: V3,
    right: V3,
    up: V3,
    tan_half: f64,
    range: Option<f64>,
) -> Vec<[V3; 3]> {
    const NEAR: f64 = 1e-6;
    let depth = |point: V3| dot(sub(point, origin), forward);
    let mut polygon = points.to_vec();
    polygon = clip_shadow_polygon(polygon, |point| depth(point) - NEAR);
    if let Some(far) = range {
        polygon = clip_shadow_polygon(polygon, |point| far - depth(point));
    }
    polygon = clip_shadow_polygon(polygon, |point| {
        depth(point) * tan_half + dot(sub(point, origin), right)
    });
    polygon = clip_shadow_polygon(polygon, |point| {
        depth(point) * tan_half - dot(sub(point, origin), right)
    });
    polygon = clip_shadow_polygon(polygon, |point| {
        depth(point) * tan_half + dot(sub(point, origin), up)
    });
    polygon = clip_shadow_polygon(polygon, |point| {
        depth(point) * tan_half - dot(sub(point, origin), up)
    });
    if polygon.len() < 3 {
        return Vec::new();
    }
    (1..polygon.len() - 1)
        .map(|i| [polygon[0], polygon[i], polygon[i + 1]])
        .collect()
}

fn faces_light(points: [V3; 3], forward: V3) -> bool {
    let face = cross(sub(points[1], points[0]), sub(points[2], points[0]));
    dot(face, scale(forward, -1.0)) > 0.0
}

fn build_shadow_map(light: &ResolvedLight, casters: &[Triangle]) -> Option<ShadowMap> {
    let forward = normalize(light.direction)?;
    let hint = if dot(forward, [0.0, 1.0, 0.0]).abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let right = normalize(cross(hint, forward))?;
    let up = cross(forward, right);
    let perspective = light.kind == MeshLightKind::Spot;
    let tan_half = if perspective {
        // cos_outer = cos(angle/2); tan = sin/cos.
        let cos = light.cos_outer.clamp(0.01, 1.0);
        (1.0 - cos * cos).sqrt() / cos
    } else {
        1.0
    };
    let mut map = ShadowMap {
        right,
        up,
        forward,
        origin: if perspective {
            light.position
        } else {
            [0.0; 3]
        },
        min: [-1.0; 2],
        extent: [2.0; 2],
        depth: vec![
            if perspective {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
            SHADOW_RESOLUTION * SHADOW_RESOLUTION
        ],
        bias: 0.02,
        perspective,
        tan_half,
    };
    if !perspective {
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        for tri in casters {
            if !faces_light(tri.points, forward) {
                continue;
            }
            for point in tri.points {
                let (uv, _) = map.project(point)?;
                for axis in 0..2 {
                    min[axis] = min[axis].min(uv[axis]);
                    max[axis] = max[axis].max(uv[axis]);
                }
            }
        }
        if !min[0].is_finite() {
            return None;
        }
        for axis in 0..2 {
            let pad = ((max[axis] - min[axis]) * 0.01).max(1e-6);
            map.min[axis] = min[axis] - pad;
            map.extent[axis] = (max[axis] - min[axis] + 2.0 * pad).max(1e-9);
        }
        map.bias = map.extent[0].max(map.extent[1]) / SHADOW_RESOLUTION as f64 * 2.0;
    }
    for tri in casters {
        if !faces_light(tri.points, map.forward) {
            continue;
        }
        let clipped = if perspective {
            clip_spot_triangle_frustum(
                tri.points,
                map.origin,
                map.forward,
                map.right,
                map.up,
                map.tan_half,
                light.range,
            )
        } else {
            vec![tri.points]
        };
        for points in clipped {
            let mut proj = [[0.0; 2]; 3];
            let mut depths = [0.0; 3];
            let mut valid = true;
            for (i, point) in points.iter().enumerate() {
                match map.project(*point) {
                    Some((uv, depth)) => {
                        proj[i] = [
                            (uv[0] - map.min[0]) / map.extent[0] * SHADOW_RESOLUTION as f64,
                            (uv[1] - map.min[1]) / map.extent[1] * SHADOW_RESOLUTION as f64,
                        ];
                        depths[i] = depth;
                    }
                    None => valid = false,
                }
            }
            if !valid {
                continue;
            }
            let area = (proj[1][0] - proj[0][0]) * (proj[2][1] - proj[0][1])
                - (proj[1][1] - proj[0][1]) * (proj[2][0] - proj[0][0]);
            if area == 0.0 || !area.is_finite() {
                continue;
            }
            let lo = |axis: usize| {
                proj.iter()
                    .map(|p| p[axis])
                    .fold(f64::INFINITY, f64::min)
                    .floor()
                    .clamp(0.0, SHADOW_RESOLUTION as f64 - 1.0) as usize
            };
            let hi = |axis: usize| {
                proj.iter()
                    .map(|p| p[axis])
                    .fold(f64::NEG_INFINITY, f64::max)
                    .ceil()
                    .clamp(0.0, SHADOW_RESOLUTION as f64 - 1.0) as usize
            };
            for row in lo(1)..=hi(1) {
                for col in lo(0)..=hi(0) {
                    let (px, py) = (col as f64 + 0.5, row as f64 + 0.5);
                    let w0 = ((proj[1][0] - px) * (proj[2][1] - py)
                        - (proj[1][1] - py) * (proj[2][0] - px))
                        / area;
                    let w1 = ((proj[2][0] - px) * (proj[0][1] - py)
                        - (proj[2][1] - py) * (proj[0][0] - px))
                        / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let depth = w0 * depths[0] + w1 * depths[1] + w2 * depths[2];
                    let texel = &mut map.depth[row * SHADOW_RESOLUTION + col];
                    if perspective {
                        *texel = texel.max(depth);
                    } else {
                        *texel = texel.min(depth);
                    }
                }
            }
        }
    }
    Some(map)
}
fn shade(
    resolved: &ResolvedMaterial,
    normal: V3,
    tangent: Option<[f64; 4]>,
    fragment: V3,
    view: V3,
    lights: &[ResolvedLight],
    uv: Option<([f64; 2], [[f64; 2]; 2])>,
) -> [f64; 4] {
    let material = &resolved.material;
    // KHR_materials_pbrSpecularGlossiness (fatia 28 da #187): com a
    // extensão presente o workflow SG substitui o
    // metallic-roughness — difuso = diffuseFactor x diffuseTexture
    // (alpha incluso, como o baseColor), F0 = specularFactor x
    // specularGlossinessTexture.rgb, roughness =
    // 1 - glossinessFactor x textura.a, metallic efetivo 0 e
    // F90 = 1 (difuso pesado por 1 - max(F), conservação
    // declarada análoga ao fresnel_mix). baseColor/metallic/
    // roughness de um fallback MR coexistindo são ignorados.
    // Sem a extensão, legado byte a byte.
    let sg_active = material.specular_glossiness_extension_present;
    let mut albedo = if sg_active {
        [
            f64::from(material.specular_glossiness_diffuse_factor[0]).clamp(0.0, 1.0),
            f64::from(material.specular_glossiness_diffuse_factor[1]).clamp(0.0, 1.0),
            f64::from(material.specular_glossiness_diffuse_factor[2]).clamp(0.0, 1.0),
        ]
    } else {
        [
            f64::from(material.base_color_factor[0]).clamp(0.0, 1.0),
            f64::from(material.base_color_factor[1]).clamp(0.0, 1.0),
            f64::from(material.base_color_factor[2]).clamp(0.0, 1.0),
        ]
    };
    let mut alpha = if sg_active {
        f64::from(material.specular_glossiness_diffuse_factor[3]).clamp(0.0, 1.0)
    } else {
        f64::from(material.base_color_factor[3]).clamp(0.0, 1.0)
    };
    let mut metallic = if sg_active {
        0.0
    } else {
        f64::from(material.metallic_factor).clamp(0.0, 1.0)
    };
    let mut roughness = f64::from(material.roughness_factor).clamp(0.0, 1.0);
    let mut sg_f0 = material
        .specular_glossiness_specular_factor
        .map(|v| f64::from(v).clamp(0.0, 1.0));
    let mut glossiness = f64::from(material.specular_glossiness_glossiness_factor).clamp(0.0, 1.0);
    let mut emissive = material
        .emissive_factor
        .map(|v| f64::from(v).max(0.0) * f64::from(material.emissive_strength));
    let mut occlusion = 1.0;
    let mut specular_factor = f64::from(material.specular_factor).clamp(0.0, 1.0);
    let mut specular_color = material
        .specular_color_factor
        .map(|v| f64::from(v).max(0.0));
    let mut clearcoat = f64::from(material.clearcoat_factor).clamp(0.0, 1.0);
    let mut clearcoat_roughness = f64::from(material.clearcoat_roughness_factor).clamp(0.0, 1.0);
    let mut sheen_color = material
        .sheen_color_factor
        .map(|v| f64::from(v).clamp(0.0, 1.0));
    let mut sheen_roughness = f64::from(material.sheen_roughness_factor).clamp(0.0, 1.0);
    let mut transmission = f64::from(material.transmission_factor).clamp(0.0, 1.0);
    let mut thickness = f64::from(material.thickness_factor).max(0.0);
    // KHR_materials_anisotropy: strength × B da textura; direção
    // RG decodificada (*2-1) no plano tangente, rotacionada depois
    // por anisotropyRotation. Sem textura, direção = rotação.
    let mut anisotropy_strength = f64::from(material.anisotropy_strength).clamp(0.0, 1.0);
    let mut anisotropy_direction = [1.0, 0.0];
    // KHR_materials_iridescence: factor × R; espessura do filme =
    // maximum sem textura, senão mix(minimum, maximum, G).
    let mut iridescence_factor = f64::from(material.iridescence_factor).clamp(0.0, 1.0);
    let mut iridescence_thickness = f64::from(material.iridescence_thickness_maximum).max(0.0);
    // KHR_materials_diffuse_transmission: factor x A da textura
    // (linear); cor = colorFactor x RGB sRGB da textura de cor.
    let mut diffuse_transmission = f64::from(material.diffuse_transmission_factor).clamp(0.0, 1.0);
    let mut diffuse_transmission_color = material
        .diffuse_transmission_color_factor
        .map(|v| f64::from(v).clamp(0.0, 1.0));
    if material.unlit && uv.is_none() {
        return [albedo[0], albedo[1], albedo[2], alpha];
    }
    if let Some((uv, derivs)) = uv {
        if sg_active {
            if let Some((image, sampler)) = &resolved.diffuse {
                // diffuseTexture sRGB (RGBA): RGB convertido por
                // texel em sample(), alpha cru multiplica o alpha.
                let texel = sample(image, *sampler, uv, derivs, true);
                for i in 0..3 {
                    albedo[i] *= texel[i];
                }
                alpha *= texel[3];
            }
        } else if let Some((image, sampler)) = &resolved.base_color {
            // sRGB -> linear por texel dentro de sample(), antes do bilinear.
            let texel = sample(image, *sampler, uv, derivs, true);
            for i in 0..3 {
                albedo[i] *= texel[i];
            }
            alpha *= texel[3];
        }
        if material.unlit {
            // KHR_materials_unlit: só base color, sem iluminação.
            return [albedo[0], albedo[1], albedo[2], alpha];
        }
        if !sg_active {
            if let Some((image, sampler)) = &resolved.metallic_roughness {
                let texel = sample(image, *sampler, uv, derivs, false);
                roughness *= texel[1];
                metallic *= texel[2];
            }
        }
        if sg_active {
            if let Some((image, sampler)) = &resolved.specular_glossiness {
                // RGB sRGB = specular (F0), A linear = glossiness:
                // sample(srgb=true) converte só o RGB.
                let texel = sample(image, *sampler, uv, derivs, true);
                for i in 0..3 {
                    sg_f0[i] *= texel[i];
                }
                glossiness *= texel[3];
            }
        }
        if let Some((image, sampler)) = &resolved.emissive {
            let texel = sample(image, *sampler, uv, derivs, true);
            for i in 0..3 {
                emissive[i] *= texel[i];
            }
        }
        if let Some((image, sampler)) = &resolved.specular {
            let texel = sample(image, *sampler, uv, derivs, false);
            specular_factor *= texel[3];
        }
        if let Some((image, sampler)) = &resolved.specular_color {
            let texel = sample(image, *sampler, uv, derivs, true);
            for i in 0..3 {
                specular_color[i] *= texel[i];
            }
        }
        if let Some((image, sampler)) = &resolved.clearcoat {
            let texel = sample(image, *sampler, uv, derivs, false);
            clearcoat *= texel[0];
        }
        if let Some((image, sampler)) = &resolved.clearcoat_roughness {
            let texel = sample(image, *sampler, uv, derivs, false);
            clearcoat_roughness *= texel[1];
        }
        if let Some((image, sampler)) = &resolved.sheen_color {
            let texel = sample(image, *sampler, uv, derivs, true);
            for i in 0..3 {
                sheen_color[i] *= texel[i];
            }
        }
        if let Some((image, sampler)) = &resolved.sheen_roughness {
            let texel = sample(image, *sampler, uv, derivs, false);
            sheen_roughness *= texel[3];
        }
        if let Some((image, sampler)) = &resolved.transmission {
            let texel = sample(image, *sampler, uv, derivs, false);
            transmission *= texel[0];
        }
        if let Some((image, sampler)) = &resolved.thickness {
            let texel = sample(image, *sampler, uv, derivs, false);
            thickness *= texel[1];
        }
        if let Some((image, sampler)) = &resolved.anisotropy {
            let texel = sample(image, *sampler, uv, derivs, false);
            anisotropy_strength *= texel[2];
            anisotropy_direction = [texel[0] * 2.0 - 1.0, texel[1] * 2.0 - 1.0];
        }
        if let Some((image, sampler)) = &resolved.iridescence {
            let texel = sample(image, *sampler, uv, derivs, false);
            iridescence_factor *= texel[0];
        }
        if let Some((image, sampler)) = &resolved.iridescence_thickness {
            let texel = sample(image, *sampler, uv, derivs, false);
            let minimum = f64::from(material.iridescence_thickness_minimum).max(0.0);
            iridescence_thickness =
                minimum + (iridescence_thickness - minimum) * texel[1].clamp(0.0, 1.0);
        }
        if let Some((image, sampler)) = &resolved.diffuse_transmission {
            let texel = sample(image, *sampler, uv, derivs, false);
            diffuse_transmission *= texel[3];
        }
        if let Some((image, sampler)) = &resolved.diffuse_transmission_color {
            let texel = sample(image, *sampler, uv, derivs, true);
            for i in 0..3 {
                diffuse_transmission_color[i] *= texel[i];
            }
        }
        if let Some((image, sampler, strength)) = &resolved.occlusion {
            let texel = sample(image, *sampler, uv, derivs, false);
            let strength = f64::from(*strength).clamp(0.0, 1.0);
            occlusion = 1.0 - strength + strength * texel[0];
        }
    }
    if sg_active {
        roughness = 1.0 - glossiness;
    }
    let roughness = roughness.clamp(0.05, 1.0);
    let geometric_n = normalize(normal).unwrap_or([0.0, 0.0, 1.0]);
    let mut n = geometric_n;
    if let (Some((uv, derivs)), Some(tangent), Some((image, sampler, scale_factor))) =
        (uv, tangent, &resolved.normal)
    {
        // Normal map é dado linear (sem sRGB): RGB -> [-1,1], xy*scale.
        let texel = sample(image, *sampler, uv, derivs, false);
        let scale_factor = f64::from(*scale_factor);
        let tangent_space = [
            (texel[0] * 2.0 - 1.0) * scale_factor,
            (texel[1] * 2.0 - 1.0) * scale_factor,
            texel[2] * 2.0 - 1.0,
        ];
        // Gram-Schmidt: tangente ortogonalizada à normal interpolada.
        let t_raw = [tangent[0], tangent[1], tangent[2]];
        if let Some(t) = normalize(sub(t_raw, scale(n, dot(n, t_raw)))) {
            let handedness = if tangent[3] < 0.0 { -1.0 } else { 1.0 };
            let b = scale(cross(n, t), handedness);
            if let Some(perturbed) = normalize(add(
                add(scale(t, tangent_space[0]), scale(b, tangent_space[1])),
                scale(n, tangent_space[2]),
            )) {
                n = perturbed;
            }
        }
    }
    // Normal da camada clearcoat: mapa próprio sobre a normal
    // geométrica; sem mapa, a normal da base (com o mapa dela).
    let mut clearcoat_n = n;
    if let (Some((uv, derivs)), Some(tangent), Some((image, sampler, scale_factor))) =
        (uv, tangent, &resolved.clearcoat_normal)
    {
        let texel = sample(image, *sampler, uv, derivs, false);
        let scale_factor = f64::from(*scale_factor);
        let tangent_space = [
            (texel[0] * 2.0 - 1.0) * scale_factor,
            (texel[1] * 2.0 - 1.0) * scale_factor,
            texel[2] * 2.0 - 1.0,
        ];
        let t_raw = [tangent[0], tangent[1], tangent[2]];
        if let Some(t) = normalize(sub(t_raw, scale(geometric_n, dot(geometric_n, t_raw)))) {
            let handedness = if tangent[3] < 0.0 { -1.0 } else { 1.0 };
            let b = scale(cross(geometric_n, t), handedness);
            if let Some(perturbed) = normalize(add(
                add(scale(t, tangent_space[0]), scale(b, tangent_space[1])),
                scale(geometric_n, tangent_space[2]),
            )) {
                clearcoat_n = perturbed;
            }
        }
    }
    let n_dot_v = dot(n, view).max(0.0);
    let a2 = (roughness * roughness).powi(2);
    // KHR_materials_specular `fresnel_mix`: a base difusa é pesada por
    // `1 - max(F_dielétrico)` (conservação de energia); sem isso o
    // difuso somaria energia já refletida especularmente.
    let ior = f64::from(material.ior);
    // KHR_materials_dispersion (declarado na #185, aproximação
    // honesta sem framebuffer de refração): IOR por canal pela
    // fórmula da spec — dispersão efetiva clampada a [0,20],
    // IOR central nd clampado a [1,10] só para a derivação,
    // meia-abertura δ=(nd-1)·dispersion/40, IOR RGB =
    // [max(nd-δ,1), nd, nd+δ]. Efeito só com transmissão
    // especular ativa e nd > 1; fora disso, legado exato.
    // F0 dielétrico por canal e peso do BTDF de transmissão
    // por canal clamp((ior_canal-1)/(nd-1),0,2) (vermelho
    // reduzido, verde intacto, azul aumentado): a separação
    // angular vira redistribuição de energia entre canais no
    // BTDF wrap, sem separação espacial (limite declarado).
    let dispersion = f64::from(material.dispersion_factor).clamp(0.0, 20.0);
    let dispersion_active = !sg_active && dispersion > 0.0 && transmission > 0.0 && ior > 1.0;
    let (channel_ior, dispersion_weight) = if dispersion_active {
        let nd = ior.clamp(1.0, 10.0);
        let half_spread = (nd - 1.0) * dispersion / 40.0;
        let channel_ior = [(nd - half_spread).max(1.0), nd, nd + half_spread];
        let weight = channel_ior.map(|c| ((c - 1.0) / (nd - 1.0)).clamp(0.0, 2.0));
        (channel_ior, weight)
    } else {
        ([ior; 3], [1.0; 3])
    };
    let dielectric_f0 = [0, 1, 2].map(|i| {
        let ratio = (channel_ior[i] - 1.0) / (channel_ior[i] + 1.0);
        (ratio * ratio * specular_color[i]).min(1.0) * specular_factor
    });
    // KHR_materials_iridescence: thin-film Fresnel aproximado
    // (declarado). Interferência de filme fino por canal
    // (lambda RGB 650/550/450 nm): fase
    // delta = 4*pi*ior_filme*espessura*cos_t/lambda, com cos_t por
    // Snell (meio incidente 1); reflectância do filme
    // 0.5*(1-cos(delta)) escalada por 4*F0_filme (clamp 1) e por
    // specularFactor, misturada ao F0 dielétrico por
    // iridescenceFactor. Factor 0 = F0 legado exato. IOR efetivo
    // clampado a [1, 10] e espessura efetiva a 10000 nm (declarado,
    // estabilidade numérica f32 do shader; mesma regra no Vulkan).
    let dielectric_f0 = if iridescence_factor > 0.0 {
        let film_ior = f64::from(material.iridescence_ior).clamp(1.0, 10.0);
        let iridescence_thickness = iridescence_thickness.min(10_000.0);
        let sin2_t = (1.0 - n_dot_v * n_dot_v) / (film_ior * film_ior);
        let cos_t = (1.0 - sin2_t).max(0.0).sqrt();
        let film_reflectance = ((film_ior - 1.0) / (film_ior + 1.0)).powi(2);
        let film_scale = (4.0 * film_reflectance).min(1.0) * specular_factor;
        let film_f0 = [650.0, 550.0, 450.0].map(|lambda| {
            let delta =
                4.0 * std::f64::consts::PI * film_ior * iridescence_thickness * cos_t / lambda;
            0.5 * (1.0 - delta.cos()) * film_scale
        });
        [
            dielectric_f0[0] + (film_f0[0] - dielectric_f0[0]) * iridescence_factor,
            dielectric_f0[1] + (film_f0[1] - dielectric_f0[1]) * iridescence_factor,
            dielectric_f0[2] + (film_f0[2] - dielectric_f0[2]) * iridescence_factor,
        ]
    } else {
        dielectric_f0
    };
    // SG: F0 direto do specularFactor x textura e F90 = 1 (sem
    // ior/specular/iridescence, excluídos com SG na validação).
    let dielectric_f0 = if sg_active { sg_f0 } else { dielectric_f0 };
    let f90_dielectric = if sg_active { 1.0 } else { specular_factor };
    let dielectric_fresnel_max = dielectric_f0
        .iter()
        .map(|f0| f0 + (f90_dielectric - f0) * (1.0 - n_dot_v).powi(5))
        .fold(0.0_f64, f64::max)
        .clamp(0.0, 1.0);
    let diffuse_weight = 1.0 - dielectric_fresnel_max;
    // KHR_materials_clearcoat `fresnel_coat`: camada GGX própria
    // pesada por `clearcoat * F`, base por `1 - clearcoat * F`.
    let clearcoat_n_dot_v = dot(clearcoat_n, view).max(0.0);
    // Clearcoat usa IOR fixo 1.5 (F0 = 0.04), independente do IOR da base.
    let clearcoat_fresnel = 0.04 + 0.96 * (1.0 - clearcoat_n_dot_v).powi(5);
    let coat_weight = (clearcoat * clearcoat_fresnel).clamp(0.0, 1.0);
    let clearcoat_a2 = {
        let r = clearcoat_roughness.clamp(0.05, 1.0);
        (r * r).powi(2)
    };
    // KHR_materials_sheen: camada Charlie sobre a base e sob o
    // clearcoat. Albedo-scaling simplificado (só VdotN, declarado):
    // E aproximado pelo fator grazing `1 - NdotV`; cor zero => escala
    // 1 e contribuição zero (legado byte a byte).
    let sheen_max = sheen_color.iter().copied().fold(0.0_f64, f64::max);
    let sheen_scaling = (1.0 - sheen_max * (1.0 - n_dot_v)).clamp(0.0, 1.0);
    let sheen_alpha_g = {
        let r = sheen_roughness.clamp(0.05, 1.0);
        r * r
    };
    // KHR_materials_transmission/volume: a transmissão substitui a
    // parcela difusa dielétrica. Sem framebuffer de transmissão/
    // refração nesta fatia, o BTDF é aproximado (declarado) por luz
    // de trás (wrap) tingida por baseColor e atenuada pelo volume
    // Beer-Lambert exp(-thickness * sigma), sigma por canal =
    // -ln(attenuationColor)/attenuationDistance (distância infinita
    // ou espessura zero => atenuação 1; cor zero com espessura > 0
    // => atenuação 0 naquele canal).
    let volume_attenuation = material.attenuation_color.map(|color| {
        let color = f64::from(color).clamp(0.0, 1.0);
        match material.attenuation_distance {
            None => 1.0,
            Some(distance) => {
                if thickness <= 0.0 || color >= 1.0 {
                    1.0
                } else if color <= 0.0 {
                    0.0
                } else {
                    (-thickness * (-color.ln()) / f64::from(distance)).exp()
                }
            }
        }
    });
    // KHR_materials_anisotropy: GGX anisotrópico com
    // alpha = roughness^2, alphaT = alpha*(1+strength),
    // alphaB = alpha*(1-0.9*strength) (declarado). Frame: tangente
    // geométrica ortogonalizada à normal de sombreamento (com
    // handedness); sem tangente geométrica, frame derivado
    // declarado do eixo menos alinhado à normal. Direção da
    // textura (RG *2-1; vetor ~zero cai para (1,0)) rotacionada por
    // anisotropyRotation gira tangente/bitangente no plano.
    // Strength 0 usa a distribuição legada exata no loop.
    let anisotropy_alpha = roughness * roughness;
    let alpha_t = anisotropy_alpha * (1.0 + anisotropy_strength);
    let alpha_b = anisotropy_alpha * (1.0 - 0.9 * anisotropy_strength);
    let (aniso_t, aniso_b) = {
        let (t0, b0) = match tangent.and_then(|t| {
            let t_raw = [t[0], t[1], t[2]];
            normalize(sub(t_raw, scale(n, dot(n, t_raw)))).map(|t_norm| {
                let handedness = if t[3] < 0.0 { -1.0 } else { 1.0 };
                (t_norm, scale(cross(n, t_norm), handedness))
            })
        }) {
            Some(frame) => frame,
            None => {
                let axis = if n[1].abs() < 0.9 {
                    [0.0, 1.0, 0.0]
                } else {
                    [1.0, 0.0, 0.0]
                };
                let t_norm = normalize(cross(axis, n)).unwrap_or([1.0, 0.0, 0.0]);
                (t_norm, cross(n, t_norm))
            }
        };
        let dir_len = (anisotropy_direction[0].powi(2) + anisotropy_direction[1].powi(2)).sqrt();
        let dir = if dir_len > 1e-6 {
            [
                anisotropy_direction[0] / dir_len,
                anisotropy_direction[1] / dir_len,
            ]
        } else {
            [1.0, 0.0]
        };
        let rotation = f64::from(material.anisotropy_rotation);
        let (sin_r, cos_r) = rotation.sin_cos();
        let rotated = [
            dir[0] * cos_r - dir[1] * sin_r,
            dir[0] * sin_r + dir[1] * cos_r,
        ];
        (
            add(scale(t0, rotated[0]), scale(b0, rotated[1])),
            add(scale(t0, -rotated[1]), scale(b0, rotated[0])),
        )
    };
    let transmitted_weight = transmission * (1.0 - metallic);
    // KHR_materials_diffuse_transmission (declarado na #183): BTDF
    // Lambertiano de luz de trás max(dot(-N,L),0) tingido só pela
    // diffuseTransmissionColor (sem baseColor). Energia: difuso
    // frontal reduzido por (1-factor) no loop; peso transmitido
    // factor*(1-metallic)*(1-transmission) — metálico e transmissão
    // especular reduzem a parcela difusa, sem dupla contagem;
    // atenuação volumétrica Beer-Lambert também se aplica (mesma
    // regra da transmissão especular). Factor 0 = legado exato.
    let diffuse_transmitted_weight = diffuse_transmission * (1.0 - metallic) * (1.0 - transmission);
    let mut sheen_rgb = [0.0; 3];
    let mut coat_rgb = [0.0; 3];
    let mut rgb = [0.0; 3];
    for (i, out) in rgb.iter_mut().enumerate() {
        *out = albedo[i]
            * 0.15
            * (1.0 - metallic * 0.5)
            * (1.0 - transmitted_weight)
            * (1.0 - diffuse_transmitted_weight)
            * occlusion
            + emissive[i];
    }
    for light in lights {
        if light
            .shadow
            .as_ref()
            .is_some_and(|shadow| shadow.occluded(fragment))
        {
            continue;
        }
        let (to_light, attenuation) = match light.kind {
            MeshLightKind::Directional => (scale(light.direction, -1.0), 1.0),
            _ => {
                let delta = sub(light.position, fragment);
                let d2 = dot(delta, delta);
                let Some(dir) = normalize(delta) else {
                    continue;
                };
                let mut att = 1.0 / (1.0 + d2);
                if let Some(range) = light.range {
                    let d = d2.sqrt();
                    if d >= range {
                        continue;
                    }
                    let x = 1.0 - (d / range).powi(2);
                    att *= x * x;
                }
                if light.kind == MeshLightKind::Spot {
                    let cosang = dot(scale(dir, -1.0), light.direction);
                    let f = ((cosang - light.cos_outer) / (light.cos_inner - light.cos_outer))
                        .clamp(0.0, 1.0);
                    att *= f * f;
                }
                (dir, att)
            }
        };
        let n_dot_l = dot(n, to_light).max(0.0);
        if n_dot_l > 0.0 {
            let half = normalize(add(to_light, view)).unwrap_or(view);
            let n_dot_h = dot(n, half).max(0.0);
            let distribution = if anisotropy_strength > 0.0 {
                // D_GGX anisotrópico: 1/(pi*alphaT*alphaB*[(T.H/alphaT)^2
                // + (B.H/alphaB)^2 + (N.H)^2]^2).
                let t_dot_h = dot(aniso_t, half) / alpha_t;
                let b_dot_h = dot(aniso_b, half) / alpha_b;
                let denom = t_dot_h * t_dot_h + b_dot_h * b_dot_h + n_dot_h * n_dot_h;
                1.0 / (std::f64::consts::PI * alpha_t * alpha_b * denom * denom)
            } else {
                let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
                a2 / (std::f64::consts::PI * denom * denom)
            };
            for i in 0..3 {
                let f0 = dielectric_f0[i] + (albedo[i] - dielectric_f0[i]) * metallic;
                let f90 = f90_dielectric + (1.0 - f90_dielectric) * metallic;
                let fresnel = f0 + (f90 - f0) * (1.0 - n_dot_v).powi(5);
                let specular =
                    distribution * fresnel * n_dot_l / (4.0 * n_dot_v.max(0.001) + 0.001);
                let diffuse = albedo[i]
                    * (1.0 - metallic)
                    * n_dot_l
                    * diffuse_weight
                    * (1.0 - transmission)
                    * (1.0 - diffuse_transmission);
                rgb[i] += (diffuse + specular) * light.radiance[i] * attenuation;
            }
        }
        if transmitted_weight > 0.0 {
            // Luz de trás atravessando o volume (BTDF aproximado
            // declarado): wrap pela normal invertida.
            let back_dot_l = dot(scale(n, -1.0), to_light).max(0.0);
            if back_dot_l > 0.0 {
                for i in 0..3 {
                    rgb[i] += albedo[i]
                        * transmitted_weight
                        * dispersion_weight[i]
                        * volume_attenuation[i]
                        * back_dot_l
                        * diffuse_weight
                        * light.radiance[i]
                        * attenuation;
                }
            }
        }
        if diffuse_transmitted_weight > 0.0 {
            // Transmissão difusa (BTDF Lambertiano declarado):
            // luz de trás tingida só pela diffuseTransmissionColor.
            let back_dot_l = dot(scale(n, -1.0), to_light).max(0.0);
            if back_dot_l > 0.0 {
                for i in 0..3 {
                    rgb[i] += diffuse_transmission_color[i]
                        * diffuse_transmitted_weight
                        * volume_attenuation[i]
                        * back_dot_l
                        * diffuse_weight
                        * light.radiance[i]
                        * attenuation;
                }
            }
        }
        if coat_weight > 0.0 {
            let coat_n_dot_l = dot(clearcoat_n, to_light).max(0.0);
            if coat_n_dot_l > 0.0 {
                let half = normalize(add(to_light, view)).unwrap_or(view);
                let coat_n_dot_h = dot(clearcoat_n, half).max(0.0);
                let denom = coat_n_dot_h * coat_n_dot_h * (clearcoat_a2 - 1.0) + 1.0;
                let distribution = clearcoat_a2 / (std::f64::consts::PI * denom * denom);
                let coat_specular = distribution * coat_weight * coat_n_dot_l
                    / (4.0 * clearcoat_n_dot_v.max(0.001) + 0.001);
                for i in 0..3 {
                    coat_rgb[i] += coat_specular * light.radiance[i] * attenuation;
                }
            }
        }
        if sheen_max > 0.0 && n_dot_l > 0.0 {
            let half = normalize(add(to_light, view)).unwrap_or(view);
            let n_dot_h = dot(n, half).max(0.0);
            let sin2h = (1.0 - n_dot_h * n_dot_h).max(0.0);
            let inv_r = 1.0 / sheen_alpha_g;
            let distribution =
                (2.0 + inv_r) * sin2h.powf(inv_r * 0.5) / (2.0 * std::f64::consts::PI);
            // Visibilidade Ashikhmin-Premoze (declarada na issue).
            let visibility = 1.0 / (4.0 * (n_dot_l + n_dot_v - n_dot_l * n_dot_v).max(0.001));
            let sheen_brdf = distribution * visibility * n_dot_l;
            for i in 0..3 {
                sheen_rgb[i] += sheen_color[i] * sheen_brdf * light.radiance[i] * attenuation;
            }
        }
    }
    for i in 0..3 {
        rgb[i] = (rgb[i] * sheen_scaling + sheen_rgb[i]) * (1.0 - coat_weight) + coat_rgb[i];
    }
    [rgb[0], rgb[1], rgb[2], alpha]
}

fn encode_channel(linear: f64) -> u8 {
    let clamped = linear.clamp(0.0, 1.0);
    (clamped.powf(1.0 / 2.2) * 255.0).round() as u8
}

struct Triangle {
    points: [V3; 3],
    normals: [V3; 3],
    tangents: Option<[[f64; 4]; 3]>,
    uvs: Option<[[f64; 2]; 3]>,
    material: Rc<ResolvedMaterial>,
    centroid_z: f64,
}

#[derive(Clone, Copy)]
struct ClipVertex {
    point: V3,
    normal: V3,
    tangent: Option<[f64; 4]>,
    uv: Option<[f64; 2]>,
}

fn lerp_vertex(a: ClipVertex, b: ClipVertex, t: f64) -> ClipVertex {
    let l3 = |x: V3, y: V3| {
        [
            x[0] + (y[0] - x[0]) * t,
            x[1] + (y[1] - x[1]) * t,
            x[2] + (y[2] - x[2]) * t,
        ]
    };
    ClipVertex {
        point: l3(a.point, b.point),
        normal: l3(a.normal, b.normal),
        tangent: match (a.tangent, b.tangent) {
            (Some(x), Some(y)) => Some(std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t)),
            _ => None,
        },
        uv: match (a.uv, b.uv) {
            (Some(x), Some(y)) => Some([x[0] + (y[0] - x[0]) * t, x[1] + (y[1] - x[1]) * t]),
            _ => None,
        },
    }
}

/// Sutherland–Hodgman contra `z <= limit` (`keep_below`) ou
/// `z >= limit`, interpolando todos os atributos no corte.
fn clip_plane(poly: Vec<ClipVertex>, limit: f64, keep_below: bool) -> Vec<ClipVertex> {
    if poly.is_empty() {
        return poly;
    }
    let inside = |v: &ClipVertex| {
        if keep_below {
            v.point[2] <= limit
        } else {
            v.point[2] >= limit
        }
    };
    let mut out = Vec::new();
    for i in 0..poly.len() {
        let (cur, prev) = (poly[i], poly[(i + poly.len() - 1) % poly.len()]);
        let (cur_in, prev_in) = (inside(&cur), inside(&prev));
        if cur_in != prev_in {
            let t = (limit - prev.point[2]) / (cur.point[2] - prev.point[2]);
            out.push(lerp_vertex(prev, cur, t.clamp(0.0, 1.0)));
        }
        if cur_in {
            out.push(cur);
        }
    }
    out
}

#[derive(Clone, Copy)]
enum Projection {
    Ortho {
        scale_x: f64,
        scale_y: f64,
        center: [f64; 2],
        near: Option<f64>,
        far: Option<f64>,
    },
    Perspective {
        tan_half_fov: f64,
        aspect_ratio: Option<f64>,
        near: f64,
        far: Option<f64>,
    },
}

/// Renderiza os draws na vista ortográfica. Determinístico: mesma
/// entrada, mesmos bytes (depth test resolve oclusão; empate exato de
/// `z` mantém o triângulo anterior na ordem de entrada).
///
/// # Errors
/// [`MeshRenderError`] em vista/draw inválido ou teto de triângulos;
/// nenhum frame parcial é devolvido.
pub fn render_meshes_ortho(
    draws: &[MeshDraw<'_>],
    mesh_view: MeshView,
) -> Result<MeshRender, MeshRenderError> {
    render_meshes_ortho_with_lights(draws, mesh_view, &[])
}
/// Como [`render_meshes_ortho`], com luzes de cena; vazio = luz fixa.
/// # Errors
/// [`MeshRenderError`] em vista/draw/luz inválidos.
pub fn render_meshes_ortho_with_lights(
    draws: &[MeshDraw<'_>],
    mesh_view: MeshView,
    lights: &[MeshLight],
) -> Result<MeshRender, MeshRenderError> {
    let view = mesh_view.view;
    if !view.pixels_per_meter.is_finite()
        || view.pixels_per_meter <= 0.0
        || !view.center[0].is_finite()
        || !view.center[1].is_finite()
    {
        return Err(MeshRenderError::InvalidView);
    }
    render_meshes(
        draws,
        view.width,
        view.height,
        Projection::Ortho {
            scale_x: view.pixels_per_meter,
            scale_y: view.pixels_per_meter,
            center: view.center,
            near: None,
            far: None,
        },
        mesh_view.camera_position,
        mesh_view.camera_rotation,
        lights,
    )
}

/// Renderiza os draws em perspectiva (fatia 4 da #139): FOV vertical,
/// clipping near/far e interpolação perspective-correct, com o mesmo
/// PBR/texturas/normal map da vista ortográfica. Determinístico.
///
/// # Errors
/// [`MeshRenderError`] em vista/draw inválido ou teto de triângulos;
/// nenhum frame parcial é devolvido.
pub fn render_meshes_perspective(
    draws: &[MeshDraw<'_>],
    view: MeshPerspectiveView,
) -> Result<MeshRender, MeshRenderError> {
    render_meshes_perspective_with_lights(draws, view, &[])
}
/// Como [`render_meshes_perspective`], com luzes de cena.
/// # Errors
/// [`MeshRenderError`] em vista/draw/luz inválidos.
pub fn render_meshes_perspective_with_lights(
    draws: &[MeshDraw<'_>],
    view: MeshPerspectiveView,
    lights: &[MeshLight],
) -> Result<MeshRender, MeshRenderError> {
    if !view.fov_deg.is_finite()
        || view.fov_deg <= 0.0
        || view.fov_deg >= 180.0
        || !view.near.is_finite()
        || view.near <= 0.0
        || !view.far.is_finite()
        || view.far <= view.near
    {
        return Err(MeshRenderError::InvalidView);
    }
    render_meshes(
        draws,
        view.width,
        view.height,
        Projection::Perspective {
            tan_half_fov: (view.fov_deg.to_radians() / 2.0).tan(),
            aspect_ratio: None,
            near: view.near,
            far: Some(view.far),
        },
        view.camera_position,
        view.camera_rotation,
        lights,
    )
}

/// Renderiza com a vista de câmera glTF resolvida (fatia 15 da
/// #161): perspectiva honra `aspectRatio`/`zfar` opcionais;
/// ortográfica exige `xmag`/`ymag` positivos e aplica clipping near/far.
///
/// # Errors
/// [`MeshRenderError`] em vista/draw/luz inválidos.
pub fn render_meshes_camera_view(
    draws: &[MeshDraw<'_>],
    view: MeshCameraView,
    lights: &[MeshLight],
) -> Result<MeshRender, MeshRenderError> {
    match view {
        MeshCameraView::Orthographic {
            width,
            height,
            xmag,
            ymag,
            near,
            far,
            camera_position,
            camera_rotation,
        } => {
            if !xmag.is_finite()
                || xmag <= 0.0
                || !ymag.is_finite()
                || ymag <= 0.0
                || !near.is_finite()
                || near < 0.0
                || !far.is_finite()
                || far <= near
            {
                return Err(MeshRenderError::InvalidView);
            }
            render_meshes(
                draws,
                width,
                height,
                Projection::Ortho {
                    scale_x: f64::from(width) / (2.0 * xmag),
                    scale_y: f64::from(height) / (2.0 * ymag),
                    center: [0.0, 0.0],
                    near: Some(near),
                    far: Some(far),
                },
                camera_position,
                camera_rotation,
                lights,
            )
        }
        MeshCameraView::Perspective {
            width,
            height,
            yfov_rad,
            aspect_ratio,
            near,
            far,
            camera_position,
            camera_rotation,
        } => {
            if !yfov_rad.is_finite()
                || yfov_rad <= 0.0
                || yfov_rad >= std::f64::consts::PI
                || aspect_ratio.is_some_and(|v| !v.is_finite() || v <= 0.0)
                || !near.is_finite()
                || near <= 0.0
                || far.is_some_and(|far| !far.is_finite() || far <= near)
            {
                return Err(MeshRenderError::InvalidView);
            }
            render_meshes(
                draws,
                width,
                height,
                Projection::Perspective {
                    tan_half_fov: (yfov_rad / 2.0).tan(),
                    aspect_ratio,
                    near,
                    far,
                },
                camera_position,
                camera_rotation,
                lights,
            )
        }
    }
}

/// Triângulos resolvidos (câmera/clipping/culling/materiais/luzes/
/// sombras) prontos para rasterizar — fronteira compartilhada entre o
/// raster CPU e o backend Vulkan (fatia 17 da #165), para os dois
/// consumirem exatamente a mesma geometria resolvida.
struct PreparedMesh {
    opaque: Vec<Triangle>,
    blended: Vec<Triangle>,
    resolved_lights: Vec<ResolvedLight>,
    warnings: Vec<String>,
    pixel_count: usize,
}

fn prepare_meshes(
    draws: &[MeshDraw<'_>],
    width_px: u32,
    height_px: u32,
    projection: Projection,
    camera_position: [f64; 3],
    camera_rotation: [f64; 4],
    lights: &[MeshLight],
) -> Result<PreparedMesh, MeshRenderError> {
    // Teto de pixels com checked_mul antes de qualquer alocação:
    // eixo dentro do PNG não basta (frame+depth hostis = OOM/overflow).
    let pixel_count = (width_px as usize).checked_mul(height_px as usize);
    if width_px == 0
        || height_px == 0
        || width_px > MAX_PNG_DIMENSION
        || height_px > MAX_PNG_DIMENSION
        || pixel_count.is_none_or(|pixels| pixels > MAX_MESH_PIXELS)
    {
        return Err(MeshRenderError::InvalidDimensions {
            width: width_px,
            height: height_px,
        });
    }
    let pixel_count = pixel_count.unwrap_or(0);
    let cam_qlen = camera_rotation.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !camera_position.iter().all(|v| v.is_finite())
        || !camera_rotation.iter().all(|v| v.is_finite())
        || !(cam_qlen.is_finite() && cam_qlen > 0.0)
    {
        return Err(MeshRenderError::InvalidView);
    }
    // Inversa do quaternion unitário = conjugado.
    let q = camera_rotation.map(|v| v / cam_qlen);
    let inv_rotation = [-q[0], -q[1], -q[2], q[3]];
    if lights.len() > MAX_MESH_LIGHTS {
        return Err(MeshRenderError::InvalidView);
    }
    let mut light_warnings = Vec::new();
    let mut resolved_lights: Vec<ResolvedLight> = if lights.is_empty() {
        vec![ResolvedLight {
            kind: MeshLightKind::Directional,
            position: [0.0; 3],
            direction: scale(
                normalize(rotate(
                    inv_rotation,
                    normalize(MESH_LIGHT_DIR).unwrap_or([0.0, 0.0, 1.0]),
                ))
                .unwrap_or([0.0, 0.0, 1.0]),
                -1.0,
            ),
            radiance: [1.0; 3],
            range: None,
            cos_outer: -1.0,
            cos_inner: 1.0,
            cast_shadow: false,
            shadow: None,
        }]
    } else {
        let mut out = Vec::new();
        for light in lights {
            let angle = light.angle_deg.unwrap_or(45.0);
            let inner_angle = light.inner_angle_deg;
            if !light
                .position
                .iter()
                .chain(&light.direction)
                .chain(&light.color)
                .all(|v| v.is_finite())
                || light.color.iter().any(|v| *v < 0.0)
                || !light.intensity.is_finite()
                || light.intensity < 0.0
                || light.range.is_some_and(|r| !r.is_finite() || r <= 0.0)
                || !(angle.is_finite() && angle > 0.0 && angle <= 180.0)
                || inner_angle.is_some_and(|v| {
                    light.kind != MeshLightKind::Spot || !(v.is_finite() && v >= 0.0 && v < angle)
                })
                || (light.kind != MeshLightKind::Point && normalize(light.direction).is_none())
            {
                return Err(MeshRenderError::InvalidView);
            }
            if light.cast_shadow && light.kind == MeshLightKind::Point {
                light_warnings.push(
                    "luz point com cast_shadow: cube map fora desta fatia; luz aplicada sem sombra"
                        .to_owned(),
                );
            }
            let direction =
                normalize(rotate(inv_rotation, light.direction)).unwrap_or([0.0, 0.0, -1.0]);
            out.push(ResolvedLight {
                kind: light.kind,
                position: to_camera(camera_position, inv_rotation, light.position),
                direction,
                radiance: light.color.map(|c| c * light.intensity),
                range: light.range,
                cos_outer: (angle.to_radians() / 2.0).cos(),
                cos_inner: inner_angle.map_or_else(
                    || (angle.to_radians() / 4.0).cos(),
                    |v| (v.to_radians() / 2.0).cos(),
                ),
                cast_shadow: light.cast_shadow,
                shadow: None,
            });
        }
        out
    };
    let mut total = 0usize;
    for (index, draw) in draws.iter().enumerate() {
        total += validate_draw(index, draw)?;
        if total > MAX_MESH_TRIANGLES {
            return Err(MeshRenderError::TooManyTriangles { count: total });
        }
    }

    let mut warnings = light_warnings;
    let mut opaque: Vec<Triangle> = Vec::new();
    // Shadow casters are collected before camera backface/near/far clipping:
    // an off-screen object may still occlude a visible receiver.
    let mut shadow_casters: Vec<Triangle> = Vec::new();
    let mut blended: Vec<Triangle> = Vec::new();
    for (draw_index, draw) in draws.iter().enumerate() {
        let instances = resolve_instances(draw_index, draw)?;
        let resolved_materials: Vec<Rc<ResolvedMaterial>> = draw
            .asset
            .materials
            .iter()
            .enumerate()
            .map(|(mi, material)| resolve_material(draw.asset, mi, material, &mut warnings))
            .collect();
        let default_resolved =
            resolve_material(draw.asset, usize::MAX, &default_material(), &mut Vec::new());
        for instance in &instances {
            let transform = instance.transform;
            let mesh = &draw.asset.meshes[instance.mesh];
            for prim in &mesh.primitives {
                let resolved = prim.material.map_or_else(
                    || Rc::clone(&default_resolved),
                    |m| Rc::clone(&resolved_materials[m]),
                );
                let material = &resolved.material;
                // Transform por vértice: instância ou mistura de juntas.
                let vertex_transform = |i: usize| -> Result<AffineTransform, MeshRenderError> {
                    match (&prim.joints, &prim.weights) {
                        (Some(joints), Some(weights)) => {
                            let mut matrix = [[0.0; 4]; 3];
                            for (joint, weight) in joints[i].iter().zip(&weights[i]) {
                                let joint_matrix = instance.joint_matrices[usize::from(*joint)];
                                for r in 0..3 {
                                    for c in 0..4 {
                                        matrix[r][c] +=
                                            f64::from(*weight) * joint_matrix.matrix[r][c];
                                    }
                                }
                            }
                            let blended = AffineTransform { matrix };
                            if !blended.is_valid() {
                                return Err(MeshRenderError::InvalidDraw {
                                    index: draw_index,
                                    reason: format!(
                                        "matriz de skinning misturada do vértice {i} não-finita, singular ou determinante <= 0"
                                    ),
                                });
                            }
                            Ok(blended)
                        }
                        _ => Ok(transform),
                    }
                };
                // Morph (fatia 14 da #159): base + Σ peso×delta em
                // espaço local, antes de skinning/transform; normal e
                // tangente renormalizadas, handedness base preservada.
                // Sem morph ou pesos todos zero: arrays base intactos
                // (frame legado byte a byte). Sombras herdam, pois os
                // triângulos nascem dos pontos deformados.
                let morph_active = !prim.morph_targets.is_empty()
                    && instance.morph_weights.iter().any(|w| *w != 0.0);
                let deform = |base: &[[f32; 3]],
                              delta_of: fn(
                    &engine_assets::MorphTarget,
                ) -> &Option<Vec<[f32; 3]>>|
                 -> Option<Vec<V3>> {
                    if !morph_active
                        || prim
                            .morph_targets
                            .iter()
                            .all(|target| delta_of(target).is_none())
                    {
                        return None;
                    }
                    Some(
                        base.iter()
                            .enumerate()
                            .map(|(vertex, base)| {
                                let mut out = base.map(f64::from);
                                for (target, weight) in
                                    prim.morph_targets.iter().zip(&instance.morph_weights)
                                {
                                    if let Some(deltas) = delta_of(target) {
                                        for axis in 0..3 {
                                            out[axis] += weight * f64::from(deltas[vertex][axis]);
                                        }
                                    }
                                }
                                out
                            })
                            .collect(),
                    )
                };
                let deformed_positions = deform(&prim.positions, |target| &target.positions);
                let deformed_normals = prim
                    .normals
                    .as_ref()
                    .and_then(|normals| deform(normals, |target| &target.normals))
                    .map(|normals| {
                        normals
                            .into_iter()
                            .map(|n| normalize(n).unwrap_or(n))
                            .collect::<Vec<_>>()
                    });
                let deformed_tangents = prim.tangents.as_ref().and_then(|tangents| {
                    let base_xyz: Vec<[f32; 3]> =
                        tangents.iter().map(|t| [t[0], t[1], t[2]]).collect();
                    deform(&base_xyz, |target| &target.tangents).map(|deformed| {
                        deformed
                            .into_iter()
                            .zip(tangents)
                            .map(|(xyz, base)| {
                                let xyz = normalize(xyz).unwrap_or(xyz);
                                [xyz[0], xyz[1], xyz[2], f64::from(base[3])]
                            })
                            .collect::<Vec<_>>()
                    })
                });
                for tri in prim.indices.as_chunks::<3>().0 {
                    let idx = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
                    let transforms = [
                        vertex_transform(idx[0])?,
                        vertex_transform(idx[1])?,
                        vertex_transform(idx[2])?,
                    ];
                    let points = idx
                        .iter()
                        .enumerate()
                        .map(|(k, i)| {
                            let local = deformed_positions
                                .as_ref()
                                .map_or_else(|| prim.positions[*i].map(f64::from), |p| p[*i]);
                            to_camera(
                                camera_position,
                                inv_rotation,
                                transforms[k].transform_point(local),
                            )
                        })
                        .collect::<Vec<_>>();
                    let points = [points[0], points[1], points[2]];
                    let face = cross(sub(points[1], points[0]), sub(points[2], points[0]));
                    let face_normal = normalize(face).unwrap_or([0.0, 0.0, 0.0]);
                    // Frente: orto = normal z > 0; perspectiva =
                    // normal voltada para a câmera (origem).
                    let centroid = scale(add(add(points[0], points[1]), points[2]), 1.0 / 3.0);
                    let facing = match projection {
                        Projection::Ortho { .. } => face_normal[2],
                        Projection::Perspective { .. } => dot(face_normal, scale(centroid, -1.0)),
                    };
                    let flip = facing < 0.0;
                    let normals = idx
                        .iter()
                        .enumerate()
                        .map(|(k, i)| {
                            let n = match (&deformed_normals, &prim.normals) {
                                (Some(deformed), _) => rotate(
                                    inv_rotation,
                                    normalize(transforms[k].transform_normal(deformed[*i]))
                                        .unwrap_or([0.0, 0.0, 1.0]),
                                ),
                                (None, Some(ns)) => {
                                    rotate(inv_rotation, transform_normal(&transforms[k], ns[*i]))
                                }
                                (None, None) => face_normal,
                            };
                            if flip {
                                scale(n, -1.0)
                            } else {
                                n
                            }
                        })
                        .collect::<Vec<_>>();
                    let normals = [normals[0], normals[1], normals[2]];
                    if resolved.normal.is_some()
                        && (prim.tangents.is_none() || prim.tex_coords.is_none())
                    {
                        let warning = format!(
                            "material {} declara normal map mas primitiva sem {}; normal geométrica usada",
                            prim.material.unwrap_or(usize::MAX),
                            if prim.tangents.is_none() { "TANGENT" } else { "UV0" }
                        );
                        if !warnings.contains(&warning) {
                            warnings.push(warning);
                        }
                    }
                    let tangents = prim.tangents.as_ref().map(|tangents| {
                        idx.iter()
                            .enumerate()
                            .map(|(k, i)| {
                                let t = tangents[*i];
                                let local = deformed_tangents.as_ref().map_or_else(
                                    || [f64::from(t[0]), f64::from(t[1]), f64::from(t[2])],
                                    |deformed| {
                                        let d = deformed[*i];
                                        [d[0], d[1], d[2]]
                                    },
                                );
                                let world = transforms[k].transform_direction(local);
                                let cam = rotate(inv_rotation, world);
                                // Backface: normal invertida já inverte a
                                // bitangente via cross(N,T); handedness
                                // original mantido (inverter também
                                // cancelaria a inversão).
                                [cam[0], cam[1], cam[2], f64::from(t[3])]
                            })
                            .collect::<Vec<_>>()
                    });
                    let tangents = tangents.map(|t| [t[0], t[1], t[2]]);
                    let uvs = prim
                        .tex_coords
                        .as_ref()
                        .map(|uvs| idx.map(|i| [f64::from(uvs[i][0]), f64::from(uvs[i][1])]));
                    if material.alpha_mode != AlphaMode::Blend {
                        shadow_casters.push(Triangle {
                            points,
                            normals,
                            tangents,
                            uvs,
                            material: Rc::clone(&resolved),
                            centroid_z: centroid[2],
                        });
                    }
                    // Camera visibility must not decide whether geometry casts a shadow.
                    if facing <= 0.0 && !material.double_sided {
                        continue;
                    }
                    // Perspectiva: clipa contra near/far antes de
                    // projetar (atributos interpolados no corte);
                    // polígono resultante vira fan de triângulos.
                    let mut poly: Vec<ClipVertex> = (0..3)
                        .map(|i| ClipVertex {
                            point: points[i],
                            normal: normals[i],
                            tangent: tangents.map(|t| t[i]),
                            uv: uvs.map(|u| u[i]),
                        })
                        .collect();
                    match projection {
                        Projection::Perspective { near, far, .. } => {
                            poly = clip_plane(poly, -near, true);
                            if let Some(far) = far {
                                poly = clip_plane(poly, -far, false);
                            }
                        }
                        Projection::Ortho { near, far, .. } => {
                            if let Some(near) = near {
                                poly = clip_plane(poly, -near, true);
                            }
                            if let Some(far) = far {
                                poly = clip_plane(poly, -far, false);
                            }
                        }
                    }
                    for fan in 1..poly.len().saturating_sub(1) {
                        let verts = [poly[0], poly[fan], poly[fan + 1]];
                        let triangle = Triangle {
                            points: verts.map(|v| v.point),
                            normals: verts.map(|v| v.normal),
                            tangents: verts[0]
                                .tangent
                                .map(|_| verts.map(|v| v.tangent.unwrap_or([0.0; 4]))),
                            uvs: verts[0].uv.map(|_| verts.map(|v| v.uv.unwrap_or([0.0; 2]))),
                            material: Rc::clone(&resolved),
                            centroid_z: verts.iter().map(|v| v.point[2]).sum::<f64>() / 3.0,
                        };
                        if material.alpha_mode == AlphaMode::Blend {
                            blended.push(triangle);
                        } else {
                            opaque.push(triangle);
                        }
                    }
                }
            }
        }
    }
    // Blend de trás para frente (menor z primeiro); ordem estável.
    blended.sort_by(|a, b| a.centroid_z.total_cmp(&b.centroid_z));
    for light in &mut resolved_lights {
        if light.cast_shadow && light.kind != MeshLightKind::Point {
            light.shadow = build_shadow_map(light, &shadow_casters);
        }
    }
    Ok(PreparedMesh {
        opaque,
        blended,
        resolved_lights,
        warnings,
        pixel_count,
    })
}

/// Vértice de malha pronto para o backend Vulkan: posição NDC Vulkan
/// (y invertido, depth [0,1]) + cor RGBA linear já sombreada por
/// vértice (PBR/texturas/normal map/luzes/sombras da resolução CPU,
/// interpolada pelo rasterizador). `blended` separa o passe sem
/// escrita de depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshVertex {
    /// Posição NDC `[x, y, depth]`.
    pub position_ndc: [f32; 3],
    /// Cor RGBA linear (alpha do material; opaco/mask = 1 no frame).
    pub color: [f32; 4],
    /// Material `alphaMode=blend` (ordenado, sem escrever depth).
    pub blended: bool,
}

/// Constrói os vértices Vulkan da vista perspectiva a partir da mesma
/// resolução do raster CPU (fatia 17 da #165): hierarquia/nós, morph,
/// skinning/animação, culling/clipping near/far e sombreamento por
/// vértice com os materiais/luzes declarados. Mask abaixo do cutoff
/// descarta o triângulo inteiro (aproximação por vértice declarada;
/// o raster CPU decide por pixel). Devolve vértices (opacos/mask
/// primeiro, blend ordenado depois), warnings e triângulos emitidos.
///
/// # Errors
/// [`MeshRenderError`] em vista/draw/luz inválidos ou teto excedido.
pub fn build_mesh_vertices_perspective(
    draws: &[MeshDraw<'_>],
    view: MeshPerspectiveView,
    lights: &[MeshLight],
) -> Result<(Vec<MeshVertex>, Vec<String>, usize), MeshRenderError> {
    if !view.fov_deg.is_finite()
        || view.fov_deg <= 0.0
        || view.fov_deg >= 180.0
        || !view.near.is_finite()
        || view.near <= 0.0
        || !view.far.is_finite()
        || view.far <= view.near
    {
        return Err(MeshRenderError::InvalidView);
    }
    let tan_half_fov = (view.fov_deg.to_radians() / 2.0).tan();
    let prepared = prepare_meshes(
        draws,
        view.width,
        view.height,
        Projection::Perspective {
            tan_half_fov,
            aspect_ratio: None,
            near: view.near,
            far: Some(view.far),
        },
        view.camera_position,
        view.camera_rotation,
        lights,
    )?;
    let aspect = f64::from(view.width) / f64::from(view.height);
    let mut vertices = Vec::new();
    let mut triangles = 0usize;
    for (tris, blended) in [(&prepared.opaque, false), (&prepared.blended, true)] {
        for tri in tris {
            let mut colors = [[0.0; 4]; 3];
            let mut masked_out = false;
            for (i, point) in tri.points.iter().enumerate() {
                let uv = tri.uvs.map(|uvs| (uvs[i], [[0.0; 2]; 2]));
                let rgba = shade(
                    &tri.material,
                    tri.normals[i],
                    tri.tangents.map(|t| t[i]),
                    *point,
                    normalize(scale(*point, -1.0)).unwrap_or([0.0, 0.0, 1.0]),
                    &prepared.resolved_lights,
                    uv,
                );
                if tri.material.material.alpha_mode == AlphaMode::Mask
                    && rgba[3] < f64::from(tri.material.material.alpha_cutoff)
                {
                    masked_out = true;
                }
                // Mesma codificação gama do frame CPU, em float: o
                // target Rgba8Unorm recebe o valor já codificado.
                // Alpha opaco/mask = 1 é o mesmo contrato do frame
                // CPU (alpha 255 fora do blend); só blend preserva o
                // alpha do material para o blending do pipeline.
                colors[i] = [
                    f64::from(encode_channel(rgba[0])) / 255.0,
                    f64::from(encode_channel(rgba[1])) / 255.0,
                    f64::from(encode_channel(rgba[2])) / 255.0,
                    if blended {
                        rgba[3].clamp(0.0, 1.0)
                    } else {
                        1.0
                    },
                ];
            }
            if masked_out {
                continue;
            }
            triangles += 1;
            for (i, point) in tri.points.iter().enumerate() {
                let d = -point[2];
                let depth = view.far / (view.far - view.near) * (1.0 - view.near / d);
                vertices.push(MeshVertex {
                    position_ndc: [
                        (point[0] / (d * tan_half_fov * aspect)) as f32,
                        (-point[1] / (d * tan_half_fov)) as f32,
                        depth.clamp(0.0, 1.0) as f32,
                    ],
                    color: colors[i].map(|c| c as f32),
                    blended,
                });
            }
        }
    }
    Ok((vertices, prepared.warnings, triangles))
}

/// Vértice cru da cena PBR GPU (fatia 18 da #167): o fragment shader
/// sombreia por fragmento, então nada de cor pré-resolvida aqui.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshPbrVertex {
    /// Posição NDC Vulkan `[x, y, depth]` (y invertido, depth [0,1]).
    pub position_ndc: [f32; 3],
    /// Coordenada homogênea W (= profundidade positiva em espaço de câmera).
    /// O executor usa-a para preservar interpolação perspectiva de varyings.
    pub clip_w: f32,
    /// Posição em espaço de câmera (câmera na origem, olha `-z`).
    pub camera_position: [f32; 3],
    /// Normal em espaço de câmera (interpolada, renormalizada no shader).
    pub normal: [f32; 3],
    /// Tangente em espaço de câmera + handedness; xyz zero sem TANGENT.
    pub tangent: [f32; 4],
    /// UV0; zero sem TEXCOORD_0 (batch sem `use_textures` não amostra).
    pub uv: [f32; 2],
}

/// Textura decodificada de um slot de material pronta para upload.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshPbrTexture {
    /// Imagem RGBA8 decodificada (linha 0 = topo).
    pub image: DecodedImage,
    /// Sampler glTF materializado (wrap/filtros).
    pub sampler: Sampler,
    /// `true` nos slots de cor (baseColor/emissive): upload sRGB,
    /// conversão para linear na amostragem; dados amostram crus.
    pub srgb: bool,
}

/// Material resolvido da cena PBR GPU: fatores + texturas por slot na
/// ordem `[baseColor, metallicRoughness, normal, occlusion, emissive,
/// specular, specularColor, clearcoat, clearcoatRoughness,
/// clearcoatNormal, sheenColor, sheenRoughness, transmission,
/// thickness, anisotropy, iridescence, iridescenceThickness,
/// diffuseTransmission, diffuseTransmissionColor, diffuse,
/// specularGlossiness]`.
/// Slot `None` = ausente/não decodificado/`texCoord != 0` (warning já
/// emitido na resolução, sombreia só pelos fatores nesse slot).
#[derive(Debug, Clone, PartialEq)]
pub struct MeshPbrMaterial {
    /// Fator de cor base RGBA linear.
    pub base_color_factor: [f32; 4],
    /// Fator metálico.
    pub metallic_factor: f32,
    /// Fator de rugosidade.
    pub roughness_factor: f32,
    /// Fator emissivo RGB.
    pub emissive_factor: [f32; 3],
    /// Modo de alpha.
    pub alpha_mode: AlphaMode,
    /// Cutoff do modo mask (decisão por fragmento).
    pub alpha_cutoff: f32,
    /// Escala do normal map.
    pub normal_scale: f32,
    /// Força da oclusão.
    pub occlusion_strength: f32,
    /// Multiplicador emissivo (`KHR_materials_emissive_strength`).
    pub emissive_strength: f32,
    /// Sem iluminação (`KHR_materials_unlit`).
    pub unlit: bool,
    /// Índice de refração (`KHR_materials_ior`, default 1.5).
    pub ior: f32,
    /// Força especular dielétrica (`KHR_materials_specular`).
    pub specular_factor: f32,
    /// Cor F0 especular dielétrica (RGB linear).
    pub specular_color_factor: [f32; 3],
    /// Intensidade da camada clearcoat (`KHR_materials_clearcoat`).
    pub clearcoat_factor: f32,
    /// Rugosidade da camada clearcoat.
    pub clearcoat_roughness_factor: f32,
    /// Escala do normal map clearcoat.
    pub clearcoat_normal_scale: f32,
    /// Cor da camada sheen (RGB linear, `KHR_materials_sheen`).
    pub sheen_color_factor: [f32; 3],
    /// Rugosidade da camada sheen.
    pub sheen_roughness_factor: f32,
    /// Fração transmitida (`KHR_materials_transmission`).
    pub transmission_factor: f32,
    /// Espessura do volume (`KHR_materials_volume`).
    pub thickness_factor: f32,
    /// Distância de atenuação volumétrica; `None` = infinito.
    pub attenuation_distance: Option<f32>,
    /// Cor de atenuação volumétrica (RGB linear).
    pub attenuation_color: [f32; 3],
    /// Força anisotrópica (`KHR_materials_anisotropy`).
    pub anisotropy_strength: f32,
    /// Rotação anisotrópica em radianos.
    pub anisotropy_rotation: f32,
    /// Fator de iridescência (`KHR_materials_iridescence`).
    pub iridescence_factor: f32,
    /// IOR do filme de iridescência.
    pub iridescence_ior: f32,
    /// Espessura mínima do filme (nm).
    pub iridescence_thickness_minimum: f32,
    /// Espessura máxima do filme (nm).
    pub iridescence_thickness_maximum: f32,
    /// Fração difusa transmitida (`KHR_materials_diffuse_transmission`).
    pub diffuse_transmission_factor: f32,
    /// Cor da luz difusa transmitida (RGB linear).
    pub diffuse_transmission_color_factor: [f32; 3],
    /// Dispersão cromática (`KHR_materials_dispersion`, 20/Abbe).
    pub dispersion_factor: f32,
    /// Workflow specular-glossiness ativo
    /// (`KHR_materials_pbrSpecularGlossiness` presente).
    pub specular_glossiness_extension_present: bool,
    /// Difuso RGBA linear do workflow SG.
    pub specular_glossiness_diffuse_factor: [f32; 4],
    /// F0 RGB linear do workflow SG.
    pub specular_glossiness_specular_factor: [f32; 3],
    /// Glossiness do workflow SG (roughness = 1 - glossiness).
    pub specular_glossiness_glossiness_factor: f32,
    /// Texturas por slot (ordem documentada acima).
    pub textures: [Option<MeshPbrTexture>; 21],
}

/// Trecho contíguo de vértices com o mesmo material/flags, na ordem
/// de emissão (opacos/mask primeiro, blend ordenado depois): desenhar
/// os batches na ordem preserva depth/blend da resolução CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshPbrBatch {
    /// Índice em [`MeshPbrScene::materials`].
    pub material_index: usize,
    /// Primeiro vértice do batch.
    pub vertex_start: usize,
    /// Quantidade de vértices (múltiplo de 3).
    pub vertex_count: usize,
    /// Material blend (sem escrever depth).
    pub blended: bool,
    /// Primitiva tinha UV0: slots de textura podem ser amostrados.
    pub use_textures: bool,
    /// Normal map aplicável (UV0 + TANGENT + slot normal presente).
    pub use_normal_map: bool,
}

/// Luz resolvida em espaço de câmera para o fragment shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshPbrLight {
    /// Tipo.
    pub kind: MeshLightKind,
    /// Posição em espaço de câmera (point/spot).
    pub position: [f32; 3],
    /// Direção de emissão em espaço de câmera (directional/spot).
    pub direction: [f32; 3],
    /// Radiância linear RGB (cor × intensidade).
    pub radiance: [f32; 3],
    /// Alcance (point/spot), se declarado.
    pub range: Option<f32>,
    /// Cosseno do semi-ângulo externo do cone (spot).
    pub cos_outer: f32,
    /// Cosseno do semi-ângulo interno do cone (spot).
    pub cos_inner: f32,
    /// Índice em [`MeshPbrScene::shadows`], se projeta sombra.
    pub shadow_index: Option<usize>,
}

/// Shadow map CPU (256²) pronto para upload como textura de depth:
/// mesma projeção/comparação do raster CPU (direcional ortográfico,
/// depth = distância ao longo da emissão, menor vence; spot
/// perspectivo pelo cone, depth = 1/t, maior vence).
#[derive(Debug, Clone, PartialEq)]
pub struct MeshPbrShadow {
    /// Eixo direito da projeção da luz (espaço de câmera).
    pub right: [f32; 3],
    /// Eixo cima da projeção da luz.
    pub up: [f32; 3],
    /// Direção de emissão normalizada.
    pub forward: [f32; 3],
    /// Origem da projeção (posição da luz no spot; zero no direcional).
    pub origin: [f32; 3],
    /// Canto mínimo do retângulo projetado.
    pub min: [f32; 2],
    /// Extensão do retângulo projetado.
    pub extent: [f32; 2],
    /// Bias da comparação de depth.
    pub bias: f32,
    /// `true` = spot perspectivo; `false` = direcional ortográfico.
    pub perspective: bool,
    /// Tangente do semi-ângulo do cone (spot).
    pub tan_half: f32,
    /// Depth por texel, `MESH_SHADOW_RESOLUTION²` entradas row-major.
    pub depth: Vec<f32>,
}

/// Cena PBR GPU preparada (fatia 18 da #167): fronteira testável sem
/// driver entre a resolução compartilhada CPU e o executor Vulkan.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshPbrScene {
    /// Vértices crus em ordem de emissão (opacos/mask, depois blend).
    pub vertices: Vec<MeshPbrVertex>,
    /// Materiais deduplicados referenciados pelos batches.
    pub materials: Vec<MeshPbrMaterial>,
    /// Batches contíguos na ordem de desenho.
    pub batches: Vec<MeshPbrBatch>,
    /// Luzes em espaço de câmera (fixa default sem luz declarada).
    pub lights: Vec<MeshPbrLight>,
    /// Shadow maps referenciados pelas luzes.
    pub shadows: Vec<MeshPbrShadow>,
    /// Warnings da resolução (slots não amostrados etc.).
    pub warnings: Vec<String>,
    /// Triângulos emitidos (mask incluso: o fragmento decide).
    pub triangles: usize,
}

/// Prepara a cena PBR por fragmento da vista perspectiva a partir da
/// mesma resolução do raster CPU (fatia 18 da #167): hierarquia/nós,
/// morph, skinning/animação, culling/clipping near/far, materiais/
/// texturas resolvidos, luzes e shadow maps CPU. Diferente de
/// [`build_mesh_vertices_perspective`], nada é sombreado por vértice
/// e mask não descarta triângulo — o fragment shader decide.
///
/// # Errors
/// [`MeshRenderError`] em vista/draw/luz inválidos, teto de
/// triângulos ou textura acima dos tetos GPU.
pub fn build_mesh_pbr_scene_perspective(
    draws: &[MeshDraw<'_>],
    view: MeshPerspectiveView,
    lights: &[MeshLight],
) -> Result<MeshPbrScene, MeshRenderError> {
    if !view.fov_deg.is_finite()
        || view.fov_deg <= 0.0
        || view.fov_deg >= 180.0
        || !view.near.is_finite()
        || view.near <= 0.0
        || !view.far.is_finite()
        || view.far <= view.near
    {
        return Err(MeshRenderError::InvalidView);
    }
    let tan_half_fov = (view.fov_deg.to_radians() / 2.0).tan();
    let prepared = prepare_meshes(
        draws,
        view.width,
        view.height,
        Projection::Perspective {
            tan_half_fov,
            aspect_ratio: None,
            near: view.near,
            far: Some(view.far),
        },
        view.camera_position,
        view.camera_rotation,
        lights,
    )?;
    let aspect = f64::from(view.width) / f64::from(view.height);
    let mut materials: Vec<MeshPbrMaterial> = Vec::new();
    let mut material_ids: Vec<(usize, usize)> = Vec::new();
    let mut texture_pixels: u64 = 0;
    let mut vertices: Vec<MeshPbrVertex> = Vec::new();
    let mut batches: Vec<MeshPbrBatch> = Vec::new();
    let mut triangles = 0usize;
    for (tris, blended) in [(&prepared.opaque, false), (&prepared.blended, true)] {
        for tri in tris {
            let resolved_ptr = Rc::as_ptr(&tri.material) as usize;
            let material_index = match material_ids.iter().find(|(ptr, _)| *ptr == resolved_ptr) {
                Some((_, index)) => *index,
                None => {
                    let material = pbr_material(&tri.material, &mut texture_pixels)?;
                    materials.push(material);
                    let index = materials.len() - 1;
                    material_ids.push((resolved_ptr, index));
                    index
                }
            };
            let use_textures = tri.uvs.is_some();
            let use_normal_map =
                use_textures && tri.tangents.is_some() && tri.material.normal.is_some();
            match batches.last_mut() {
                Some(batch)
                    if batch.material_index == material_index
                        && batch.blended == blended
                        && batch.use_textures == use_textures
                        && batch.use_normal_map == use_normal_map
                        && batch.vertex_start + batch.vertex_count == vertices.len() =>
                {
                    batch.vertex_count += 3;
                }
                _ => batches.push(MeshPbrBatch {
                    material_index,
                    vertex_start: vertices.len(),
                    vertex_count: 3,
                    blended,
                    use_textures,
                    use_normal_map,
                }),
            }
            triangles += 1;
            for (i, point) in tri.points.iter().enumerate() {
                let d = -point[2];
                let depth = view.far / (view.far - view.near) * (1.0 - view.near / d);
                vertices.push(MeshPbrVertex {
                    position_ndc: [
                        (point[0] / (d * tan_half_fov * aspect)) as f32,
                        (-point[1] / (d * tan_half_fov)) as f32,
                        depth.clamp(0.0, 1.0) as f32,
                    ],
                    clip_w: d as f32,
                    camera_position: point.map(|v| v as f32),
                    normal: tri.normals[i].map(|v| v as f32),
                    tangent: tri
                        .tangents
                        .map_or([0.0, 0.0, 0.0, 1.0], |t| t[i].map(|v| v as f32)),
                    uv: tri.uvs.map_or([0.0, 0.0], |uvs| uvs[i].map(|v| v as f32)),
                });
            }
        }
    }
    let mut shadows: Vec<MeshPbrShadow> = Vec::new();
    let mut pbr_lights: Vec<MeshPbrLight> = Vec::new();
    for light in &prepared.resolved_lights {
        let shadow_index = light.shadow.as_ref().map(|shadow| {
            shadows.push(MeshPbrShadow {
                right: shadow.right.map(|v| v as f32),
                up: shadow.up.map(|v| v as f32),
                forward: shadow.forward.map(|v| v as f32),
                origin: shadow.origin.map(|v| v as f32),
                min: shadow.min.map(|v| v as f32),
                extent: shadow.extent.map(|v| v as f32),
                bias: shadow.bias as f32,
                perspective: shadow.perspective,
                tan_half: shadow.tan_half as f32,
                depth: shadow.depth.iter().map(|v| *v as f32).collect(),
            });
            shadows.len() - 1
        });
        pbr_lights.push(MeshPbrLight {
            kind: light.kind,
            position: light.position.map(|v| v as f32),
            direction: light.direction.map(|v| v as f32),
            radiance: light.radiance.map(|v| v as f32),
            range: light.range.map(|v| v as f32),
            cos_outer: light.cos_outer as f32,
            cos_inner: light.cos_inner as f32,
            shadow_index,
        });
    }
    Ok(MeshPbrScene {
        vertices,
        materials,
        batches,
        lights: pbr_lights,
        shadows,
        warnings: prepared.warnings,
        triangles,
    })
}

/// Converte o material resolvido CPU para o material GPU, somando os
/// pixels de textura ao orçamento da cena (tetos GPU fail-closed).
fn pbr_material(
    resolved: &ResolvedMaterial,
    texture_pixels: &mut u64,
) -> Result<MeshPbrMaterial, MeshRenderError> {
    let mut slot =
        |sampled: &Sampled, srgb: bool| -> Result<Option<MeshPbrTexture>, MeshRenderError> {
            match sampled {
                None => Ok(None),
                Some((image, sampler)) => {
                    if image.width > MAX_MESH_PBR_TEXTURE_DIMENSION
                        || image.height > MAX_MESH_PBR_TEXTURE_DIMENSION
                    {
                        return Err(MeshRenderError::InvalidTexture {
                            width: image.width,
                            height: image.height,
                        });
                    }
                    *texture_pixels = texture_pixels
                        .saturating_add(u64::from(image.width) * u64::from(image.height));
                    if *texture_pixels > MAX_MESH_PBR_TEXTURE_PIXELS {
                        return Err(MeshRenderError::TooManyTexturePixels {
                            pixels: *texture_pixels,
                        });
                    }
                    Ok(Some(MeshPbrTexture {
                        image: (**image).clone(),
                        sampler: *sampler,
                        srgb,
                    }))
                }
            }
        };
    let normal_sampled: Sampled = resolved
        .normal
        .as_ref()
        .map(|(image, sampler, _)| (Rc::clone(image), *sampler));
    let occlusion_sampled: Sampled = resolved
        .occlusion
        .as_ref()
        .map(|(image, sampler, _)| (Rc::clone(image), *sampler));
    let clearcoat_normal_sampled: Sampled = resolved
        .clearcoat_normal
        .as_ref()
        .map(|(image, sampler, _)| (Rc::clone(image), *sampler));
    Ok(MeshPbrMaterial {
        base_color_factor: resolved.material.base_color_factor,
        metallic_factor: resolved.material.metallic_factor,
        roughness_factor: resolved.material.roughness_factor,
        emissive_factor: resolved.material.emissive_factor,
        alpha_mode: resolved.material.alpha_mode,
        alpha_cutoff: resolved.material.alpha_cutoff,
        normal_scale: resolved.normal.as_ref().map_or(1.0, |(_, _, s)| *s),
        occlusion_strength: resolved.occlusion.as_ref().map_or(1.0, |(_, _, s)| *s),
        emissive_strength: resolved.material.emissive_strength,
        unlit: resolved.material.unlit,
        ior: resolved.material.ior,
        specular_factor: resolved.material.specular_factor,
        specular_color_factor: resolved.material.specular_color_factor,
        clearcoat_factor: resolved.material.clearcoat_factor,
        clearcoat_roughness_factor: resolved.material.clearcoat_roughness_factor,
        clearcoat_normal_scale: resolved
            .clearcoat_normal
            .as_ref()
            .map_or(1.0, |(_, _, s)| *s),
        sheen_color_factor: resolved.material.sheen_color_factor,
        sheen_roughness_factor: resolved.material.sheen_roughness_factor,
        transmission_factor: resolved.material.transmission_factor,
        thickness_factor: resolved.material.thickness_factor,
        attenuation_distance: resolved.material.attenuation_distance,
        attenuation_color: resolved.material.attenuation_color,
        anisotropy_strength: resolved.material.anisotropy_strength,
        anisotropy_rotation: resolved.material.anisotropy_rotation,
        iridescence_factor: resolved.material.iridescence_factor,
        iridescence_ior: resolved.material.iridescence_ior,
        iridescence_thickness_minimum: resolved.material.iridescence_thickness_minimum,
        iridescence_thickness_maximum: resolved.material.iridescence_thickness_maximum,
        diffuse_transmission_factor: resolved.material.diffuse_transmission_factor,
        diffuse_transmission_color_factor: resolved.material.diffuse_transmission_color_factor,
        dispersion_factor: resolved.material.dispersion_factor,
        specular_glossiness_extension_present: resolved
            .material
            .specular_glossiness_extension_present,
        specular_glossiness_diffuse_factor: resolved.material.specular_glossiness_diffuse_factor,
        specular_glossiness_specular_factor: resolved.material.specular_glossiness_specular_factor,
        specular_glossiness_glossiness_factor: resolved
            .material
            .specular_glossiness_glossiness_factor,
        textures: [
            slot(&resolved.base_color, true)?,
            slot(&resolved.metallic_roughness, false)?,
            slot(&normal_sampled, false)?,
            slot(&occlusion_sampled, false)?,
            slot(&resolved.emissive, true)?,
            slot(&resolved.specular, false)?,
            slot(&resolved.specular_color, true)?,
            slot(&resolved.clearcoat, false)?,
            slot(&resolved.clearcoat_roughness, false)?,
            slot(&clearcoat_normal_sampled, false)?,
            slot(&resolved.sheen_color, true)?,
            slot(&resolved.sheen_roughness, false)?,
            slot(&resolved.transmission, false)?,
            slot(&resolved.thickness, false)?,
            slot(&resolved.anisotropy, false)?,
            slot(&resolved.iridescence, false)?,
            slot(&resolved.iridescence_thickness, false)?,
            slot(&resolved.diffuse_transmission, false)?,
            slot(&resolved.diffuse_transmission_color, true)?,
            // diffuse sRGB RGBA; specularGlossiness RGB sRGB com A
            // linear (o formato sRGB converte só o RGB).
            slot(&resolved.diffuse, true)?,
            slot(&resolved.specular_glossiness, true)?,
        ],
    })
}

fn render_meshes(
    draws: &[MeshDraw<'_>],
    width_px: u32,
    height_px: u32,
    projection: Projection,
    camera_position: [f64; 3],
    camera_rotation: [f64; 4],
    lights: &[MeshLight],
) -> Result<MeshRender, MeshRenderError> {
    let PreparedMesh {
        opaque,
        blended,
        resolved_lights,
        warnings,
        pixel_count,
    } = prepare_meshes(
        draws,
        width_px,
        height_px,
        projection,
        camera_position,
        camera_rotation,
        lights,
    )?;
    let (width, height) = (width_px as usize, height_px as usize);
    let mut pixels = vec![0u8; pixel_count * 4];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&BACKGROUND_RGBA);
    }
    let mut depth = vec![f64::NEG_INFINITY; pixel_count];
    let mut drawn = 0usize;

    let rasterize = |tri: &Triangle, write_depth: bool, pixels: &mut [u8], depth: &mut [f64]| {
        // Projeção -> pixel (y para cima). Perspectiva: d=-z já
        // clipado em [near, far]; inv_depth pondera os atributos.
        let (proj, inv_depth) = match projection {
            Projection::Ortho {
                scale_x,
                scale_y,
                center,
                ..
            } => (
                tri.points.map(|p| {
                    [
                        (p[0] - center[0]) * scale_x + width as f64 / 2.0,
                        height as f64 / 2.0 - (p[1] - center[1]) * scale_y,
                    ]
                }),
                [1.0; 3],
            ),
            Projection::Perspective {
                tan_half_fov,
                aspect_ratio,
                ..
            } => {
                let aspect = aspect_ratio.unwrap_or(width as f64 / height as f64);
                (
                    tri.points.map(|p| {
                        let d = -p[2];
                        [
                            (p[0] / (d * tan_half_fov * aspect) + 1.0) * width as f64 / 2.0,
                            (1.0 - p[1] / (d * tan_half_fov)) * height as f64 / 2.0,
                        ]
                    }),
                    tri.points.map(|p| 1.0 / -p[2]),
                )
            }
        };
        let area = (proj[1][0] - proj[0][0]) * (proj[2][1] - proj[0][1])
            - (proj[1][1] - proj[0][1]) * (proj[2][0] - proj[0][0]);
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let min_x = proj.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
        let max_x = proj.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_y = proj.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        let max_y = proj.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
        let x0 = (min_x.floor() as i64).clamp(0, width as i64 - 1);
        let x1 = (max_x.ceil() as i64).clamp(0, width as i64 - 1);
        let y0 = (min_y.floor() as i64).clamp(0, height as i64 - 1);
        let y1 = (max_y.ceil() as i64).clamp(0, height as i64 - 1);
        for row in y0..=y1 {
            for col in x0..=x1 {
                let (px, py) = (col as f64 + 0.5, row as f64 + 0.5);
                let w0 = ((proj[1][0] - px) * (proj[2][1] - py)
                    - (proj[1][1] - py) * (proj[2][0] - px))
                    / area;
                let w1 = ((proj[2][0] - px) * (proj[0][1] - py)
                    - (proj[2][1] - py) * (proj[0][0] - px))
                    / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                // Depth: orto z (maior vence); perspectiva 1/d
                // linear na tela (maior = mais perto vence).
                let z = match projection {
                    Projection::Ortho { .. } => {
                        w0 * tri.points[0][2] + w1 * tri.points[1][2] + w2 * tri.points[2][2]
                    }
                    Projection::Perspective { .. } => {
                        w0 * inv_depth[0] + w1 * inv_depth[1] + w2 * inv_depth[2]
                    }
                };
                let pixel = row as usize * width + col as usize;
                if z <= depth[pixel] {
                    continue;
                }
                // Pesos perspective-correct (orto: inv_depth=1).
                let denom = w0 * inv_depth[0] + w1 * inv_depth[1] + w2 * inv_depth[2];
                let (c0, c1, c2) = (
                    w0 * inv_depth[0] / denom,
                    w1 * inv_depth[1] / denom,
                    w2 * inv_depth[2] / denom,
                );
                let normal = add(
                    add(scale(tri.normals[0], c0), scale(tri.normals[1], c1)),
                    scale(tri.normals[2], c2),
                );
                let uv = tri.uvs.map(|uvs| {
                    // Derivadas UV por pixel via gradientes baricêntricos
                    // (w linear na tela): footprint p/ mag/minFilter.
                    let grad = [
                        [
                            (proj[1][1] - proj[2][1]) / area,
                            (proj[2][0] - proj[1][0]) / area,
                        ],
                        [
                            (proj[2][1] - proj[0][1]) / area,
                            (proj[0][0] - proj[2][0]) / area,
                        ],
                    ];
                    // UV perspective-correct: A/B com A=sum(w*uv/d),
                    // B=sum(w/d); derivada pelo quociente.
                    let a = [
                        w0 * uvs[0][0] * inv_depth[0]
                            + w1 * uvs[1][0] * inv_depth[1]
                            + w2 * uvs[2][0] * inv_depth[2],
                        w0 * uvs[0][1] * inv_depth[0]
                            + w1 * uvs[1][1] * inv_depth[1]
                            + w2 * uvs[2][1] * inv_depth[2],
                    ];
                    let b = denom;
                    let deriv = |axis: usize| {
                        let da = [
                            grad[0][axis] * (uvs[0][0] * inv_depth[0] - uvs[2][0] * inv_depth[2])
                                + grad[1][axis]
                                    * (uvs[1][0] * inv_depth[1] - uvs[2][0] * inv_depth[2]),
                            grad[0][axis] * (uvs[0][1] * inv_depth[0] - uvs[2][1] * inv_depth[2])
                                + grad[1][axis]
                                    * (uvs[1][1] * inv_depth[1] - uvs[2][1] * inv_depth[2]),
                        ];
                        let db = grad[0][axis] * (inv_depth[0] - inv_depth[2])
                            + grad[1][axis] * (inv_depth[1] - inv_depth[2]);
                        [
                            (da[0] * b - a[0] * db) / (b * b),
                            (da[1] * b - a[1] * db) / (b * b),
                        ]
                    };
                    ([a[0] / b, a[1] / b], [deriv(0), deriv(1)])
                });
                let tangent = tri.tangents.map(|tangents| {
                    let mut out = [0.0; 4];
                    for (axis, value) in out.iter_mut().enumerate() {
                        *value = c0 * tangents[0][axis]
                            + c1 * tangents[1][axis]
                            + c2 * tangents[2][axis];
                    }
                    out
                });
                let fragment = add(
                    add(scale(tri.points[0], c0), scale(tri.points[1], c1)),
                    scale(tri.points[2], c2),
                );
                let rgba = shade(
                    &tri.material,
                    normal,
                    tangent,
                    fragment,
                    match projection {
                        Projection::Ortho { .. } => [0.0, 0.0, 1.0],
                        Projection::Perspective { .. } => {
                            normalize(scale(fragment, -1.0)).unwrap_or([0.0, 0.0, 1.0])
                        }
                    },
                    &resolved_lights,
                    uv,
                );
                if tri.material.material.alpha_mode == AlphaMode::Mask
                    && rgba[3] < f64::from(tri.material.material.alpha_cutoff)
                {
                    continue;
                }
                if write_depth {
                    depth[pixel] = z;
                }
                let i = pixel * 4;
                if tri.material.material.alpha_mode == AlphaMode::Blend {
                    let a = rgba[3];
                    for (c, channel) in rgba.iter().take(3).enumerate() {
                        let src = encode_channel(*channel) as f64;
                        let dst = f64::from(pixels[i + c]);
                        pixels[i + c] = (src * a + dst * (1.0 - a)).round() as u8;
                    }
                    pixels[i + 3] = 255;
                } else {
                    pixels[i] = encode_channel(rgba[0]);
                    pixels[i + 1] = encode_channel(rgba[1]);
                    pixels[i + 2] = encode_channel(rgba[2]);
                    pixels[i + 3] = 255;
                }
            }
        }
    };

    for tri in &opaque {
        rasterize(tri, true, &mut pixels, &mut depth);
        drawn += 1;
    }
    for tri in &blended {
        rasterize(tri, false, &mut pixels, &mut depth);
        drawn += 1;
    }

    Ok(MeshRender {
        frame: Rgba8Frame {
            width: width_px,
            height: height_px,
            pixels,
        },
        triangles_drawn: drawn,
        warnings,
    })
}

#[cfg(test)]
mod shadow_clip_tests {
    use super::{clip_spot_triangle_frustum, dot, faces_light, sub, V3};

    #[test]
    fn spot_shadow_clips_to_all_cone_planes_and_range() {
        let origin: V3 = [0.0; 3];
        let forward: V3 = [0.0, 0.0, 1.0];
        let right: V3 = [1.0, 0.0, 0.0];
        let up: V3 = [0.0, 1.0, 0.0];
        let crossing = [[-2.0, 0.0, 1.0], [0.5, 0.0, 2.0], [0.0, 0.5, 2.0]];
        let clipped =
            clip_spot_triangle_frustum(crossing, origin, forward, right, up, 0.5, Some(3.0));
        assert!(!clipped.is_empty(), "triângulo cruza o cone");
        for triangle in &clipped {
            for point in triangle {
                let depth = dot(sub(*point, origin), forward);
                assert!((1e-6 - 1e-10..=3.0 + 1e-10).contains(&depth));
                assert!(dot(sub(*point, origin), right).abs() <= depth * 0.5 + 1e-10);
                assert!(dot(sub(*point, origin), up).abs() <= depth * 0.5 + 1e-10);
            }
        }
        assert!(
            clip_spot_triangle_frustum(
                [[3.0, 0.0, 1.0], [4.0, 0.0, 2.0], [3.0, 1.0, 2.0]],
                origin,
                forward,
                right,
                up,
                0.5,
                Some(3.0),
            )
            .is_empty(),
            "caster totalmente fora do cone lateral"
        );
        assert!(
            clip_spot_triangle_frustum(
                [[0.0, 0.0, 4.0], [0.2, 0.0, 4.0], [0.0, 0.2, 4.0]],
                origin,
                forward,
                right,
                up,
                0.5,
                Some(3.0),
            )
            .is_empty(),
            "caster além do far/range"
        );
        assert!(
            clip_spot_triangle_frustum(
                [[0.0, 0.0, -3.0], [0.2, 0.0, -2.0], [0.0, 0.2, -1.0]],
                origin,
                forward,
                right,
                up,
                0.5,
                Some(3.0),
            )
            .is_empty(),
            "caster atrás do near"
        );
    }

    #[test]
    fn shadow_map_culls_backfaces_independently_of_double_sided_material() {
        let front: [V3; 3] = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let back = [front[0], front[2], front[1]];
        let forward: V3 = [0.0, 0.0, -1.0];
        assert!(faces_light(front, forward));
        assert!(!faces_light(back, forward));
    }
}
