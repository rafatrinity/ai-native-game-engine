//! `engine-assets` — ingestão de assets (fatia 1 da issue #12).
//!
//! Importação glTF 2.0 simples (`.gltf` JSON e `.glb` binário): geometria
//! (posições, normais, UV0 e índices de primitivas triangulares) e
//! materiais PBR metallic-roughness básicos, com validação de referências
//! e diagnósticos estruturados ([`Diagnostic`] do `engine-ir`, mesmo
//! formato do erro MCP v1). Zero I/O: os bytes da fonte e das dependências
//! externas (`.bin`, imagens) entram em memória pelo chamador via
//! [`DependencyResolver`]; este crate nunca toca disco ou rede.
//!
//! Endereçamento por conteúdo e cache seguem o contrato de artefatos
//! (issue #49, `docs/architecture/05-artifact-contract.md`): a identidade
//! completa (fonte, includes externos, toolchain do importador, target
//! e opções) produz o `artifact_hash` SHA-256 canônico que é a chave do
//! [`AssetCache`], e cada resultado carrega o [`ArtifactProvenance`]
//! correspondente. Além dele, [`ImportedAsset::content_hash`] endereça só
//! o conteúdo (fonte + dependências), independente de caminho/toolchain:
//! mesmo conteúdo ⇒ mesmo `content_hash`.
//!
//! Fatia 2 da #12: imagens KTX2 (`image/ktx2` ou URI `.ktx2`) são
//! validadas como contêiner e expostas em
//! [`ImportedAsset::ktx2_textures`], com plano de transcodificação por
//! suporte real do dispositivo em [`ktx2`]. PNG e JPEG são
//! decodificados para RGBA8 com tetos de pixels conferidos no header
//! antes de alocar (fatia 2 da #135 e fatia 10 da #151). Na fatia 29
//! da #189, KTX2 concreto RGBA8/BGRA8 2D sem supercompressão também
//! decodifica o nível base para RGBA8 (Basis/comprimido/
//! supercomprimido/cubemap/array/3D/1D seguem plano +
//! `Unsupported` explícito). Skinning e animação TRS são importados
//! na fatia 12 da #155; morph targets e canal `weights` na fatia 14
//! da #159. Câmeras na fatia 15 da #161 e luzes
//! `KHR_lights_punctual` na fatia 16 da #163. Materiais
//! `KHR_materials_emissive_strength`/`KHR_materials_unlit` na
//! fatia 20 da #171, `KHR_materials_ior`/`KHR_materials_specular`
//! na fatia 21 da #173, `KHR_materials_clearcoat` na fatia 22
//! da #175, `KHR_materials_sheen` na fatia 23 da #177,
//! `KHR_materials_transmission`/`KHR_materials_volume` na
//! fatia 24 da #179, `KHR_materials_anisotropy`/
//! `KHR_materials_iridescence` na fatia 25 da #181,
//! `KHR_materials_diffuse_transmission` na fatia 26 da #183,
//! `KHR_materials_dispersion` na fatia 27 da #185,
//! `KHR_materials_pbrSpecularGlossiness` na fatia 28 da #187 e
//! KTX2 RGBA8/BGRA8 Basis-free na fatia 29 da #189.
//!
//! Fora do escopo (explícito, nunca silencioso): decodificação Basis
//! em si, morph de UV/cor, primitivas não triangulares, accessors
//! sparse e `extensionsRequired` não suportadas (exceto
//! `KHR_lights_punctual`, `KHR_materials_emissive_strength`,
//! `KHR_materials_unlit`, `KHR_materials_ior`,
//! `KHR_materials_specular`, `KHR_materials_clearcoat`,
//! `KHR_materials_sheen`, `KHR_materials_transmission`,
//! `KHR_materials_volume`, `KHR_materials_anisotropy`,
//! `KHR_materials_iridescence`,
//! `KHR_materials_diffuse_transmission`,
//! `KHR_materials_dispersion` e
//! `KHR_materials_pbrSpecularGlossiness`, suportadas).

use std::collections::{BTreeMap, BTreeSet};

use engine_artifact::{ArtifactIdentity, ArtifactInputFile, ArtifactProvenance};
use engine_ir::pak::sha256_prefixed;
use engine_ir::{Diagnostic, Severity};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub mod ktx2;

pub use engine_artifact::ArtifactToolchain;
pub use ktx2::Ktx2Texture;

/// Versão do importador materializada nas opções da identidade (#49):
/// mudar a semântica da importação exige incrementar, para o cache nunca
/// entregar resultado de uma semântica antiga sob a mesma chave.
pub const IMPORTER_VERSION: u32 = 20;
/// Teto de morph targets por primitiva (fatia 14 da #159): acima dele
/// a importação reprova com `ASSET_LIMIT_EXCEEDED`, nunca trunca.
pub const MAX_MORPH_TARGETS: usize = 64;
/// Teto de bytes da fonte (`.gltf`/`.glb`) aceita nesta fatia.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
/// Teto de bytes somados dos buffers resolvidos.
pub const MAX_BUFFER_BYTES_TOTAL: usize = 256 * 1024 * 1024;
/// Teto de memória de dependências resolvidas (buffers + imagens),
/// imposto incrementalmente durante a resolução: buffer cujo
/// `byteLength` declarado já estoura o orçamento restante nem é
/// resolvido, e nenhuma dependência seguinte é resolvida após o teto.
pub const MAX_DEPENDENCY_BYTES_TOTAL: usize = MAX_BUFFER_BYTES_TOTAL;
/// Teto de elementos por accessor (protege contra accessor sem bufferView
/// declarando contagem absurda e forçando alocação).
pub const MAX_ACCESSOR_COUNT: u64 = 16_777_216;
/// Teto de pixels por imagem decodificada (PNG/JPEG/KTX2 RGBA8).
pub const MAX_IMAGE_PIXELS: usize = 16_777_216;
/// Teto somado de pixels decodificados (PNG + JPEG + KTX2) por asset.
pub const MAX_DECODED_IMAGE_PIXELS_TOTAL: usize = 33_554_432;

const CONTENT_HASH_DOMAIN: &[u8] = b"engine-asset-content-v1\0";

/// Resolve uma dependência externa do glTF (URI relativa já validada e
/// percent-decodificada) para os bytes dela. `None` = dependência ausente,
/// que reprova a importação com `ASSET_MISSING_DEPENDENCY`.
///
/// O segundo argumento é o orçamento restante de dependências
/// ([`MAX_DEPENDENCY_BYTES_TOTAL`] menos o já resolvido): o resolver
/// nunca deve materializar mais que `limite + 1` bytes — o byte extra é
/// a sentinela que distingue "exatamente no teto" de "acima do teto"
/// sem ler/alocar a dependência inteira. Devolver mais que o limite
/// reprova com `ASSET_LIMIT_EXCEEDED` e os bytes são descartados.
pub type DependencyResolver<'a> = dyn Fn(&str, usize) -> Option<Vec<u8>> + 'a;

/// Modo de alpha do material (glTF `alphaMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    /// Opaco (default do glTF).
    Opaque,
    /// Recorte por `alpha_cutoff`.
    Mask,
    /// Mistura (blend).
    Blend,
}

/// Referência a uma textura do documento glTF (índice validado).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TextureRef {
    /// Índice em `textures[]` do documento.
    pub texture: usize,
    /// Conjunto de UV (`texCoord`, default 0).
    pub tex_coord: u32,
    /// Escala do mapa normal (`normalTexture.scale`, default 1);
    /// `None` nos demais slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// Força da oclusão (`occlusionTexture.strength`, default 1);
    /// `None` nos demais slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
}

/// Modo de repetição de UV do sampler glTF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WrapMode {
    /// `REPEAT` (10497, default).
    Repeat,
    /// `CLAMP_TO_EDGE` (33071).
    ClampToEdge,
    /// `MIRRORED_REPEAT` (33648).
    MirroredRepeat,
}

/// Filtro de amostragem (mipmap do glTF mapeia para o filtro base no
/// tier CPU, sem mipmaps nesta fatia).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterMode {
    /// `NEAREST` (9728) e variantes mipmap nearest.
    Nearest,
    /// `LINEAR` (9729, default) e variantes mipmap linear.
    Linear,
}

/// Sampler glTF materializado com defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sampler {
    /// Filtro de magnificação.
    pub mag_filter: FilterMode,
    /// Filtro de minificação (base, sem mipmaps no tier CPU).
    pub min_filter: FilterMode,
    /// Wrap do eixo U.
    pub wrap_s: WrapMode,
    /// Wrap do eixo V.
    pub wrap_t: WrapMode,
}
impl Default for Sampler {
    fn default() -> Self {
        Self {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            wrap_s: WrapMode::Repeat,
            wrap_t: WrapMode::Repeat,
        }
    }
}

/// Imagem decodificada para RGBA8 (PNG/JPEG/KTX2 RGBA8/BGRA8;
/// linha 0 = topo, como no glTF; bytes sRGB/linear preservados).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedImage {
    /// Largura em pixels.
    pub width: u32,
    /// Altura em pixels.
    pub height: u32,
    /// Pixels RGBA8, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// Estado da imagem de uma textura: decodificada
/// (PNG/JPEG/KTX2 RGBA8/BGRA8) ou explicitamente não decodificada
/// (KTX2 Basis/comprimido/supercomprimido/sem source) — nunca
/// fallback silencioso; o consumidor gera warning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TextureImage {
    /// PNG/JPEG/KTX2 RGBA8/BGRA8 decodificado para RGBA8.
    Decoded(DecodedImage),
    /// Formato reconhecido mas não decodificado nesta fatia.
    Unsupported {
        /// Formato declarado/detectado (ex.: `image/ktx2`).
        format: String,
    },
}

/// Textura do documento (`textures[]`, na ordem declarada).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Texture {
    /// Sampler materializado (default se ausente).
    pub sampler: Sampler,
    /// Imagem decodificada ou estado explícito.
    pub image: TextureImage,
}

/// Material PBR metallic-roughness básico importado, com os defaults do
/// glTF 2.0 já materializados.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PbrMaterial {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// `pbrMetallicRoughness.baseColorFactor` (RGBA linear, default branco).
    pub base_color_factor: [f32; 4],
    /// `pbrMetallicRoughness.metallicFactor` (default 1).
    pub metallic_factor: f32,
    /// `pbrMetallicRoughness.roughnessFactor` (default 1).
    pub roughness_factor: f32,
    /// `emissiveFactor` (RGB, default preto).
    pub emissive_factor: [f32; 3],
    /// `alphaMode` (default opaco).
    pub alpha_mode: AlphaMode,
    /// `alphaCutoff` (default 0.5).
    pub alpha_cutoff: f32,
    /// `doubleSided` (default `false`).
    pub double_sided: bool,
    /// Textura de cor base, se declarada.
    pub base_color_texture: Option<TextureRef>,
    /// Textura metallic-roughness, se declarada.
    pub metallic_roughness_texture: Option<TextureRef>,
    /// Textura normal, se declarada.
    pub normal_texture: Option<TextureRef>,
    /// Textura de oclusão, se declarada.
    pub occlusion_texture: Option<TextureRef>,
    /// Textura emissiva, se declarada.
    pub emissive_texture: Option<TextureRef>,
    /// `KHR_materials_emissive_strength.emissiveStrength`
    /// (default 1, finito >= 0): multiplica emissivo.
    #[serde(default = "default_emissive_strength")]
    pub emissive_strength: f32,
    /// `KHR_materials_unlit`: sem iluminação (só base color).
    #[serde(default)]
    pub unlit: bool,
    /// `KHR_materials_ior.ior` (default 1.5, finito >= 0; 0 é o
    /// caso especial F0=1 da conversão specular-glossiness).
    #[serde(default = "default_ior")]
    pub ior: f32,
    /// `KHR_materials_specular.specularFactor` (default 1, [0,1]).
    #[serde(default = "default_specular_factor")]
    pub specular_factor: f32,
    /// `KHR_materials_specular.specularColorFactor` (RGB linear,
    /// default branco, finito >= 0, pode passar de 1).
    #[serde(default = "default_specular_color_factor")]
    pub specular_color_factor: [f32; 3],
    /// Textura de força especular (canal A), se declarada.
    #[serde(default)]
    pub specular_texture: Option<TextureRef>,
    /// Textura de cor especular (RGB sRGB), se declarada.
    #[serde(default)]
    pub specular_color_texture: Option<TextureRef>,
    /// `KHR_materials_clearcoat.clearcoatFactor` (default 0, [0,1]).
    #[serde(default)]
    pub clearcoat_factor: f32,
    /// Textura de intensidade clearcoat (canal R), se declarada.
    #[serde(default)]
    pub clearcoat_texture: Option<TextureRef>,
    /// `KHR_materials_clearcoat.clearcoatRoughnessFactor`
    /// (default 0, [0,1]).
    #[serde(default)]
    pub clearcoat_roughness_factor: f32,
    /// Textura de rugosidade clearcoat (canal G), se declarada.
    #[serde(default)]
    pub clearcoat_roughness_texture: Option<TextureRef>,
    /// Normal map da camada clearcoat (linear, `scale`), se declarado.
    #[serde(default)]
    pub clearcoat_normal_texture: Option<TextureRef>,
    /// `KHR_materials_sheen.sheenColorFactor` (RGB linear,
    /// default preto, [0,1] por canal; zero desliga a camada).
    #[serde(default)]
    pub sheen_color_factor: [f32; 3],
    /// Textura de cor sheen (RGB sRGB), se declarada.
    #[serde(default)]
    pub sheen_color_texture: Option<TextureRef>,
    /// `KHR_materials_sheen.sheenRoughnessFactor` (default 0, [0,1]).
    #[serde(default)]
    pub sheen_roughness_factor: f32,
    /// Textura de rugosidade sheen (canal A), se declarada.
    #[serde(default)]
    pub sheen_roughness_texture: Option<TextureRef>,
    /// `KHR_materials_transmission.transmissionFactor`
    /// (default 0, [0,1]): fração do difuso transmitida.
    #[serde(default)]
    pub transmission_factor: f32,
    /// Textura de transmissão (canal R linear), se declarada.
    #[serde(default)]
    pub transmission_texture: Option<TextureRef>,
    /// Presença de `KHR_materials_volume` no material de origem.
    /// Necessário separadamente de thickness (que pode ser zero).
    #[serde(default)]
    pub volume_extension_present: bool,
    /// `KHR_materials_volume.thicknessFactor` (default 0,
    /// finito >= 0, unidades do mundo).
    #[serde(default)]
    pub thickness_factor: f32,
    /// Textura de espessura (canal G linear), se declarada.
    #[serde(default)]
    pub thickness_texture: Option<TextureRef>,
    /// `KHR_materials_volume.attenuationDistance` (finito > 0);
    /// `None` = infinito (default, sem atenuação volumétrica).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attenuation_distance: Option<f32>,
    /// `KHR_materials_volume.attenuationColor` (RGB linear,
    /// default branco, [0,1] por canal).
    #[serde(default = "default_attenuation_color")]
    pub attenuation_color: [f32; 3],
    /// `KHR_materials_anisotropy.anisotropyStrength`
    /// (default 0, [0,1]): força do GGX anisotrópico.
    #[serde(default)]
    pub anisotropy_strength: f32,
    /// `KHR_materials_anisotropy.anisotropyRotation`
    /// (default 0, finito, radianos no plano tangente).
    #[serde(default)]
    pub anisotropy_rotation: f32,
    /// Textura de anisotropia (linear: RG direção tangente
    /// `*2-1`, B força multiplicando strength), se declarada.
    #[serde(default)]
    pub anisotropy_texture: Option<TextureRef>,
    /// `KHR_materials_iridescence.iridescenceFactor`
    /// (default 0, [0,1]): mistura do thin-film no F0 dielétrico.
    #[serde(default)]
    pub iridescence_factor: f32,
    /// Textura de iridescência (canal R linear), se declarada.
    #[serde(default)]
    pub iridescence_texture: Option<TextureRef>,
    /// `KHR_materials_iridescence.iridescenceIor`
    /// (default 1.3, finito >= 1).
    #[serde(default = "default_iridescence_ior")]
    pub iridescence_ior: f32,
    /// `KHR_materials_iridescence.iridescenceThicknessMinimum`
    /// (default 100, finito >= 0, nanômetros).
    #[serde(default = "default_iridescence_thickness_minimum")]
    pub iridescence_thickness_minimum: f32,
    /// `KHR_materials_iridescence.iridescenceThicknessMaximum`
    /// (default 400, finito >= 0 e >= mínimo, nanômetros; sem
    /// textura de espessura é o valor usado).
    #[serde(default = "default_iridescence_thickness_maximum")]
    pub iridescence_thickness_maximum: f32,
    /// Textura de espessura do filme (canal G linear interpola
    /// mínimo..máximo), se declarada.
    #[serde(default)]
    pub iridescence_thickness_texture: Option<TextureRef>,
    /// `KHR_materials_diffuse_transmission.diffuseTransmissionFactor`
    /// (default 0, [0,1]): fração do difuso transmitida difusamente.
    #[serde(default)]
    pub diffuse_transmission_factor: f32,
    /// Textura de transmissão difusa (canal A linear multiplica o
    /// factor), se declarada.
    #[serde(default)]
    pub diffuse_transmission_texture: Option<TextureRef>,
    /// `KHR_materials_diffuse_transmission`
    /// `.diffuseTransmissionColorFactor` (RGB linear, default
    /// branco, [0,1] por canal): cor da luz difusa transmitida.
    #[serde(default = "default_diffuse_transmission_color_factor")]
    pub diffuse_transmission_color_factor: [f32; 3],
    /// Textura de cor da transmissão difusa (RGB sRGB multiplica o
    /// colorFactor), se declarada.
    #[serde(default)]
    pub diffuse_transmission_color_texture: Option<TextureRef>,
    /// Presença de `KHR_materials_dispersion` na origem, inclusive
    /// quando o fator é zero; preserva a dependência normativa.
    #[serde(default)]
    pub dispersion_extension_present: bool,
    /// `KHR_materials_dispersion.dispersion` (default 0, finito e
    /// não-negativo; 20/número de Abbe, sem textura): separação
    /// cromática do volume transmissivo. 0 = sem dispersão.
    #[serde(default)]
    pub dispersion_factor: f32,
    /// Presença de `KHR_materials_pbrSpecularGlossiness` na origem:
    /// o workflow specular-glossiness substitui o
    /// metallic-roughness no shading mesmo com todos os defaults,
    /// então a presença viaja separada dos fatores.
    #[serde(default)]
    pub specular_glossiness_extension_present: bool,
    /// `KHR_materials_pbrSpecularGlossiness.diffuseFactor` (RGBA
    /// linear, default branco, [0,1] por canal).
    #[serde(default = "default_specular_glossiness_diffuse_factor")]
    pub specular_glossiness_diffuse_factor: [f32; 4],
    /// Textura difusa specular-glossiness (sRGB, RGBA), se declarada.
    #[serde(default)]
    pub specular_glossiness_diffuse_texture: Option<TextureRef>,
    /// `KHR_materials_pbrSpecularGlossiness.specularFactor` (RGB
    /// linear, default branco, [0,1] por canal): o F0 do workflow.
    #[serde(default = "default_specular_glossiness_specular_factor")]
    pub specular_glossiness_specular_factor: [f32; 3],
    /// `KHR_materials_pbrSpecularGlossiness.glossinessFactor`
    /// (default 1, [0,1]): roughness = 1 - glossiness.
    #[serde(default = "default_specular_glossiness_glossiness_factor")]
    pub specular_glossiness_glossiness_factor: f32,
    /// Textura specular-glossiness (RGB sRGB = specular, A linear
    /// = glossiness), se declarada.
    #[serde(default)]
    pub specular_glossiness_texture: Option<TextureRef>,
}

fn default_emissive_strength() -> f32 {
    1.0
}

fn default_ior() -> f32 {
    1.5
}

fn default_specular_factor() -> f32 {
    1.0
}

fn default_specular_color_factor() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_attenuation_color() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_iridescence_ior() -> f32 {
    1.3
}

fn default_iridescence_thickness_minimum() -> f32 {
    100.0
}

fn default_iridescence_thickness_maximum() -> f32 {
    400.0
}

fn default_diffuse_transmission_color_factor() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_specular_glossiness_diffuse_factor() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

fn default_specular_glossiness_specular_factor() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_specular_glossiness_glossiness_factor() -> f32 {
    1.0
}

/// Morph target importado (`primitives[].targets[]`, fatia 14 da
/// #159): deltas por vértice somados à base com peso. Só
/// `POSITION`/`NORMAL`/`TANGENT` (VEC3 float; tangente morph é delta
/// xyz, a handedness `w` vem da tangente base). Todos os targets de
/// uma primitiva declaram o mesmo conjunto de atributos, e
/// `NORMAL`/`TANGENT` morph exigem o atributo base correspondente.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MorphTarget {
    /// Deltas `POSITION`, se declarados (contagem de `positions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub positions: Option<Vec<[f32; 3]>>,
    /// Deltas `NORMAL`, se declarados (contagem de `positions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normals: Option<Vec<[f32; 3]>>,
    /// Deltas xyz de `TANGENT`, se declarados (contagem de `positions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangents: Option<Vec<[f32; 3]>>,
}

/// Primitiva triangular importada. Índices sempre presentes (primitiva sem
/// `indices` no glTF ganha a sequência `0..n`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Primitive {
    /// Posições `POSITION` (metros, Y-up como no glTF).
    pub positions: Vec<[f32; 3]>,
    /// Normais `NORMAL`, se declaradas (mesma contagem das posições).
    pub normals: Option<Vec<[f32; 3]>>,
    /// UVs `TEXCOORD_0`, se declarados (mesma contagem das posições).
    pub tex_coords: Option<Vec<[f32; 2]>>,
    /// Tangentes `TANGENT` (xyz + handedness w=±1), se declaradas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangents: Option<Vec<[f32; 4]>>,
    /// Índices de triângulos (contagem múltipla de 3, todos < vértices).
    pub indices: Vec<u32>,
    /// Índice em [`ImportedAsset::materials`], se a primitiva declara material.
    pub material: Option<usize>,
    /// `JOINTS_0`: índices na lista de juntas da skin do nó.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joints: Option<Vec<[u16; 4]>>,
    /// `WEIGHTS_0`: pesos correspondentes (soma ~1 por vértice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<Vec<[f32; 4]>>,
    /// Morph targets na ordem declarada (vazio sem morph; todas as
    /// primitivas de uma mesh têm a mesma contagem, até
    /// [`MAX_MORPH_TARGETS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub morph_targets: Vec<MorphTarget>,
}

/// Malha importada (`meshes[]` do documento, na ordem declarada).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mesh {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// Primitivas da malha (pelo menos uma).
    pub primitives: Vec<Primitive>,
    /// Pesos morph default (`meshes[].weights`) materializados: uma
    /// entrada por target (zeros sem declaração); vazio sem morph.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub morph_weights: Vec<f32>,
}

/// Projeção de câmera glTF (fatia 15 da #161).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CameraProjection {
    /// Perspectiva: `yfov` vertical em radianos `(0, π)`.
    Perspective {
        /// Aspecto x/y declarado; `None` usa o aspecto do frame.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aspect_ratio: Option<f64>,
        /// FOV vertical em radianos.
        yfov: f64,
        /// Plano distante opcional; `None` = sem clipping distante.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zfar: Option<f64>,
        /// Plano próximo `> 0`.
        znear: f64,
    },
    /// Ortográfica: semi-extensões positivas conforme glTF 2.0.
    Orthographic {
        /// Semi-largura em metros, `> 0`.
        xmag: f64,
        /// Semi-altura em metros, `> 0`.
        ymag: f64,
        /// Plano distante `> znear`.
        zfar: f64,
        /// Plano próximo `>= 0`.
        znear: f64,
    },
}

/// Câmera importada (`cameras[]`, fatia 15 da #161).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// Projeção validada fail-closed.
    pub projection: CameraProjection,
}

/// Tipo de luz pontual `KHR_lights_punctual` (fatia 16 da #163).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PunctualLightKind {
    /// Direcional: emissão no `-Z` local, sem atenuação.
    Directional,
    /// Pontual: emite em todas as direções da origem do nó.
    Point,
    /// Spot: cone no `-Z` local.
    Spot,
}

/// Luz importada (`extensions.KHR_lights_punctual.lights[]`, fatia
/// 16 da #163), defaults da extensão materializados.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PunctualLight {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// Tipo validado fail-closed.
    pub kind: PunctualLightKind,
    /// Cor linear RGB não-negativa (default branco).
    pub color: [f64; 3],
    /// Intensidade não-negativa (default 1; lux em directional,
    /// candela em point/spot — o tier CPU aplica a convenção do
    /// renderer sem conversão de unidade).
    pub intensity: f64,
    /// Corte de distância `> 0` (point/spot); `None` = sem corte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,
    /// Meio-ângulo interno do cone em radianos (só spot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inner_cone_angle: Option<f64>,
    /// Meio-ângulo externo do cone em radianos (só spot, `<= π/2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer_cone_angle: Option<f64>,
}

/// Nó importado (`nodes[]`): transform local afim 3x4 (linhas),
/// composto de TRS ou `matrix` na importação.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// Índice em [`ImportedAsset::meshes`], se o nó desenha mesh.
    pub mesh: Option<usize>,
    /// Filhos (`nodes[]`), na ordem declarada.
    pub children: Vec<usize>,
    /// Transform local: linhas `[a b c tx]`, `[d e f ty]`, `[g h i tz]`.
    pub transform: [[f64; 4]; 3],
    /// Índice em [`ImportedAsset::skins`], se o nó é skinned mesh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<usize>,
    /// Índice em [`ImportedAsset::cameras`], se o nó é câmera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<usize>,
    /// Índice em [`ImportedAsset::lights`], se o nó é luz pontual.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<usize>,
    /// TRS local materializado (defaults glTF); base da animação.
    #[serde(default)]
    pub translation: [f64; 3],
    /// Quaternion local `[x,y,z,w]` materializado.
    #[serde(default = "default_rotation")]
    pub rotation: [f64; 4],
    /// Escala local materializada.
    #[serde(default = "default_scale")]
    pub scale: [f64; 3],
    /// `true` se o transform veio de `matrix` (animação TRS não se aplica).
    #[serde(default)]
    pub has_matrix: bool,
    /// Override de pesos morph (`nodes[].weights`): uma entrada por
    /// target da mesh referenciada; `None` usa o default da mesh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morph_weights: Option<Vec<f32>>,
}

fn default_rotation() -> [f64; 4] {
    [0.0, 0.0, 0.0, 1.0]
}
fn default_scale() -> [f64; 3] {
    [1.0, 1.0, 1.0]
}

/// Skin importada (`skins[]`): juntas são nós; inverse bind na mesma ordem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skin {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// Nós-junta, na ordem declarada (índices de `JOINTS_0` apontam aqui).
    pub joints: Vec<usize>,
    /// Matrizes inverse-bind afins 3x4 (identidade se ausentes no glTF).
    pub inverse_bind_matrices: Vec<[[f64; 4]; 3]>,
    /// Nó skeleton declarado, se houver.
    pub skeleton: Option<usize>,
}

/// Interpolação de sampler de animação glTF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationInterpolation {
    /// Mantém keyframe anterior.
    Step,
    /// Interpola (slerp em rotação).
    Linear,
    /// Hermite com tangentes.
    CubicSpline,
}

/// Propriedade animada de um nó.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationPath {
    /// Translação do nó.
    Translation,
    /// Rotação quaternion do nó.
    Rotation,
    /// Escala do nó.
    Scale,
    /// Pesos morph do nó (fatia 14 da #159).
    Weights,
}

/// Sampler: tempos crescentes e valores (VEC3 ou VEC4 no 4º componente).
/// Cubic spline guarda [in-tangent, valor, out-tangent] por keyframe.
/// Sampler de canal `weights` guarda escalares em `scalar_values`
/// (um por target e keyframe, 3x em cubic spline) e `values` vazio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimationSampler {
    /// Tempos em segundos, estritamente crescentes.
    pub times: Vec<f32>,
    /// Valores por keyframe (3x em cubic spline); vazio em `weights`.
    pub values: Vec<[f32; 4]>,
    /// Componentes úteis por valor (3 ou 4); em `weights`, o número
    /// de targets (escalares por keyframe).
    pub components: usize,
    /// Interpolação declarada.
    pub interpolation: AnimationInterpolation,
    /// Escalares do canal `weights` (targets × keyframes, 3x em
    /// cubic spline); vazio nos canais TRS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scalar_values: Vec<f32>,
}

/// Canal: sampler aplicado a uma propriedade de um nó.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimationChannel {
    /// Índice do sampler na animação.
    pub sampler: usize,
    /// Nó alvo.
    pub node: usize,
    /// Propriedade alvo.
    pub path: AnimationPath,
}

/// Animação importada (`animations[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Animation {
    /// Nome declarado, se houver.
    pub name: Option<String>,
    /// Canais na ordem declarada.
    pub channels: Vec<AnimationChannel>,
    /// Samplers na ordem declarada.
    pub samplers: Vec<AnimationSampler>,
}

/// Dependência externa resolvida (buffer `.bin` ou imagem), endereçada
/// pelo SHA-256 dos bytes efetivamente usados.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDependency {
    /// URI relativa normalizada (percent-decodificada).
    pub uri: String,
    /// `sha256:<hex>` dos bytes usados.
    pub sha256: String,
    /// Quantidade de bytes usados.
    pub byte_len: u64,
}

/// Resultado validado da importação, endereçado por hash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedAsset {
    /// Hash só do conteúdo (fonte + dependências), independente de
    /// caminho, toolchain e target: mesmo conteúdo ⇒ mesmo hash.
    pub content_hash: String,
    /// Manifesto de proveniência do contrato #49; `artifact_hash` é a
    /// chave do cache (identidade completa, inclui caminho e toolchain).
    pub provenance: ArtifactProvenance,
    /// Dependências externas resolvidas, ordenadas por URI.
    pub dependencies: Vec<ResolvedDependency>,
    /// Malhas importadas.
    pub meshes: Vec<Mesh>,
    /// Materiais PBR importados.
    pub materials: Vec<PbrMaterial>,
    /// Texturas KTX2 validadas das imagens declaradas (fatia 2 da #12),
    /// na ordem de `images[]`; imagens não-KTX2 não entram aqui.
    #[serde(default)]
    pub ktx2_textures: Vec<Ktx2Texture>,
    /// Texturas na ordem de `textures[]` (fatia 2 da #135, JPEG na
    /// fatia 10 da #151, KTX2 RGBA8/BGRA8 na fatia 29 da #189):
    /// PNG/JPEG/KTX2 concreto decodificados; KTX2
    /// Basis/comprimido/supercomprimido como estado explícito.
    #[serde(default)]
    pub textures: Vec<Texture>,
    /// Nós importados na ordem de `nodes[]` (fatia 8 da #147).
    #[serde(default)]
    pub nodes: Vec<Node>,
    /// Raízes da cena default (`scene` ou primeira cena). Vazio sem
    /// `nodes`/`scenes`: render legado desenha todas as meshes.
    #[serde(default)]
    pub scene_roots: Vec<usize>,
    /// Skins na ordem de `skins[]` (fatia 12 da #155).
    #[serde(default)]
    pub skins: Vec<Skin>,
    /// Animações na ordem de `animations[]` (fatia 12 da #155).
    #[serde(default)]
    pub animations: Vec<Animation>,
    /// Câmeras na ordem de `cameras[]` (fatia 15 da #161).
    #[serde(default)]
    pub cameras: Vec<Camera>,
    /// Luzes na ordem de `KHR_lights_punctual.lights[]` (fatia 16
    /// da #163).
    #[serde(default)]
    pub lights: Vec<PunctualLight>,
}

/// Importador glTF com a identidade de toolchain/target exigida pelo
/// contrato #49. Quem compõe o processo (CLI/MCP/export) materializa o
/// checksum real do binário importador; este crate não inventa proveniência.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GltfImporter {
    toolchain: ArtifactToolchain,
    target: String,
}

impl GltfImporter {
    /// Cria o importador para uma toolchain e target estáveis.
    pub fn new(toolchain: ArtifactToolchain, target: impl Into<String>) -> Self {
        Self {
            toolchain,
            target: target.into(),
        }
    }

    /// Importa e valida um glTF 2.0 (`.gltf` ou `.glb`) em memória.
    ///
    /// `source_path` é o caminho relativo ao projeto (entra na identidade
    /// #49). Referências quebradas e conteúdo inválido reprovam com a
    /// lista completa de diagnósticos estruturados, ordenada
    /// deterministicamente; nunca há fallback silencioso.
    pub fn import(
        &self,
        source_path: &str,
        source_bytes: &[u8],
        resolver: &DependencyResolver<'_>,
    ) -> Result<ImportedAsset, Vec<Diagnostic>> {
        let prepared = self.prepare(source_path, source_bytes, resolver)?;
        self.finish(prepared)
    }

    fn prepare(
        &self,
        source_path: &str,
        source_bytes: &[u8],
        resolver: &DependencyResolver<'_>,
    ) -> Result<Prepared, Vec<Diagnostic>> {
        if source_bytes.len() > MAX_SOURCE_BYTES {
            return Err(vec![diag(
                "ASSET_LIMIT_EXCEEDED",
                source_path,
                None,
                format!(
                    "fonte com {} bytes excede o teto de {MAX_SOURCE_BYTES}",
                    source_bytes.len()
                ),
                Some("Reduza o asset ou divida-o em arquivos menores.".into()),
            )]);
        }
        let (document, glb_binary) = parse_container(source_path, source_bytes)?;
        let resolved =
            resolve_dependencies(source_path, &document, glb_binary.as_deref(), resolver)?;
        let identity = ArtifactIdentity {
            source: ArtifactInputFile {
                path: source_path.to_string(),
                sha256: sha256_prefixed(source_bytes),
            },
            includes: resolved
                .dependencies
                .iter()
                .map(|dep| ArtifactInputFile {
                    path: dep.uri.clone(),
                    sha256: dep.sha256.clone(),
                })
                .collect(),
            defines: BTreeMap::new(),
            toolchain: self.toolchain.clone(),
            target: self.target.clone(),
            options: BTreeMap::from([
                ("gltf_version".to_string(), "2.0".to_string()),
                ("importer".to_string(), "engine-assets".to_string()),
                ("importer_version".to_string(), IMPORTER_VERSION.to_string()),
            ]),
            dependencies: Vec::new(),
        };
        let provenance = ArtifactProvenance::new(identity).map_err(|error| {
            vec![diag(
                &error.code,
                source_path,
                Some(format!("/provenance/{}", error.field.replace('.', "/"))),
                error.message,
                Some("Corrija caminho da fonte, toolchain (nome/versão/checksum) e target.".into()),
            )]
        })?;
        let content_hash = content_hash(source_bytes, &resolved.dependencies);
        Ok(Prepared {
            source_path: source_path.to_string(),
            document,
            buffers: resolved.buffers,
            dependencies: resolved.dependencies,
            ktx2_textures: resolved.ktx2_textures,
            ktx2_by_image: resolved.ktx2_by_image,
            image_bytes: resolved.image_bytes,
            provenance,
            content_hash,
        })
    }

    fn finish(&self, prepared: Prepared) -> Result<ImportedAsset, Vec<Diagnostic>> {
        let diagnostics =
            validate_document(&prepared.source_path, &prepared.document, &prepared.buffers);
        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
        let materials = decode_materials(&prepared.document);
        let textures = decode_textures(&prepared)?;
        let meshes = decode_meshes(&prepared)?;
        let (nodes, scene_roots) = decode_nodes(&prepared, &meshes)?;
        let skins = decode_skins(&prepared)?;
        let animations = decode_animations(&prepared, &meshes, &nodes)?;
        validate_skinning(&prepared, &meshes, &nodes, &skins)?;
        let cameras = decode_cameras(&prepared.document);
        let lights = decode_lights(&prepared.document);
        Ok(ImportedAsset {
            content_hash: prepared.content_hash,
            provenance: prepared.provenance,
            dependencies: prepared.dependencies,
            meshes,
            materials,
            ktx2_textures: prepared.ktx2_textures,
            textures,
            nodes,
            scene_roots,
            skins,
            animations,
            cameras,
            lights,
        })
    }
}

/// Resultado de uma importação via cache.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedImport {
    /// Asset importado (clonado da entrada do cache em caso de hit).
    pub asset: ImportedAsset,
    /// `true` se a identidade já estava no cache e a decodificação foi
    /// reutilizada sem revalidar/redecodificar a geometria.
    pub cache_hit: bool,
}

/// Estatísticas do [`AssetCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    /// Importações servidas do cache.
    pub hits: u64,
    /// Importações que precisaram decodificar.
    pub misses: u64,
    /// Entradas armazenadas.
    pub entries: usize,
}

/// Cache em memória endereçado pelo `artifact_hash` do contrato #49.
///
/// A chave é a identidade completa: mesma fonte, mesmas dependências,
/// mesma toolchain/target/opções ⇒ hit. Mudar qualquer componente muda a
/// chave e força reimportação (invalidação por construção, sem TTL).
/// Antes de reutilizar, a proveniência armazenada é revalidada; entrada
/// inconsistente nunca vira hit.
#[derive(Debug, Default)]
pub struct AssetCache {
    entries: BTreeMap<String, ImportedAsset>,
    hits: u64,
    misses: u64,
}

impl AssetCache {
    /// Cache vazio.
    pub fn new() -> Self {
        Self::default()
    }

    /// Importa reutilizando o cache quando a identidade já foi importada.
    ///
    /// Para computar a identidade, a fonte é parseada e as dependências
    /// externas são resolvidas e hasheadas mesmo num hit (é o que prova
    /// que o conteúdo é o mesmo); o que o hit evita é revalidar e
    /// redecodificar geometria/materiais.
    pub fn import_cached(
        &mut self,
        importer: &GltfImporter,
        source_path: &str,
        source_bytes: &[u8],
        resolver: &DependencyResolver<'_>,
    ) -> Result<CachedImport, Vec<Diagnostic>> {
        let prepared = importer.prepare(source_path, source_bytes, resolver)?;
        let key = prepared.provenance.artifact_hash.clone();
        if let Some(cached) = self.entries.get(&key) {
            if cached.provenance.validate().is_ok() && cached.content_hash == prepared.content_hash
            {
                self.hits += 1;
                return Ok(CachedImport {
                    asset: cached.clone(),
                    cache_hit: true,
                });
            }
            // Entrada inconsistente com a própria proveniência: descarta e
            // reimporta; nunca serve artefato sem proveniência válida (#49).
            self.entries.remove(&key);
        }
        self.misses += 1;
        let asset = importer.finish(prepared)?;
        self.entries.insert(key, asset.clone());
        Ok(CachedImport {
            asset,
            cache_hit: false,
        })
    }

    /// Hits, misses e tamanho atual.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            entries: self.entries.len(),
        }
    }
}

struct Prepared {
    source_path: String,
    document: Value,
    buffers: Vec<Vec<u8>>,
    dependencies: Vec<ResolvedDependency>,
    ktx2_textures: Vec<Ktx2Texture>,
    /// Contêiner validado por índice de `images[]` (fatia 29 da
    /// #189): a decodificação RGBA8/BGRA8 usa o parse da resolução,
    /// sem reparsear/rehashear o arquivo.
    ktx2_by_image: Vec<Option<Ktx2Texture>>,
    image_bytes: Vec<Option<Vec<u8>>>,
    provenance: ArtifactProvenance,
    content_hash: String,
}

#[derive(Debug)]
struct Resolved {
    buffers: Vec<Vec<u8>>,
    dependencies: Vec<ResolvedDependency>,
    ktx2_textures: Vec<Ktx2Texture>,
    ktx2_by_image: Vec<Option<Ktx2Texture>>,
    image_bytes: Vec<Option<Vec<u8>>>,
}

fn diag(
    code: &str,
    file: &str,
    json_pointer: Option<String>,
    message: String,
    suggestion: Option<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: Severity::Error,
        file: Some(file.to_string()),
        line: None,
        json_pointer,
        message,
        suggestion,
        retryable: false,
    }
}

fn sort_diagnostics(diagnostics: &mut Vec<Diagnostic>) {
    diagnostics.sort_by(|a, b| {
        a.json_pointer
            .cmp(&b.json_pointer)
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.message.cmp(&b.message))
    });
    diagnostics.dedup();
}

fn content_hash(source_bytes: &[u8], dependencies: &[ResolvedDependency]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(CONTENT_HASH_DOMAIN);
    hasher.update(sha256_prefixed(source_bytes).as_bytes());
    for dep in dependencies {
        hasher.update(b"\0");
        hasher.update(dep.uri.as_bytes());
        hasher.update(b"\0");
        hasher.update(dep.sha256.as_bytes());
        hasher.update(dep.byte_len.to_be_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Parseia `.gltf` (JSON) ou `.glb` (container binário glTF 2.0).
fn parse_container(
    source_path: &str,
    bytes: &[u8],
) -> Result<(Value, Option<Vec<u8>>), Vec<Diagnostic>> {
    let parse_error = |message: String| {
        vec![diag(
            "ASSET_PARSE_ERROR",
            source_path,
            None,
            message,
            Some("Exporte novamente como glTF 2.0 (.gltf ou .glb) válido.".into()),
        )]
    };
    if bytes.starts_with(b"glTF") {
        let read_u32 = |offset: usize| -> Option<u32> {
            bytes
                .get(offset..offset + 4)
                .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        };
        let version = read_u32(4).ok_or_else(|| parse_error("GLB truncado no cabeçalho".into()))?;
        if version != 2 {
            return Err(vec![diag(
                "ASSET_UNSUPPORTED_VERSION",
                source_path,
                None,
                format!("GLB versão {version} não suportada (esperado 2)"),
                Some("Exporte como glTF 2.0.".into()),
            )]);
        }
        let declared_len =
            read_u32(8).ok_or_else(|| parse_error("GLB truncado no cabeçalho".into()))? as usize;
        if declared_len != bytes.len() {
            return Err(parse_error(format!(
                "GLB declara {declared_len} bytes, fonte tem {}",
                bytes.len()
            )));
        }
        let mut offset = 12usize;
        let mut json: Option<Value> = None;
        let mut binary: Option<Vec<u8>> = None;
        while offset < bytes.len() {
            let chunk_len = read_u32(offset)
                .ok_or_else(|| parse_error("GLB truncado em chunk".into()))?
                as usize;
            let chunk_type = bytes
                .get(offset + 4..offset + 8)
                .ok_or_else(|| parse_error("GLB truncado em chunk".into()))?;
            let data_start = offset + 8;
            let data_end = data_start
                .checked_add(chunk_len)
                .filter(|end| *end <= bytes.len())
                .ok_or_else(|| parse_error("chunk GLB excede o arquivo".into()))?;
            let data = &bytes[data_start..data_end];
            if json.is_none() && chunk_type != b"JSON" {
                return Err(parse_error("primeiro chunk do GLB deve ser JSON".into()));
            }
            match chunk_type {
                b"JSON" => {
                    if json.is_some() {
                        return Err(parse_error("GLB com dois chunks JSON".into()));
                    }
                    json = Some(
                        serde_json::from_slice(data)
                            .map_err(|e| parse_error(format!("JSON do GLB inválido: {e}")))?,
                    );
                }
                b"BIN\0" => {
                    if binary.is_some() {
                        return Err(parse_error("GLB com dois chunks BIN".into()));
                    }
                    binary = Some(data.to_vec());
                }
                // Chunks desconhecidos são ignorados por especificação.
                _ => {}
            }
            offset = data_end;
        }
        let document = json.ok_or_else(|| parse_error("GLB sem chunk JSON".into()))?;
        if !document.is_object() {
            return Err(parse_error("documento glTF não é um objeto JSON".into()));
        }
        Ok((document, binary))
    } else {
        let document: Value = serde_json::from_slice(bytes)
            .map_err(|e| parse_error(format!("JSON glTF inválido: {e}")))?;
        if !document.is_object() {
            return Err(parse_error("documento glTF não é um objeto JSON".into()));
        }
        Ok((document, None))
    }
}

fn as_array<'a>(document: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    document.get(key).and_then(Value::as_array)
}

fn array_len(document: &Value, key: &str) -> usize {
    as_array(document, key).map_or(0, Vec::len)
}

/// Valida e normaliza uma URI externa: relativa, sem esquema, sem `..`,
/// percent-decodificada. Devolve o caminho normalizado ou a mensagem.
fn normalize_uri(uri: &str) -> Result<String, String> {
    if uri.is_empty() {
        return Err("URI vazia".into());
    }
    if uri.contains('\\') {
        return Err("URI com barra invertida".into());
    }
    if uri.starts_with('/') || uri.contains("://") {
        return Err("URI absoluta ou com esquema não é dependência local".into());
    }
    // Percent-decodificação (RFC 3986): %XX hex, resultado UTF-8.
    let raw = uri.as_bytes();
    let mut decoded: Vec<u8> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = raw
                .get(i + 1..i + 3)
                .ok_or("percent-encoding truncado na URI")?;
            let text = std::str::from_utf8(hex).map_err(|_| "percent-encoding inválido")?;
            let byte = u8::from_str_radix(text, 16).map_err(|_| "percent-encoding inválido")?;
            decoded.push(byte);
            i += 3;
        } else {
            decoded.push(raw[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(decoded).map_err(|_| "URI não é UTF-8 após decodificar")?;
    if path.contains(':') {
        return Err("URI com ':' (esquema/drive) não é dependência local".into());
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err("URI com segmento vazio, '.' ou '..'".into());
    }
    Ok(path)
}

/// Falha ao decodificar uma data URI: conteúdo inválido ou payload que
/// decodificaria acima do orçamento restante (detectado pelo tamanho
/// do payload, antes de alocar qualquer byte decodificado).
enum DataUriError {
    Invalid(String),
    OverLimit { decoded_len: usize },
}

/// Decodifica o payload base64 de uma data URI (`data:...;base64,...`),
/// recusando antes de alocar se o tamanho decodificado exceder
/// `max_bytes` (orçamento restante de dependências).
fn decode_data_uri(uri: &str, max_bytes: usize) -> Result<Vec<u8>, DataUriError> {
    let (meta, payload) = uri.split_once(',').ok_or_else(|| {
        DataUriError::Invalid("data URI sem ',' separando metadados e payload".into())
    })?;
    if !meta.ends_with(";base64") {
        return Err(DataUriError::Invalid(
            "data URI sem ';base64' não é suportada nesta fatia".into(),
        ));
    }
    decode_base64(payload, max_bytes)
}

fn decode_base64(payload: &str, max_bytes: usize) -> Result<Vec<u8>, DataUriError> {
    let invalid = |message: &str| DataUriError::Invalid(message.into());
    let bytes = payload.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(invalid("base64 com comprimento inválido"));
    }
    let value = |byte: u8| -> Result<u32, DataUriError> {
        match byte {
            b'A'..=b'Z' => Ok(u32::from(byte - b'A')),
            b'a'..=b'z' => Ok(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Ok(u32::from(byte - b'0') + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(invalid("caractere inválido em base64")),
        }
    };
    let padding = bytes.iter().rev().take_while(|b| **b == b'=').count();
    if padding > 2 || (padding > 0 && bytes.len() % 4 != 0) {
        return Err(invalid("padding base64 inválido"));
    }
    let body = &bytes[..bytes.len() - padding];
    if body.contains(&b'=') {
        return Err(invalid("'=' fora do fim do base64"));
    }
    // Tamanho decodificado exato a partir do payload, conferido contra
    // o orçamento restante ANTES de alocar: payload acima do teto não
    // materializa vetor nenhum.
    let decoded_len = body.len() / 4 * 3
        + match body.len() % 4 {
            0 => 0,
            2 => 1,
            3 => 2,
            _ => return Err(invalid("base64 com comprimento inválido")),
        };
    if decoded_len > max_bytes {
        return Err(DataUriError::OverLimit { decoded_len });
    }
    let mut out = Vec::with_capacity(decoded_len);
    for chunk in body.chunks(4) {
        let mut acc: u32 = 0;
        for (index, byte) in chunk.iter().enumerate() {
            acc |= value(*byte)? << (18 - 6 * index);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    if padding > 0 && out.len() < padding {
        return Err(invalid("padding base64 inválido"));
    }
    Ok(out)
}

/// Imagem declarada KTX2 (`mimeType: image/ktx2` ou URI `.ktx2`) é
/// validada como contêiner na resolução (fatia 2 da #12): KTX2 inválido
/// reprova a importação com diagnóstico estruturado no pointer da
/// imagem, em vez de só ser hasheado como bytes opacos.
fn validate_ktx2_image(
    source_path: &str,
    image: &Value,
    pointer: &str,
    data: &[u8],
    ktx2_textures: &mut Vec<Ktx2Texture>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Ktx2Texture> {
    let mime_ktx2 = image.get("mimeType").and_then(Value::as_str) == Some("image/ktx2");
    let uri_ktx2 = image
        .get("uri")
        .and_then(Value::as_str)
        .is_some_and(|uri| uri.to_ascii_lowercase().ends_with(".ktx2"));
    if !mime_ktx2 && !uri_ktx2 {
        return None;
    }
    match Ktx2Texture::parse(source_path, data) {
        Ok(texture) => {
            ktx2_textures.push(texture.clone());
            Some(texture)
        }
        Err(mut errors) => {
            for error in &mut errors {
                error.json_pointer = Some(pointer.to_string());
            }
            diagnostics.extend(errors);
            None
        }
    }
}

/// Resolve buffers e imagens externas, coletando diagnósticos.
fn resolve_dependencies(
    source_path: &str,
    document: &Value,
    glb_binary: Option<&[u8]>,
    resolver: &DependencyResolver<'_>,
) -> Result<Resolved, Vec<Diagnostic>> {
    resolve_dependencies_with_limit(
        source_path,
        document,
        glb_binary,
        resolver,
        MAX_DEPENDENCY_BYTES_TOTAL,
    )
}

/// Orçamento de memória incremental (B3): buffers e imagens dividem o
/// mesmo teto, cobrado a cada dependência resolvida — nunca depois de
/// resolver tudo, e nenhuma alocação passa do orçamento restante:
/// buffer cujo `byteLength` declarado já estoura o restante não é
/// resolvido (o resolver nem é chamado); data URI cujo payload
/// decodificaria acima do restante é recusada pelo tamanho do payload,
/// antes de decodificar; chunk BIN maior que o restante não é copiado;
/// o resolver externo recebe o restante como limite (contrato em
/// [`DependencyResolver`]) e bytes devolvidos acima dele são
/// descartados sem registrar/reter. Após o teto, nenhuma dependência
/// seguinte é resolvida.
fn resolve_dependencies_with_limit(
    source_path: &str,
    document: &Value,
    glb_binary: Option<&[u8]>,
    resolver: &DependencyResolver<'_>,
    limit: usize,
) -> Result<Resolved, Vec<Diagnostic>> {
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut dependencies: BTreeMap<String, ResolvedDependency> = BTreeMap::new();
    let mut register =
        |uri: &str, used: &[u8], pointer: &str, diagnostics: &mut Vec<Diagnostic>| {
            let entry = ResolvedDependency {
                uri: uri.to_string(),
                sha256: sha256_prefixed(used),
                byte_len: used.len() as u64,
            };
            match dependencies.get(uri) {
                Some(existing) if *existing != entry => diagnostics.push(diag(
                    "ASSET_INVALID_DOCUMENT",
                    source_path,
                    Some(pointer.to_string()),
                    format!("dependência '{uri}' resolvida com conteúdos diferentes"),
                    Some("Use uma URI por conteúdo.".into()),
                )),
                Some(_) => {}
                None => {
                    dependencies.insert(uri.to_string(), entry);
                }
            }
        };

    let mut buffers: Vec<Vec<u8>> = Vec::new();
    let mut total_dependency_bytes: usize = 0;
    let mut limit_exceeded = false;
    // Diagnóstico único de teto, para cobrança e para recusas
    // pré-alocação (data URI/BIN) falarem a mesma língua.
    macro_rules! limit_diag {
        ($bytes:expr, $pointer:expr) => {
            diag(
                "ASSET_LIMIT_EXCEEDED",
                source_path,
                Some($pointer.to_string()),
                format!(
                    "dependências (buffers + imagens) excedem o teto de {limit} bytes \
                     ({} já resolvidos, próxima com {})",
                    total_dependency_bytes, $bytes
                ),
                Some("Reduza ou divida o asset.".into()),
            )
        };
    }
    // Cobra `bytes` do orçamento; `false` (e diagnóstico) se estourar.
    macro_rules! charge {
        ($bytes:expr, $pointer:expr) => {{
            let bytes: usize = $bytes;
            if bytes > limit.saturating_sub(total_dependency_bytes) {
                diagnostics.push(limit_diag!(bytes, $pointer));
                limit_exceeded = true;
                false
            } else {
                total_dependency_bytes += bytes;
                true
            }
        }};
    }

    if let Some(declared) = as_array(document, "buffers") {
        for (index, buffer) in declared.iter().enumerate() {
            if limit_exceeded {
                break;
            }
            let pointer = format!("/buffers/{index}");
            let byte_length = buffer.get("byteLength").and_then(Value::as_u64);
            let byte_length = match byte_length {
                Some(len) if len > 0 => len,
                _ => {
                    diagnostics.push(diag(
                        "ASSET_INVALID_BUFFER",
                        source_path,
                        Some(format!("{pointer}/byteLength")),
                        "buffer sem byteLength positivo".into(),
                        Some("Declare byteLength com o tamanho real do buffer.".into()),
                    ));
                    buffers.push(Vec::new());
                    continue;
                }
            };
            // Pré-cobrança pelo tamanho declarado: estourar aqui significa
            // não resolver (nem decodificar data URI, nem copiar o BIN).
            let declared_len = usize::try_from(byte_length).unwrap_or(usize::MAX);
            if !charge!(declared_len, format!("{pointer}/byteLength")) {
                buffers.push(Vec::new());
                break;
            }
            // A cobrança declarada é substituída pelos bytes efetivamente
            // devolvidos (resolver pode entregar mais que o declarado).
            total_dependency_bytes -= declared_len;
            let uri = buffer.get("uri").and_then(Value::as_str);
            let data: Option<Vec<u8>> = match uri {
                None => {
                    if index == 0 {
                        match glb_binary {
                            // Chunk maior que o orçamento restante não é
                            // copiado: o tamanho já é conhecido, recusar
                            // antes de alocar.
                            Some(binary)
                                if binary.len() > limit.saturating_sub(total_dependency_bytes) =>
                            {
                                diagnostics.push(limit_diag!(
                                    binary.len(),
                                    format!("{pointer}/byteLength")
                                ));
                                limit_exceeded = true;
                                None
                            }
                            Some(binary) => Some(binary.to_vec()),
                            None => {
                                diagnostics.push(diag(
                                    "ASSET_INVALID_BUFFER",
                                    source_path,
                                    Some(pointer.clone()),
                                    "buffer sem uri fora de GLB (sem chunk BIN)".into(),
                                    Some("Declare uri ou exporte como .glb.".into()),
                                ));
                                None
                            }
                        }
                    } else {
                        diagnostics.push(diag(
                            "ASSET_INVALID_BUFFER",
                            source_path,
                            Some(pointer.clone()),
                            "só buffers[0] pode omitir uri (chunk BIN do GLB)".into(),
                            Some("Declare uri para este buffer.".into()),
                        ));
                        None
                    }
                }
                Some(uri) if uri.starts_with("data:") => {
                    match decode_data_uri(uri, limit.saturating_sub(total_dependency_bytes)) {
                        Ok(data) => Some(data),
                        Err(DataUriError::OverLimit { decoded_len }) => {
                            diagnostics.push(limit_diag!(decoded_len, format!("{pointer}/uri")));
                            limit_exceeded = true;
                            None
                        }
                        Err(DataUriError::Invalid(message)) => {
                            diagnostics.push(diag(
                                "ASSET_INVALID_BUFFER",
                                source_path,
                                Some(format!("{pointer}/uri")),
                                message,
                                Some("Use data URI base64 válida.".into()),
                            ));
                            None
                        }
                    }
                }
                Some(uri) => match normalize_uri(uri) {
                    Ok(normalized) => {
                        match resolver(&normalized, limit.saturating_sub(total_dependency_bytes)) {
                            Some(data) => {
                                // Só registra dentro do orçamento: registrar
                                // hasheia e retém metadados de bytes que serão
                                // descartados pelo teto.
                                if data.len() <= limit.saturating_sub(total_dependency_bytes) {
                                    let used_len = declared_len.min(data.len());
                                    register(
                                        &normalized,
                                        &data[..used_len],
                                        &format!("{pointer}/uri"),
                                        &mut diagnostics,
                                    );
                                }
                                Some(data)
                            }
                            None => {
                                diagnostics.push(diag(
                                    "ASSET_MISSING_DEPENDENCY",
                                    source_path,
                                    Some(format!("{pointer}/uri")),
                                    format!("dependência não resolvida: {normalized}"),
                                    Some(
                                        "Forneça o arquivo ao lado do glTF ou corrija a URI."
                                            .into(),
                                    ),
                                ));
                                None
                            }
                        }
                    }
                    Err(message) => {
                        diagnostics.push(diag(
                            "ASSET_INVALID_URI",
                            source_path,
                            Some(format!("{pointer}/uri")),
                            message,
                            Some("Use URI relativa sem '..' nem esquema.".into()),
                        ));
                        None
                    }
                },
            };
            if limit_exceeded {
                // Recusa pré-alocação (data URI/BIN acima do restante):
                // diagnóstico já emitido, nada mais é resolvido.
                buffers.push(Vec::new());
                break;
            }
            match data {
                Some(mut data) => {
                    if !charge!(data.len(), format!("{pointer}/byteLength")) {
                        // Descarta sem reter; nada mais é resolvido.
                        buffers.push(Vec::new());
                        break;
                    }
                    if (data.len() as u64) < byte_length {
                        diagnostics.push(diag(
                            "ASSET_INVALID_BUFFER",
                            source_path,
                            Some(format!("{pointer}/byteLength")),
                            format!(
                                "buffer declara {byte_length} bytes, resolvidos {}",
                                data.len()
                            ),
                            Some("Corrija byteLength ou o arquivo do buffer.".into()),
                        ));
                        buffers.push(Vec::new());
                    } else {
                        // Bytes além de byteLength (padding de GLB, por
                        // exemplo) não fazem parte do buffer.
                        data.truncate(declared_len);
                        buffers.push(data);
                    }
                }
                None => buffers.push(Vec::new()),
            }
        }
    }

    // Imagens externas também são dependências resolvidas e hasheadas,
    // mesmo sem decodificação nesta fatia: referência quebrada reprova.
    // Sem tamanho declarado, a cobrança é pelos bytes devolvidos, antes
    // de registrar/reter qualquer coisa.
    let mut ktx2_textures: Vec<Ktx2Texture> = Vec::new();
    let mut ktx2_by_image: Vec<Option<Ktx2Texture>> =
        vec![None; as_array(document, "images").map_or(0, Vec::len)];
    let mut image_bytes: Vec<Option<Vec<u8>>> =
        vec![None; as_array(document, "images").map_or(0, Vec::len)];
    if !limit_exceeded {
        if let Some(images) = as_array(document, "images") {
            for (index, image) in images.iter().enumerate() {
                if limit_exceeded {
                    break;
                }
                let pointer = format!("/images/{index}");
                match image.get("uri").and_then(Value::as_str) {
                    Some(uri) if uri.starts_with("data:") => {
                        match decode_data_uri(uri, limit.saturating_sub(total_dependency_bytes)) {
                            Ok(data) => {
                                if charge!(data.len(), format!("{pointer}/uri")) {
                                    ktx2_by_image[index] = validate_ktx2_image(
                                        source_path,
                                        image,
                                        &pointer,
                                        &data,
                                        &mut ktx2_textures,
                                        &mut diagnostics,
                                    );
                                    image_bytes[index] = Some(data);
                                }
                            }
                            Err(DataUriError::OverLimit { decoded_len }) => {
                                diagnostics
                                    .push(limit_diag!(decoded_len, format!("{pointer}/uri")));
                                limit_exceeded = true;
                            }
                            Err(DataUriError::Invalid(message)) => diagnostics.push(diag(
                                "ASSET_INVALID_DOCUMENT",
                                source_path,
                                Some(format!("{pointer}/uri")),
                                message,
                                Some("Use data URI base64 válida.".into()),
                            )),
                        }
                    }
                    Some(uri) => match normalize_uri(uri) {
                        Ok(normalized) => match resolver(
                            &normalized,
                            limit.saturating_sub(total_dependency_bytes),
                        ) {
                            Some(data) => {
                                if charge!(data.len(), format!("{pointer}/uri")) {
                                    register(
                                        &normalized,
                                        &data,
                                        &format!("{pointer}/uri"),
                                        &mut diagnostics,
                                    );
                                    ktx2_by_image[index] = validate_ktx2_image(
                                        source_path,
                                        image,
                                        &pointer,
                                        &data,
                                        &mut ktx2_textures,
                                        &mut diagnostics,
                                    );
                                    image_bytes[index] = Some(data);
                                }
                            }
                            None => diagnostics.push(diag(
                                "ASSET_MISSING_DEPENDENCY",
                                source_path,
                                Some(format!("{pointer}/uri")),
                                format!("dependência não resolvida: {normalized}"),
                                Some("Forneça a imagem ao lado do glTF ou corrija a URI.".into()),
                            )),
                        },
                        Err(message) => diagnostics.push(diag(
                            "ASSET_INVALID_URI",
                            source_path,
                            Some(format!("{pointer}/uri")),
                            message,
                            Some("Use URI relativa sem '..' nem esquema.".into()),
                        )),
                    },
                    None => {
                        // Imagem embutida via bufferView (GLB): bytes
                        // retidos para decodificação; KTX2 valida o
                        // contêiner como nas URIs.
                        if image.get("bufferView").is_some() {
                            let slice = (|| {
                                let view_index =
                                    usize::try_from(image.get("bufferView")?.as_u64()?).ok()?;
                                let view = as_array(document, "bufferViews")?.get(view_index)?;
                                let buffer_index =
                                    usize::try_from(view.get("buffer")?.as_u64()?).ok()?;
                                let offset = usize::try_from(
                                    view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0),
                                )
                                .ok()?;
                                let length =
                                    usize::try_from(view.get("byteLength")?.as_u64()?).ok()?;
                                buffers
                                    .get(buffer_index)?
                                    .get(offset..offset.checked_add(length)?)
                            })();
                            match slice {
                                Some(data) => {
                                    ktx2_by_image[index] = validate_ktx2_image(
                                        source_path,
                                        image,
                                        &pointer,
                                        data,
                                        &mut ktx2_textures,
                                        &mut diagnostics,
                                    );
                                    image_bytes[index] = Some(data.to_vec());
                                }
                                // bufferView inexistente é referência
                                // quebrada (validate_document); aqui só
                                // fatia fora do buffer / KTX2.
                                None if image.get("mimeType").and_then(Value::as_str)
                                    == Some("image/ktx2")
                                    || image
                                        .get("bufferView")
                                        .and_then(Value::as_u64)
                                        .and_then(|i| usize::try_from(i).ok())
                                        .is_some_and(|i| {
                                            as_array(document, "bufferViews")
                                                .is_some_and(|views| i < views.len())
                                        }) =>
                                {
                                    diagnostics.push(diag(
                                        if image.get("mimeType").and_then(Value::as_str)
                                            == Some("image/ktx2")
                                        {
                                            "ASSET_KTX2_INVALID_BUFFER_VIEW"
                                        } else {
                                            "ASSET_INVALID_IMAGE"
                                        },
                                        source_path,
                                        Some(format!("{pointer}/bufferView")),
                                        "imagem com bufferView ausente ou fora do buffer resolvido"
                                            .into(),
                                        Some(
                                            "Corrija bufferView/byteOffset/byteLength da imagem."
                                                .into(),
                                        ),
                                    ));
                                }
                                None => {}
                            }
                        }
                    }
                }
            }
        }
    }

    if diagnostics.is_empty() {
        Ok(Resolved {
            buffers,
            dependencies: dependencies.into_values().collect(),
            ktx2_textures,
            ktx2_by_image,
            image_bytes,
        })
    } else {
        sort_diagnostics(&mut diagnostics);
        Err(diagnostics)
    }
}

fn push_diag(
    out: &mut Vec<Diagnostic>,
    source_path: &str,
    code: &str,
    pointer: String,
    message: String,
    suggestion: Option<String>,
) {
    out.push(diag(code, source_path, Some(pointer), message, suggestion));
}

fn number_array<const N: usize>(value: Option<&Value>) -> Option<[f64; N]> {
    let items = value?.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (i, item) in items.iter().enumerate() {
        out[i] = item.as_f64().filter(|v| v.is_finite())?;
    }
    Some(out)
}

/// Transform local do nó como matriz afim 3x4 (linhas), ou `None` se
/// TRS/`matrix` fora do contrato (forma, finito, quaternion, última
/// linha da matrix, determinante > 0).
fn node_transform(node: &Value) -> Option<[[f64; 4]; 3]> {
    let matrix = if let Some(raw) = node.get("matrix") {
        let m = number_array::<16>(Some(raw))?;
        if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 || m[15] != 1.0 {
            return None;
        }
        // glTF: column-major.
        [
            [m[0], m[4], m[8], m[12]],
            [m[1], m[5], m[9], m[13]],
            [m[2], m[6], m[10], m[14]],
        ]
    } else {
        let t = match node.get("translation") {
            None => [0.0; 3],
            Some(v) => number_array::<3>(Some(v))?,
        };
        let scale = match node.get("scale") {
            None => [1.0; 3],
            Some(v) => number_array::<3>(Some(v))?,
        };
        let q = match node.get("rotation") {
            None => [0.0, 0.0, 0.0, 1.0],
            Some(v) => number_array::<4>(Some(v))?,
        };
        let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !len.is_finite() || len <= 0.0 {
            return None;
        }
        let [x, y, z, w] = q.map(|v| v / len);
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
        let mut out = [[0.0; 4]; 3];
        for i in 0..3 {
            for j in 0..3 {
                out[i][j] = r[i][j] * scale[j];
            }
            out[i][3] = t[i];
        }
        out
    };
    let det = matrix[0][0] * (matrix[1][1] * matrix[2][2] - matrix[1][2] * matrix[2][1])
        - matrix[0][1] * (matrix[1][0] * matrix[2][2] - matrix[1][2] * matrix[2][0])
        + matrix[0][2] * (matrix[1][0] * matrix[2][1] - matrix[1][1] * matrix[2][0]);
    (matrix.iter().flatten().all(|v| v.is_finite()) && det.is_finite() && det > 0.0)
        .then_some(matrix)
}

/// Número de morph targets de uma mesh (primitivas já validadas com
/// a mesma contagem; 0 sem morph ou sem primitivas).
fn mesh_morph_target_count(mesh: &Mesh) -> usize {
    mesh.primitives
        .first()
        .map_or(0, |primitive| primitive.morph_targets.len())
}

/// Pesos morph declarados (`meshes[].weights`/`nodes[].weights`):
/// array de números finitos (também finitos como `f32`).
fn parse_morph_weights(value: &Value) -> Option<Vec<f32>> {
    value
        .as_array()?
        .iter()
        .map(|item| {
            let weight = item.as_f64()?;
            let weight32 = weight as f32;
            (weight.is_finite() && weight32.is_finite()).then_some(weight32)
        })
        .collect()
}

/// Parse/validação de uma câmera glTF (fatia 15 da #161). Erro =
/// (sufixo do JSON pointer, mensagem); nada é ignorado em silêncio:
/// tipo/objeto correspondente, campos conhecidos e faixas da spec.
fn parse_camera(value: &Value) -> Result<Camera, (String, String)> {
    let err = |suffix: &str, message: &str| Err((suffix.to_owned(), message.to_owned()));
    let Some(object) = value.as_object() else {
        return err("", "câmera deve ser objeto");
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "name" | "type" | "perspective" | "orthographic" | "extensions" | "extras"
        ) {
            return err(&format!("/{key}"), "campo de câmera desconhecido");
        }
    }
    if object
        .get("extensions")
        .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
    {
        return err("/extensions", "extensão de câmera não suportada");
    }
    let name = match object.get("name") {
        None => None,
        Some(name) => match name.as_str() {
            Some(name) => Some(name.to_owned()),
            None => return err("/name", "name de câmera deve ser string"),
        },
    };
    let number = |object: &serde_json::Map<String, Value>,
                  field: &str,
                  required: bool|
     -> Result<Option<f64>, (String, String)> {
        match object.get(field) {
            None if required => Err((
                format!("/{field}"),
                format!("campo obrigatório de câmera ausente: {field}"),
            )),
            None => Ok(None),
            Some(value) => match value.as_f64().filter(|v| v.is_finite()) {
                Some(value) => Ok(Some(value)),
                None => Err((
                    format!("/{field}"),
                    format!("campo de câmera deve ser número finito: {field}"),
                )),
            },
        }
    };
    let projection = match object.get("type").and_then(Value::as_str) {
        Some("perspective") => {
            if object.contains_key("orthographic") {
                return err(
                    "/orthographic",
                    "câmera perspective não declara orthographic",
                );
            }
            let Some(perspective) = object.get("perspective").and_then(Value::as_object) else {
                return err(
                    "/perspective",
                    "câmera perspective exige objeto perspective",
                );
            };
            for key in perspective.keys() {
                if !matches!(
                    key.as_str(),
                    "aspectRatio" | "yfov" | "zfar" | "znear" | "extensions" | "extras"
                ) {
                    return err(
                        &format!("/perspective/{key}"),
                        "campo perspective desconhecido",
                    );
                }
            }
            if perspective
                .get("extensions")
                .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
            {
                return err(
                    "/perspective/extensions",
                    "extensão de câmera não suportada",
                );
            }
            let aspect_ratio = number(perspective, "aspectRatio", false)
                .map_err(|(s, m)| (format!("/perspective{s}"), m))?;
            let yfov = number(perspective, "yfov", true)
                .map_err(|(s, m)| (format!("/perspective{s}"), m))?
                .unwrap_or(0.0);
            let zfar = number(perspective, "zfar", false)
                .map_err(|(s, m)| (format!("/perspective{s}"), m))?;
            let znear = number(perspective, "znear", true)
                .map_err(|(s, m)| (format!("/perspective{s}"), m))?
                .unwrap_or(0.0);
            if aspect_ratio.is_some_and(|v| v <= 0.0) {
                return err("/perspective/aspectRatio", "aspectRatio deve ser > 0");
            }
            if !(yfov > 0.0 && yfov < std::f64::consts::PI) {
                return err("/perspective/yfov", "yfov deve estar em (0, π)");
            }
            if znear <= 0.0 {
                return err("/perspective/znear", "znear perspective deve ser > 0");
            }
            if zfar.is_some_and(|v| v <= znear) {
                return err("/perspective/zfar", "zfar deve ser > znear");
            }
            CameraProjection::Perspective {
                aspect_ratio,
                yfov,
                zfar,
                znear,
            }
        }
        Some("orthographic") => {
            if object.contains_key("perspective") {
                return err(
                    "/perspective",
                    "câmera orthographic não declara perspective",
                );
            }
            let Some(orthographic) = object.get("orthographic").and_then(Value::as_object) else {
                return err(
                    "/orthographic",
                    "câmera orthographic exige objeto orthographic",
                );
            };
            for key in orthographic.keys() {
                if !matches!(
                    key.as_str(),
                    "xmag" | "ymag" | "zfar" | "znear" | "extensions" | "extras"
                ) {
                    return err(
                        &format!("/orthographic/{key}"),
                        "campo orthographic desconhecido",
                    );
                }
            }
            if orthographic
                .get("extensions")
                .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
            {
                return err(
                    "/orthographic/extensions",
                    "extensão de câmera não suportada",
                );
            }
            let get = |field: &str| {
                number(orthographic, field, true)
                    .map(|v| v.unwrap_or(0.0))
                    .map_err(|(s, m)| (format!("/orthographic{s}"), m))
            };
            let (xmag, ymag, zfar, znear) =
                (get("xmag")?, get("ymag")?, get("zfar")?, get("znear")?);
            if xmag <= 0.0 {
                return err("/orthographic/xmag", "xmag deve ser > 0");
            }
            if ymag <= 0.0 {
                return err("/orthographic/ymag", "ymag deve ser > 0");
            }
            if znear < 0.0 {
                return err("/orthographic/znear", "znear orthographic deve ser >= 0");
            }
            if zfar <= znear {
                return err("/orthographic/zfar", "zfar deve ser > znear");
            }
            CameraProjection::Orthographic {
                xmag,
                ymag,
                zfar,
                znear,
            }
        }
        _ => {
            return err(
                "/type",
                "type de câmera deve ser perspective ou orthographic",
            )
        }
    };
    Ok(Camera { name, projection })
}

/// Parse/validação de uma luz `KHR_lights_punctual` (fatia 16 da
/// #163). Erro = (sufixo do JSON pointer, mensagem).
fn parse_light(value: &Value) -> Result<PunctualLight, (String, String)> {
    let err = |suffix: &str, message: &str| Err((suffix.to_owned(), message.to_owned()));
    let Some(object) = value.as_object() else {
        return err("", "luz deve ser objeto");
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "name" | "color" | "intensity" | "type" | "range" | "spot" | "extensions" | "extras"
        ) {
            return err(&format!("/{key}"), "campo de luz desconhecido");
        }
    }
    if object
        .get("extensions")
        .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
    {
        return err("/extensions", "extensão de luz não suportada");
    }
    let name = match object.get("name") {
        None => None,
        Some(name) => match name.as_str() {
            Some(name) => Some(name.to_owned()),
            None => return err("/name", "name de luz deve ser string"),
        },
    };
    let kind = match object.get("type").and_then(Value::as_str) {
        Some("directional") => PunctualLightKind::Directional,
        Some("point") => PunctualLightKind::Point,
        Some("spot") => PunctualLightKind::Spot,
        _ => return err("/type", "type de luz deve ser directional, point ou spot"),
    };
    let color = match object.get("color") {
        None => [1.0, 1.0, 1.0],
        Some(value) => {
            let Some(items) = value.as_array().filter(|items| items.len() == 3) else {
                return err("/color", "color deve ser array RGB de 3 números");
            };
            let mut color = [0.0; 3];
            for (slot, item) in color.iter_mut().zip(items) {
                match item.as_f64().filter(|v| v.is_finite() && *v >= 0.0) {
                    Some(v) => *slot = v,
                    None => return err("/color", "color deve ser RGB linear finito não-negativo"),
                }
            }
            color
        }
    };
    let number = |field: &str| -> Result<Option<f64>, (String, String)> {
        match object.get(field) {
            None => Ok(None),
            Some(value) => match value.as_f64().filter(|v| v.is_finite()) {
                Some(v) => Ok(Some(v)),
                None => Err((
                    format!("/{field}"),
                    format!("campo de luz deve ser número finito: {field}"),
                )),
            },
        }
    };
    let intensity = number("intensity")?.unwrap_or(1.0);
    if intensity < 0.0 {
        return err("/intensity", "intensity deve ser >= 0");
    }
    let range = number("range")?;
    if kind == PunctualLightKind::Directional && range.is_some() {
        return err("/range", "luz directional não declara range");
    }
    if range.is_some_and(|v| v <= 0.0) {
        return err("/range", "range deve ser > 0");
    }
    let (inner_cone_angle, outer_cone_angle) = if kind == PunctualLightKind::Spot {
        let Some(spot) = object.get("spot").and_then(Value::as_object) else {
            return err("/spot", "luz spot exige objeto spot");
        };
        for key in spot.keys() {
            if !matches!(
                key.as_str(),
                "innerConeAngle" | "outerConeAngle" | "extensions" | "extras"
            ) {
                return err(&format!("/spot/{key}"), "campo spot desconhecido");
            }
        }
        if spot
            .get("extensions")
            .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
        {
            return err("/spot/extensions", "extensão de luz não suportada");
        }
        let angle = |field: &str, default: f64| -> Result<f64, (String, String)> {
            match spot.get(field) {
                None => Ok(default),
                Some(value) => match value.as_f64().filter(|v| v.is_finite()) {
                    Some(v) => Ok(v),
                    None => Err((
                        format!("/spot/{field}"),
                        format!("{field} deve ser número finito"),
                    )),
                },
            }
        };
        let inner = angle("innerConeAngle", 0.0)?;
        let outer = angle("outerConeAngle", std::f64::consts::FRAC_PI_4)?;
        if !(0.0 <= inner && inner < outer) {
            return err(
                "/spot/innerConeAngle",
                "innerConeAngle deve satisfazer 0 <= inner < outer",
            );
        }
        if outer > std::f64::consts::FRAC_PI_2 {
            return err("/spot/outerConeAngle", "outerConeAngle deve ser <= π/2");
        }
        (Some(inner), Some(outer))
    } else {
        if object.contains_key("spot") {
            return err("/spot", "objeto spot só em luz spot");
        }
        (None, None)
    };
    Ok(PunctualLight {
        name,
        kind,
        color,
        intensity,
        range,
        inner_cone_angle,
        outer_cone_angle,
    })
}

fn lights_array(document: &Value) -> Option<&Vec<Value>> {
    document
        .get("extensions")?
        .get("KHR_lights_punctual")?
        .get("lights")?
        .as_array()
}

fn decode_lights(document: &Value) -> Vec<PunctualLight> {
    // Validação já reprovou luz inválida antes do decode.
    lights_array(document)
        .map(|lights| {
            lights
                .iter()
                .filter_map(|light| parse_light(light).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn decode_cameras(document: &Value) -> Vec<Camera> {
    // Validação já reprovou câmera inválida antes do decode.
    as_array(document, "cameras")
        .map(|cameras| {
            cameras
                .iter()
                .filter_map(|camera| parse_camera(camera).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn decode_nodes(
    prepared: &Prepared,
    meshes: &[Mesh],
) -> Result<(Vec<Node>, Vec<usize>), Vec<Diagnostic>> {
    let document = &prepared.document;
    let Some(declared) = as_array(document, "nodes") else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let nodes: Vec<Node> = declared
        .iter()
        .enumerate()
        .map(|(index, node)| Node {
            name: node.get("name").and_then(Value::as_str).map(str::to_string),
            mesh: node
                .get("mesh")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok()),
            children: node
                .get("children")
                .and_then(Value::as_array)
                .map(|c| {
                    c.iter()
                        .filter_map(|v| v.as_u64().and_then(|i| usize::try_from(i).ok()))
                        .collect()
                })
                .unwrap_or_default(),
            // Validação já reprovou transform inválido antes do decode.
            transform: node_transform(node).unwrap_or([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ]),
            skin: node
                .get("skin")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok()),
            camera: node
                .get("camera")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok()),
            light: node
                .get("extensions")
                .and_then(|e| e.get("KHR_lights_punctual"))
                .and_then(|e| e.get("light"))
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok()),
            translation: number_array::<3>(node.get("translation")).unwrap_or([0.0; 3]),
            rotation: number_array::<4>(node.get("rotation")).unwrap_or([0.0, 0.0, 0.0, 1.0]),
            scale: number_array::<3>(node.get("scale")).unwrap_or([1.0; 3]),
            has_matrix: node.get("matrix").is_some(),
            morph_weights: match node.get("weights") {
                None => None,
                Some(declared_weights) => {
                    let target_count = node
                        .get("mesh")
                        .and_then(Value::as_u64)
                        .and_then(|i| usize::try_from(i).ok())
                        .and_then(|i| meshes.get(i))
                        .map_or(0, mesh_morph_target_count);
                    match parse_morph_weights(declared_weights) {
                        Some(weights) if target_count > 0 && weights.len() == target_count => {
                            Some(weights)
                        }
                        _ => {
                            diagnostics.push(diag(
                                "ASSET_INVALID_MORPH",
                                &prepared.source_path,
                                Some(format!("/nodes/{index}/weights")),
                                format!(
                                    "weights do nó exige mesh com morph targets e {target_count} pesos finitos"
                                ),
                                None,
                            ));
                            None
                        }
                    }
                }
            },
        })
        .collect();
    if !diagnostics.is_empty() {
        sort_diagnostics(&mut diagnostics);
        return Err(diagnostics);
    }
    let scene_index = document
        .get("scene")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
        .unwrap_or(0);
    let roots = match as_array(document, "scenes") {
        Some(scenes) => scenes
            .get(scene_index)
            .and_then(|s| s.get("nodes"))
            .and_then(Value::as_array)
            .map(|r| {
                r.iter()
                    .filter_map(|v| v.as_u64().and_then(|i| usize::try_from(i).ok()))
                    .collect()
            })
            .unwrap_or_default(),
        // Sem scenes: raízes são nós sem pai.
        None => {
            let mut child = vec![false; nodes.len()];
            for node in &nodes {
                for c in &node.children {
                    if *c < child.len() {
                        child[*c] = true;
                    }
                }
            }
            (0..nodes.len()).filter(|i| !child[*i]).collect()
        }
    };
    Ok((nodes, roots))
}

/// Validação estrutural e de referências do documento inteiro.
/// Coleta todos os diagnósticos (não para no primeiro).
fn validate_document(source_path: &str, document: &Value, buffers: &[Vec<u8>]) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::new();

    // asset.version / minVersion
    match document
        .get("asset")
        .and_then(|asset| asset.get("version"))
        .and_then(Value::as_str)
    {
        Some("2.0") => {}
        Some(other) => push_diag(
            &mut out,
            source_path,
            "ASSET_UNSUPPORTED_VERSION",
            "/asset/version".into(),
            format!("asset.version '{other}' não suportada (esperado '2.0')"),
            Some("Exporte como glTF 2.0.".into()),
        ),
        None => push_diag(
            &mut out,
            source_path,
            "ASSET_INVALID_DOCUMENT",
            "/asset/version".into(),
            "asset.version ausente ou não é string".into(),
            Some("Declare \"asset\": {\"version\": \"2.0\"}.".into()),
        ),
    }
    if let Some(min_version) = document
        .get("asset")
        .and_then(|asset| asset.get("minVersion"))
        .and_then(Value::as_str)
    {
        if min_version != "2.0" {
            push_diag(
                &mut out,
                source_path,
                "ASSET_UNSUPPORTED_VERSION",
                "/asset/minVersion".into(),
                format!("asset.minVersion '{min_version}' não suportada (esperado '2.0')"),
                Some("Exporte como glTF 2.0.".into()),
            );
        }
    }
    if let Some(required) = as_array(document, "extensionsRequired") {
        for (index, extension) in required.iter().enumerate() {
            // Suportadas: luzes (fatia 16) e materiais (fatia 20).
            if matches!(
                extension.as_str(),
                Some(
                    "KHR_lights_punctual"
                        | "KHR_materials_emissive_strength"
                        | "KHR_materials_unlit"
                        | "KHR_materials_ior"
                        | "KHR_materials_specular"
                        | "KHR_materials_clearcoat"
                        | "KHR_materials_sheen"
                        | "KHR_materials_transmission"
                        | "KHR_materials_volume"
                        | "KHR_materials_anisotropy"
                        | "KHR_materials_iridescence"
                        | "KHR_materials_diffuse_transmission"
                        | "KHR_materials_dispersion"
                        | "KHR_materials_pbrSpecularGlossiness"
                )
            ) {
                continue;
            }
            push_diag(
                &mut out,
                source_path,
                "ASSET_UNSUPPORTED_EXTENSION",
                format!("/extensionsRequired/{index}"),
                format!(
                    "extensão requerida não suportada nesta fatia: {}",
                    extension.as_str().unwrap_or("<não-string>")
                ),
                Some("Exporte sem extensões requeridas ou aguarde a fatia que a suporte.".into()),
            );
        }
    }

    // Arrays conhecidos com tipo errado reprovam em vez de serem ignorados.
    for key in [
        "buffers",
        "bufferViews",
        "accessors",
        "meshes",
        "materials",
        "textures",
        "images",
        "samplers",
        "nodes",
        "scenes",
        "cameras",
        "skins",
        "animations",
    ] {
        if let Some(value) = document.get(key) {
            if !value.is_array() {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_DOCUMENT",
                    format!("/{key}"),
                    format!("'{key}' deve ser um array"),
                    None,
                );
            }
        }
    }

    let counts: BTreeMap<&str, usize> = [
        "buffers",
        "bufferViews",
        "accessors",
        "meshes",
        "materials",
        "textures",
        "images",
        "samplers",
        "nodes",
        "cameras",
        "skins",
    ]
    .into_iter()
    .map(|key| (key, array_len(document, key)))
    .collect();

    // Referência índice -> array alvo.
    fn check_ref(
        out: &mut Vec<Diagnostic>,
        source_path: &str,
        value: Option<&Value>,
        target_len: usize,
        target: &str,
        pointer: String,
    ) {
        match value.and_then(Value::as_u64) {
            Some(index) if usize::try_from(index).is_ok_and(|index| index < target_len) => {}
            Some(index) => out.push(diag(
                "ASSET_INVALID_REFERENCE",
                source_path,
                Some(pointer),
                format!("referência a {target}[{index}] inexistente ({target_len} declarados)"),
                Some(format!("Corrija o índice ou declare o item em {target}[].")),
            )),
            None => out.push(diag(
                "ASSET_INVALID_REFERENCE",
                source_path,
                Some(pointer),
                format!("referência a {target} ausente ou não é índice inteiro"),
                Some(format!("Use um índice válido de {target}[].")),
            )),
        }
    }
    let check =
        |out: &mut Vec<Diagnostic>, value: Option<&Value>, target: &str, pointer: String| {
            check_ref(
                out,
                source_path,
                value,
                counts.get(target).copied().unwrap_or(0),
                target,
                pointer,
            );
        };

    // bufferViews -> buffers, faixa dentro do buffer, stride válido.
    if let Some(views) = as_array(document, "bufferViews") {
        for (index, view) in views.iter().enumerate() {
            let pointer = format!("/bufferViews/{index}");
            check(
                &mut out,
                view.get("buffer"),
                "buffers",
                format!("{pointer}/buffer"),
            );
            let buffer_index = view.get("buffer").and_then(Value::as_u64);
            let byte_offset = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0);
            let byte_length = view.get("byteLength").and_then(Value::as_u64);
            match byte_length {
                Some(length) if length > 0 => {
                    if let Some(buffer) = buffer_index
                        .and_then(|i| usize::try_from(i).ok())
                        .and_then(|i| buffers.get(i))
                    {
                        if byte_offset.saturating_add(length) > buffer.len() as u64 {
                            push_diag(
                                &mut out,
                                source_path,
                                "ASSET_INVALID_BUFFER",
                                pointer.clone(),
                                format!(
                                    "bufferView [{byte_offset}, {}) excede o buffer de {} bytes",
                                    byte_offset.saturating_add(length),
                                    buffer.len()
                                ),
                                Some("Corrija byteOffset/byteLength do bufferView.".into()),
                            );
                        }
                    }
                }
                _ => push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_BUFFER",
                    format!("{pointer}/byteLength"),
                    "bufferView sem byteLength positivo".into(),
                    None,
                ),
            }
            if let Some(stride) = view.get("byteStride") {
                match stride.as_u64() {
                    Some(stride) if (4..=252).contains(&stride) && stride % 4 == 0 => {}
                    _ => push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_BUFFER",
                        format!("{pointer}/byteStride"),
                        "byteStride deve ser múltiplo de 4 entre 4 e 252".into(),
                        None,
                    ),
                }
            }
        }
    }

    // accessors -> bufferViews, tipos e contagens.
    if let Some(accessors) = as_array(document, "accessors") {
        for (index, accessor) in accessors.iter().enumerate() {
            let pointer = format!("/accessors/{index}");
            if accessor.get("sparse").is_some() {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_UNSUPPORTED_FEATURE",
                    format!("{pointer}/sparse"),
                    "accessor sparse não suportado nesta fatia".into(),
                    Some("Exporte accessors densos.".into()),
                );
            }
            if let Some(view) = accessor.get("bufferView") {
                check(
                    &mut out,
                    Some(view),
                    "bufferViews",
                    format!("{pointer}/bufferView"),
                );
            }
            match accessor.get("componentType").and_then(Value::as_u64) {
                Some(5120..=5126) => {}
                _ => push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_ACCESSOR",
                    format!("{pointer}/componentType"),
                    "componentType fora de 5120..=5126".into(),
                    None,
                ),
            }
            match accessor.get("type").and_then(Value::as_str) {
                Some("SCALAR" | "VEC2" | "VEC3" | "VEC4" | "MAT2" | "MAT3" | "MAT4") => {}
                _ => push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_ACCESSOR",
                    format!("{pointer}/type"),
                    "type de accessor desconhecido".into(),
                    None,
                ),
            }
            match accessor.get("count").and_then(Value::as_u64) {
                Some(count) if count > 0 && count <= MAX_ACCESSOR_COUNT => {}
                Some(count) if count > MAX_ACCESSOR_COUNT => push_diag(
                    &mut out,
                    source_path,
                    "ASSET_LIMIT_EXCEEDED",
                    format!("{pointer}/count"),
                    format!("accessor com {count} elementos excede o teto de {MAX_ACCESSOR_COUNT}"),
                    None,
                ),
                _ => push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_ACCESSOR",
                    format!("{pointer}/count"),
                    "accessor sem count positivo".into(),
                    None,
                ),
            }
            if let (Some(component_type), Some(byte_offset)) = (
                accessor.get("componentType").and_then(Value::as_u64),
                accessor.get("byteOffset").and_then(Value::as_u64),
            ) {
                if let Some(size) = component_size(component_type) {
                    if byte_offset % size as u64 != 0 {
                        push_diag(
                            &mut out,
                            source_path,
                            "ASSET_INVALID_ACCESSOR",
                            format!("{pointer}/byteOffset"),
                            format!(
                                "byteOffset {byte_offset} não alinhado ao componente de {size} bytes"
                            ),
                            None,
                        );
                    }
                }
            }
            if accessor.get("normalized").and_then(Value::as_bool) == Some(true)
                && accessor.get("componentType").and_then(Value::as_u64) == Some(5126)
            {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_ACCESSOR",
                    format!("{pointer}/normalized"),
                    "accessor float não pode ser normalized".into(),
                    None,
                );
            }
        }
    }

    // meshes -> accessors/materials; POSITION obrigatório; mode triangular.
    match as_array(document, "meshes") {
        Some(meshes) if !meshes.is_empty() => {
            for (mesh_index, mesh) in meshes.iter().enumerate() {
                let mesh_pointer = format!("/meshes/{mesh_index}");
                match mesh.get("primitives").and_then(Value::as_array) {
                    Some(primitives) if !primitives.is_empty() => {
                        for (prim_index, primitive) in primitives.iter().enumerate() {
                            let pointer = format!("{mesh_pointer}/primitives/{prim_index}");
                            match primitive.get("attributes").and_then(Value::as_object) {
                                Some(attributes) => {
                                    if !attributes.contains_key("POSITION") {
                                        push_diag(
                                            &mut out,
                                            source_path,
                                            "ASSET_INVALID_GEOMETRY",
                                            format!("{pointer}/attributes"),
                                            "primitiva sem atributo POSITION".into(),
                                            Some("Exporte POSITION na primitiva.".into()),
                                        );
                                    }
                                    for (name, accessor) in attributes {
                                        check(
                                            &mut out,
                                            Some(accessor),
                                            "accessors",
                                            format!("{pointer}/attributes/{name}"),
                                        );
                                    }
                                }
                                None => push_diag(
                                    &mut out,
                                    source_path,
                                    "ASSET_INVALID_GEOMETRY",
                                    format!("{pointer}/attributes"),
                                    "primitiva sem objeto attributes".into(),
                                    None,
                                ),
                            }
                            if let Some(indices) = primitive.get("indices") {
                                check(
                                    &mut out,
                                    Some(indices),
                                    "accessors",
                                    format!("{pointer}/indices"),
                                );
                            }
                            if let Some(material) = primitive.get("material") {
                                check(
                                    &mut out,
                                    Some(material),
                                    "materials",
                                    format!("{pointer}/material"),
                                );
                            }
                            if let Some(mode) = primitive.get("mode") {
                                if mode.as_u64() != Some(4) {
                                    push_diag(
                                        &mut out,
                                        source_path,
                                        "ASSET_UNSUPPORTED_FEATURE",
                                        format!("{pointer}/mode"),
                                        "só primitivas triangulares (mode 4) nesta fatia".into(),
                                        Some("Triangule a malha na exportação.".into()),
                                    );
                                }
                            }
                            if let Some(targets) =
                                primitive.get("targets").and_then(Value::as_array)
                            {
                                for (target_index, target) in targets.iter().enumerate() {
                                    if let Some(attributes) = target.as_object() {
                                        for (name, accessor) in attributes {
                                            // Metadados do objeto, não atributos.
                                            if matches!(name.as_str(), "extensions" | "extras") {
                                                continue;
                                            }
                                            check(
                                                &mut out,
                                                Some(accessor),
                                                "accessors",
                                                format!("{pointer}/targets/{target_index}/{name}"),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_GEOMETRY",
                        format!("{mesh_pointer}/primitives"),
                        "malha sem primitivas".into(),
                        None,
                    ),
                }
            }
        }
        _ => push_diag(
            &mut out,
            source_path,
            "ASSET_NO_GEOMETRY",
            "/meshes".into(),
            "documento sem malhas para importar".into(),
            Some("Exporte ao menos uma malha.".into()),
        ),
    }

    // materials: fatores em faixa e referências de textura.
    let mut emissive_strength_used = false;
    let mut unlit_used = false;
    let mut ior_used = false;
    let mut specular_used = false;
    let mut clearcoat_used = false;
    let mut sheen_used = false;
    let mut transmission_used = false;
    let mut volume_used = false;
    let mut anisotropy_used = false;
    let mut iridescence_used = false;
    let mut diffuse_transmission_used = false;
    let mut dispersion_used = false;
    let mut specular_glossiness_used = false;
    if let Some(materials) = as_array(document, "materials") {
        for (index, material) in materials.iter().enumerate() {
            let pointer = format!("/materials/{index}");
            let pbr = material.get("pbrMetallicRoughness");
            validate_factor_array(
                &mut out,
                source_path,
                pbr.and_then(|p| p.get("baseColorFactor")),
                4,
                &format!("{pointer}/pbrMetallicRoughness/baseColorFactor"),
            );
            validate_factor_array(
                &mut out,
                source_path,
                material.get("emissiveFactor"),
                3,
                &format!("{pointer}/emissiveFactor"),
            );
            for (field, parent) in [("metallicFactor", pbr), ("roughnessFactor", pbr)] {
                if let Some(value) = parent.and_then(|p| p.get(field)) {
                    validate_unit_factor(
                        &mut out,
                        source_path,
                        value,
                        &format!("{pointer}/pbrMetallicRoughness/{field}"),
                    );
                }
            }
            if let Some(cutoff) = material.get("alphaCutoff") {
                match cutoff.as_f64() {
                    Some(value) if value.is_finite() && value >= 0.0 => {}
                    _ => push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_MATERIAL",
                        format!("{pointer}/alphaCutoff"),
                        "alphaCutoff deve ser finito e >= 0".into(),
                        None,
                    ),
                }
            }
            if let Some(mode) = material.get("alphaMode") {
                if !matches!(mode.as_str(), Some("OPAQUE" | "MASK" | "BLEND")) {
                    push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_MATERIAL",
                        format!("{pointer}/alphaMode"),
                        "alphaMode fora de OPAQUE/MASK/BLEND".into(),
                        None,
                    );
                }
            }
            // Extensões de material (fatia 20 da #171), fail-closed.
            if let Some(extensions) = material.get("extensions") {
                match extensions.as_object() {
                    None => push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_MATERIAL",
                        format!("{pointer}/extensions"),
                        "extensions do material deve ser objeto".into(),
                        None,
                    ),
                    Some(extensions) => {
                        for (name, allowed) in [
                            (
                                "KHR_materials_emissive_strength",
                                &["emissiveStrength", "extensions", "extras"][..],
                            ),
                            ("KHR_materials_unlit", &["extensions", "extras"][..]),
                            ("KHR_materials_ior", &["ior", "extensions", "extras"][..]),
                            (
                                "KHR_materials_specular",
                                &[
                                    "specularFactor",
                                    "specularTexture",
                                    "specularColorFactor",
                                    "specularColorTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_clearcoat",
                                &[
                                    "clearcoatFactor",
                                    "clearcoatTexture",
                                    "clearcoatRoughnessFactor",
                                    "clearcoatRoughnessTexture",
                                    "clearcoatNormalTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_sheen",
                                &[
                                    "sheenColorFactor",
                                    "sheenColorTexture",
                                    "sheenRoughnessFactor",
                                    "sheenRoughnessTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_transmission",
                                &[
                                    "transmissionFactor",
                                    "transmissionTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_volume",
                                &[
                                    "thicknessFactor",
                                    "thicknessTexture",
                                    "attenuationDistance",
                                    "attenuationColor",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_anisotropy",
                                &[
                                    "anisotropyStrength",
                                    "anisotropyRotation",
                                    "anisotropyTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_iridescence",
                                &[
                                    "iridescenceFactor",
                                    "iridescenceTexture",
                                    "iridescenceIor",
                                    "iridescenceThicknessMinimum",
                                    "iridescenceThicknessMaximum",
                                    "iridescenceThicknessTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_diffuse_transmission",
                                &[
                                    "diffuseTransmissionFactor",
                                    "diffuseTransmissionTexture",
                                    "diffuseTransmissionColorFactor",
                                    "diffuseTransmissionColorTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                            (
                                "KHR_materials_dispersion",
                                &["dispersion", "extensions", "extras"][..],
                            ),
                            (
                                "KHR_materials_pbrSpecularGlossiness",
                                &[
                                    "diffuseFactor",
                                    "diffuseTexture",
                                    "specularFactor",
                                    "glossinessFactor",
                                    "specularGlossinessTexture",
                                    "extensions",
                                    "extras",
                                ][..],
                            ),
                        ] {
                            let Some(ext) = extensions.get(name) else {
                                continue;
                            };
                            match name {
                                "KHR_materials_emissive_strength" => {
                                    emissive_strength_used = true;
                                }
                                "KHR_materials_unlit" => unlit_used = true,
                                "KHR_materials_ior" => ior_used = true,
                                "KHR_materials_specular" => specular_used = true,
                                "KHR_materials_clearcoat" => clearcoat_used = true,
                                "KHR_materials_sheen" => sheen_used = true,
                                "KHR_materials_transmission" => {
                                    transmission_used = true;
                                }
                                "KHR_materials_volume" => volume_used = true,
                                "KHR_materials_anisotropy" => {
                                    anisotropy_used = true;
                                }
                                "KHR_materials_iridescence" => {
                                    iridescence_used = true;
                                }
                                "KHR_materials_diffuse_transmission" => {
                                    diffuse_transmission_used = true;
                                }
                                "KHR_materials_dispersion" => {
                                    dispersion_used = true;
                                }
                                _ => specular_glossiness_used = true,
                            }
                            let ext_pointer = format!("{pointer}/extensions/{name}");
                            match ext.as_object() {
                                None => push_diag(
                                    &mut out,
                                    source_path,
                                    "ASSET_INVALID_MATERIAL",
                                    ext_pointer.clone(),
                                    format!("{name} deve ser objeto"),
                                    None,
                                ),
                                Some(object) => {
                                    for key in object.keys() {
                                        if !allowed.contains(&key.as_str()) {
                                            push_diag(
                                                &mut out,
                                                source_path,
                                                "ASSET_INVALID_MATERIAL",
                                                format!("{ext_pointer}/{key}"),
                                                format!("campo {name} desconhecido"),
                                                None,
                                            );
                                        }
                                    }
                                    if object.get("extensions").is_some_and(|v| {
                                        !v.as_object().is_some_and(|o| o.is_empty())
                                    }) {
                                        push_diag(
                                            &mut out,
                                            source_path,
                                            "ASSET_INVALID_MATERIAL",
                                            format!("{ext_pointer}/extensions"),
                                            "extensions aninhadas não suportadas".into(),
                                            None,
                                        );
                                    }
                                    if name == "KHR_materials_emissive_strength" {
                                        if let Some(strength) = object.get("emissiveStrength") {
                                            let ok = strength.as_f64().is_some_and(|v| {
                                                v.is_finite()
                                                    && v >= 0.0
                                                    && v <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/emissiveStrength"),
                                                    "emissiveStrength deve ser finito e >= 0"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_ior" {
                                        if let Some(ior) = object.get("ior") {
                                            let ok = ior.as_f64().is_some_and(|v| {
                                                v.is_finite()
                                                    && v >= 0.0
                                                    && v <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/ior"),
                                                    "ior deve ser finito e >= 0".into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_clearcoat" {
                                        for field in ["clearcoatFactor", "clearcoatRoughnessFactor"]
                                        {
                                            if let Some(factor) = object.get(field) {
                                                validate_unit_factor(
                                                    &mut out,
                                                    source_path,
                                                    factor,
                                                    &format!("{ext_pointer}/{field}"),
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_sheen" {
                                        if let Some(color) = object.get("sheenColorFactor") {
                                            let ok = color.as_array().is_some_and(|values| {
                                                values.len() == 3
                                                    && values.iter().all(|v| {
                                                        v.as_f64().is_some_and(|v| {
                                                            v.is_finite()
                                                                && (0.0..=1.0).contains(&v)
                                                        })
                                                    })
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/sheenColorFactor"),
                                                    "sheenColorFactor deve ser RGB linear em [0,1]"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                        if let Some(factor) = object.get("sheenRoughnessFactor") {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                factor,
                                                &format!("{ext_pointer}/sheenRoughnessFactor"),
                                            );
                                        }
                                    }
                                    if name == "KHR_materials_transmission" {
                                        if let Some(factor) = object.get("transmissionFactor") {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                factor,
                                                &format!("{ext_pointer}/transmissionFactor"),
                                            );
                                        }
                                    }
                                    if name == "KHR_materials_anisotropy" {
                                        if let Some(strength) = object.get("anisotropyStrength") {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                strength,
                                                &format!("{ext_pointer}/anisotropyStrength"),
                                            );
                                        }
                                        if let Some(rotation) = object.get("anisotropyRotation") {
                                            let ok = rotation.as_f64().is_some_and(|v| {
                                                v.is_finite() && v.abs() <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/anisotropyRotation"),
                                                    "anisotropyRotation deve ser finito (radianos)"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_iridescence" {
                                        if let Some(factor) = object.get("iridescenceFactor") {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                factor,
                                                &format!("{ext_pointer}/iridescenceFactor"),
                                            );
                                        }
                                        if let Some(ior) = object.get("iridescenceIor") {
                                            let ok = ior.as_f64().is_some_and(|v| {
                                                v.is_finite()
                                                    && v >= 1.0
                                                    && v <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/iridescenceIor"),
                                                    "iridescenceIor deve ser finito e >= 1".into(),
                                                    None,
                                                );
                                            }
                                        }
                                        // Espessuras: finito >= 0 cada uma e
                                        // maximum >= minimum (fail-closed
                                        // declarado na fatia 25 da #181;
                                        // defaults 100/400 quando ausentes).
                                        let thickness = |field: &str, default: f64| {
                                            object.get(field).map(|v| (v.as_f64(), default))
                                        };
                                        let mut thickness_min = 100.0_f64;
                                        let mut thickness_max = 400.0_f64;
                                        let mut thickness_ok = true;
                                        for (field, slot) in [
                                            ("iridescenceThicknessMinimum", &mut thickness_min),
                                            ("iridescenceThicknessMaximum", &mut thickness_max),
                                        ] {
                                            if let Some((value, _)) = thickness(field, *slot) {
                                                match value {
                                                    Some(v)
                                                        if v.is_finite()
                                                            && v >= 0.0
                                                            && v <= f64::from(f32::MAX) =>
                                                    {
                                                        *slot = v;
                                                    }
                                                    _ => {
                                                        thickness_ok = false;
                                                        push_diag(
                                                            &mut out,
                                                            source_path,
                                                            "ASSET_INVALID_MATERIAL",
                                                            format!("{ext_pointer}/{field}"),
                                                            format!(
                                                                "{field} deve ser finito e >= 0"
                                                            ),
                                                            None,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        if thickness_ok && thickness_max < thickness_min {
                                            push_diag(
                                                &mut out,
                                                source_path,
                                                "ASSET_INVALID_MATERIAL",
                                                format!(
                                                    "{ext_pointer}/iridescenceThicknessMaximum"
                                                ),
                                                "iridescenceThicknessMaximum deve ser >= iridescenceThicknessMinimum"
                                                    .into(),
                                                None,
                                            );
                                        }
                                    }
                                    if name == "KHR_materials_diffuse_transmission" {
                                        if let Some(factor) =
                                            object.get("diffuseTransmissionFactor")
                                        {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                factor,
                                                &format!("{ext_pointer}/diffuseTransmissionFactor"),
                                            );
                                        }
                                        if let Some(color) =
                                            object.get("diffuseTransmissionColorFactor")
                                        {
                                            let ok = color.as_array().is_some_and(|values| {
                                                values.len() == 3
                                                    && values.iter().all(|v| {
                                                        v.as_f64().is_some_and(|v| {
                                                            v.is_finite()
                                                                && (0.0..=1.0).contains(&v)
                                                        })
                                                    })
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!(
                                                        "{ext_pointer}/diffuseTransmissionColorFactor"
                                                    ),
                                                    "diffuseTransmissionColorFactor deve ser RGB linear em [0,1]"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_dispersion" {
                                        if let Some(dispersion) = object.get("dispersion") {
                                            let ok = dispersion.as_f64().is_some_and(|v| {
                                                v.is_finite()
                                                    && v >= 0.0
                                                    && v <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/dispersion"),
                                                    "dispersion deve ser finito e >= 0".into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_pbrSpecularGlossiness" {
                                        validate_factor_array(
                                            &mut out,
                                            source_path,
                                            object.get("diffuseFactor"),
                                            4,
                                            &format!("{ext_pointer}/diffuseFactor"),
                                        );
                                        validate_factor_array(
                                            &mut out,
                                            source_path,
                                            object.get("specularFactor"),
                                            3,
                                            &format!("{ext_pointer}/specularFactor"),
                                        );
                                        if let Some(factor) = object.get("glossinessFactor") {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                factor,
                                                &format!("{ext_pointer}/glossinessFactor"),
                                            );
                                        }
                                    }
                                    if name == "KHR_materials_volume" {
                                        if let Some(thickness) = object.get("thicknessFactor") {
                                            let ok = thickness.as_f64().is_some_and(|v| {
                                                v.is_finite()
                                                    && v >= 0.0
                                                    && v <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/thicknessFactor"),
                                                    "thicknessFactor deve ser finito e >= 0".into(),
                                                    None,
                                                );
                                            }
                                        }
                                        if let Some(distance) = object.get("attenuationDistance") {
                                            let ok = distance.as_f64().is_some_and(|v| {
                                                v.is_finite() && v > 0.0 && v <= f64::from(f32::MAX)
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/attenuationDistance"),
                                                    "attenuationDistance deve ser finito e > 0"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                        if let Some(color) = object.get("attenuationColor") {
                                            let ok = color.as_array().is_some_and(|values| {
                                                values.len() == 3
                                                    && values.iter().all(|v| {
                                                        v.as_f64().is_some_and(|v| {
                                                            v.is_finite()
                                                                && (0.0..=1.0).contains(&v)
                                                        })
                                                    })
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/attenuationColor"),
                                                    "attenuationColor deve ser RGB linear em [0,1]"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                    if name == "KHR_materials_specular" {
                                        if let Some(factor) = object.get("specularFactor") {
                                            validate_unit_factor(
                                                &mut out,
                                                source_path,
                                                factor,
                                                &format!("{ext_pointer}/specularFactor"),
                                            );
                                        }
                                        if let Some(color) = object.get("specularColorFactor") {
                                            let ok = color.as_array().is_some_and(|values| {
                                                values.len() == 3
                                                    && values.iter().all(|v| {
                                                        v.as_f64().is_some_and(|v| {
                                                            v.is_finite()
                                                                && v >= 0.0
                                                                && v <= f64::from(f32::MAX)
                                                        })
                                                    })
                                            });
                                            if !ok {
                                                push_diag(
                                                    &mut out,
                                                    source_path,
                                                    "ASSET_INVALID_MATERIAL",
                                                    format!("{ext_pointer}/specularColorFactor"),
                                                    "specularColorFactor deve ser RGB linear finito >= 0"
                                                        .into(),
                                                    None,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // KHR_materials_dispersion enhances KHR_materials_volume;
            // the dependency applies to extension presence, even at dispersion=0.
            if material
                .get("extensions")
                .is_some_and(|e| e.get("KHR_materials_dispersion").is_some())
                && !material
                    .get("extensions")
                    .is_some_and(|e| e.get("KHR_materials_volume").is_some())
            {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_MATERIAL",
                    format!("{pointer}/extensions/KHR_materials_dispersion"),
                    "KHR_materials_dispersion exige KHR_materials_volume no mesmo material".into(),
                    Some("Adicione KHR_materials_volume ao mesmo material.".into()),
                );
            }
            // KHR_materials_pbrSpecularGlossiness não combina com
            // unlit; as demais exclusões (ior/specular/clearcoat/
            // sheen/transmission/volume/anisotropy/iridescence/
            // diffuse_transmission/dispersion) saem do loop abaixo,
            // que já reprova essas extensões ao lado do SG.
            // Emissive/emissive_strength/normal/occlusion/alphaMode
            // e o fallback pbrMetallicRoughness coexistem (o MR é
            // ignorado no shading com SG ativo, declarado na #187).
            if material.get("extensions").is_some_and(|e| {
                e.get("KHR_materials_pbrSpecularGlossiness").is_some()
                    && e.get("KHR_materials_unlit").is_some()
            }) {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_MATERIAL",
                    format!("{pointer}/extensions/KHR_materials_pbrSpecularGlossiness"),
                    "KHR_materials_pbrSpecularGlossiness não combina com unlit".into(),
                    None,
                );
            }
            for ext_name in [
                "KHR_materials_specular",
                "KHR_materials_ior",
                "KHR_materials_clearcoat",
                "KHR_materials_sheen",
                "KHR_materials_transmission",
                "KHR_materials_volume",
                "KHR_materials_anisotropy",
                "KHR_materials_iridescence",
                "KHR_materials_diffuse_transmission",
                "KHR_materials_dispersion",
            ] {
                if material
                    .get("extensions")
                    .is_some_and(|e| e.get(ext_name).is_some())
                    && material.get("extensions").is_some_and(|e| {
                        e.get("KHR_materials_unlit").is_some()
                            || e.get("KHR_materials_pbrSpecularGlossiness").is_some()
                    })
                {
                    push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_MATERIAL",
                        format!("{pointer}/extensions/{ext_name}"),
                        format!("{ext_name} não combina com unlit/specular-glossiness"),
                        None,
                    );
                }
            }
            let specular_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_specular"));
            let clearcoat_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_clearcoat"));
            let sheen_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_sheen"));
            let transmission_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_transmission"));
            let volume_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_volume"));
            let anisotropy_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_anisotropy"));
            let iridescence_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_iridescence"));
            let diffuse_transmission_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_diffuse_transmission"));
            let specular_glossiness_ext = material
                .get("extensions")
                .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"));
            for (slot, parent, prefix) in [
                ("baseColorTexture", pbr, "/pbrMetallicRoughness"),
                ("metallicRoughnessTexture", pbr, "/pbrMetallicRoughness"),
                ("normalTexture", Some(material), ""),
                ("occlusionTexture", Some(material), ""),
                ("emissiveTexture", Some(material), ""),
                (
                    "specularTexture",
                    specular_ext,
                    "/extensions/KHR_materials_specular",
                ),
                (
                    "specularColorTexture",
                    specular_ext,
                    "/extensions/KHR_materials_specular",
                ),
                (
                    "clearcoatTexture",
                    clearcoat_ext,
                    "/extensions/KHR_materials_clearcoat",
                ),
                (
                    "clearcoatRoughnessTexture",
                    clearcoat_ext,
                    "/extensions/KHR_materials_clearcoat",
                ),
                (
                    "clearcoatNormalTexture",
                    clearcoat_ext,
                    "/extensions/KHR_materials_clearcoat",
                ),
                (
                    "sheenColorTexture",
                    sheen_ext,
                    "/extensions/KHR_materials_sheen",
                ),
                (
                    "sheenRoughnessTexture",
                    sheen_ext,
                    "/extensions/KHR_materials_sheen",
                ),
                (
                    "transmissionTexture",
                    transmission_ext,
                    "/extensions/KHR_materials_transmission",
                ),
                (
                    "thicknessTexture",
                    volume_ext,
                    "/extensions/KHR_materials_volume",
                ),
                (
                    "anisotropyTexture",
                    anisotropy_ext,
                    "/extensions/KHR_materials_anisotropy",
                ),
                (
                    "iridescenceTexture",
                    iridescence_ext,
                    "/extensions/KHR_materials_iridescence",
                ),
                (
                    "iridescenceThicknessTexture",
                    iridescence_ext,
                    "/extensions/KHR_materials_iridescence",
                ),
                (
                    "diffuseTransmissionTexture",
                    diffuse_transmission_ext,
                    "/extensions/KHR_materials_diffuse_transmission",
                ),
                (
                    "diffuseTransmissionColorTexture",
                    diffuse_transmission_ext,
                    "/extensions/KHR_materials_diffuse_transmission",
                ),
                (
                    "diffuseTexture",
                    specular_glossiness_ext,
                    "/extensions/KHR_materials_pbrSpecularGlossiness",
                ),
                (
                    "specularGlossinessTexture",
                    specular_glossiness_ext,
                    "/extensions/KHR_materials_pbrSpecularGlossiness",
                ),
            ] {
                if let Some(texture_info) = parent.and_then(|p| p.get(slot)) {
                    let slot_pointer = format!("{pointer}{prefix}/{slot}");
                    check(
                        &mut out,
                        texture_info.get("index"),
                        "textures",
                        format!("{slot_pointer}/index"),
                    );
                    if slot == "normalTexture" || slot == "clearcoatNormalTexture" {
                        if let Some(scale) = texture_info.get("scale") {
                            if !scale.as_f64().is_some_and(|v| v.is_finite()) {
                                push_diag(
                                    &mut out,
                                    source_path,
                                    "ASSET_INVALID_MATERIAL",
                                    format!("{slot_pointer}/scale"),
                                    "normalTexture.scale deve ser finito".into(),
                                    None,
                                );
                            }
                        }
                    }
                    if slot == "occlusionTexture" {
                        if let Some(strength) = texture_info.get("strength") {
                            validate_unit_factor(
                                &mut out,
                                source_path,
                                strength,
                                &format!("{slot_pointer}/strength"),
                            );
                        }
                    }
                    if let Some(tex_coord) = texture_info.get("texCoord") {
                        if tex_coord.as_u64().is_none() {
                            push_diag(
                                &mut out,
                                source_path,
                                "ASSET_INVALID_MATERIAL",
                                format!("{slot_pointer}/texCoord"),
                                "texCoord deve ser índice inteiro >= 0".into(),
                                None,
                            );
                        }
                    }
                }
            }
        }
    }

    for (name, used) in [
        ("KHR_materials_emissive_strength", emissive_strength_used),
        ("KHR_materials_unlit", unlit_used),
        ("KHR_materials_ior", ior_used),
        ("KHR_materials_specular", specular_used),
        ("KHR_materials_clearcoat", clearcoat_used),
        ("KHR_materials_sheen", sheen_used),
        ("KHR_materials_transmission", transmission_used),
        ("KHR_materials_volume", volume_used),
        ("KHR_materials_anisotropy", anisotropy_used),
        ("KHR_materials_iridescence", iridescence_used),
        (
            "KHR_materials_diffuse_transmission",
            diffuse_transmission_used,
        ),
        ("KHR_materials_dispersion", dispersion_used),
        (
            "KHR_materials_pbrSpecularGlossiness",
            specular_glossiness_used,
        ),
    ] {
        let declared = as_array(document, "extensionsUsed")
            .is_some_and(|used_list| used_list.iter().any(|e| e.as_str() == Some(name)));
        if used && !declared {
            push_diag(
                &mut out,
                source_path,
                "ASSET_INVALID_MATERIAL",
                "/extensionsUsed".into(),
                format!("{name} usada sem declaração em extensionsUsed"),
                Some(format!("Declare \"{name}\" em extensionsUsed.")),
            );
        }
        if declared && !used {
            push_diag(
                &mut out,
                source_path,
                "ASSET_INVALID_MATERIAL",
                "/extensionsUsed".into(),
                format!("{name} declarada sem uso no documento"),
                Some("Remova a declaração ou use a extensão num material.".into()),
            );
        }
    }

    // textures -> images/samplers; images uri xor bufferView.
    if let Some(textures) = as_array(document, "textures") {
        for (index, texture) in textures.iter().enumerate() {
            let pointer = format!("/textures/{index}");
            if let Some(source) = texture.get("source") {
                check(
                    &mut out,
                    Some(source),
                    "images",
                    format!("{pointer}/source"),
                );
            }
            if let Some(sampler) = texture.get("sampler") {
                check(
                    &mut out,
                    Some(sampler),
                    "samplers",
                    format!("{pointer}/sampler"),
                );
            }
        }
    }
    if let Some(samplers) = as_array(document, "samplers") {
        for (index, sampler) in samplers.iter().enumerate() {
            for (field, allowed) in [
                ("magFilter", &[9728, 9729][..]),
                ("minFilter", &[9728, 9729, 9984, 9985, 9986, 9987][..]),
                ("wrapS", &[33071, 33648, 10497][..]),
                ("wrapT", &[33071, 33648, 10497][..]),
            ] {
                if let Some(value) = sampler.get(field) {
                    if !value.as_u64().is_some_and(|v| allowed.contains(&v)) {
                        push_diag(
                            &mut out,
                            source_path,
                            "ASSET_INVALID_SAMPLER",
                            format!("/samplers/{index}/{field}"),
                            format!("{field} fora dos valores glTF permitidos"),
                            None,
                        );
                    }
                }
            }
        }
    }
    if let Some(images) = as_array(document, "images") {
        for (index, image) in images.iter().enumerate() {
            let pointer = format!("/images/{index}");
            let has_uri = image.get("uri").is_some();
            let has_view = image.get("bufferView").is_some();
            if has_uri == has_view {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_DOCUMENT",
                    pointer.clone(),
                    "imagem deve ter exatamente um de uri/bufferView".into(),
                    None,
                );
            }
            if has_view {
                check(
                    &mut out,
                    image.get("bufferView"),
                    "bufferViews",
                    format!("{pointer}/bufferView"),
                );
                if image.get("mimeType").and_then(Value::as_str).is_none() {
                    push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_DOCUMENT",
                        format!("{pointer}/mimeType"),
                        "imagem em bufferView exige mimeType".into(),
                        None,
                    );
                }
            }
        }
    }

    // cameras: conteúdo validado fail-closed (fatia 15 da #161).
    if let Some(cameras) = as_array(document, "cameras") {
        for (index, camera) in cameras.iter().enumerate() {
            if let Err((suffix, message)) = parse_camera(camera) {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_CAMERA",
                    format!("/cameras/{index}{suffix}"),
                    message,
                    Some("Declare perspective/orthographic conforme o glTF 2.0.".into()),
                );
            }
        }
    }

    // KHR_lights_punctual (fatia 16 da #163): conteúdo, declaração
    // em extensionsUsed e referências dos nós, tudo fail-closed.
    let top_light_ext = document
        .get("extensions")
        .and_then(|e| e.get("KHR_lights_punctual"));
    let node_light_ext = as_array(document, "nodes").is_some_and(|nodes| {
        nodes.iter().any(|node| {
            node.get("extensions")
                .and_then(|e| e.get("KHR_lights_punctual"))
                .is_some()
        })
    });
    let lights_used = top_light_ext.is_some() || node_light_ext;
    let used_declared = as_array(document, "extensionsUsed").is_some_and(|used| {
        used.iter()
            .any(|e| e.as_str() == Some("KHR_lights_punctual"))
    });
    if lights_used && !used_declared {
        push_diag(
            &mut out,
            source_path,
            "ASSET_INVALID_LIGHT",
            "/extensionsUsed".into(),
            "KHR_lights_punctual usada sem declaração em extensionsUsed".into(),
            Some("Declare \"KHR_lights_punctual\" em extensionsUsed.".into()),
        );
    }
    if used_declared && !lights_used {
        push_diag(
            &mut out,
            source_path,
            "ASSET_INVALID_LIGHT",
            "/extensionsUsed".into(),
            "KHR_lights_punctual declarada sem uso no documento".into(),
            Some("Remova a declaração ou declare luzes/nós com a extensão.".into()),
        );
    }
    if let Some(ext) = top_light_ext {
        match ext.as_object() {
            None => push_diag(
                &mut out,
                source_path,
                "ASSET_INVALID_LIGHT",
                "/extensions/KHR_lights_punctual".into(),
                "KHR_lights_punctual deve ser objeto".into(),
                None,
            ),
            Some(object) => {
                for key in object.keys() {
                    if !matches!(key.as_str(), "lights" | "extensions" | "extras") {
                        push_diag(
                            &mut out,
                            source_path,
                            "ASSET_INVALID_LIGHT",
                            format!("/extensions/KHR_lights_punctual/{key}"),
                            "campo KHR_lights_punctual desconhecido".into(),
                            None,
                        );
                    }
                }
                if object
                    .get("extensions")
                    .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
                {
                    push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_LIGHT",
                        "/extensions/KHR_lights_punctual/extensions".into(),
                        "extensão aninhada não suportada".into(),
                        None,
                    );
                }
                match object.get("lights").and_then(Value::as_array) {
                    None => push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_LIGHT",
                        "/extensions/KHR_lights_punctual/lights".into(),
                        "lights deve ser array".into(),
                        None,
                    ),
                    Some(lights) => {
                        for (index, light) in lights.iter().enumerate() {
                            if let Err((suffix, message)) = parse_light(light) {
                                push_diag(
                                    &mut out,
                                    source_path,
                                    "ASSET_INVALID_LIGHT",
                                    format!(
                                        "/extensions/KHR_lights_punctual/lights/{index}{suffix}"
                                    ),
                                    message,
                                    Some(
                                        "Declare directional/point/spot conforme KHR_lights_punctual."
                                            .into(),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // scenes/nodes: referências e ciclo na hierarquia.
    if document
        .get("scenes")
        .is_some_and(|value| !value.is_array())
    {
        push_diag(
            &mut out,
            source_path,
            "ASSET_INVALID_DOCUMENT",
            "/scenes".into(),
            "scenes deve ser array".into(),
            Some("Declare scenes como uma lista de cenas glTF.".into()),
        );
    }
    if let Some(scene) = document.get("scene") {
        let scenes_len = array_len(document, "scenes");
        check_ref(
            &mut out,
            source_path,
            Some(scene),
            scenes_len,
            "scenes",
            "/scene".into(),
        );
    }
    if let Some(scenes) = as_array(document, "scenes") {
        for (index, scene) in scenes.iter().enumerate() {
            if scene.get("nodes").is_some_and(|v| !v.is_array()) {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_DOCUMENT",
                    format!("/scenes/{index}/nodes"),
                    "nodes da cena deve ser array".into(),
                    None,
                );
            }
            if let Some(nodes) = scene.get("nodes").and_then(Value::as_array) {
                for (node_index, node) in nodes.iter().enumerate() {
                    check(
                        &mut out,
                        Some(node),
                        "nodes",
                        format!("/scenes/{index}/nodes/{node_index}"),
                    );
                }
            }
        }
    }
    if let Some(nodes) = as_array(document, "nodes") {
        for (index, node) in nodes.iter().enumerate() {
            let pointer = format!("/nodes/{index}");
            for (field, target) in [("mesh", "meshes"), ("camera", "cameras"), ("skin", "skins")] {
                if let Some(value) = node.get(field) {
                    check(&mut out, Some(value), target, format!("{pointer}/{field}"));
                }
            }
            if let Some(ext) = node
                .get("extensions")
                .and_then(|e| e.get("KHR_lights_punctual"))
            {
                let ext_pointer = format!("{pointer}/extensions/KHR_lights_punctual");
                match ext.as_object() {
                    None => push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_LIGHT",
                        ext_pointer.clone(),
                        "KHR_lights_punctual do nó deve ser objeto".into(),
                        None,
                    ),
                    Some(object) => {
                        for key in object.keys() {
                            if !matches!(key.as_str(), "light" | "extensions" | "extras") {
                                push_diag(
                                    &mut out,
                                    source_path,
                                    "ASSET_INVALID_LIGHT",
                                    format!("{ext_pointer}/{key}"),
                                    "campo KHR_lights_punctual do nó desconhecido".into(),
                                    None,
                                );
                            }
                        }
                        if object
                            .get("extensions")
                            .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
                        {
                            push_diag(
                                &mut out,
                                source_path,
                                "ASSET_INVALID_LIGHT",
                                format!("{ext_pointer}/extensions"),
                                "extensão aninhada não suportada".into(),
                                None,
                            );
                        }
                        check_ref(
                            &mut out,
                            source_path,
                            object.get("light"),
                            lights_array(document).map_or(0, Vec::len),
                            "lights",
                            format!("{ext_pointer}/light"),
                        );
                    }
                }
            }
            if node.get("matrix").is_some()
                && (node.get("translation").is_some()
                    || node.get("rotation").is_some()
                    || node.get("scale").is_some())
            {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_DOCUMENT",
                    pointer.clone(),
                    "nó com matrix e TRS ao mesmo tempo".into(),
                    Some("Use matrix ou translation/rotation/scale.".into()),
                );
            }
            if node_transform(node).is_none() {
                push_diag(&mut out, source_path, "ASSET_INVALID_DOCUMENT", pointer.clone(), "transform do nó inválido (TRS/matrix finito, quaternion não-nulo, determinante > 0)".into(), None);
            }
            if node.get("children").is_some_and(|v| !v.is_array()) {
                push_diag(
                    &mut out,
                    source_path,
                    "ASSET_INVALID_DOCUMENT",
                    format!("{pointer}/children"),
                    "children deve ser array".into(),
                    None,
                );
            }
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for (child_index, child) in children.iter().enumerate() {
                    check(
                        &mut out,
                        Some(child),
                        "nodes",
                        format!("{pointer}/children/{child_index}"),
                    );
                }
            }
        }
        // Pai único pertence à hierarquia children, não à associação
        // de raízes: uma mesma raiz pode ser reutilizada por cenas distintas.
        let mut child_parent = vec![false; nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for (ci, child) in children.iter().enumerate() {
                    if let Some(child_index) = child
                        .as_u64()
                        .and_then(|i| usize::try_from(i).ok())
                        .filter(|i| *i < nodes.len())
                    {
                        if child_parent[child_index] {
                            push_diag(
                                &mut out,
                                source_path,
                                "ASSET_INVALID_DOCUMENT",
                                format!("/nodes/{index}/children/{ci}"),
                                "nó com mais de um pai".into(),
                                None,
                            );
                        }
                        child_parent[child_index] = true;
                    }
                }
            }
        }
        // Cada cena mantém sua própria lista de raízes. Uma raiz não pode
        // ser filha, nem aparecer duas vezes na mesma cena; pode, porém,
        // aparecer em cenas diferentes.
        if let Some(scenes) = as_array(document, "scenes") {
            for (scene_index, scene) in scenes.iter().enumerate() {
                let mut scene_roots = BTreeSet::new();
                if let Some(roots) = scene.get("nodes").and_then(Value::as_array) {
                    for (root_index, root) in roots.iter().enumerate() {
                        if let Some(root_node) = root
                            .as_u64()
                            .and_then(|i| usize::try_from(i).ok())
                            .filter(|i| *i < nodes.len())
                        {
                            if child_parent[root_node] || !scene_roots.insert(root_node) {
                                push_diag(
                                    &mut out,
                                    source_path,
                                    "ASSET_INVALID_DOCUMENT",
                                    format!("/scenes/{scene_index}/nodes/{root_index}"),
                                    "raiz de cena inválida, duplicada ou também declarada como filha".into(),
                                    None,
                                );
                            }
                        }
                    }
                }
            }
        }
        // Ciclo: DFS iterativa com cores (0=branco, 1=cinza, 2=preto).
        let mut color = vec![0u8; nodes.len()];
        for start in 0..nodes.len() {
            if color[start] != 0 {
                continue;
            }
            let mut stack: Vec<(usize, bool)> = vec![(start, false)];
            while let Some((node_index, closing)) = stack.pop() {
                if closing {
                    color[node_index] = 2;
                    continue;
                }
                if color[node_index] == 1 {
                    push_diag(
                        &mut out,
                        source_path,
                        "ASSET_INVALID_DOCUMENT",
                        format!("/nodes/{node_index}/children"),
                        "ciclo na hierarquia de nós".into(),
                        Some("Remova a referência circular entre nós.".into()),
                    );
                    continue;
                }
                if color[node_index] == 2 {
                    continue;
                }
                color[node_index] = 1;
                stack.push((node_index, true));
                if let Some(children) = nodes
                    .get(node_index)
                    .and_then(|node| node.get("children"))
                    .and_then(Value::as_array)
                {
                    for child in children {
                        if let Some(child_index) = child
                            .as_u64()
                            .and_then(|i| usize::try_from(i).ok())
                            .filter(|i| *i < nodes.len())
                        {
                            stack.push((child_index, false));
                        }
                    }
                }
            }
        }
    }

    // skins/animations: só referências (dados fora desta fatia).
    if let Some(skins) = as_array(document, "skins") {
        for (index, skin) in skins.iter().enumerate() {
            let pointer = format!("/skins/{index}");
            if let Some(accessor) = skin.get("inverseBindMatrices") {
                check(
                    &mut out,
                    Some(accessor),
                    "accessors",
                    format!("{pointer}/inverseBindMatrices"),
                );
            }
            if let Some(skeleton) = skin.get("skeleton") {
                check(
                    &mut out,
                    Some(skeleton),
                    "nodes",
                    format!("{pointer}/skeleton"),
                );
            }
            if let Some(joints) = skin.get("joints").and_then(Value::as_array) {
                for (joint_index, joint) in joints.iter().enumerate() {
                    check(
                        &mut out,
                        Some(joint),
                        "nodes",
                        format!("{pointer}/joints/{joint_index}"),
                    );
                }
            }
        }
    }
    if let Some(animations) = as_array(document, "animations") {
        for (index, animation) in animations.iter().enumerate() {
            let pointer = format!("/animations/{index}");
            let samplers_len = animation
                .get("samplers")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if let Some(channels) = animation.get("channels").and_then(Value::as_array) {
                for (channel_index, channel) in channels.iter().enumerate() {
                    check_ref(
                        &mut out,
                        source_path,
                        channel.get("sampler"),
                        samplers_len,
                        "samplers",
                        format!("{pointer}/channels/{channel_index}/sampler"),
                    );
                    if let Some(node) = channel.get("target").and_then(|target| target.get("node"))
                    {
                        check(
                            &mut out,
                            Some(node),
                            "nodes",
                            format!("{pointer}/channels/{channel_index}/target/node"),
                        );
                    }
                }
            }
            if let Some(samplers) = animation.get("samplers").and_then(Value::as_array) {
                for (sampler_index, sampler) in samplers.iter().enumerate() {
                    for field in ["input", "output"] {
                        check(
                            &mut out,
                            sampler.get(field),
                            "accessors",
                            format!("{pointer}/samplers/{sampler_index}/{field}"),
                        );
                    }
                }
            }
        }
    }

    sort_diagnostics(&mut out);
    out
}

fn validate_factor_array(
    out: &mut Vec<Diagnostic>,
    source_path: &str,
    value: Option<&Value>,
    expected_len: usize,
    pointer: &str,
) {
    if let Some(value) = value {
        let valid = value.as_array().is_some_and(|items| {
            items.len() == expected_len
                && items.iter().all(|item| {
                    item.as_f64()
                        .is_some_and(|v| v.is_finite() && (0.0..=1.0).contains(&v))
                })
        });
        if !valid {
            out.push(diag(
                "ASSET_INVALID_MATERIAL",
                source_path,
                Some(pointer.to_string()),
                format!("fator deve ter {expected_len} componentes finitos em 0..=1"),
                None,
            ));
        }
    }
}

fn validate_unit_factor(
    out: &mut Vec<Diagnostic>,
    source_path: &str,
    value: &Value,
    pointer: &str,
) {
    let valid = value
        .as_f64()
        .is_some_and(|v| v.is_finite() && (0.0..=1.0).contains(&v));
    if !valid {
        out.push(diag(
            "ASSET_INVALID_MATERIAL",
            source_path,
            Some(pointer.to_string()),
            "fator deve ser finito em 0..=1".into(),
            None,
        ));
    }
}

fn factor_array<const N: usize>(value: Option<&Value>, default: [f32; N]) -> [f32; N] {
    let mut out = default;
    if let Some(items) = value.and_then(Value::as_array) {
        for (slot, item) in out.iter_mut().zip(items.iter()) {
            if let Some(number) = item.as_f64() {
                *slot = number as f32;
            }
        }
    }
    out
}

fn sampler_of(document: &Value, texture: &Value) -> Sampler {
    let mut sampler = Sampler::default();
    let Some(declared) = texture
        .get("sampler")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
        .and_then(|i| as_array(document, "samplers")?.get(i))
    else {
        return sampler;
    };
    let filter = |field: &str| match declared.get(field).and_then(Value::as_u64) {
        Some(9728 | 9984 | 9986) => Some(FilterMode::Nearest),
        Some(9729 | 9985 | 9987) => Some(FilterMode::Linear),
        _ => None,
    };
    if let Some(f) = filter("magFilter") {
        sampler.mag_filter = f;
    }
    if let Some(f) = filter("minFilter") {
        sampler.min_filter = f;
    }
    let wrap = |field: &str| match declared.get(field).and_then(Value::as_u64) {
        Some(33071) => Some(WrapMode::ClampToEdge),
        Some(33648) => Some(WrapMode::MirroredRepeat),
        Some(10497) => Some(WrapMode::Repeat),
        _ => None,
    };
    if let Some(w) = wrap("wrapS") {
        sampler.wrap_s = w;
    }
    if let Some(w) = wrap("wrapT") {
        sampler.wrap_t = w;
    }
    sampler
}

/// Assinatura comum dos decodificadores de imagem (PNG/JPEG).
type DecodeImageFn = fn(&str, &str, &[u8], &mut usize) -> Result<DecodedImage, Box<Diagnostic>>;

/// Decodifica PNG (RGBA8) com teto de pixels conferido no header,
/// antes de alocar a saída. Erro vira diagnóstico no pointer da imagem.
fn decode_png_image(
    source_path: &str,
    pointer: &str,
    data: &[u8],
    budget: &mut usize,
) -> Result<DecodedImage, Box<Diagnostic>> {
    let invalid = |message: String| {
        Box::new(diag(
            "ASSET_INVALID_IMAGE",
            source_path,
            Some(pointer.to_string()),
            message,
            Some("Forneça PNG válido dentro dos tetos de pixels.".into()),
        ))
    };
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16,
    );
    decoder.set_limits(png::Limits {
        bytes: MAX_IMAGE_PIXELS * 4 + 1024 * 1024,
    });
    let mut reader = decoder
        .read_info()
        .map_err(|e| invalid(format!("PNG inválido: {e}")))?;
    let (width, height) = (reader.info().width, reader.info().height);
    let pixels = charge_image_pixels(width, height, budget).ok_or_else(|| {
        invalid(format!(
            "imagem {width}x{height} excede o teto de pixels ({MAX_IMAGE_PIXELS}/imagem, {MAX_DECODED_IMAGE_PIXELS_TOTAL}/asset)"
        ))
    })?;
    // EXPAND+ALPHA+STRIP_16 não garantem 4 canais: grayscale vira
    // grayscale-alpha (2 canais). Normaliza explicitamente p/ RGBA8
    // conforme o color type de saída, qualquer variante válida.
    let mut raw = vec![0u8; pixels * 4];
    let frame = reader
        .next_frame(&mut raw)
        .map_err(|e| invalid(format!("PNG inválido: {e}")))?;
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => {
            return Err(invalid("PNG indexed não expandido".into()));
        }
    };
    if frame.width != width
        || frame.height != height
        || frame.bit_depth != png::BitDepth::Eight
        || frame.buffer_size() != pixels * channels
    {
        return Err(invalid("PNG decodificado divergente do header".into()));
    }
    raw.truncate(frame.buffer_size());
    let mut buf = vec![0u8; pixels * 4];
    for (index, pixel) in buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let src = &raw[index * channels..(index + 1) * channels];
        *pixel = match channels {
            1 => [src[0], src[0], src[0], 255],
            2 => [src[0], src[0], src[0], src[1]],
            3 => [src[0], src[1], src[2], 255],
            _ => [src[0], src[1], src[2], src[3]],
        };
    }
    Ok(DecodedImage {
        width,
        height,
        pixels: buf,
    })
}

/// Cobra `width * height` do budget somado do asset se dentro dos
/// tetos (por imagem e somado); `None` sem cobrar se fora. Chamado
/// com as dimensões do header, antes de alocar qualquer saída.
fn charge_image_pixels(width: u32, height: u32, budget: &mut usize) -> Option<usize> {
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .filter(|p| *p > 0 && *p <= MAX_IMAGE_PIXELS && *p <= *budget)?;
    *budget -= pixels;
    Some(pixels)
}

/// Decodifica JPEG para RGBA8 (fatia 10 da #151) com o mesmo contrato
/// do PNG: dimensões do header (SOF) conferidas contra os tetos antes
/// de alocar a saída, inválido/acima do teto reprova fail-closed com
/// `ASSET_INVALID_IMAGE` — nunca `Unsupported` silencioso. O decoder
/// é o `zune-jpeg` puro Rust sem features SIMD (saída determinística
/// cross-arch); baseline/progressive e grayscale/YCbCr/CMYK viram
/// RGBA8 com alpha 255. Altura 0 (DNL, definida só após o scan) e
/// codificação aritmética (SOF9/10) reprovam explicitamente: sem
/// dimensões conhecidas no header não há como impor o teto antes de
/// alocar.
fn decode_jpeg_image(
    source_path: &str,
    pointer: &str,
    data: &[u8],
    budget: &mut usize,
) -> Result<DecodedImage, Box<Diagnostic>> {
    let invalid = |message: String| {
        Box::new(diag(
            "ASSET_INVALID_IMAGE",
            source_path,
            Some(pointer.to_string()),
            message,
            Some("Forneça JPEG válido dentro dos tetos de pixels.".into()),
        ))
    };
    let options = zune_jpeg::zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA)
        .set_max_width(MAX_IMAGE_PIXELS)
        .set_max_height(MAX_IMAGE_PIXELS)
        .set_use_unsafe(false);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(
        zune_jpeg::zune_core::bytestream::ZCursor::new(data),
        options,
    );
    decoder
        .decode_headers()
        .map_err(|e| invalid(format!("JPEG inválido: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| invalid("JPEG sem header decodificável".into()))?;
    if info.pixel_density != 8 {
        return Err(invalid(format!(
            "JPEG com precisão de {} bits não suportada (só 8)",
            info.pixel_density
        )));
    }
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let pixels = charge_image_pixels(width, height, budget).ok_or_else(|| {
        invalid(format!(
            "imagem {width}x{height} excede o teto de pixels ({MAX_IMAGE_PIXELS}/imagem, {MAX_DECODED_IMAGE_PIXELS_TOTAL}/asset)"
        ))
    })?;
    if decoder.output_buffer_size() != Some(pixels * 4) {
        return Err(invalid(
            "JPEG com tamanho de saída divergente do header".into(),
        ));
    }
    let mut buf = vec![0u8; pixels * 4];
    decoder
        .decode_into(&mut buf)
        .map_err(|e| invalid(format!("JPEG inválido: {e}")))?;
    Ok(DecodedImage {
        width,
        height,
        pixels: buf,
    })
}

/// KTX2 no importador (fatia 29 da #189): concreto RGBA8/BGRA8 2D
/// sem supercompressão decodifica o nível base para RGBA8, com os
/// tetos cobrados antes de alocar/copiar — acima do teto reprova
/// fail-closed `ASSET_INVALID_IMAGE` no pointer da imagem, nunca
/// `Unsupported` silencioso para formato decodificável. Basis
/// ETC1S/UASTC, comprimido/desconhecido, supercomprimido e
/// cubemap/array/3D/1D seguem `Unsupported image/ktx2` explícito
/// (o contêiner validado e o plano continuam em `ktx2_textures`).
fn decode_ktx2_image(
    source_path: &str,
    pointer: &str,
    texture: &Ktx2Texture,
    data: &[u8],
    budget: &mut usize,
) -> Result<TextureImage, Box<Diagnostic>> {
    if !texture.is_rgba8_decodable() {
        return Ok(TextureImage::Unsupported {
            format: "image/ktx2".into(),
        });
    }
    let invalid = |message: String| {
        Box::new(diag(
            "ASSET_INVALID_IMAGE",
            source_path,
            Some(pointer.to_string()),
            message,
            Some("Forneça KTX2 RGBA8/BGRA8 válido dentro dos tetos de pixels.".into()),
        ))
    };
    let (width, height) = (texture.width, texture.height);
    charge_image_pixels(width, height, budget).ok_or_else(|| {
        invalid(format!(
            "imagem {width}x{height} excede o teto de pixels ({MAX_IMAGE_PIXELS}/imagem, {MAX_DECODED_IMAGE_PIXELS_TOTAL}/asset)"
        ))
    })?;
    let decoded = texture
        .decode_rgba8(data)
        .ok_or_else(|| invalid("KTX2 RGBA8/BGRA8 decodificável com nível incoerente".into()))?;
    Ok(TextureImage::Decoded(DecodedImage {
        width: decoded.width,
        height: decoded.height,
        pixels: decoded.pixels,
    }))
}

fn decode_textures(prepared: &Prepared) -> Result<Vec<Texture>, Vec<Diagnostic>> {
    let document = &prepared.document;
    let mut diagnostics = Vec::new();
    let mut budget = MAX_DECODED_IMAGE_PIXELS_TOTAL;
    // Decodifica cada imagem uma vez, na ordem de images[].
    let mut images: Vec<TextureImage> = Vec::new();
    if let Some(declared) = as_array(document, "images") {
        for (index, image) in declared.iter().enumerate() {
            let pointer = format!("/images/{index}");
            let mime = image.get("mimeType").and_then(Value::as_str);
            let uri = image.get("uri").and_then(Value::as_str).unwrap_or("");
            let uri_lower = uri.to_ascii_lowercase();
            let data = prepared.image_bytes.get(index).and_then(Option::as_deref);
            // Magic bytes mandam; sem magic reconhecível, vale o
            // declarado (mime/URI) e o decoder reprova fail-closed se
            // os bytes não forem daquele formato.
            let png_magic = data.is_some_and(|d| d.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
            let jpeg_magic = data.is_some_and(|d| d.starts_with(&[0xff, 0xd8, 0xff]));
            let declared_png = mime == Some("image/png") || uri_lower.ends_with(".png");
            let declared_jpeg = mime == Some("image/jpeg")
                || uri_lower.ends_with(".jpg")
                || uri_lower.ends_with(".jpeg");
            let declared_ktx2 = mime == Some("image/ktx2") || uri_lower.ends_with(".ktx2");
            let ktx2_magic = data.is_some_and(|d| d.starts_with(&ktx2::KTX2_IDENTIFIER));
            // KTX2 declarado já foi validado como contêiner na
            // resolução (`ktx2_by_image`); magic KTX2 sem declaração
            // valida aqui — inválido reprova com os diagnósticos do
            // contêiner no pointer, como o declarado.
            let ktx2_image = if !png_magic && !jpeg_magic && (declared_ktx2 || ktx2_magic) {
                match (
                    prepared.ktx2_by_image.get(index).and_then(Option::as_ref),
                    data,
                ) {
                    (Some(texture), Some(data)) => Some(decode_ktx2_image(
                        &prepared.source_path,
                        &pointer,
                        texture,
                        data,
                        &mut budget,
                    )),
                    (None, Some(data)) if ktx2_magic => {
                        match Ktx2Texture::parse(&prepared.source_path, data) {
                            Ok(texture) => Some(decode_ktx2_image(
                                &prepared.source_path,
                                &pointer,
                                &texture,
                                data,
                                &mut budget,
                            )),
                            Err(mut errors) => {
                                for error in &mut errors {
                                    error.json_pointer = Some(pointer.clone());
                                }
                                diagnostics.extend(errors);
                                Some(Ok(TextureImage::Unsupported {
                                    format: "image/ktx2".into(),
                                }))
                            }
                        }
                    }
                    _ => Some(Ok(TextureImage::Unsupported {
                        format: "image/ktx2".into(),
                    })),
                }
            } else {
                None
            };
            let format = if png_magic || (!jpeg_magic && !ktx2_magic && declared_png) {
                Some(("image/png", decode_png_image as DecodeImageFn))
            } else if jpeg_magic || (!ktx2_magic && declared_jpeg) {
                Some(("image/jpeg", decode_jpeg_image as DecodeImageFn))
            } else {
                None
            };
            let decoded = match (ktx2_image, format, data) {
                (Some(Ok(image)), _, _) => image,
                (Some(Err(diagnostic)), _, _) => {
                    diagnostics.push(*diagnostic);
                    TextureImage::Unsupported {
                        format: "image/ktx2".into(),
                    }
                }
                (None, Some((name, decode)), Some(data)) => {
                    match decode(&prepared.source_path, &pointer, data, &mut budget) {
                        Ok(image) => TextureImage::Decoded(image),
                        Err(diagnostic) => {
                            diagnostics.push(*diagnostic);
                            TextureImage::Unsupported {
                                format: name.into(),
                            }
                        }
                    }
                }
                _ => TextureImage::Unsupported {
                    format: mime.map_or_else(
                        || {
                            if uri_lower.ends_with(".ktx2") {
                                "image/ktx2".to_string()
                            } else if uri_lower.ends_with(".jpg") || uri_lower.ends_with(".jpeg") {
                                "image/jpeg".to_string()
                            } else {
                                "desconhecido".to_string()
                            }
                        },
                        str::to_string,
                    ),
                },
            };
            images.push(decoded);
        }
    }
    if !diagnostics.is_empty() {
        sort_diagnostics(&mut diagnostics);
        return Err(diagnostics);
    }
    let mut textures = Vec::new();
    if let Some(declared) = as_array(document, "textures") {
        for texture in declared {
            let image = texture
                .get("source")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| images.get(i).cloned())
                .unwrap_or(TextureImage::Unsupported {
                    format: "sem source".into(),
                });
            textures.push(Texture {
                sampler: sampler_of(document, texture),
                image,
            });
        }
    }
    Ok(textures)
}

fn texture_ref(value: Option<&Value>, extra_field: Option<&str>) -> Option<TextureRef> {
    let info = value?;
    let texture = info.get("index")?.as_u64()?;
    let extra = extra_field
        .and_then(|field| info.get(field))
        .and_then(Value::as_f64)
        .map(|v| v as f32);
    Some(TextureRef {
        texture: usize::try_from(texture).unwrap_or(usize::MAX),
        tex_coord: info
            .get("texCoord")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0),
        scale: if extra_field == Some("scale") {
            Some(extra.unwrap_or(1.0))
        } else {
            None
        },
        strength: if extra_field == Some("strength") {
            Some(extra.unwrap_or(1.0))
        } else {
            None
        },
    })
}

fn decode_materials(document: &Value) -> Vec<PbrMaterial> {
    let Some(materials) = as_array(document, "materials") else {
        return Vec::new();
    };
    materials
        .iter()
        .map(|material| {
            let pbr = material.get("pbrMetallicRoughness");
            PbrMaterial {
                name: material
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                base_color_factor: factor_array(
                    pbr.and_then(|p| p.get("baseColorFactor")),
                    [1.0, 1.0, 1.0, 1.0],
                ),
                metallic_factor: pbr
                    .and_then(|p| p.get("metallicFactor"))
                    .and_then(Value::as_f64)
                    .map_or(1.0, |v| v as f32),
                roughness_factor: pbr
                    .and_then(|p| p.get("roughnessFactor"))
                    .and_then(Value::as_f64)
                    .map_or(1.0, |v| v as f32),
                emissive_factor: factor_array(material.get("emissiveFactor"), [0.0, 0.0, 0.0]),
                alpha_mode: match material.get("alphaMode").and_then(Value::as_str) {
                    Some("MASK") => AlphaMode::Mask,
                    Some("BLEND") => AlphaMode::Blend,
                    _ => AlphaMode::Opaque,
                },
                alpha_cutoff: material
                    .get("alphaCutoff")
                    .and_then(Value::as_f64)
                    .map_or(0.5, |v| v as f32),
                double_sided: material
                    .get("doubleSided")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                base_color_texture: texture_ref(pbr.and_then(|p| p.get("baseColorTexture")), None),
                metallic_roughness_texture: texture_ref(
                    pbr.and_then(|p| p.get("metallicRoughnessTexture")),
                    None,
                ),
                normal_texture: texture_ref(material.get("normalTexture"), Some("scale")),
                occlusion_texture: texture_ref(material.get("occlusionTexture"), Some("strength")),
                emissive_texture: texture_ref(material.get("emissiveTexture"), None),
                emissive_strength: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_emissive_strength"))
                    .and_then(|e| e.get("emissiveStrength"))
                    .and_then(Value::as_f64)
                    .map_or(1.0, |v| v as f32),
                unlit: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_unlit"))
                    .is_some(),
                ior: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_ior"))
                    .and_then(|e| e.get("ior"))
                    .and_then(Value::as_f64)
                    .map_or(1.5, |v| v as f32),
                specular_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_specular"))
                    .and_then(|e| e.get("specularFactor"))
                    .and_then(Value::as_f64)
                    .map_or(1.0, |v| v as f32),
                specular_color_factor: factor_array(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_specular"))
                        .and_then(|e| e.get("specularColorFactor")),
                    [1.0, 1.0, 1.0],
                ),
                specular_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_specular"))
                        .and_then(|e| e.get("specularTexture")),
                    None,
                ),
                specular_color_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_specular"))
                        .and_then(|e| e.get("specularColorTexture")),
                    None,
                ),
                clearcoat_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_clearcoat"))
                    .and_then(|e| e.get("clearcoatFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                clearcoat_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_clearcoat"))
                        .and_then(|e| e.get("clearcoatTexture")),
                    None,
                ),
                clearcoat_roughness_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_clearcoat"))
                    .and_then(|e| e.get("clearcoatRoughnessFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                clearcoat_roughness_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_clearcoat"))
                        .and_then(|e| e.get("clearcoatRoughnessTexture")),
                    None,
                ),
                clearcoat_normal_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_clearcoat"))
                        .and_then(|e| e.get("clearcoatNormalTexture")),
                    Some("scale"),
                ),
                sheen_color_factor: factor_array(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_sheen"))
                        .and_then(|e| e.get("sheenColorFactor")),
                    [0.0, 0.0, 0.0],
                ),
                sheen_color_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_sheen"))
                        .and_then(|e| e.get("sheenColorTexture")),
                    None,
                ),
                sheen_roughness_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_sheen"))
                    .and_then(|e| e.get("sheenRoughnessFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                sheen_roughness_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_sheen"))
                        .and_then(|e| e.get("sheenRoughnessTexture")),
                    None,
                ),
                transmission_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_transmission"))
                    .and_then(|e| e.get("transmissionFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                transmission_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_transmission"))
                        .and_then(|e| e.get("transmissionTexture")),
                    None,
                ),
                volume_extension_present: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_volume"))
                    .is_some(),
                thickness_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_volume"))
                    .and_then(|e| e.get("thicknessFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                thickness_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_volume"))
                        .and_then(|e| e.get("thicknessTexture")),
                    None,
                ),
                attenuation_distance: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_volume"))
                    .and_then(|e| e.get("attenuationDistance"))
                    .and_then(Value::as_f64)
                    .map(|v| v as f32),
                attenuation_color: factor_array(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_volume"))
                        .and_then(|e| e.get("attenuationColor")),
                    [1.0, 1.0, 1.0],
                ),
                anisotropy_strength: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_anisotropy"))
                    .and_then(|e| e.get("anisotropyStrength"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                anisotropy_rotation: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_anisotropy"))
                    .and_then(|e| e.get("anisotropyRotation"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                anisotropy_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_anisotropy"))
                        .and_then(|e| e.get("anisotropyTexture")),
                    None,
                ),
                iridescence_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_iridescence"))
                    .and_then(|e| e.get("iridescenceFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                iridescence_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_iridescence"))
                        .and_then(|e| e.get("iridescenceTexture")),
                    None,
                ),
                iridescence_ior: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_iridescence"))
                    .and_then(|e| e.get("iridescenceIor"))
                    .and_then(Value::as_f64)
                    .map_or(1.3, |v| v as f32),
                iridescence_thickness_minimum: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_iridescence"))
                    .and_then(|e| e.get("iridescenceThicknessMinimum"))
                    .and_then(Value::as_f64)
                    .map_or(100.0, |v| v as f32),
                iridescence_thickness_maximum: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_iridescence"))
                    .and_then(|e| e.get("iridescenceThicknessMaximum"))
                    .and_then(Value::as_f64)
                    .map_or(400.0, |v| v as f32),
                iridescence_thickness_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_iridescence"))
                        .and_then(|e| e.get("iridescenceThicknessTexture")),
                    None,
                ),
                diffuse_transmission_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_diffuse_transmission"))
                    .and_then(|e| e.get("diffuseTransmissionFactor"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                diffuse_transmission_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_diffuse_transmission"))
                        .and_then(|e| e.get("diffuseTransmissionTexture")),
                    None,
                ),
                diffuse_transmission_color_factor: factor_array(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_diffuse_transmission"))
                        .and_then(|e| e.get("diffuseTransmissionColorFactor")),
                    [1.0, 1.0, 1.0],
                ),
                diffuse_transmission_color_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_diffuse_transmission"))
                        .and_then(|e| e.get("diffuseTransmissionColorTexture")),
                    None,
                ),
                dispersion_extension_present: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_dispersion"))
                    .is_some(),
                dispersion_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_dispersion"))
                    .and_then(|e| e.get("dispersion"))
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| v as f32),
                specular_glossiness_extension_present: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"))
                    .is_some(),
                specular_glossiness_diffuse_factor: factor_array(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"))
                        .and_then(|e| e.get("diffuseFactor")),
                    [1.0, 1.0, 1.0, 1.0],
                ),
                specular_glossiness_diffuse_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"))
                        .and_then(|e| e.get("diffuseTexture")),
                    None,
                ),
                specular_glossiness_specular_factor: factor_array(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"))
                        .and_then(|e| e.get("specularFactor")),
                    [1.0, 1.0, 1.0],
                ),
                specular_glossiness_glossiness_factor: material
                    .get("extensions")
                    .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"))
                    .and_then(|e| e.get("glossinessFactor"))
                    .and_then(Value::as_f64)
                    .map_or(1.0, |v| v as f32),
                specular_glossiness_texture: texture_ref(
                    material
                        .get("extensions")
                        .and_then(|e| e.get("KHR_materials_pbrSpecularGlossiness"))
                        .and_then(|e| e.get("specularGlossinessTexture")),
                    None,
                ),
            }
        })
        .collect()
}

fn component_size(component_type: u64) -> Option<usize> {
    match component_type {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

fn type_components(accessor_type: &str) -> Option<usize> {
    match accessor_type {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" | "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

/// Lê um accessor como vetores de `f32` (inteiros normalizados convertidos;
/// accessor sem bufferView lê zeros, como manda a especificação).
fn read_accessor_f32(
    prepared: &Prepared,
    accessor_index: usize,
    pointer: &str,
) -> Result<Vec<Vec<f32>>, Vec<Diagnostic>> {
    let invalid = |message: String| {
        vec![diag(
            "ASSET_INVALID_ACCESSOR",
            &prepared.source_path,
            Some(pointer.to_string()),
            message,
            None,
        )]
    };
    let accessor = as_array(&prepared.document, "accessors")
        .and_then(|accessors| accessors.get(accessor_index))
        .ok_or_else(|| invalid("accessor inexistente".into()))?;
    let component_type = accessor
        .get("componentType")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("componentType ausente".into()))?;
    let components = accessor
        .get("type")
        .and_then(Value::as_str)
        .and_then(type_components)
        .ok_or_else(|| invalid("type desconhecido".into()))?;
    let count = accessor
        .get("count")
        .and_then(Value::as_u64)
        .and_then(|c| usize::try_from(c).ok())
        .ok_or_else(|| invalid("count ausente".into()))?;
    let normalized = accessor
        .get("normalized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(view_index) = accessor
        .get("bufferView")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
    else {
        return Ok(vec![vec![0.0; components]; count]);
    };
    let view = as_array(&prepared.document, "bufferViews")
        .and_then(|views| views.get(view_index))
        .ok_or_else(|| invalid("bufferView inexistente".into()))?;
    let buffer_index = view
        .get("buffer")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| invalid("bufferView sem buffer".into()))?;
    let buffer = prepared
        .buffers
        .get(buffer_index)
        .ok_or_else(|| invalid("buffer inexistente".into()))?;
    let element_size = component_size(component_type)
        .ok_or_else(|| invalid("componentType desconhecido".into()))?
        * components;
    let stride = view
        .get("byteStride")
        .and_then(Value::as_u64)
        .and_then(|s| usize::try_from(s).ok())
        .unwrap_or(element_size);
    if stride < element_size {
        return Err(invalid(format!(
            "byteStride {stride} menor que o elemento de {element_size} bytes"
        )));
    }
    let base = view
        .get("byteOffset")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(
            accessor
                .get("byteOffset")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
    let base = usize::try_from(base).map_err(|_| invalid("offset grande demais".into()))?;
    let view_length = view
        .get("byteLength")
        .and_then(Value::as_u64)
        .and_then(|l| usize::try_from(l).ok())
        .ok_or_else(|| invalid("bufferView sem byteLength".into()))?;
    let view_start = view
        .get("byteOffset")
        .and_then(Value::as_u64)
        .and_then(|o| usize::try_from(o).ok())
        .unwrap_or(0);
    let view_end = view_start.saturating_add(view_length).min(buffer.len());

    let mut out: Vec<Vec<f32>> = Vec::with_capacity(count);
    for element in 0..count {
        let start = base
            .checked_add(element.saturating_mul(stride))
            .ok_or_else(|| invalid("offset de accessor estoura".into()))?;
        let end = start
            .checked_add(element_size)
            .ok_or_else(|| invalid("offset de accessor estoura".into()))?;
        if end > view_end {
            return Err(invalid(format!(
                "accessor lê [{start}, {end}) fora do bufferView que termina em {view_end}"
            )));
        }
        let bytes = &buffer[start..end];
        let mut values = Vec::with_capacity(components);
        let size = element_size / components;
        for component in 0..components {
            let chunk = &bytes[component * size..(component + 1) * size];
            values.push(read_component(chunk, component_type, normalized));
        }
        out.push(values);
    }
    Ok(out)
}

fn read_component(bytes: &[u8], component_type: u64, normalized: bool) -> f32 {
    match component_type {
        5120 => {
            let value = f32::from(bytes[0] as i8);
            if normalized {
                (value / 127.0).max(-1.0)
            } else {
                value
            }
        }
        5121 => {
            let value = f32::from(bytes[0]);
            if normalized {
                value / 255.0
            } else {
                value
            }
        }
        5122 => {
            let value = f32::from(i16::from_le_bytes([bytes[0], bytes[1]]));
            if normalized {
                (value / 32_767.0).max(-1.0)
            } else {
                value
            }
        }
        5123 => {
            let value = f32::from(u16::from_le_bytes([bytes[0], bytes[1]]));
            if normalized {
                value / 65_535.0
            } else {
                value
            }
        }
        5125 => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32,
        _ => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

fn decode_meshes(prepared: &Prepared) -> Result<Vec<Mesh>, Vec<Diagnostic>> {
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut meshes: Vec<Mesh> = Vec::new();
    let Some(declared) = as_array(&prepared.document, "meshes") else {
        return Ok(meshes);
    };
    for (mesh_index, mesh) in declared.iter().enumerate() {
        let mut primitives: Vec<Primitive> = Vec::new();
        if let Some(declared_primitives) = mesh.get("primitives").and_then(Value::as_array) {
            for (prim_index, primitive) in declared_primitives.iter().enumerate() {
                let pointer = format!("/meshes/{mesh_index}/primitives/{prim_index}");
                match decode_primitive(prepared, primitive, &pointer) {
                    Ok(decoded) => primitives.push(decoded),
                    Err(mut errors) => diagnostics.append(&mut errors),
                }
            }
        }
        // Morph: todas as primitivas da mesh com o mesmo número de
        // targets (os pesos são da mesh, não da primitiva).
        let target_count = primitives
            .first()
            .map_or(0, |primitive| primitive.morph_targets.len());
        if primitives
            .iter()
            .any(|primitive| primitive.morph_targets.len() != target_count)
        {
            diagnostics.push(diag(
                "ASSET_INVALID_MORPH",
                &prepared.source_path,
                Some(format!("/meshes/{mesh_index}/primitives")),
                "primitivas da mesh com números de morph targets divergentes".into(),
                None,
            ));
        }
        let morph_weights = match mesh.get("weights") {
            None => vec![0.0; target_count],
            Some(declared) => match parse_morph_weights(declared) {
                Some(weights) if !weights.is_empty() && weights.len() == target_count => weights,
                _ => {
                    diagnostics.push(diag(
                        "ASSET_INVALID_MORPH",
                        &prepared.source_path,
                        Some(format!("/meshes/{mesh_index}/weights")),
                        format!(
                            "weights da mesh exige {target_count} pesos finitos (um por morph target)"
                        ),
                        None,
                    ));
                    vec![0.0; target_count]
                }
            },
        };
        meshes.push(Mesh {
            name: mesh.get("name").and_then(Value::as_str).map(str::to_string),
            primitives,
            morph_weights,
        });
    }
    if diagnostics.is_empty() {
        Ok(meshes)
    } else {
        sort_diagnostics(&mut diagnostics);
        Err(diagnostics)
    }
}

fn attribute_accessor(primitive: &Value, name: &str) -> Option<usize> {
    primitive
        .get("attributes")
        .and_then(|attributes| attributes.get(name))
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
}

/// Forma de um accessor: (`type`, `componentType`, `normalized`).
fn accessor_shape(prepared: &Prepared, accessor_index: usize) -> Option<(&str, u64, bool)> {
    let accessor = as_array(&prepared.document, "accessors")?.get(accessor_index)?;
    Some((
        accessor.get("type").and_then(Value::as_str)?,
        accessor.get("componentType").and_then(Value::as_u64)?,
        accessor
            .get("normalized")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    ))
}

fn decode_primitive(
    prepared: &Prepared,
    primitive: &Value,
    pointer: &str,
) -> Result<Primitive, Vec<Diagnostic>> {
    let invalid = |code: &str, at: String, message: String| {
        vec![diag(code, &prepared.source_path, Some(at), message, None)]
    };
    let position_accessor = attribute_accessor(primitive, "POSITION").ok_or_else(|| {
        invalid(
            "ASSET_INVALID_GEOMETRY",
            format!("{pointer}/attributes/POSITION"),
            "primitiva sem POSITION".into(),
        )
    })?;
    // POSITION: VEC3 float, com min/max obrigatórios na especificação.
    let accessor = as_array(&prepared.document, "accessors")
        .and_then(|accessors| accessors.get(position_accessor));
    if let Some(accessor) = accessor {
        if accessor.get("type").and_then(Value::as_str) != Some("VEC3")
            || accessor.get("componentType").and_then(Value::as_u64) != Some(5126)
        {
            return Err(invalid(
                "ASSET_INVALID_GEOMETRY",
                format!("{pointer}/attributes/POSITION"),
                "POSITION deve ser VEC3 float (componentType 5126)".into(),
            ));
        }
        let min = accessor.get("min").and_then(Value::as_array);
        let max = accessor.get("max").and_then(Value::as_array);
        let numeric = |values: Option<&Vec<Value>>| {
            values.is_some_and(|items| {
                items.len() == 3
                    && items
                        .iter()
                        .all(|item| item.as_f64().is_some_and(|v| v.is_finite()))
            })
        };
        if !numeric(min) || !numeric(max) {
            return Err(invalid(
                "ASSET_INVALID_GEOMETRY",
                format!("/accessors/{position_accessor}"),
                "accessor POSITION exige min/max de 3 componentes".into(),
            ));
        }
    }
    let raw_positions = read_accessor_f32(
        prepared,
        position_accessor,
        &format!("{pointer}/attributes/POSITION"),
    )?;
    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(raw_positions.len());
    for value in &raw_positions {
        let position = [value[0], value[1], value[2]];
        if !position.iter().all(|c| c.is_finite()) {
            return Err(invalid(
                "ASSET_INVALID_GEOMETRY",
                format!("{pointer}/attributes/POSITION"),
                "posição não finita (NaN/infinito)".into(),
            ));
        }
        positions.push(position);
    }
    if let Some(accessor) = accessor {
        let min = factor_array(accessor.get("min"), [f32::MIN; 3]);
        let max = factor_array(accessor.get("max"), [f32::MAX; 3]);
        let outside = positions.iter().any(|position| {
            (0..3).any(|axis| position[axis] < min[axis] || position[axis] > max[axis])
        });
        if outside {
            return Err(invalid(
                "ASSET_INVALID_GEOMETRY",
                format!("/accessors/{position_accessor}/min"),
                "posições fora do min/max declarado".into(),
            ));
        }
    }

    let normals = match attribute_accessor(primitive, "NORMAL") {
        Some(accessor_index) => {
            // glTF 2.0: NORMAL é VEC3 float ou byte/short normalized.
            let valid_shape = matches!(
                accessor_shape(prepared, accessor_index),
                Some(("VEC3", 5126, false) | ("VEC3", 5120 | 5122, true))
            );
            if !valid_shape {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/attributes/NORMAL"),
                    "NORMAL deve ser VEC3 float ou byte/short normalized".into(),
                ));
            }
            let raw = read_accessor_f32(
                prepared,
                accessor_index,
                &format!("{pointer}/attributes/NORMAL"),
            )?;
            if raw.len() != positions.len() || raw.iter().any(|v| v.len() != 3) {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/attributes/NORMAL"),
                    "NORMAL deve ser VEC3 com a mesma contagem de POSITION".into(),
                ));
            }
            let mut normals: Vec<[f32; 3]> = Vec::with_capacity(raw.len());
            for value in &raw {
                let normal = [value[0], value[1], value[2]];
                if !normal.iter().all(|c| c.is_finite()) {
                    return Err(invalid(
                        "ASSET_INVALID_GEOMETRY",
                        format!("{pointer}/attributes/NORMAL"),
                        "normal não finita (NaN/infinito)".into(),
                    ));
                }
                normals.push(normal);
            }
            Some(normals)
        }
        None => None,
    };

    let tex_coords = match attribute_accessor(primitive, "TEXCOORD_0") {
        Some(accessor_index) => {
            // glTF 2.0: TEXCOORD é VEC2 float ou ubyte/ushort normalized.
            let valid_shape = matches!(
                accessor_shape(prepared, accessor_index),
                Some(("VEC2", 5126, false) | ("VEC2", 5121 | 5123, true))
            );
            if !valid_shape {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/attributes/TEXCOORD_0"),
                    "TEXCOORD_0 deve ser VEC2 float ou ubyte/ushort normalized".into(),
                ));
            }
            let raw = read_accessor_f32(
                prepared,
                accessor_index,
                &format!("{pointer}/attributes/TEXCOORD_0"),
            )?;
            if raw.len() != positions.len() || raw.iter().any(|v| v.len() != 2) {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/attributes/TEXCOORD_0"),
                    "TEXCOORD_0 deve ser VEC2 com a mesma contagem de POSITION".into(),
                ));
            }
            let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(raw.len());
            for value in &raw {
                let uv = [value[0], value[1]];
                if !uv.iter().all(|c| c.is_finite()) {
                    return Err(invalid(
                        "ASSET_INVALID_GEOMETRY",
                        format!("{pointer}/attributes/TEXCOORD_0"),
                        "UV não finito (NaN/infinito)".into(),
                    ));
                }
                uvs.push(uv);
            }
            Some(uvs)
        }
        None => None,
    };

    let tangents = match attribute_accessor(primitive, "TANGENT") {
        Some(accessor_index) => {
            // glTF 2.0 base: TANGENT é somente VEC4 float. BYTE/SHORT
            // normalized só são autorizados por KHR_mesh_quantization,
            // extensão não suportada (extensionsRequired reprova acima).
            let valid_shape = matches!(
                accessor_shape(prepared, accessor_index),
                Some(("VEC4", 5126, false))
            );
            if !valid_shape {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/attributes/TANGENT"),
                    "TANGENT deve ser VEC4 float (quantizado exige KHR_mesh_quantization, não suportada)"
                        .into(),
                ));
            }
            let raw = read_accessor_f32(
                prepared,
                accessor_index,
                &format!("{pointer}/attributes/TANGENT"),
            )?;
            if raw.len() != positions.len() || raw.iter().any(|v| v.len() != 4) {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/attributes/TANGENT"),
                    "TANGENT deve ser VEC4 com a mesma contagem de POSITION".into(),
                ));
            }
            let mut tangents: Vec<[f32; 4]> = Vec::with_capacity(raw.len());
            for value in &raw {
                let tangent = [value[0], value[1], value[2], value[3]];
                let xyz_len2 = tangent[..3].iter().map(|c| c * c).sum::<f32>();
                // glTF 2.0: handedness é exatamente +1 ou -1, sem
                // tolerância.
                if !tangent.iter().all(|c| c.is_finite())
                    || xyz_len2 <= 0.0
                    || !(tangent[3] == 1.0 || tangent[3] == -1.0)
                {
                    return Err(invalid(
                        "ASSET_INVALID_GEOMETRY",
                        format!("{pointer}/attributes/TANGENT"),
                        "tangente não finita, xyz nulo ou handedness w != ±1".into(),
                    ));
                }
                tangents.push(tangent);
            }
            Some(tangents)
        }
        None => None,
    };

    let indices = match primitive.get("indices").and_then(Value::as_u64) {
        Some(accessor_index) => {
            let accessor_index = usize::try_from(accessor_index).unwrap_or(usize::MAX);
            // Índices nunca são normalized: converteria 1 em fração e o
            // truncamento produziria índice errado em silêncio.
            let valid_shape = matches!(
                accessor_shape(prepared, accessor_index),
                Some(("SCALAR", 5121 | 5123 | 5125, false))
            );
            if !valid_shape {
                return Err(invalid(
                    "ASSET_INVALID_GEOMETRY",
                    format!("{pointer}/indices"),
                    "indices deve ser SCALAR ubyte/ushort/uint".into(),
                ));
            }
            let raw = read_accessor_f32(prepared, accessor_index, &format!("{pointer}/indices"))?;
            let mut indices: Vec<u32> = Vec::with_capacity(raw.len());
            for value in &raw {
                let index = value[0];
                if !index.is_finite() || index < 0.0 || index >= positions.len() as f32 {
                    return Err(invalid(
                        "ASSET_INVALID_REFERENCE",
                        format!("{pointer}/indices"),
                        format!(
                            "índice {index} fora dos {} vértices da primitiva",
                            positions.len()
                        ),
                    ));
                }
                indices.push(index as u32);
            }
            indices
        }
        None => (0..positions.len())
            .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
            .collect(),
    };
    if indices.len() % 3 != 0 {
        return Err(invalid(
            "ASSET_INVALID_GEOMETRY",
            format!("{pointer}/indices"),
            format!(
                "primitiva triangular com {} índices (não múltiplo de 3)",
                indices.len()
            ),
        ));
    }

    let (joints, weights) = decode_skin_attributes(prepared, primitive, pointer, positions.len())?;
    let morph_targets = decode_morph_targets(
        prepared,
        primitive,
        pointer,
        positions.len(),
        normals.is_some(),
        tangents.is_some(),
    )?;
    Ok(Primitive {
        positions,
        normals,
        tex_coords,
        tangents,
        indices,
        material: primitive
            .get("material")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok()),
        joints,
        weights,
        morph_targets,
    })
}

/// Morph targets da primitiva (fatia 14 da #159), fail-closed:
/// `targets` array até [`MAX_MORPH_TARGETS`], cada target objeto
/// não-vazio só com `POSITION`/`NORMAL`/`TANGENT` (mesmo conjunto em
/// todos), deltas VEC3 float com a contagem de vértices e finitos;
/// `NORMAL`/`TANGENT` morph exigem o atributo base correspondente.
fn decode_morph_targets(
    prepared: &Prepared,
    primitive: &Value,
    pointer: &str,
    vertex_count: usize,
    has_normals: bool,
    has_tangents: bool,
) -> Result<Vec<MorphTarget>, Vec<Diagnostic>> {
    let invalid = |code: &str, at: String, message: String| {
        vec![diag(code, &prepared.source_path, Some(at), message, None)]
    };
    let Some(declared) = primitive.get("targets") else {
        return Ok(Vec::new());
    };
    let Some(declared) = declared.as_array() else {
        return Err(invalid(
            "ASSET_INVALID_MORPH",
            format!("{pointer}/targets"),
            "targets deve ser um array de objetos de atributos".into(),
        ));
    };
    if declared.is_empty() {
        return Err(invalid(
            "ASSET_INVALID_MORPH",
            format!("{pointer}/targets"),
            "targets declarado vazio".into(),
        ));
    }
    if declared.len() > MAX_MORPH_TARGETS {
        return Err(invalid(
            "ASSET_LIMIT_EXCEEDED",
            format!("{pointer}/targets"),
            format!(
                "primitiva com {} morph targets excede o teto de {MAX_MORPH_TARGETS}",
                declared.len()
            ),
        ));
    }
    let mut targets = Vec::with_capacity(declared.len());
    let mut attribute_set: Option<BTreeSet<&str>> = None;
    for (target_index, target) in declared.iter().enumerate() {
        let target_pointer = format!("{pointer}/targets/{target_index}");
        let Some(attributes) = target.as_object() else {
            return Err(invalid(
                "ASSET_INVALID_MORPH",
                target_pointer,
                "morph target deve ser um objeto de atributos".into(),
            ));
        };
        if attributes.is_empty() {
            return Err(invalid(
                "ASSET_INVALID_MORPH",
                target_pointer,
                "morph target sem atributos".into(),
            ));
        }
        for name in attributes.keys() {
            // `extensions`/`extras` são metadados do objeto glTF, não
            // atributos (extensão requerida já reprova no documento).
            if matches!(name.as_str(), "extensions" | "extras") {
                continue;
            }
            if !matches!(name.as_str(), "POSITION" | "NORMAL" | "TANGENT") {
                return Err(invalid(
                    "ASSET_INVALID_MORPH",
                    format!("{target_pointer}/{name}"),
                    format!("atributo morph {name} não suportado; apenas POSITION/NORMAL/TANGENT"),
                ));
            }
        }
        let names: BTreeSet<&str> = attributes
            .keys()
            .map(String::as_str)
            .filter(|name| !matches!(*name, "extensions" | "extras"))
            .collect();
        if names.is_empty() {
            return Err(invalid(
                "ASSET_INVALID_MORPH",
                target_pointer,
                "morph target sem atributos".into(),
            ));
        }
        match &attribute_set {
            None => attribute_set = Some(names),
            Some(expected) if *expected != names => {
                return Err(invalid(
                    "ASSET_INVALID_MORPH",
                    target_pointer,
                    "morph targets da primitiva com conjuntos de atributos divergentes".into(),
                ));
            }
            _ => {}
        }
        if attributes.contains_key("NORMAL") && !has_normals {
            return Err(invalid(
                "ASSET_INVALID_MORPH",
                format!("{target_pointer}/NORMAL"),
                "delta NORMAL sem atributo NORMAL base na primitiva".into(),
            ));
        }
        if attributes.contains_key("TANGENT") && !has_tangents {
            return Err(invalid(
                "ASSET_INVALID_MORPH",
                format!("{target_pointer}/TANGENT"),
                "delta TANGENT sem atributo TANGENT base na primitiva".into(),
            ));
        }
        let decode_delta = |name: &str| -> Result<Option<Vec<[f32; 3]>>, Vec<Diagnostic>> {
            let Some(accessor) = attributes.get(name) else {
                return Ok(None);
            };
            let accessor_index = accessor
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| {
                    invalid(
                        "ASSET_INVALID_MORPH",
                        format!("{target_pointer}/{name}"),
                        "delta morph sem accessor válido".into(),
                    )
                })?;
            if !matches!(
                accessor_shape(prepared, accessor_index),
                Some(("VEC3", 5126, false))
            ) {
                return Err(invalid(
                    "ASSET_INVALID_MORPH",
                    format!("{target_pointer}/{name}"),
                    format!("delta {name} deve ser VEC3 float (componentType 5126)"),
                ));
            }
            let raw = read_accessor_f32(
                prepared,
                accessor_index,
                &format!("{target_pointer}/{name}"),
            )?;
            if raw.len() != vertex_count || raw.iter().any(|v| v.len() != 3) {
                return Err(invalid(
                    "ASSET_INVALID_MORPH",
                    format!("{target_pointer}/{name}"),
                    format!("delta {name} deve ter a contagem de vértices ({vertex_count})"),
                ));
            }
            let mut deltas = Vec::with_capacity(raw.len());
            for value in &raw {
                let delta = [value[0], value[1], value[2]];
                if !delta.iter().all(|c| c.is_finite()) {
                    return Err(invalid(
                        "ASSET_INVALID_MORPH",
                        format!("{target_pointer}/{name}"),
                        format!("delta {name} não finito (NaN/infinito)"),
                    ));
                }
                deltas.push(delta);
            }
            Ok(Some(deltas))
        };
        targets.push(MorphTarget {
            positions: decode_delta("POSITION")?,
            normals: decode_delta("NORMAL")?,
            tangents: decode_delta("TANGENT")?,
        });
    }
    Ok(targets)
}

type SkinAttributes = (Option<Vec<[u16; 4]>>, Option<Vec<[f32; 4]>>);

fn decode_skin_attributes(
    prepared: &Prepared,
    primitive: &Value,
    pointer: &str,
    vertex_count: usize,
) -> Result<SkinAttributes, Vec<Diagnostic>> {
    let invalid = |at: String, message: String| {
        vec![diag(
            "ASSET_INVALID_GEOMETRY",
            &prepared.source_path,
            Some(at),
            message,
            None,
        )]
    };
    // Esta fatia suporta apenas o primeiro conjunto de influências. Não
    // ignorar conjuntos adicionais: isso descartaria pesos/juntas válidos
    // e produziria uma pose visualmente incorreta sem erro.
    if let Some(attributes) = primitive.get("attributes").and_then(Value::as_object) {
        if let Some(name) = attributes.keys().find(|name| {
            (name.starts_with("JOINTS_") || name.starts_with("WEIGHTS_"))
                && name.as_str() != "JOINTS_0"
                && name.as_str() != "WEIGHTS_0"
        }) {
            return Err(invalid(
                format!("{pointer}/attributes/{name}"),
                format!("{name} não é suportado; apenas JOINTS_0/WEIGHTS_0 são aceitos"),
            ));
        }
    }
    let joints_accessor = attribute_accessor(primitive, "JOINTS_0");
    let weights_accessor = attribute_accessor(primitive, "WEIGHTS_0");
    if joints_accessor.is_none() && weights_accessor.is_none() {
        return Ok((None, None));
    }
    let (Some(joints_accessor), Some(weights_accessor)) = (joints_accessor, weights_accessor)
    else {
        return Err(invalid(
            format!("{pointer}/attributes"),
            "JOINTS_0 e WEIGHTS_0 devem vir juntos".into(),
        ));
    };
    if !matches!(
        accessor_shape(prepared, joints_accessor),
        Some(("VEC4", 5121 | 5123, false))
    ) {
        return Err(invalid(
            format!("{pointer}/attributes/JOINTS_0"),
            "JOINTS_0 deve ser VEC4 ubyte/ushort".into(),
        ));
    }
    if !matches!(
        accessor_shape(prepared, weights_accessor),
        Some(("VEC4", 5126, false) | ("VEC4", 5121 | 5123, true))
    ) {
        return Err(invalid(
            format!("{pointer}/attributes/WEIGHTS_0"),
            "WEIGHTS_0 deve ser VEC4 float ou ubyte/ushort normalized".into(),
        ));
    }
    let raw_joints = read_accessor_f32(
        prepared,
        joints_accessor,
        &format!("{pointer}/attributes/JOINTS_0"),
    )?;
    let raw_weights = read_accessor_f32(
        prepared,
        weights_accessor,
        &format!("{pointer}/attributes/WEIGHTS_0"),
    )?;
    if raw_joints.len() != vertex_count || raw_weights.len() != vertex_count {
        return Err(invalid(
            format!("{pointer}/attributes"),
            "JOINTS_0/WEIGHTS_0 devem ter a contagem de POSITION".into(),
        ));
    }
    let mut joints = Vec::with_capacity(vertex_count);
    for value in &raw_joints {
        let mut joint = [0u16; 4];
        for (i, component) in value.iter().enumerate() {
            if !component.is_finite()
                || *component < 0.0
                || *component > f32::from(u16::MAX)
                || component.fract() != 0.0
            {
                return Err(invalid(
                    format!("{pointer}/attributes/JOINTS_0"),
                    "índice de junta inválido".into(),
                ));
            }
            joint[i] = *component as u16;
        }
        joints.push(joint);
    }
    let mut weights = Vec::with_capacity(vertex_count);
    for value in &raw_weights {
        let weight = [value[0], value[1], value[2], value[3]];
        let sum: f32 = weight.iter().sum();
        if !weight.iter().all(|w| w.is_finite() && *w >= 0.0) || !(0.99..=1.01).contains(&sum) {
            return Err(invalid(
                format!("{pointer}/attributes/WEIGHTS_0"),
                format!("pesos devem ser finitos, não-negativos e somar ~1 (soma {sum})"),
            ));
        }
        weights.push(weight);
    }
    Ok((Some(joints), Some(weights)))
}

fn decode_skins(prepared: &Prepared) -> Result<Vec<Skin>, Vec<Diagnostic>> {
    let invalid = |at: String, message: String| {
        vec![diag(
            "ASSET_INVALID_SKIN",
            &prepared.source_path,
            Some(at),
            message,
            None,
        )]
    };
    let Some(declared) = as_array(&prepared.document, "skins") else {
        return Ok(Vec::new());
    };
    let nodes_len = as_array(&prepared.document, "nodes").map_or(0, Vec::len);
    let mut skins = Vec::new();
    for (index, skin) in declared.iter().enumerate() {
        let pointer = format!("/skins/{index}");
        let joints: Vec<usize> = skin
            .get("joints")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid(format!("{pointer}/joints"), "skin sem joints[]".into()))?
            .iter()
            .map(|j| j.as_u64().and_then(|i| usize::try_from(i).ok()))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                invalid(
                    format!("{pointer}/joints"),
                    "junta não é índice válido".into(),
                )
            })?;
        if joints.is_empty() || joints.iter().any(|j| *j >= nodes_len) {
            return Err(invalid(
                format!("{pointer}/joints"),
                "joints vazio ou fora de nodes[]".into(),
            ));
        }
        let mut seen = BTreeSet::new();
        if joints.iter().any(|j| !seen.insert(*j)) {
            return Err(invalid(
                format!("{pointer}/joints"),
                "junta duplicada na skin".into(),
            ));
        }
        let skeleton = match skin.get("skeleton") {
            None => None,
            Some(v) => Some(
                v.as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .filter(|i| *i < nodes_len)
                    .ok_or_else(|| {
                        invalid(
                            format!("{pointer}/skeleton"),
                            "skeleton fora de nodes[]".into(),
                        )
                    })?,
            ),
        };
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let inverse_bind_matrices = match skin.get("inverseBindMatrices") {
            None => vec![identity; joints.len()],
            Some(v) => {
                let accessor = v
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or_else(|| {
                        invalid(
                            format!("{pointer}/inverseBindMatrices"),
                            "accessor inválido".into(),
                        )
                    })?;
                if !matches!(
                    accessor_shape(prepared, accessor),
                    Some(("MAT4", 5126, false))
                ) {
                    return Err(invalid(
                        format!("{pointer}/inverseBindMatrices"),
                        "inverseBindMatrices deve ser MAT4 float".into(),
                    ));
                }
                let raw = read_accessor_f32(
                    prepared,
                    accessor,
                    &format!("{pointer}/inverseBindMatrices"),
                )?;
                if raw.len() != joints.len() {
                    return Err(invalid(
                        format!("{pointer}/inverseBindMatrices"),
                        "contagem deve igualar joints[]".into(),
                    ));
                }
                let mut matrices = Vec::new();
                for m in &raw {
                    if !m.iter().all(|c| c.is_finite())
                        || m[3] != 0.0
                        || m[7] != 0.0
                        || m[11] != 0.0
                        || m[15] != 1.0
                    {
                        return Err(invalid(
                            format!("{pointer}/inverseBindMatrices"),
                            "matriz não-afim ou não-finita".into(),
                        ));
                    }
                    let matrix = [
                        [
                            f64::from(m[0]),
                            f64::from(m[4]),
                            f64::from(m[8]),
                            f64::from(m[12]),
                        ],
                        [
                            f64::from(m[1]),
                            f64::from(m[5]),
                            f64::from(m[9]),
                            f64::from(m[13]),
                        ],
                        [
                            f64::from(m[2]),
                            f64::from(m[6]),
                            f64::from(m[10]),
                            f64::from(m[14]),
                        ],
                    ];
                    let determinant = matrix[0][0]
                        * (matrix[1][1] * matrix[2][2] - matrix[1][2] * matrix[2][1])
                        - matrix[0][1]
                            * (matrix[1][0] * matrix[2][2] - matrix[1][2] * matrix[2][0])
                        + matrix[0][2]
                            * (matrix[1][0] * matrix[2][1] - matrix[1][1] * matrix[2][0]);
                    if !determinant.is_finite() || determinant <= 0.0 {
                        return Err(invalid(
                            format!("{pointer}/inverseBindMatrices"),
                            "inverse bind singular ou com determinante <= 0".into(),
                        ));
                    }
                    matrices.push(matrix);
                }
                matrices
            }
        };
        skins.push(Skin {
            name: skin.get("name").and_then(Value::as_str).map(str::to_string),
            joints,
            inverse_bind_matrices,
            skeleton,
        });
    }
    Ok(skins)
}

fn validate_skinning(
    prepared: &Prepared,
    meshes: &[Mesh],
    nodes: &[Node],
    skins: &[Skin],
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let Some(skin_index) = node.skin else {
            if let Some(mesh) = node.mesh.and_then(|m| meshes.get(m)) {
                if mesh
                    .primitives
                    .iter()
                    .any(|prim| prim.joints.is_some() || prim.weights.is_some())
                {
                    diagnostics.push(diag(
                        "ASSET_INVALID_SKIN",
                        &prepared.source_path,
                        Some(format!("/nodes/{index}/skin")),
                        "nó referencia mesh com JOINTS_0/WEIGHTS_0 mas não declara skin".into(),
                        None,
                    ));
                }
            }
            continue;
        };
        let Some(skin) = skins.get(skin_index) else {
            diagnostics.push(diag(
                "ASSET_INVALID_SKIN",
                &prepared.source_path,
                Some(format!("/nodes/{index}/skin")),
                "skin fora de skins[]".into(),
                None,
            ));
            continue;
        };
        let Some(mesh) = node.mesh.and_then(|m| meshes.get(m)) else {
            diagnostics.push(diag(
                "ASSET_INVALID_SKIN",
                &prepared.source_path,
                Some(format!("/nodes/{index}")),
                "nó com skin sem mesh".into(),
                None,
            ));
            continue;
        };
        for prim in &mesh.primitives {
            match &prim.joints {
                None => diagnostics.push(diag(
                    "ASSET_INVALID_SKIN",
                    &prepared.source_path,
                    Some(format!("/nodes/{index}/skin")),
                    "mesh skinned sem JOINTS_0/WEIGHTS_0".into(),
                    None,
                )),
                Some(joints)
                    if joints
                        .iter()
                        .flatten()
                        .any(|j| usize::from(*j) >= skin.joints.len()) =>
                {
                    diagnostics.push(diag(
                        "ASSET_INVALID_SKIN",
                        &prepared.source_path,
                        Some(format!("/nodes/{index}/skin")),
                        "JOINTS_0 fora das juntas da skin".into(),
                        None,
                    ));
                }
                _ => {}
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        sort_diagnostics(&mut diagnostics);
        Err(diagnostics)
    }
}

fn decode_animations(
    prepared: &Prepared,
    meshes: &[Mesh],
    decoded_nodes: &[Node],
) -> Result<Vec<Animation>, Vec<Diagnostic>> {
    let invalid = |at: String, message: String| {
        vec![diag(
            "ASSET_INVALID_ANIMATION",
            &prepared.source_path,
            Some(at),
            message,
            None,
        )]
    };
    let Some(declared) = as_array(&prepared.document, "animations") else {
        return Ok(Vec::new());
    };
    let nodes = as_array(&prepared.document, "nodes")
        .cloned()
        .unwrap_or_default();
    let mut animations = Vec::new();
    for (index, animation) in declared.iter().enumerate() {
        let pointer = format!("/animations/{index}");
        let declared_channels = animation
            .get("channels")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                invalid(
                    format!("{pointer}/channels"),
                    "animação sem channels[]".into(),
                )
            })?;
        let declared_samplers = animation
            .get("samplers")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                invalid(
                    format!("{pointer}/samplers"),
                    "animação sem samplers[]".into(),
                )
            })?;
        if declared_channels.is_empty() || declared_samplers.is_empty() {
            return Err(invalid(pointer.clone(), "channels/samplers vazios".into()));
        }
        let mut channels = Vec::new();
        // glTF exige no máximo um canal por par (node, path) em cada animação.
        let mut channel_targets: Vec<(usize, AnimationPath)> = Vec::new();
        // Tipo do sampler: (é weights, componentes/targets por keyframe).
        // Compartilhar só entre canais do mesmo tipo e contagem — um
        // sampler TRS de 3 componentes não serve a 3 targets morph.
        let mut sampler_kinds: Vec<Option<(bool, usize)>> = vec![None; declared_samplers.len()];
        for (ci, channel) in declared_channels.iter().enumerate() {
            let cp = format!("{pointer}/channels/{ci}");
            let sampler = channel
                .get("sampler")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok())
                .filter(|i| *i < declared_samplers.len())
                .ok_or_else(|| {
                    invalid(format!("{cp}/sampler"), "sampler fora da animação".into())
                })?;
            let target = channel
                .get("target")
                .ok_or_else(|| invalid(format!("{cp}/target"), "canal sem target".into()))?;
            let node = target
                .get("node")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok())
                .filter(|i| *i < nodes.len())
                .ok_or_else(|| {
                    invalid(
                        format!("{cp}/target/node"),
                        "nó alvo ausente/fora de nodes[]".into(),
                    )
                })?;
            let path_name = target.get("path").and_then(Value::as_str).unwrap_or("");
            let (path, kind) = match path_name {
                "translation" => (AnimationPath::Translation, (false, 3)),
                "rotation" => (AnimationPath::Rotation, (false, 4)),
                "scale" => (AnimationPath::Scale, (false, 3)),
                "weights" => {
                    // Alvo: nó com mesh morph; componentes = targets.
                    let target_count = decoded_nodes
                        .get(node)
                        .and_then(|decoded| decoded.mesh)
                        .and_then(|mesh| meshes.get(mesh))
                        .map_or(0, mesh_morph_target_count);
                    if target_count == 0 {
                        return Err(invalid(
                            format!("{cp}/target/node"),
                            "canal weights exige nó com mesh com morph targets".into(),
                        ));
                    }
                    (AnimationPath::Weights, (true, target_count))
                }
                _ => {
                    return Err(invalid(
                        format!("{cp}/target/path"),
                        format!("path de animação desconhecido: {path_name}"),
                    ))
                }
            };
            if channel_targets.contains(&(node, path)) {
                return Err(invalid(
                    format!("{cp}/target"),
                    "canal duplicado para o mesmo nó e path na animação".into(),
                ));
            }
            channel_targets.push((node, path));
            // `matrix` só bloqueia TRS; pesos morph são independentes.
            if path != AnimationPath::Weights && nodes[node].get("matrix").is_some() {
                return Err(invalid(
                    format!("{cp}/target/node"),
                    "animação TRS em nó com matrix".into(),
                ));
            }
            match sampler_kinds[sampler] {
                None => sampler_kinds[sampler] = Some(kind),
                Some(existing) if existing != kind => {
                    return Err(invalid(
                        format!("{cp}/sampler"),
                        "sampler compartilhado entre paths incompatíveis".into(),
                    ));
                }
                _ => {}
            }
            channels.push(AnimationChannel {
                sampler,
                node,
                path,
            });
        }
        let mut samplers = Vec::new();
        for (si, sampler) in declared_samplers.iter().enumerate() {
            let sp = format!("{pointer}/samplers/{si}");
            let (is_weights, components) =
                sampler_kinds[si].ok_or_else(|| invalid(sp.clone(), "sampler sem canal".into()))?;
            let interpolation = match sampler
                .get("interpolation")
                .and_then(Value::as_str)
                .unwrap_or("LINEAR")
            {
                "STEP" => AnimationInterpolation::Step,
                "LINEAR" => AnimationInterpolation::Linear,
                "CUBICSPLINE" => AnimationInterpolation::CubicSpline,
                other => {
                    return Err(invalid(
                        format!("{sp}/interpolation"),
                        format!("interpolação desconhecida: {other}"),
                    ))
                }
            };
            let input = sampler
                .get("input")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| invalid(format!("{sp}/input"), "input ausente".into()))?;
            let output = sampler
                .get("output")
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| invalid(format!("{sp}/output"), "output ausente".into()))?;
            if !matches!(
                accessor_shape(prepared, input),
                Some(("SCALAR", 5126, false))
            ) {
                return Err(invalid(
                    format!("{sp}/input"),
                    "input deve ser SCALAR float".into(),
                ));
            }
            // weights: SCALAR float, um por target/keyframe (3x cubic).
            let expected_type = if is_weights {
                "SCALAR"
            } else if components == 3 {
                "VEC3"
            } else {
                "VEC4"
            };
            if accessor_shape(prepared, output).map(|shape| (shape.0, shape.1, shape.2))
                != Some((expected_type, 5126, false))
            {
                return Err(invalid(
                    format!("{sp}/output"),
                    format!("output deve ser {expected_type} float"),
                ));
            }
            let raw_times = read_accessor_f32(prepared, input, &format!("{sp}/input"))?;
            let times: Vec<f32> = raw_times.iter().map(|v| v[0]).collect();
            if times.is_empty()
                || times.iter().any(|t| !t.is_finite() || *t < 0.0)
                || times.windows(2).any(|w| w[1] <= w[0])
            {
                return Err(invalid(
                    format!("{sp}/input"),
                    "tempos devem ser finitos, >= 0 e estritamente crescentes".into(),
                ));
            }
            let raw_values = read_accessor_f32(prepared, output, &format!("{sp}/output"))?;
            let keyframes = if interpolation == AnimationInterpolation::CubicSpline {
                times.len() * 3
            } else {
                times.len()
            };
            let expected = if is_weights {
                keyframes * components
            } else {
                keyframes
            };
            if raw_values.len() != expected {
                return Err(invalid(
                    format!("{sp}/output"),
                    format!(
                        "output com {} valores, esperado {expected}",
                        raw_values.len()
                    ),
                ));
            }
            let mut values = Vec::new();
            let mut scalar_values = Vec::new();
            for (vi, value) in raw_values.iter().enumerate() {
                if !value.iter().all(|c| c.is_finite()) {
                    return Err(invalid(format!("{sp}/output"), "valor não-finito".into()));
                }
                if is_weights {
                    scalar_values.push(value[0]);
                    continue;
                }
                let mut out = [0.0f32; 4];
                out[..components].copy_from_slice(&value[..components]);
                // Quaternion de keyframe (não tangente cubic) deve ser ~unitário.
                let is_key = interpolation != AnimationInterpolation::CubicSpline || vi % 3 == 1;
                if components == 4 && is_key {
                    let len = out.iter().map(|c| c * c).sum::<f32>().sqrt();
                    if !(0.99..=1.01).contains(&len) {
                        return Err(invalid(
                            format!("{sp}/output"),
                            "quaternion de rotação não-unitário".into(),
                        ));
                    }
                }
                values.push(out);
            }
            samplers.push(AnimationSampler {
                times,
                values,
                components,
                interpolation,
                scalar_values,
            });
        }
        animations.push(Animation {
            name: animation
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string),
            channels,
            samplers,
        });
    }
    Ok(animations)
}

/// Conjunto de URIs externas declaradas (buffers + imagens), para quem
/// compõe o processo pré-carregar dependências antes de importar.
pub fn declared_external_uris(document_bytes: &[u8]) -> Result<BTreeSet<String>, Vec<Diagnostic>> {
    let (document, _) = parse_container("<documento>", document_bytes)?;
    let mut uris = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for key in ["buffers", "images"] {
        if let Some(items) = as_array(&document, key) {
            for (index, item) in items.iter().enumerate() {
                let Some(raw_uri) = item.get("uri") else {
                    continue;
                };
                let pointer = format!("/{key}/{index}/uri");
                let Some(uri) = raw_uri.as_str() else {
                    diagnostics.push(diag(
                        "ASSET_INVALID_URI",
                        "<documento>",
                        Some(pointer),
                        "URI declarada não é string.".into(),
                        Some("Use URI relativa sem '..' nem esquema.".into()),
                    ));
                    continue;
                };
                if uri.starts_with("data:") {
                    continue;
                }
                // Fail-closed: URI externa inválida reprova — nunca é
                // omitida em silêncio do conjunto de dependências
                // (quem empacota omitiria o arquivo sem avisar).
                match normalize_uri(uri) {
                    Ok(normalized) => {
                        uris.insert(normalized);
                    }
                    Err(message) => diagnostics.push(diag(
                        "ASSET_INVALID_URI",
                        "<documento>",
                        Some(pointer),
                        message,
                        Some("Use URI relativa sem '..' nem esquema.".into()),
                    )),
                }
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(uris)
    } else {
        Err(diagnostics)
    }
}

/// Paths relativos ao projeto das dependências externas declaradas de
/// um glTF em `mesh_path` (buffers + imagens), resolvidos relativos ao
/// diretório do mesh e normalizados (`.`/`..` internos). Dependência
/// que escapa da raiz do projeto reprova com diagnóstico — quem
/// empacota (export/MCP) nunca omite nem segue para fora (#127).
pub fn declared_dependency_paths(
    mesh_path: &str,
    document_bytes: &[u8],
) -> Result<BTreeSet<String>, Vec<Diagnostic>> {
    let uris = declared_external_uris(document_bytes)?;
    let dir: Vec<&str> = mesh_path
        .rsplit_once('/')
        .map_or_else(Vec::new, |(dir, _)| dir.split('/').collect());
    let mut paths = BTreeSet::new();
    for uri in uris {
        let mut parts: Vec<&str> = dir.clone();
        let mut escaped = false;
        for segment in uri.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    if parts.pop().is_none() {
                        escaped = true;
                    }
                }
                other => parts.push(other),
            }
        }
        if escaped || parts.is_empty() {
            return Err(vec![Diagnostic {
                code: "ASSET_DEPENDENCY_ESCAPES_PROJECT".into(),
                severity: Severity::Error,
                message: format!("Dependência '{uri}' de '{mesh_path}' escapa da raiz do projeto."),
                file: Some(mesh_path.to_owned()),
                line: None,
                json_pointer: None,
                suggestion: Some("Mantenha buffers/imagens dentro do projeto.".into()),
                retryable: false,
            }]);
        }
        paths.insert(parts.join("/"));
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn codes(result: &Result<Resolved, Vec<Diagnostic>>) -> Vec<&str> {
        match result {
            Ok(_) => Vec::new(),
            Err(diagnostics) => diagnostics.iter().map(|d| d.code.as_str()).collect(),
        }
    }

    #[test]
    fn declared_dependency_paths_resolve_relative_and_reject_escape() {
        // Fatia 1 da #127: dependências relativas ao mesh, normalizadas.
        let doc = json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": 4, "uri": "hero.bin"}],
            "images": [{"uri": "textures/hero.png"}]
        });
        let bytes = serde_json::to_vec(&doc).unwrap_or_default();
        let paths = declared_dependency_paths("assets/hero.gltf", &bytes);
        assert_eq!(
            paths,
            Ok(BTreeSet::from([
                "assets/hero.bin".to_owned(),
                "assets/textures/hero.png".to_owned()
            ]))
        );
        // URI com `..` reprova fail-closed: nunca é omitida em
        // silêncio nem vira dependência fora do projeto.
        let doc = json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": 4, "uri": "../../fora.bin"}]
        });
        let bytes = serde_json::to_vec(&doc).unwrap_or_default();
        let result = declared_dependency_paths("assets/hero.gltf", &bytes);
        assert!(result.is_err(), "URI inválida deveria reprovar: {result:?}");
        let Err(diagnostics) = &result else { return };
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "ASSET_INVALID_URI");
        assert_eq!(
            diagnostics[0].json_pointer.as_deref(),
            Some("/buffers/0/uri")
        );
    }

    #[test]
    fn dependency_budget_is_incremental_across_buffers_and_images() {
        // Teto de 10: buffer de 6 resolve, imagem de 6 estoura o
        // combinado (6+6 > 10) e a imagem seguinte nem é resolvida.
        let document = json!({
            "buffers": [{"byteLength": 6, "uri": "a.bin"}],
            "images": [{"uri": "a.png"}, {"uri": "b.png"}]
        });
        let calls = RefCell::new(Vec::new());
        let resolver = |uri: &str, _limit: usize| {
            calls.borrow_mut().push(uri.to_string());
            Some(vec![0u8; 6])
        };
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(
            codes(&result).contains(&"ASSET_LIMIT_EXCEEDED"),
            "{result:?}"
        );
        assert_eq!(*calls.borrow(), vec!["a.bin", "a.png"]);
    }

    #[test]
    fn dependency_budget_stops_before_resolving_declared_overflow() {
        // Segundo buffer declarado já estoura: resolver não é chamado
        // para ele nem para a imagem seguinte.
        let document = json!({
            "buffers": [
                {"byteLength": 6, "uri": "a.bin"},
                {"byteLength": 6, "uri": "b.bin"}
            ],
            "images": [{"uri": "a.png"}]
        });
        let calls = RefCell::new(Vec::new());
        let resolver = |uri: &str, _limit: usize| {
            calls.borrow_mut().push(uri.to_string());
            Some(vec![0u8; 6])
        };
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(
            codes(&result).contains(&"ASSET_LIMIT_EXCEEDED"),
            "{result:?}"
        );
        assert_eq!(*calls.borrow(), vec!["a.bin"]);
    }

    #[test]
    fn dependency_budget_charges_actual_bytes_over_declared() {
        // Resolver entrega mais que o declarado: cobrança é pelos bytes
        // efetivos, e o excesso reprova sem registrar a dependência.
        let document = json!({
            "buffers": [{"byteLength": 4, "uri": "a.bin"}],
            "images": [{"uri": "a.png"}]
        });
        let calls = RefCell::new(Vec::new());
        let resolver = |uri: &str, _limit: usize| {
            calls.borrow_mut().push(uri.to_string());
            Some(vec![0u8; 11])
        };
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(
            codes(&result).contains(&"ASSET_LIMIT_EXCEEDED"),
            "{result:?}"
        );
        assert_eq!(*calls.borrow(), vec!["a.bin"]);
    }

    #[test]
    fn dependency_budget_exact_limit_passes() {
        let document = json!({
            "buffers": [{"byteLength": 6, "uri": "a.bin"}],
            "images": [{"uri": "a.png"}]
        });
        let resolver =
            |uri: &str, _limit: usize| Some(vec![0u8; if uri.ends_with(".bin") { 6 } else { 4 }]);
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(result.is_ok());
    }
    #[test]
    fn dependency_budget_refuses_data_uri_before_decoding_over_limit() {
        // Buffer declara 4 (cabe), mas o payload decodificaria 30 bytes
        // com teto 10: recusa pelo tamanho do payload, sem decodificar,
        // e a imagem seguinte nem é resolvida.
        let payload = "A".repeat(40);
        let document = json!({
            "buffers": [{"byteLength": 4, "uri": format!("data:application/octet-stream;base64,{payload}")}],
            "images": [{"uri": "a.png"}]
        });
        let calls = RefCell::new(Vec::new());
        let resolver = |uri: &str, _limit: usize| {
            calls.borrow_mut().push(uri.to_string());
            Some(vec![0u8; 4])
        };
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(
            codes(&result).contains(&"ASSET_LIMIT_EXCEEDED"),
            "{result:?}"
        );
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn dependency_budget_refuses_image_data_uri_over_remaining() {
        // Buffer externo de 6 consome parte do teto 10; imagem data URI
        // de 6 decodificados estoura o restante (4) e é recusada antes
        // de decodificar; imagem seguinte não é resolvida.
        let payload = "A".repeat(8);
        let document = json!({
            "buffers": [{"byteLength": 6, "uri": "a.bin"}],
            "images": [
                {"uri": format!("data:image/png;base64,{payload}")},
                {"uri": "b.png"}
            ]
        });
        let calls = RefCell::new(Vec::new());
        let resolver = |uri: &str, _limit: usize| {
            calls.borrow_mut().push(uri.to_string());
            Some(vec![0u8; 6])
        };
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(
            codes(&result).contains(&"ASSET_LIMIT_EXCEEDED"),
            "{result:?}"
        );
        assert_eq!(*calls.borrow(), vec!["a.bin"]);
    }

    #[test]
    fn dependency_budget_refuses_bin_chunk_over_remaining_without_copy() {
        // Chunk BIN de 30 bytes com teto 10 e byteLength declarado 4:
        // recusado pelo tamanho conhecido, sem copiar o chunk.
        let document = json!({
            "buffers": [{"byteLength": 4}],
            "images": [{"uri": "a.png"}]
        });
        let calls = RefCell::new(Vec::new());
        let resolver = |uri: &str, _limit: usize| {
            calls.borrow_mut().push(uri.to_string());
            Some(vec![0u8; 4])
        };
        let binary = vec![0u8; 30];
        let result =
            resolve_dependencies_with_limit("hero.glb", &document, Some(&binary), &resolver, 10);
        assert!(
            codes(&result).contains(&"ASSET_LIMIT_EXCEEDED"),
            "{result:?}"
        );
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn dependency_resolver_receives_remaining_budget_as_limit() {
        // O resolver externo recebe o orçamento restante de cada chamada
        // (10 para o buffer, 4 para a imagem após cobrar 6), para nunca
        // materializar além do teto + sentinela.
        let document = json!({
            "buffers": [{"byteLength": 6, "uri": "a.bin"}],
            "images": [{"uri": "a.png"}]
        });
        let limits = RefCell::new(Vec::new());
        let resolver = |uri: &str, limit: usize| {
            limits.borrow_mut().push((uri.to_string(), limit));
            Some(vec![0u8; if uri.ends_with(".bin") { 6 } else { 4 }])
        };
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            *limits.borrow(),
            vec![("a.bin".to_string(), 10), ("a.png".to_string(), 4)]
        );
    }

    #[test]
    fn dependency_budget_data_uri_exact_limit_passes() {
        // Payload que decodifica exatamente o teto não é recusado.
        let payload = "A".repeat(12); // 9 bytes decodificados
        let document = json!({
            "buffers": [{"byteLength": 9, "uri": format!("data:application/octet-stream;base64,{payload}")}]
        });
        let resolver = |_uri: &str, _limit: usize| None;
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 9);
        assert!(result.is_ok(), "{result:?}");
    }
    #[test]
    fn data_uri_decoding_edge_cases() {
        let resolver = |_uri: &str, _limit: usize| None;
        // Inválidas: sem ',' separando metadados, comprimento % 4 == 1,
        // padding excessivo e '=' fora do fim.
        for uri in [
            "data:application/octet-stream;base64QUJD",
            "data:application/octet-stream;base64,Q",
            "data:application/octet-stream;base64,QQ===",
            "data:application/octet-stream;base64,Q=Q=",
        ] {
            let document = json!({"buffers": [{"byteLength": 3, "uri": uri}]});
            let result =
                resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
            assert!(
                codes(&result).contains(&"ASSET_INVALID_BUFFER"),
                "{uri}: {result:?}"
            );
        }
        // Válidas sem padding (resto 2 => 1 byte) e com '+'/'/'.
        for (uri, byte_length) in [
            ("data:application/octet-stream;base64,QQ", 1),
            ("data:application/octet-stream;base64,+/8=", 2),
        ] {
            let document = json!({"buffers": [{"byteLength": byte_length, "uri": uri}]});
            let result =
                resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
            assert!(result.is_ok(), "{uri}: {result:?}");
        }
        // Imagem data URI válida dentro do orçamento é cobrada e passa.
        let document = json!({"images": [{"uri": "data:image/png;base64,QUJD"}]});
        let result = resolve_dependencies_with_limit("hero.gltf", &document, None, &resolver, 10);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn ktx2_rgba8_teto_e_budget_reprovam_antes_de_decodificar() {
        // Fatia 29 da #189: formato decodificável acima do teto por
        // imagem ou do budget somado reprova ASSET_INVALID_IMAGE no
        // pointer — nunca Unsupported silencioso — e a cobrança é
        // antes de decode_rgba8 (os bytes nem precisam ser o arquivo).
        let texture = |width: u32, height: u32| Ktx2Texture {
            content_hash: "sha256:00".into(),
            storage: ktx2::Ktx2Storage::Vulkan(ktx2::VK_FORMAT_RGBA8_SRGB),
            supercompression: ktx2::Supercompression::None,
            width,
            height,
            depth: 0,
            layers: 0,
            faces: 1,
            declared_level_count: 1,
            levels: vec![ktx2::Ktx2Level {
                byte_offset: 0,
                byte_length: u64::from(width) * u64::from(height) * 4,
                uncompressed_byte_length: u64::from(width) * u64::from(height) * 4,
            }],
            srgb: true,
        };
        // Acima de MAX_IMAGE_PIXELS com budget cheio.
        let big = texture(u32::try_from(MAX_IMAGE_PIXELS).unwrap_or(u32::MAX) + 1, 1);
        let mut budget = MAX_DECODED_IMAGE_PIXELS_TOTAL;
        let err = decode_ktx2_image("scene.gltf", "/images/0", &big, &[], &mut budget)
            .err()
            .unwrap_or_else(|| Box::new(diag("X", "x", None, String::new(), None)));
        assert_eq!(err.code, "ASSET_INVALID_IMAGE");
        assert_eq!(err.json_pointer.as_deref(), Some("/images/0"));
        assert_eq!(budget, MAX_DECODED_IMAGE_PIXELS_TOTAL, "sem cobrança");
        // Dentro do teto por imagem, acima do budget restante somado.
        let small = texture(8, 8);
        let mut budget = 63;
        let err = decode_ktx2_image("scene.gltf", "/images/1", &small, &[], &mut budget)
            .err()
            .unwrap_or_else(|| Box::new(diag("X", "x", None, String::new(), None)));
        assert_eq!(err.code, "ASSET_INVALID_IMAGE");
        assert_eq!(err.json_pointer.as_deref(), Some("/images/1"));
        assert_eq!(budget, 63, "sem cobrança");
    }
}
