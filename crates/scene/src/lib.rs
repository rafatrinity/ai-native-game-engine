//! `engine-scene` — modelo determinístico de cena (fatia 1 da issue #46).
//!
//! Entidades com IDs estáveis, hierarquia sem ciclos, transforms Y-up em
//! metros e componentes espelhando o schema de cena do IR v1
//! (`schemas/ir/v1/scene.schema.json`): mesmos nomes de `type` e campos
//! obrigatórios. Zero I/O. Hash de revisão `sha256:<hex>` sobre
//! serialização canônica, independente da ordem de inserção.

use std::collections::{BTreeMap, BTreeSet};

use engine_ir::{Diagnostic, Severity};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// ID estável de entidade: `^[a-z][a-z0-9_-]{0,63}$`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntityId(String);

impl EntityId {
    /// Cria validando o formato; `None` se inválido.
    pub fn new(id: impl Into<String>) -> Option<Self> {
        let id = id.into();
        is_valid_entity_id(&id).then_some(Self(id))
    }
    /// Cria sem validar (desserialização/testes de validação semântica).
    pub fn from_raw(id: impl Into<String>) -> Self {
        Self(id.into())
    }
    /// O ID como string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Verifica o formato de ID estável do IR v1.
pub fn is_valid_entity_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && id.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Referência a asset do IR v1 (`assetRef`): caminho relativo + hash opcional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRef {
    /// Caminho relativo ao projeto, sem `..`.
    pub path: String,
    /// Hash esperado do conteúdo, `sha256:<hex>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

fn default_position() -> [f64; 3] {
    [0.0; 3]
}
fn default_rotation() -> [f64; 4] {
    [0.0, 0.0, 0.0, 1.0]
}
fn default_scale() -> [f64; 3] {
    [1.0; 3]
}

/// Transform local (Y-up, metros, quaternion `[x, y, z, w]`).
/// Defaults do IR v1 por campo na desserialização parcial.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    /// Posição em metros.
    #[serde(default = "default_position")]
    pub position: [f64; 3],
    /// Rotação como quaternion normalizado.
    #[serde(default = "default_rotation")]
    pub rotation: [f64; 4],
    /// Escala por eixo, estritamente positiva.
    #[serde(default = "default_scale")]
    pub scale: [f64; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

/// Transform afim de mundo (matriz 3x4, linhas): compõe hierarquia
/// exatamente, inclusive shear de pai com escala não-uniforme +
/// filho rotacionado — decomposição TRS aproximaria e erraria.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AffineTransform {
    /// Linhas `[a b c tx]`, `[d e f ty]`, `[g h i tz]`.
    pub matrix: [[f64; 4]; 3],
}
impl AffineTransform {
    /// Identidade.
    pub const IDENTITY: Self = Self {
        matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
    };
    /// `pai ∘ local`: aplica `self` primeiro, depois `parent`.
    #[must_use]
    pub fn then(self, parent: Self) -> Self {
        let mut m = [[0.0; 4]; 3];
        for r in 0..3 {
            for c in 0..3 {
                m[r][c] = (0..3)
                    .map(|k| parent.matrix[r][k] * self.matrix[k][c])
                    .sum();
            }
            m[r][3] = (0..3)
                .map(|k| parent.matrix[r][k] * self.matrix[k][3])
                .sum::<f64>()
                + parent.matrix[r][3];
        }
        Self { matrix: m }
    }
    /// Ponto local -> mundo.
    #[must_use]
    pub fn transform_point(self, p: [f64; 3]) -> [f64; 3] {
        self.matrix
            .map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3])
    }
    /// Direção local -> mundo (sem translação).
    #[must_use]
    pub fn transform_direction(self, p: [f64; 3]) -> [f64; 3] {
        self.matrix.map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2])
    }
    /// Determinante da parte linear.
    #[must_use]
    pub fn determinant(self) -> f64 {
        let m = self.matrix;
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }
    /// Normal pela inversa-transposta (coatores/det), sem normalizar.
    #[must_use]
    pub fn transform_normal(self, n: [f64; 3]) -> [f64; 3] {
        let m = self.matrix;
        let det = self.determinant();
        let c = [
            [
                m[1][1] * m[2][2] - m[1][2] * m[2][1],
                -(m[1][0] * m[2][2] - m[1][2] * m[2][0]),
                m[1][0] * m[2][1] - m[1][1] * m[2][0],
            ],
            [
                -(m[0][1] * m[2][2] - m[0][2] * m[2][1]),
                m[0][0] * m[2][2] - m[0][2] * m[2][0],
                -(m[0][0] * m[2][1] - m[0][1] * m[2][0]),
            ],
            [
                m[0][1] * m[1][2] - m[0][2] * m[1][1],
                -(m[0][0] * m[1][2] - m[0][2] * m[1][0]),
                m[0][0] * m[1][1] - m[0][1] * m[1][0],
            ],
        ];
        // (M^-1)^T = cofatores(M)/det
        c.map(|r| (r[0] * n[0] + r[1] * n[1] + r[2] * n[2]) / det)
    }
    /// Finita e invertível com orientação preservada (det > 0).
    #[must_use]
    pub fn is_valid(self) -> bool {
        self.matrix.iter().flatten().all(|v| v.is_finite())
            && self.determinant().is_finite()
            && self.determinant() > 0.0
    }
}
impl From<Transform> for AffineTransform {
    fn from(t: Transform) -> Self {
        let qlen = t.rotation.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !t.position.iter().chain(&t.scale).all(|v| v.is_finite())
            || t.scale.iter().any(|v| *v <= 0.0)
            || !qlen.is_finite()
            || qlen <= 0.0
        {
            return Self {
                matrix: [[f64::NAN; 4]; 3],
            };
        }
        let [x, y, z, w] = t.rotation.map(|v| v / qlen);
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
                matrix[i][j] = r[i][j] * t.scale[j];
            }
            matrix[i][3] = t.position[i];
        }
        Self { matrix }
    }
}

/// Projeção de câmera (IR v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    /// Perspectiva.
    Perspective,
    /// Ortográfica.
    Orthographic,
}

/// Tipo de luz (IR v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    /// Direcional.
    Directional,
    /// Pontual.
    Point,
    /// Spot.
    Spot,
}

/// Tipo de corpo rígido (IR v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyType {
    /// Dinâmico.
    Dynamic,
    /// Estático.
    Static,
    /// Cinemático.
    Kinematic,
}

/// Forma de colisão (IR v1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    /// Caixa com dimensões totais em metros.
    Box {
        /// Dimensões `[x, y, z]`, positivas.
        size: [f64; 3],
    },
    /// Esfera.
    Sphere {
        /// Raio em metros.
        radius: f64,
    },
    /// Cápsula.
    Capsule {
        /// Raio em metros.
        radius: f64,
        /// Altura do cilindro em metros.
        height: f64,
    },
    /// Malha de colisão referenciada.
    Mesh {
        /// Asset de malha.
        mesh: AssetRef,
    },
}

/// Componente de entidade, espelhando o `oneOf` do schema de cena IR v1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Component {
    /// Renderizador de malha.
    MeshRenderer {
        /// Asset de malha.
        mesh: AssetRef,
        /// Asset de material.
        material: String,
        /// Projeta sombra.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_shadow: Option<bool>,
        /// Recebe sombra.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receive_shadow: Option<bool>,
    },
    /// Câmera.
    Camera {
        /// Projeção.
        projection: Projection,
        /// Campo de visão vertical em graus.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fov_deg: Option<f64>,
        /// Tamanho ortográfico.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ortho_size: Option<f64>,
        /// Plano próximo em metros.
        near: f64,
        /// Plano distante em metros.
        far: f64,
        /// Câmera principal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        main: Option<bool>,
    },
    /// Luz.
    Light {
        /// Tipo.
        kind: LightKind,
        /// Cor RGBA linear.
        color: [f64; 4],
        /// Intensidade.
        intensity: f64,
        /// Alcance em metros.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<f64>,
        /// Ângulo do cone em graus.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle_deg: Option<f64>,
        /// Projeta sombra.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_shadow: Option<bool>,
    },
    /// Corpo rígido.
    RigidBody {
        /// Tipo do corpo.
        body_type: BodyType,
        /// Massa em quilogramas.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mass_kg: Option<f64>,
        /// Material físico referenciado.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        physics_material: Option<String>,
        /// Forma de colisão.
        shape: Shape,
        /// Camada de colisão.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collision_layer: Option<String>,
    },
    /// Fonte de áudio.
    AudioSource {
        /// Asset de áudio.
        clip: AssetRef,
        /// Volume linear.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volume: Option<f64>,
        /// Repete em loop.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#loop: Option<bool>,
        /// Áudio espacial.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spatial: Option<bool>,
    },
    /// Script associado.
    Script {
        /// Módulo de script referenciado.
        module: String,
        /// Ponto de entrada.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        /// Propriedades declarativas do script.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        properties: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    },
}

fn extensions_is_empty(extensions: &serde_json::Map<String, serde_json::Value>) -> bool {
    extensions.is_empty()
}

/// Chave namespaced da seleção declarativa de animação (fatia 13 da
/// #157): `extensions["engine:animation"] = {"index": u64,
/// "time_seconds": número finito >= 0 (opcional, default 0)}`, sem
/// mudar o schema IR/MCP v1 congelado.
pub const ANIMATION_EXTENSION_KEY: &str = "engine:animation";

/// Seleção de animação declarada na entidade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationSelection {
    /// Índice em `animations[]` do asset da entidade.
    pub index: u64,
    /// Instante de amostragem declarado, em segundos (finito, >= 0).
    /// O player usa o tempo da simulação no frame final; o
    /// `render_capture` do MCP amostra neste instante.
    pub time_seconds: f64,
}

/// Seleção `engine:animation` malformada (fail-closed, sem fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimationSelectionError {
    message: String,
}

impl std::fmt::Display for AnimationSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for AnimationSelectionError {}

/// Lê a seleção `engine:animation` das `extensions` declaradas.
/// Ausente (sem extensions, vazia ou sem a chave) é `Ok(None)` —
/// comportamento legado. Presente e malformada (não-objeto, chave
/// desconhecida, `index` ausente/não-u64, `time_seconds`
/// não-numérico/não-finito/negativo) é erro, nunca pose de repouso
/// silenciosa. Índice fora do asset é conferido por quem importa o
/// asset (MCP/player), que conhece `animations[]`.
pub fn parse_animation_selection(
    extensions: Option<&serde_json::Value>,
) -> Result<Option<AnimationSelection>, AnimationSelectionError> {
    let invalid = |reason: &str| AnimationSelectionError {
        message: format!("{ANIMATION_EXTENSION_KEY} {reason}"),
    };
    let Some(extensions) = extensions else {
        return Ok(None);
    };
    let extensions = extensions
        .as_object()
        .ok_or_else(|| invalid("requires extensions to be an object"))?;
    let Some(selection) = extensions.get(ANIMATION_EXTENSION_KEY) else {
        return Ok(None);
    };
    let selection = selection
        .as_object()
        .ok_or_else(|| invalid("must be an object {index, time_seconds?}"))?;
    let mut unknown: Vec<&str> = selection
        .keys()
        .map(String::as_str)
        .filter(|key| *key != "index" && *key != "time_seconds")
        .collect();
    unknown.sort_unstable();
    if let Some(key) = unknown.first() {
        return Err(invalid(&format!("has unknown key '{key}'")));
    }
    let index = selection
        .get("index")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| invalid("index must be an unsigned integer"))?;
    let time_seconds = match selection.get("time_seconds") {
        None => 0.0,
        Some(value) => value
            .as_f64()
            .filter(|time| time.is_finite() && *time >= 0.0)
            .ok_or_else(|| invalid("time_seconds must be a finite number >= 0"))?,
    };
    Ok(Some(AnimationSelection {
        index,
        time_seconds,
    }))
}

/// Chave namespaced da seleção declarativa de backend de render
/// (fatia 19 da #169): `extensions["engine:render"] =
/// {"backend": "cpu" | "vulkan-pbr"}`, sem mudar o schema IR/MCP v1
/// congelado. Ausente = CPU legado.
pub const RENDER_EXTENSION_KEY: &str = "engine:render";

/// Backend do frame color declarado na cena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderBackend {
    /// Raster CPU legado (default sem a extensão).
    Cpu,
    /// PBR por fragmento no Vulkan lavapipe (fatia 18 da #167).
    VulkanPbr,
}

/// Seleção `engine:render` malformada/conflitante (fail-closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderBackendError {
    message: String,
}

impl std::fmt::Display for RenderBackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RenderBackendError {}

/// Lê a seleção `engine:render` das `extensions` declaradas.
/// Ausente é `Ok(None)` (legado CPU). Presente e malformada
/// (não-objeto, chave desconhecida, `backend` ausente ou fora de
/// `"cpu"`/`"vulkan-pbr"`) é erro, nunca fallback silencioso.
pub fn parse_render_backend(
    extensions: Option<&serde_json::Value>,
) -> Result<Option<RenderBackend>, RenderBackendError> {
    let invalid = |reason: &str| RenderBackendError {
        message: format!("{RENDER_EXTENSION_KEY} {reason}"),
    };
    let Some(extensions) = extensions else {
        return Ok(None);
    };
    let extensions = extensions
        .as_object()
        .ok_or_else(|| invalid("requires extensions to be an object"))?;
    let Some(selection) = extensions.get(RENDER_EXTENSION_KEY) else {
        return Ok(None);
    };
    let selection = selection
        .as_object()
        .ok_or_else(|| invalid("must be an object {backend}"))?;
    let mut unknown: Vec<&str> = selection
        .keys()
        .map(String::as_str)
        .filter(|key| *key != "backend")
        .collect();
    unknown.sort_unstable();
    if let Some(key) = unknown.first() {
        return Err(invalid(&format!("has unknown key '{key}'")));
    }
    match selection.get("backend").and_then(serde_json::Value::as_str) {
        Some("cpu") => Ok(Some(RenderBackend::Cpu)),
        Some("vulkan-pbr") => Ok(Some(RenderBackend::VulkanPbr)),
        _ => Err(invalid("backend must be \"cpu\" or \"vulkan-pbr\"")),
    }
}

/// Resolve o backend declarado na cena: no máximo uma entidade pode
/// declarar `engine:render` (duas declarações, mesmo iguais, são
/// ambíguas e reprovam). Ausente em todas = [`RenderBackend::Cpu`].
/// O erro nomeia o índice da entidade declarante.
pub fn resolve_render_backend(entities: &[Entity]) -> Result<RenderBackend, RenderBackendError> {
    let mut found: Option<(usize, RenderBackend)> = None;
    for (index, entity) in entities.iter().enumerate() {
        if entity.extensions.is_empty() {
            continue;
        }
        let declared =
            parse_render_backend(Some(&serde_json::Value::Object(entity.extensions.clone())))
                .map_err(|error| RenderBackendError {
                    message: format!("entidade {index} ('{}'): {error}", entity.id.as_str()),
                })?;
        if let Some(backend) = declared {
            if let Some((first, _)) = found {
                return Err(RenderBackendError {
                    message: format!(
                        "{RENDER_EXTENSION_KEY} declarado nas entidades {first} e {index}; declare em uma só"
                    ),
                });
            }
            found = Some((index, backend));
        }
    }
    Ok(found.map_or(RenderBackend::Cpu, |(_, backend)| backend))
}

/// Entidade de cena (IR v1: `id` e `components` obrigatórios).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// ID estável e único na cena.
    pub id: EntityId,
    /// Nome legível opcional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Pai na hierarquia; `None` = raiz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<EntityId>,
    /// Transform local.
    #[serde(default)]
    pub transform: Transform,
    /// Componentes anexados, em ordem significativa.
    pub components: Vec<Component>,
    /// Extensões namespaced declaradas (IR v1), preservadas na
    /// desserialização/serialização e no `revision_hash` canônico.
    /// Vazia equivale a ausente (não serializa, hash legado intacto).
    #[serde(default, skip_serializing_if = "extensions_is_empty")]
    pub extensions: serde_json::Map<String, serde_json::Value>,
}

impl Entity {
    /// Entidade raiz, transform identidade, sem componentes.
    pub fn new(id: EntityId) -> Self {
        Self {
            id,
            name: None,
            parent: None,
            transform: Transform::default(),
            components: Vec::new(),
            extensions: serde_json::Map::new(),
        }
    }

    /// Seleção `engine:animation` declarada, se houver (ver
    /// [`parse_animation_selection`]).
    pub fn animation_selection(
        &self,
    ) -> Result<Option<AnimationSelection>, AnimationSelectionError> {
        if self.extensions.is_empty() {
            return Ok(None);
        }
        parse_animation_selection(Some(&serde_json::Value::Object(self.extensions.clone())))
    }
}

/// Cena: coleção de entidades. Validação e hash independem da ordem de
/// inserção. A fatia 2 (patch atômico) constrói uma nova `Scene`, valida
/// e só então confirma — sem redesign.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    /// Entidades na ordem de inserção.
    pub entities: Vec<Entity>,
}

impl Scene {
    /// Cena vazia.
    pub fn new() -> Self {
        Self::default()
    }
    /// Cena a partir de entidades, sem validar.
    pub fn from_entities(entities: Vec<Entity>) -> Self {
        Self { entities }
    }
    /// Busca por ID (primeira ocorrência).
    pub fn get(&self, id: &EntityId) -> Option<&Entity> {
        self.entities.iter().find(|e| &e.id == id)
    }
    /// Filhos diretos, ordenados por ID.
    pub fn children_of(&self, id: &EntityId) -> Vec<&Entity> {
        let mut v: Vec<&Entity> = self
            .entities
            .iter()
            .filter(|e| e.parent.as_ref() == Some(id))
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
    /// Raízes, ordenadas por ID.
    pub fn roots(&self) -> Vec<&Entity> {
        let mut v: Vec<&Entity> = self
            .entities
            .iter()
            .filter(|e| e.parent.is_none())
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// Cadeia entidade→raiz; `None` se ID ausente/duplicado na
    /// cadeia, pai ausente ou ciclo. Entidades fora da cadeia não
    /// afetam o resultado.
    fn ancestor_chain(&self, id: &str) -> Option<Vec<&Entity>> {
        let mut chain = Vec::new();
        let mut seen = BTreeSet::new();
        let mut current_id = id;
        loop {
            if !seen.insert(current_id) {
                return None;
            }
            let mut matches = self.entities.iter().filter(|e| e.id.as_str() == current_id);
            let entity = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            chain.push(entity);
            match &entity.parent {
                None => return Some(chain),
                Some(parent) => current_id = parent.as_str(),
            }
        }
    }

    /// Transform afim de mundo de uma entidade, composto pela cadeia
    /// de pais. `None` se pai ausente, ciclo, ID duplicado na cadeia
    /// ou transform inválido em qualquer ancestral — nunca pose
    /// parcial. Hierarquia inválida de entidade sem relação não
    /// invalida esta.
    #[must_use]
    pub fn world_transform(&self, id: &str) -> Option<AffineTransform> {
        let chain = self.ancestor_chain(id)?;
        let mut world = AffineTransform::IDENTITY;
        for ancestor in chain.iter().rev() {
            world = AffineTransform::from(ancestor.transform).then(world);
            if !world.is_valid() {
                return None;
            }
        }
        Some(world)
    }

    /// Transform afim de mundo por entidade. `None` se qualquer
    /// entidade tiver hierarquia inválida (ver
    /// [`Scene::world_transform`]).
    #[must_use]
    pub fn world_transforms(&self) -> Option<BTreeMap<String, AffineTransform>> {
        let mut out = BTreeMap::new();
        for e in &self.entities {
            out.insert(
                e.id.as_str().to_owned(),
                self.world_transform(e.id.as_str())?,
            );
        }
        // ID duplicado já reprova em world_transform; tamanho confere.
        (out.len() == self.entities.len()).then_some(out)
    }

    /// Rotação de mundo (quaternion) de uma entidade: produto dos
    /// quaternions dos ancestrais (escala não gira câmera). `None`
    /// nas mesmas condições de [`Scene::world_transform`].
    #[must_use]
    pub fn world_rotation(&self, id: &str) -> Option<[f64; 4]> {
        self.world_transform(id)?;
        let chain = self.ancestor_chain(id)?;
        let mut q = [0.0, 0.0, 0.0, 1.0];
        for a in chain.iter().rev() {
            let l = a.transform.rotation;
            let len = l.iter().map(|v| v * v).sum::<f64>().sqrt();
            let l = l.map(|v| v / len);
            // q = q ⊗ l (aplica l primeiro)
            q = [
                q[3] * l[0] + q[0] * l[3] + q[1] * l[2] - q[2] * l[1],
                q[3] * l[1] - q[0] * l[2] + q[1] * l[3] + q[2] * l[0],
                q[3] * l[2] + q[0] * l[1] - q[1] * l[0] + q[2] * l[3],
                q[3] * l[3] - q[0] * l[0] - q[1] * l[1] - q[2] * l[2],
            ];
        }
        Some(q)
    }

    /// Rotação de mundo por entidade. `None` se qualquer entidade
    /// tiver hierarquia inválida (ver [`Scene::world_rotation`]).
    #[must_use]
    pub fn world_rotations(&self) -> Option<BTreeMap<String, [f64; 4]>> {
        let mut out = BTreeMap::new();
        for e in &self.entities {
            out.insert(
                e.id.as_str().to_owned(),
                self.world_rotation(e.id.as_str())?,
            );
        }
        (out.len() == self.entities.len()).then_some(out)
    }

    /// Validação semântica completa (não para no primeiro erro).
    pub fn validate(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for (i, e) in self.entities.iter().enumerate() {
            let id = e.id.as_str();
            if !is_valid_entity_id(id) {
                out.push(error(
                    "SCENE_ENTITY_ID_INVALID",
                    i,
                    format!("entity id '{id}' does not match ^[a-z][a-z0-9_-]{{0,63}}$"),
                ));
            }
            if !seen.insert(id) {
                out.push(error(
                    "SCENE_ENTITY_ID_DUPLICATE",
                    i,
                    format!("duplicate entity id '{id}'"),
                ));
            }
        }
        let mut by_id: BTreeMap<&str, &Entity> = BTreeMap::new();
        for e in &self.entities {
            by_id.entry(e.id.as_str()).or_insert(e);
        }
        for (i, e) in self.entities.iter().enumerate() {
            let id = e.id.as_str();
            if let Some(parent) = &e.parent {
                if parent == &e.id {
                    out.push(error(
                        "SCENE_PARENT_SELF",
                        i,
                        format!("entity '{id}' is its own parent"),
                    ));
                } else if !by_id.contains_key(parent.as_str()) {
                    out.push(error(
                        "SCENE_PARENT_MISSING",
                        i,
                        format!(
                            "entity '{id}' references missing parent '{}'",
                            parent.as_str()
                        ),
                    ));
                }
            }
            if e.name.as_ref().is_some_and(|n| n.is_empty()) {
                out.push(error(
                    "SCENE_ENTITY_NAME_INVALID",
                    i,
                    format!("entity '{id}' name must not be empty"),
                ));
            }
            validate_transform(e, i, &mut out);
            for (ci, c) in e.components.iter().enumerate() {
                validate_component(e, i, ci, c, &mut out);
            }
        }
        // Ciclos: reporta somente os nos que pertencem ao ciclo.
        let mut reported: BTreeSet<&str> = BTreeSet::new();
        for e in &self.entities {
            let mut path: Vec<&str> = Vec::new();
            let mut current = Some(e);
            while let Some(node) = current {
                if let Some(pos) = path.iter().position(|x| *x == node.id.as_str()) {
                    for member in &path[pos..] {
                        if reported.insert(member) {
                            let idx = self
                                .entities
                                .iter()
                                .position(|x| x.id.as_str() == *member)
                                .unwrap_or(0);
                            out.push(error(
                                "SCENE_HIERARCHY_CYCLE",
                                idx,
                                format!("entity '{member}' is part of a parent cycle"),
                            ));
                        }
                    }
                    break;
                }
                path.push(node.id.as_str());
                current = node
                    .parent
                    .as_ref()
                    .and_then(|p| by_id.get(p.as_str()).copied());
            }
        }
        out
    }

    /// `true` se `validate` não encontra diagnósticos.
    pub fn is_valid(&self) -> bool {
        self.validate().is_empty()
    }

    /// Hash de revisão `sha256:<hex>` sobre serialização canônica
    /// (entidades ordenadas por ID, strings com prefixo de comprimento,
    /// floats pelos bits IEEE-754).
    pub fn revision_hash(&self) -> String {
        // Ordenacao total: ID e, em duplicidade, bytes canonicos da
        // entidade — hash independe da ordem de insercao mesmo invalida.
        let mut keyed: Vec<(Vec<u8>, &Entity)> = self
            .entities
            .iter()
            .map(|e| (entity_canonical_bytes(e), e))
            .collect();
        keyed.sort_by(|a, b| a.1.id.cmp(&b.1.id).then_with(|| a.0.cmp(&b.0)));
        let sorted: Vec<&Entity> = keyed.iter().map(|(_, e)| *e).collect();
        let mut h = Sha256::new();
        h.update(b"engine-scene/v1\0");
        wu64(&mut h, sorted.len() as u64);
        for e in sorted {
            wstr(&mut h, e.id.as_str());
            wopt_str(&mut h, &e.name);
            wopt_str(&mut h, &e.parent.as_ref().map(|p| p.as_str().to_string()));
            for v in e
                .transform
                .position
                .iter()
                .chain(&e.transform.rotation)
                .chain(&e.transform.scale)
            {
                wf64(&mut h, *v);
            }
            wu64(&mut h, e.components.len() as u64);
            for c in &e.components {
                write_component(&mut h, c);
            }
            // Extensions entram no hash canônico (chaves ordenadas,
            // recursivo); vazia não escreve nada — hash legado
            // byte a byte para cenas sem extensão.
            if !e.extensions.is_empty() {
                h.update(b"extensions\0");
                write_json_object(&mut h, &e.extensions);
            }
        }
        let digest = h.finalize();
        let mut hex = String::with_capacity(71);
        hex.push_str("sha256:");
        for b in digest {
            hex.push_str(&format!("{b:02x}"));
        }
        hex
    }
}

fn error(code: &str, index: usize, message: String) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: Severity::Error,
        file: None,
        line: None,
        json_pointer: Some(format!("/entities/{index}")),
        message,
        suggestion: None,
        retryable: false,
    }
}

fn validate_transform(e: &Entity, index: usize, out: &mut Vec<Diagnostic>) {
    let id = e.id.as_str();
    let t = &e.transform;
    if !t
        .position
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|v| v.is_finite())
    {
        out.push(error(
            "SCENE_TRANSFORM_NON_FINITE",
            index,
            format!("entity '{id}' has a non-finite transform value"),
        ));
        return;
    }
    if t.scale.iter().any(|v| *v <= 0.0) {
        out.push(error(
            "SCENE_TRANSFORM_SCALE_INVALID",
            index,
            format!("entity '{id}' has a non-positive scale component"),
        ));
    }
    let norm = t.rotation.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !norm.is_finite() || (norm - 1.0).abs() > 1e-3 {
        out.push(error(
            "SCENE_TRANSFORM_ROTATION_INVALID",
            index,
            format!("entity '{id}' rotation quaternion is not normalized (norm {norm})"),
        ));
    }
}

/// `relativePath` do IR v1: charset restrito, sem absoluto nem `..`.
pub fn is_valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        && !path.split('/').any(|seg| seg == "..")
}

/// `sha256` do IR v1: `sha256:` + 64 hex minúsculos.
pub fn is_valid_sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    })
}

fn validate_asset_ref(a: &AssetRef, what: &str, bad: &mut impl FnMut(&str)) {
    if !is_valid_relative_path(&a.path) {
        bad(&format!("{what}.path must be a valid relativePath"));
    }
    if a.sha256.as_ref().is_some_and(|h| !is_valid_sha256(h)) {
        bad(&format!("{what}.sha256 must match sha256:<64 hex>"));
    }
}

fn validate_component(
    e: &Entity,
    index: usize,
    ci: usize,
    c: &Component,
    out: &mut Vec<Diagnostic>,
) {
    let id = e.id.as_str();
    let mut bad = |what: &str| {
        let mut d = error(
            "SCENE_COMPONENT_INVALID",
            index,
            format!("entity '{id}' component {ci}: {what}"),
        );
        d.json_pointer = Some(format!("/entities/{index}/components/{ci}"));
        out.push(d);
    };
    let rel = is_valid_relative_path;
    match c {
        Component::MeshRenderer { mesh, material, .. } => {
            validate_asset_ref(mesh, "mesh", &mut bad);
            if !rel(material) || !material.ends_with(".material.json") {
                bad("material must be a relative path ending in .material.json");
            }
        }
        Component::Camera {
            fov_deg,
            ortho_size,
            near,
            far,
            ..
        } => {
            if fov_deg.is_some_and(|v| !(v > 0.0 && v <= 179.0)) {
                bad("fov_deg must be in (0, 179]");
            }
            if ortho_size.is_some_and(|v| !v.is_finite() || v <= 0.0) {
                bad("ortho_size must be > 0");
            }
            if !near.is_finite() || *near <= 0.0 {
                bad("near must be > 0");
            }
            if !far.is_finite() || *far <= 0.0 {
                bad("far must be > 0");
            }
            if near.is_finite() && far.is_finite() && near >= far {
                bad("near must be < far");
            }
        }
        Component::Light {
            color,
            intensity,
            range,
            angle_deg,
            ..
        } => {
            if color.iter().any(|v| !(0.0..=1.0).contains(v)) {
                bad("color components must be in [0, 1]");
            }
            if !intensity.is_finite() || *intensity < 0.0 {
                bad("intensity must be >= 0");
            }
            if range.is_some_and(|v| !v.is_finite() || v <= 0.0) {
                bad("range must be > 0");
            }
            if angle_deg.is_some_and(|v| !(v > 0.0 && v <= 180.0)) {
                bad("angle_deg must be in (0, 180]");
            }
        }
        Component::RigidBody {
            mass_kg,
            physics_material,
            shape,
            collision_layer,
            ..
        } => {
            if physics_material
                .as_ref()
                .is_some_and(|v| !is_valid_entity_id(v))
            {
                bad("physics_material must be a stableId");
            }
            if collision_layer
                .as_ref()
                .is_some_and(|v| !is_valid_entity_id(v))
            {
                bad("collision_layer must be a stableId");
            }
            if mass_kg.is_some_and(|v| !v.is_finite() || v <= 0.0) {
                bad("mass_kg must be > 0");
            }
            match shape {
                Shape::Box { size } => {
                    if size.iter().any(|v| !v.is_finite() || *v <= 0.0) {
                        bad("box size must be positive");
                    }
                }
                Shape::Sphere { radius } => {
                    if !radius.is_finite() || *radius <= 0.0 {
                        bad("sphere radius must be > 0");
                    }
                }
                Shape::Capsule { radius, height } => {
                    if !radius.is_finite() || *radius <= 0.0 {
                        bad("capsule radius must be > 0");
                    }
                    if !height.is_finite() || *height <= 0.0 {
                        bad("capsule height must be > 0");
                    }
                }
                Shape::Mesh { mesh } => validate_asset_ref(mesh, "shape.mesh", &mut bad),
            }
        }
        Component::AudioSource { clip, volume, .. } => {
            validate_asset_ref(clip, "clip", &mut bad);
            if volume.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
                bad("volume must be in [0, 1]");
            }
        }
        Component::Script { module, entry, .. } => {
            if !rel(module) || !module.ends_with(".wasm") {
                bad("module must be a relative path ending in .wasm");
            }
            if entry.as_ref().is_some_and(|e| e.is_empty()) {
                bad("entry must not be empty");
            }
        }
    }
}

fn wasset(h: &mut Sha256, a: &AssetRef) {
    wstr(h, &a.path);
    wopt_str(h, &a.sha256);
}
fn entity_canonical_bytes(e: &Entity) -> Vec<u8> {
    serde_json::to_vec(e).unwrap_or_default()
}
fn wu64(h: &mut Sha256, v: u64) {
    h.update(v.to_be_bytes());
}
fn wstr(h: &mut Sha256, v: &str) {
    wu64(h, v.len() as u64);
    h.update(v.as_bytes());
}
fn wf64(h: &mut Sha256, v: f64) {
    h.update(engine_core::canonical_f64_be_bytes(v));
}
fn wopt_str(h: &mut Sha256, v: &Option<String>) {
    match v {
        None => h.update([0u8]),
        Some(s) => {
            h.update([1u8]);
            wstr(h, s);
        }
    }
}
fn wopt_f64(h: &mut Sha256, v: &Option<f64>) {
    match v {
        None => h.update([0u8]),
        Some(x) => {
            h.update([1u8]);
            wf64(h, *x);
        }
    }
}
fn wopt_bool(h: &mut Sha256, v: &Option<bool>) {
    h.update([match v {
        None => 0u8,
        Some(false) => 1,
        Some(true) => 2,
    }]);
}

/// Valor JSON canônico p/ o hash: tags por tipo, strings com prefixo
/// de comprimento, objeto com chaves ordenadas (ordem declarada não
/// altera o hash) e número integral normalizado (`1` == `1.0` ==
/// `1e2`, `-0.0` == `0`); float não-integral pelos bits canônicos.
fn write_json_value(h: &mut Sha256, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => h.update([0u8]),
        serde_json::Value::Bool(flag) => h.update([1u8, u8::from(*flag)]),
        serde_json::Value::Number(number) => {
            h.update([2u8]);
            if let Some(unsigned) = number.as_u64() {
                h.update([0u8]);
                wu64(h, unsigned);
            } else if let Some(signed) = number.as_i64() {
                h.update([1u8]);
                h.update(signed.to_be_bytes());
            } else {
                let float = number.as_f64().unwrap_or(f64::NAN);
                if float.fract() == 0.0 && (0.0..u64::MAX as f64).contains(&float) {
                    h.update([0u8]);
                    wu64(h, float as u64);
                } else if float.fract() == 0.0 && float < 0.0 && float >= i64::MIN as f64 {
                    h.update([1u8]);
                    h.update((float as i64).to_be_bytes());
                } else {
                    h.update([2u8]);
                    wf64(h, float);
                }
            }
        }
        serde_json::Value::String(text) => {
            h.update([3u8]);
            wstr(h, text);
        }
        serde_json::Value::Array(items) => {
            h.update([4u8]);
            wu64(h, items.len() as u64);
            for item in items {
                write_json_value(h, item);
            }
        }
        serde_json::Value::Object(object) => {
            h.update([5u8]);
            write_json_object(h, object);
        }
    }
}

fn write_json_object(h: &mut Sha256, object: &serde_json::Map<String, serde_json::Value>) {
    let mut keys: Vec<&String> = object.keys().collect();
    keys.sort_unstable();
    wu64(h, keys.len() as u64);
    for key in keys {
        wstr(h, key);
        write_json_value(h, &object[key]);
    }
}

fn write_component(h: &mut Sha256, c: &Component) {
    match c {
        Component::MeshRenderer {
            mesh,
            material,
            cast_shadow,
            receive_shadow,
        } => {
            h.update(b"mesh_renderer\0");
            wasset(h, mesh);
            wstr(h, material);
            wopt_bool(h, cast_shadow);
            wopt_bool(h, receive_shadow);
        }
        Component::Camera {
            projection,
            fov_deg,
            ortho_size,
            near,
            far,
            main,
        } => {
            h.update(b"camera\0");
            h.update([match projection {
                Projection::Perspective => 0u8,
                Projection::Orthographic => 1,
            }]);
            wopt_f64(h, fov_deg);
            wopt_f64(h, ortho_size);
            wf64(h, *near);
            wf64(h, *far);
            wopt_bool(h, main);
        }
        Component::Light {
            kind,
            color,
            intensity,
            range,
            angle_deg,
            cast_shadow,
        } => {
            h.update(b"light\0");
            h.update([match kind {
                LightKind::Directional => 0u8,
                LightKind::Point => 1,
                LightKind::Spot => 2,
            }]);
            for v in color {
                wf64(h, *v);
            }
            wf64(h, *intensity);
            wopt_f64(h, range);
            wopt_f64(h, angle_deg);
            wopt_bool(h, cast_shadow);
        }
        Component::RigidBody {
            body_type,
            mass_kg,
            physics_material,
            shape,
            collision_layer,
        } => {
            h.update(b"rigid_body\0");
            h.update([match body_type {
                BodyType::Dynamic => 0u8,
                BodyType::Static => 1,
                BodyType::Kinematic => 2,
            }]);
            wopt_f64(h, mass_kg);
            wopt_str(h, physics_material);
            match shape {
                Shape::Box { size } => {
                    h.update(b"box\0");
                    for v in size {
                        wf64(h, *v);
                    }
                }
                Shape::Sphere { radius } => {
                    h.update(b"sphere\0");
                    wf64(h, *radius);
                }
                Shape::Capsule { radius, height } => {
                    h.update(b"capsule\0");
                    wf64(h, *radius);
                    wf64(h, *height);
                }
                Shape::Mesh { mesh } => {
                    h.update(b"mesh\0");
                    wasset(h, mesh);
                }
            }
            wopt_str(h, collision_layer);
        }
        Component::AudioSource {
            clip,
            volume,
            r#loop,
            spatial,
        } => {
            h.update(b"audio_source\0");
            wasset(h, clip);
            wopt_f64(h, volume);
            wopt_bool(h, r#loop);
            wopt_bool(h, spatial);
        }
        Component::Script {
            module,
            entry,
            properties,
        } => {
            h.update(b"script\0");
            wstr(h, module);
            wopt_str(h, entry);
            match properties {
                None => h.update([0u8]),
                Some(props) => {
                    h.update([1u8]);
                    wstr(h, &serde_json::to_string(props).unwrap_or_default());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: &str) -> Entity {
        Entity::new(EntityId::from_raw(id))
    }
    fn codes(scene: &Scene) -> Vec<String> {
        scene.validate().into_iter().map(|d| d.code).collect()
    }

    #[test]
    fn valid_and_empty_scenes_pass() {
        assert!(Scene::new().is_valid());
        let mut child = entity("child");
        child.parent = Some(EntityId::from_raw("root"));
        child.components.push(Component::MeshRenderer {
            mesh: AssetRef {
                path: "assets/cube.glb".into(),
                sha256: None,
            },
            material: "assets/mat.material.json".into(),
            cast_shadow: None,
            receive_shadow: None,
        });
        assert!(Scene::from_entities(vec![entity("root"), child]).is_valid());
    }

    #[test]
    fn rejects_duplicate_and_invalid_ids() {
        assert_eq!(
            codes(&Scene::from_entities(vec![entity("dup"), entity("dup")])),
            vec!["SCENE_ENTITY_ID_DUPLICATE"]
        );
        for bad in ["", "Root", "1root", "-root", "ro ot"] {
            assert_eq!(
                codes(&Scene::from_entities(vec![entity(bad)])),
                vec!["SCENE_ENTITY_ID_INVALID"],
                "id {bad:?}"
            );
        }
        assert!(Scene::from_entities(vec![entity(&"a".repeat(64))]).is_valid());
        assert_eq!(
            codes(&Scene::from_entities(vec![entity(&"a".repeat(65))])),
            vec!["SCENE_ENTITY_ID_INVALID"]
        );
    }

    #[test]
    fn rejects_missing_self_and_cyclic_parents() {
        let mut orphan = entity("orphan");
        orphan.parent = Some(EntityId::from_raw("ghost"));
        assert_eq!(
            codes(&Scene::from_entities(vec![orphan])),
            vec!["SCENE_PARENT_MISSING"]
        );
        let mut selfish = entity("selfish");
        selfish.parent = Some(EntityId::from_raw("selfish"));
        assert!(codes(&Scene::from_entities(vec![selfish])).contains(&"SCENE_PARENT_SELF".into()));
        let (mut a, mut b) = (entity("a"), entity("b"));
        a.parent = Some(EntityId::from_raw("b"));
        b.parent = Some(EntityId::from_raw("a"));
        let found = codes(&Scene::from_entities(vec![a, b]));
        assert_eq!(
            found
                .iter()
                .filter(|c| *c == "SCENE_HIERARCHY_CYCLE")
                .count(),
            2
        );
    }

    #[test]
    fn rejects_bad_transforms_and_components() {
        for bad in [f64::NAN, f64::INFINITY] {
            let mut e = entity("e");
            e.transform.position[1] = bad;
            assert_eq!(
                codes(&Scene::from_entities(vec![e])),
                vec!["SCENE_TRANSFORM_NON_FINITE"]
            );
        }
        let mut e = entity("e");
        e.transform.scale[0] = 0.0;
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_TRANSFORM_SCALE_INVALID"]
        );
        let mut e = entity("e");
        e.transform.rotation = [0.0; 4];
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_TRANSFORM_ROTATION_INVALID"]
        );
        let mut e = entity("lamp");
        e.components.push(Component::Light {
            kind: LightKind::Point,
            color: [1.0; 4],
            intensity: f64::NAN,
            range: None,
            angle_deg: None,
            cast_shadow: None,
        });
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_COMPONENT_INVALID"]
        );
    }

    #[test]
    fn hash_format_order_independence_and_sensitivity() {
        let hash = Scene::new().revision_hash();
        assert!(hash.starts_with("sha256:") && hash.len() == 71);
        let mut child = entity("child");
        child.parent = Some(EntityId::from_raw("root"));
        child.transform.position = [1.5, -2.25, 3.0];
        child.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: Some(2.5),
            physics_material: None,
            shape: Shape::Sphere { radius: 0.5 },
            collision_layer: None,
        });
        let root = entity("root");
        let fwd = Scene::from_entities(vec![root.clone(), child.clone()]);
        let rev = Scene::from_entities(vec![child, root]);
        assert_eq!(fwd.revision_hash(), rev.revision_hash());
        let mut moved = entity("root");
        moved.transform.position[0] = 1.0;
        assert_ne!(
            Scene::from_entities(vec![entity("root")]).revision_hash(),
            Scene::from_entities(vec![moved]).revision_hash()
        );
        let mut neg = entity("root");
        neg.transform.position[0] = -0.0;
        // #68: hash semântico canonicaliza -0.0 == +0.0 (mudança explícita,
        // label allow-test-change no PR).
        assert_eq!(
            Scene::from_entities(vec![entity("root")]).revision_hash(),
            Scene::from_entities(vec![neg]).revision_hash()
        );
    }

    #[test]
    fn revision_hash_canonicalizes_nan_payloads() {
        let mut a = entity("root");
        a.transform.position[0] = f64::from_bits(0x7ff8_0000_0000_0001);
        let mut b = entity("root");
        b.transform.position[0] = f64::from_bits(0xfff8_1234_5678_9abc);
        assert_eq!(
            Scene::from_entities(vec![a]).revision_hash(),
            Scene::from_entities(vec![b]).revision_hash()
        );
    }

    #[test]
    fn hierarchy_queries_sorted() {
        let (mut b, mut a) = (entity("b"), entity("a"));
        b.parent = Some(EntityId::from_raw("root"));
        a.parent = Some(EntityId::from_raw("root"));
        let scene = Scene::from_entities(vec![b, entity("root"), a, entity("zeta")]);
        let children: Vec<&str> = scene
            .children_of(&EntityId::from_raw("root"))
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(children, vec!["a", "b"]);
        let roots: Vec<&str> = scene.roots().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(roots, vec!["root", "zeta"]);
    }

    #[test]
    fn component_serde_matches_ir_type_names() {
        let c = Component::RigidBody {
            body_type: BodyType::Static,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Box { size: [1.0; 3] },
            collision_layer: None,
        };
        let json = serde_json::to_string(&c).unwrap_or_default();
        assert!(json.contains("\"type\":\"rigid_body\""), "{json}");
        assert!(json.contains("\"body_type\":\"static\""), "{json}");
        assert!(json.contains("\"kind\":\"box\""), "{json}");
        assert!(json.contains("\"size\":[1.0,1.0,1.0]"), "{json}");
    }
    #[test]
    fn rejects_out_of_domain_component_values() {
        let mut cam = entity("cam");
        cam.components.push(Component::Camera {
            projection: Projection::Perspective,
            fov_deg: Some(200.0),
            ortho_size: None,
            near: 10.0,
            far: 1.0,
            main: None,
        });
        assert_eq!(codes(&Scene::from_entities(vec![cam])).len(), 2);
        let mut body = entity("body");
        body.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: Some(0.0),
            physics_material: None,
            shape: Shape::Sphere { radius: -1.0 },
            collision_layer: None,
        });
        assert_eq!(codes(&Scene::from_entities(vec![body])).len(), 2);
        let mut snd = entity("snd");
        snd.components.push(Component::AudioSource {
            clip: AssetRef {
                path: "a.ogg".into(),
                sha256: None,
            },
            volume: Some(2.0),
            r#loop: None,
            spatial: None,
        });
        assert_eq!(codes(&Scene::from_entities(vec![snd])).len(), 1);
    }

    #[test]
    fn rejects_non_normalized_quaternion() {
        let mut e = entity("e");
        e.transform.rotation = [0.0, 0.0, 0.0, 2.0];
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_TRANSFORM_ROTATION_INVALID"]
        );
    }

    #[test]
    fn hash_order_independent_even_with_duplicate_ids() {
        let (mut a, mut b) = (entity("root"), entity("root"));
        a.transform.position[0] = 1.0;
        b.transform.position[0] = 2.0;
        let s1 = Scene::from_entities(vec![a.clone(), b.clone()]);
        let s2 = Scene::from_entities(vec![b, a]);
        assert_eq!(s1.revision_hash(), s2.revision_hash());
    }

    #[test]
    fn cycle_reports_only_members_and_pointer_uses_index() {
        let (mut child, mut a, mut b) = (entity("child"), entity("a"), entity("b"));
        child.parent = Some(EntityId::from_raw("a"));
        a.parent = Some(EntityId::from_raw("b"));
        b.parent = Some(EntityId::from_raw("a"));
        let diags = Scene::from_entities(vec![child, a, b]).validate();
        let cycles: Vec<_> = diags
            .iter()
            .filter(|d| d.code == "SCENE_HIERARCHY_CYCLE")
            .collect();
        assert_eq!(cycles.len(), 2);
        assert!(cycles.iter().all(|d| !d.message.contains("child")));
        assert!(cycles.iter().all(|d| d
            .json_pointer
            .as_deref()
            .is_some_and(|p| p == "/entities/1" || p == "/entities/2")));
    }

    #[test]
    fn partial_transform_deserializes_with_ir_defaults() {
        let e: Entity =
            serde_json::from_str(r#"{"id":"e","transform":{"position":[1,2,3]},"components":[]}"#)
                .unwrap_or_else(|_| entity("fallback"));
        assert_eq!(e.transform.position, [1.0, 2.0, 3.0]);
        assert_eq!(e.transform.rotation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(e.transform.scale, [1.0; 3]);
    }
    #[test]
    fn rejects_bad_asset_refs_stable_ids_and_empty_name() {
        let mut e = entity("e");
        e.name = Some(String::new());
        e.components.push(Component::MeshRenderer {
            mesh: AssetRef {
                path: "bad path.glb".into(),
                sha256: Some("sha256:abc".into()),
            },
            material: "m.material.json".into(),
            cast_shadow: None,
            receive_shadow: None,
        });
        e.components.push(Component::RigidBody {
            body_type: BodyType::Static,
            mass_kg: None,
            physics_material: Some("Invalid ID".into()),
            shape: Shape::Sphere { radius: 1.0 },
            collision_layer: Some("1bad".into()),
        });
        let found = codes(&Scene::from_entities(vec![e]));
        assert!(found.contains(&"SCENE_ENTITY_NAME_INVALID".to_string()));
        assert_eq!(
            found
                .iter()
                .filter(|c| *c == "SCENE_COMPONENT_INVALID")
                .count(),
            4
        );
    }
    #[test]
    fn world_transform_composes_parent_shear_exactly() {
        let (mut parent, mut child) = (entity("parent"), entity("child"));
        parent.transform = Transform {
            position: [1.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [2.0, 1.0, 1.0],
        };
        let h = (std::f64::consts::FRAC_PI_4 / 2.0).sin();
        let w = (std::f64::consts::FRAC_PI_4 / 2.0).cos();
        // Rotação 45° em z: quaternion sin/cos(22.5°)
        child.transform.rotation = [
            0.0,
            0.0,
            (std::f64::consts::PI / 8.0).sin(),
            (std::f64::consts::PI / 8.0).cos(),
        ];
        let _ = (h, w);
        child.parent = Some(EntityId::from_raw("parent"));
        let worlds = Scene::from_entities(vec![parent, child])
            .world_transforms()
            .unwrap_or_else(|| std::process::abort());
        let p = worlds["child"].transform_point([1.0, 0.0, 0.0]);
        // Pai escala x2 após rotação 45°: (1+2cos45, sin45, 0) — shear exato.
        assert!(
            (p[0] - (1.0 + 2.0 * std::f64::consts::FRAC_1_SQRT_2)).abs() < 1e-12,
            "{p:?}"
        );
        assert!((p[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        // Normal inversa-transposta perpendicular à tangente transformada.
        let t = worlds["child"].transform_direction([1.0, 0.0, 0.0]);
        let n = worlds["child"].transform_normal([0.0, 1.0, 0.0]);
        assert!((t[0] * n[0] + t[1] * n[1] + t[2] * n[2]).abs() < 1e-12);
        // Ciclo/pai ausente: None, sem pose parcial.
        let mut orphan = entity("orphan");
        orphan.parent = Some(EntityId::from_raw("ghost"));
        assert!(Scene::from_entities(vec![orphan])
            .world_transforms()
            .is_none());
        // Inválida sem relação não invalida a entidade consultada.
        let mut orphan = entity("orphan");
        orphan.parent = Some(EntityId::from_raw("ghost"));
        let scene = Scene::from_entities(vec![entity("solo"), orphan]);
        assert!(scene.world_transform("solo").is_some());
        assert!(scene.world_rotation("solo").is_some());
        assert!(scene.world_transform("orphan").is_none());
        assert!(scene.world_transforms().is_none());
    }

    #[test]
    fn extensions_preserved_and_animation_selection_parsed() {
        // Fatia 13 da #157: extensions da entidade sobrevivem ao
        // round-trip e a seleção engine:animation é estrita.
        let parsed: Entity = serde_json::from_str(
            r#"{"id":"hero","components":[],"extensions":{"test:tag":{"b":1,"a":[true,null,-2,1.5,"x"]},"engine:animation":{"index":2}}}"#,
        )
        .unwrap_or_else(|_| entity("fallback"));
        assert_eq!(
            parsed.animation_selection().ok().flatten(),
            Some(AnimationSelection {
                index: 2,
                time_seconds: 0.0
            })
        );
        let round_trip: Entity =
            serde_json::from_value(serde_json::to_value(&parsed).unwrap_or_default())
                .unwrap_or_else(|_| entity("fallback"));
        assert_eq!(round_trip, parsed);
        // Sem extensão / vazia / outra chave: nenhuma seleção.
        for raw in [
            r#"{"id":"e","components":[]}"#,
            r#"{"id":"e","components":[],"extensions":{}}"#,
            r#"{"id":"e","components":[],"extensions":{"test:tag":1}}"#,
        ] {
            let e: Entity = serde_json::from_str(raw).unwrap_or_else(|_| entity("fallback"));
            assert_eq!(e.animation_selection().ok(), Some(None), "{raw}");
        }
        // Tempo inteiro é número válido; -0.0 é >= 0.
        for raw in [
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":2}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":-0.0}}}"#,
        ] {
            let e: Entity = serde_json::from_str(raw).unwrap_or_else(|_| entity("fallback"));
            assert!(e.animation_selection().is_ok(), "{raw}");
        }
        // Forma/tipos/chaves inválidos reprovam, sem fallback.
        for raw in [
            r#"{"id":"e","components":[],"extensions":{"engine:animation":0}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":-1}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":1.0}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":"0"}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":-0.5}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":"1"}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":null}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"loop":true}}}"#,
        ] {
            let e: Entity = serde_json::from_str(raw).unwrap_or_else(|_| entity("fallback"));
            let error = e.animation_selection().err();
            assert!(
                error
                    .as_ref()
                    .is_some_and(|err| err.to_string().contains("engine:animation")),
                "{raw}: {error:?}"
            );
        }
        // extensions não-objeto também reprova no parse compartilhado.
        assert!(parse_animation_selection(Some(&serde_json::json!([]))).is_err());
        assert_eq!(parse_animation_selection(None).ok(), Some(None));
    }

    #[test]
    fn render_backend_selection_parsed_and_resolved() {
        // Fatia 19 da #169: ausente = CPU; cpu/vulkan-pbr estritos.
        let parse = |raw: &str| {
            let e: Entity = serde_json::from_str(raw).unwrap_or_else(|_| entity("fallback"));
            resolve_render_backend(std::slice::from_ref(&e))
        };
        assert_eq!(
            parse(r#"{"id":"e","components":[]}"#).ok(),
            Some(RenderBackend::Cpu)
        );
        assert_eq!(
            parse(r#"{"id":"e","components":[],"extensions":{"engine:render":{"backend":"cpu"}}}"#)
                .ok(),
            Some(RenderBackend::Cpu)
        );
        assert_eq!(
            parse(
                r#"{"id":"e","components":[],"extensions":{"engine:render":{"backend":"vulkan-pbr"}}}"#
            )
            .ok(),
            Some(RenderBackend::VulkanPbr)
        );
        for raw in [
            r#"{"id":"e","components":[],"extensions":{"engine:render":0}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:render":{}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:render":{"backend":"gpu"}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:render":{"backend":1}}}"#,
            r#"{"id":"e","components":[],"extensions":{"engine:render":{"backend":"cpu","msaa":4}}}"#,
        ] {
            assert!(parse(raw).is_err(), "{raw}");
        }
        assert!(parse_render_backend(Some(&serde_json::json!([]))).is_err());
        assert_eq!(parse_render_backend(None).ok(), Some(None));
        // Duas declarações reprovam, mesmo iguais.
        let one: Entity = serde_json::from_str(
            r#"{"id":"a","components":[],"extensions":{"engine:render":{"backend":"cpu"}}}"#,
        )
        .unwrap_or_else(|_| entity("fallback"));
        let two: Entity = serde_json::from_str(
            r#"{"id":"b","components":[],"extensions":{"engine:render":{"backend":"cpu"}}}"#,
        )
        .unwrap_or_else(|_| entity("fallback"));
        assert!(resolve_render_backend(&[one, two]).is_err());
    }

    #[test]
    fn revision_hash_includes_extensions_canonically() {
        let hash_of = |raw: &str| {
            let e: Entity = serde_json::from_str(raw).unwrap_or_else(|_| entity("fallback"));
            Scene::from_entities(vec![e]).revision_hash()
        };
        let legacy = hash_of(r#"{"id":"e","components":[]}"#);
        // Vazia equivale a ausente (hash legado intacto).
        assert_eq!(
            hash_of(r#"{"id":"e","components":[],"extensions":{}}"#),
            legacy
        );
        // Ordem de chaves (topo e aninhada) não altera o hash; todos
        // os tipos JSON entram na forma canônica.
        let a = hash_of(
            r#"{"id":"e","components":[],"extensions":{"b:two":{"y":[1,true,null],"x":-2},"a:one":"s","c:three":1.5}}"#,
        );
        let b = hash_of(
            r#"{"id":"e","components":[],"extensions":{"c:three":1.5,"a:one":"s","b:two":{"x":-2,"y":[1,true,null]}}}"#,
        );
        assert_eq!(a, b);
        assert_ne!(a, legacy);
        // Número integral: 1 == 1.0 == 1e2 semanticamente; valor
        // diferente muda o hash, inclusive u64 grande.
        assert_eq!(
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":1}}"#),
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":1.0}}"#)
        );
        assert_eq!(
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":-2}}"#),
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":-2.0}}"#)
        );
        assert_ne!(
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":18446744073709551615}}"#),
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":18446744073709551614}}"#)
        );
        // Float integral gigante não colide por saturação de cast.
        assert_ne!(
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":9223372036854775807}}"#),
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":1e30}}"#)
        );
        // 2^64 (float) não colide com u64::MAX por saturação.
        assert_ne!(
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":18446744073709551615}}"#),
            hash_of(r#"{"id":"e","components":[],"extensions":{"a:n":18446744073709551616}}"#)
        );
        assert_ne!(
            hash_of(
                r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":0}}}"#
            ),
            hash_of(
                r#"{"id":"e","components":[],"extensions":{"engine:animation":{"index":0,"time_seconds":1}}}"#
            )
        );
    }
}
