//! Núcleo do player standalone: `.pak` verificado → ticks do runtime
//! + frame gráfico da cena (fatia 1 da #127).
//!
//! Sem rede, sem MCP e sem workspace: o player lê só o `game.pak` ao
//! lado do executável (ou o caminho dado por argumento), verifica os
//! hashes de todos os arquivos, carrega a cena de entrada do IR
//! empacotado, anexa o script WASM referenciado por ela (se houver) e
//! roda N ticks determinísticos, imprimindo o hash final do estado —
//! o mesmo `world_state_hash` que o `physics_step` do MCP devolve para
//! a mesma cena/seed/dt/ticks (gravidade e substeps vêm do documento
//! `.physics.json` empacotado, como no MCP).
//!
//! Seed e dt vêm do manifesto empacotado
//! (`determinism.default_seed`, default 0; `dt = 1/tick_rate_hz`) e a
//! seed pode ser sobrescrita por argumento. Nenhum relógio de parede
//! entra na simulação. Animação selecionada por
//! `extensions["engine:animation"]` (fatia 13 da #157) é amostrada
//! no frame final em `ticks / tick_rate_hz`; o `time_seconds`
//! declarado não define esse instante (vale p/ o `render_capture`
//! MCP, frame 0). Backend do frame (fatia 19 da #169):
//! `extensions["engine:render"] = {"backend": "vulkan-pbr"}` numa
//! entidade liga o PBR por fragmento no Vulkan lavapipe (feature
//! `vulkan` deste crate + slangc pinado em runtime); ausente/`cpu`
//! é o raster CPU legado byte a byte, e pedido sem feature/vista
//! perspectiva reprova estruturado, sem fallback silencioso.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "vulkan")]
use std::io;
#[cfg(feature = "vulkan")]
use std::sync::atomic::{AtomicU64, Ordering};

use engine_artifact::ArtifactToolchain;
use engine_assets::{GltfImporter, ImportedAsset};
use engine_ir::pak::{read_pak, sha256_prefixed, Pak, PakError};
use engine_ir::{parse_document, DocumentKind};
use engine_physics::{Vec3, WorldConfig};
use engine_render::{
    asset_camera_view, asset_lights, encode_png, render_meshes_camera_view,
    render_meshes_ortho_with_lights, render_meshes_perspective_with_lights, MeshAnimation,
    MeshDraw, MeshLight, MeshLightKind, MeshPerspectiveView, MeshRender, MeshView, OrthoView,
    MAX_MESH_LIGHTS,
};
use engine_runtime::{Runtime, RuntimeError};
use engine_scene::{
    resolve_render_backend, AffineTransform, Component, Entity, LightKind, Projection,
    RenderBackend, Scene,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Ticks rodados pelo player quando nenhum argumento informa outro valor.
pub const DEFAULT_TICKS: u64 = 60;
/// Teto de ticks por execução do player (mesmo teto do `physics_step`).
pub const MAX_TICKS: u64 = 100_000;
/// Largura do frame gráfico produzido pelo player (fatia 1 da #127).
pub const FRAME_WIDTH: u32 = 320;
/// Altura do frame gráfico produzido pelo player (fatia 1 da #127).
pub const FRAME_HEIGHT: u32 = 180;

/// Resultado de uma execução do player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerReport {
    /// Cena de entrada executada (id do manifesto).
    pub scene_id: String,
    /// Seed efetiva da simulação.
    pub seed: u64,
    /// Ticks executados.
    pub ticks: u64,
    /// Hash final do estado (`Runtime::state_hash`).
    pub state_hash: String,
    /// Módulo de script anexado, quando a cena referencia um.
    pub script_module: Option<String>,
    /// Hash do frame gráfico (`sha256:<hex>` dos pixels RGBA8).
    pub frame_hash: String,
    /// Dimensões do frame gráfico `[largura, altura]`.
    pub frame_size: [u32; 2],
    /// Entidades `mesh_renderer` desenhadas no frame.
    pub rendered_meshes: usize,
    /// PNG do frame gráfico (para `--frame` do binário).
    pub frame_png: Vec<u8>,
    /// Avisos do runtime/render (campos do IR sem efeito nesta fatia).
    pub warnings: Vec<String>,
}

/// Falha estruturada do player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerError {
    /// `.pak` inválido/adulterado/truncado (ver [`PakError`]).
    Pak(PakError),
    /// Projeto empacotado inconsistente (manifesto/cena/física/script).
    InvalidProject {
        /// Código estável `EXPORT_PLAYER_*`.
        code: &'static str,
        /// Detalhe factual.
        message: String,
    },
    /// Runtime recusou a cena/script ou falhou num tick.
    Runtime(RuntimeError),
}

impl PlayerError {
    /// Código estável para tratamento programático.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Pak(error) => error.code(),
            Self::InvalidProject { code, .. } => code,
            Self::Runtime(error) => error.code(),
        }
    }

    /// Mensagem legível da falha.
    pub fn message(&self) -> String {
        match self {
            Self::Pak(error) => error.message(),
            Self::InvalidProject { message, .. } => message.clone(),
            Self::Runtime(error) => error.message(),
        }
    }

    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::InvalidProject {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PlayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for PlayerError {}

impl From<PakError> for PlayerError {
    fn from(error: PakError) -> Self {
        Self::Pak(error)
    }
}

impl From<RuntimeError> for PlayerError {
    fn from(error: RuntimeError) -> Self {
        Self::Runtime(error)
    }
}

fn document_text<'a>(pak: &'a Pak, path: &str) -> Result<&'a str, PlayerError> {
    let bytes = pak.get(path).ok_or_else(|| {
        PlayerError::invalid(
            "EXPORT_PLAYER_ASSET_MISSING",
            format!("Arquivo '{path}' ausente no .pak."),
        )
    })?;
    std::str::from_utf8(bytes).map_err(|e| {
        PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_PROJECT",
            format!("Documento '{path}' não é UTF-8: {e}"),
        )
    })
}

fn parse_pak_document(pak: &Pak, kind: DocumentKind, path: &str) -> Result<Value, PlayerError> {
    let text = document_text(pak, path)?;
    parse_document(kind, path, text).map_err(|diagnostics| {
        PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_PROJECT",
            format!(
                "Documento '{path}' inválido: {}",
                diagnostics
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        )
    })
}

/// Configuração do mundo a partir do documento de física empacotado,
/// espelhando o `physics_step` do MCP: no máximo um `.physics.json`,
/// gravidade de `world.gravity`, substeps de `tick.substeps`.
fn world_config(pak: &Pak, dt: f64, seed: u64) -> Result<WorldConfig, PlayerError> {
    let physics: Vec<&str> = pak
        .files()
        .keys()
        .map(String::as_str)
        .filter(|path| DocumentKind::from_path(path) == Some(DocumentKind::Physics))
        .collect();
    if physics.len() > 1 {
        return Err(PlayerError::invalid(
            "EXPORT_PLAYER_AMBIGUOUS_WORLD",
            "O .pak contém mais de um documento de física; não há seleção de mundo definida.",
        ));
    }
    let mut config = WorldConfig::new(dt, seed);
    if let Some(path) = physics.first() {
        let document = parse_pak_document(pak, DocumentKind::Physics, path)?;
        if let Some(gravity) = document.pointer("/world/gravity") {
            let components: Vec<f64> = gravity
                .as_array()
                .map(|values| values.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            if components.len() != 3 || components.iter().any(|v| !v.is_finite()) {
                return Err(PlayerError::invalid(
                    "EXPORT_PLAYER_INVALID_PROJECT",
                    format!("Gravidade inválida em '{path}' (/world/gravity)."),
                ));
            }
            config = config.with_gravity(Vec3::new(components[0], components[1], components[2]));
        }
        if let Some(substeps) = document.pointer("/tick/substeps").and_then(Value::as_u64) {
            let substeps = u32::try_from(substeps).map_err(|_| {
                PlayerError::invalid(
                    "EXPORT_PLAYER_INVALID_PROJECT",
                    format!("substeps excede u32 em '{path}'."),
                )
            })?;
            config = config.with_substeps(substeps);
        }
    }
    Ok(config)
}

/// Toolchain honesta do importador no player: checksum do executável
/// do processo (mesma regra do exporter, #49), sem inventar digest.
fn importer_toolchain() -> Result<ArtifactToolchain, PlayerError> {
    // Cache por processo: hashear o executável a cada frame é custo
    // puro; a identidade não muda durante a execução.
    static CACHE: std::sync::OnceLock<ArtifactToolchain> = std::sync::OnceLock::new();
    if let Some(cached) = CACHE.get() {
        return Ok(cached.clone());
    }
    let exe = std::env::current_exe().map_err(|e| {
        PlayerError::invalid(
            "EXPORT_PLAYER_EXE_UNKNOWN",
            format!("Executável atual ilegível: {e}"),
        )
    })?;
    let bytes = std::fs::read(&exe).map_err(|e| {
        PlayerError::invalid(
            "EXPORT_PLAYER_EXE_UNKNOWN",
            format!("Executável atual ilegível: {e}"),
        )
    })?;
    let toolchain = ArtifactToolchain {
        name: "engine-player".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        checksum: sha256_prefixed(&bytes),
    };
    let _ = CACHE.set(toolchain.clone());
    Ok(toolchain)
}

/// Normaliza `dir + uri` dentro do pacote; `None` se escapa da raiz.
fn join_pak_path(dir: &str, uri: &str) -> Option<String> {
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for segment in uri.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Diretório exclusivo por invocação para os shaders Slang.
#[cfg(feature = "vulkan")]
struct VulkanShaderTempDir(std::path::PathBuf);

#[cfg(feature = "vulkan")]
impl VulkanShaderTempDir {
    fn create(prefix: &str) -> io::Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        // create_dir é exclusivo/atômico: mesmo PID nunca compartilha
        // diretório entre chamadas concorrentes. Colisões residuais
        // (p.ex. PID reutilizado após crash) avançam para o próximo ID.
        for _ in 0..128 {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "não foi possível reservar diretório temporário exclusivo para shaders",
        ))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(feature = "vulkan")]
impl Drop for VulkanShaderTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Frame Vulkan PBR opt-in (fatia 19 da #169). Sem a feature
/// `vulkan`, ou sem vista perspectiva compatível, reprova
/// estruturado — nunca cai para o raster CPU em silêncio. Com a
/// feature, compila os shaders pelo Slang pinado em diretório
/// temporário próprio e renderiza no lavapipe/adapter fallback
/// validado pelo `engine-render`.
#[cfg(feature = "vulkan")]
fn render_vulkan_pbr(
    draws: &[MeshDraw<'_>],
    view: Option<MeshPerspectiveView>,
    lights: &[MeshLight],
) -> Result<MeshRender, PlayerError> {
    let view = view.ok_or_else(|| {
        PlayerError::invalid(
            "EXPORT_PLAYER_VULKAN_REQUIRES_PERSPECTIVE",
            "engine:render vulkan-pbr exige câmera perspectiva da cena ou câmera glTF perspectiva com far e aspecto do frame.",
        )
    })?;
    let work = VulkanShaderTempDir::create("engine-player-vulkan-pbr").map_err(|error| {
        PlayerError::invalid(
            "EXPORT_PLAYER_RENDER_FAILED",
            format!("Diretório temporário exclusivo de shaders inacessível: {error}."),
        )
    })?;
    engine_render::compile_mesh_pbr_shaders(work.path())
        .and_then(|(vertex_spirv, fragment_spirv)| {
            engine_render::render_meshes_vulkan_pbr(
                draws,
                view,
                lights,
                &vertex_spirv,
                &fragment_spirv,
            )
        })
        .map_err(|error| PlayerError::invalid("EXPORT_PLAYER_RENDER_FAILED", error.to_string()))
}

#[cfg(not(feature = "vulkan"))]
fn render_vulkan_pbr(
    _draws: &[MeshDraw<'_>],
    _view: Option<MeshPerspectiveView>,
    _lights: &[MeshLight],
) -> Result<MeshRender, PlayerError> {
    Err(PlayerError::invalid(
        "EXPORT_PLAYER_VULKAN_NOT_COMPILED",
        "engine:render vulkan-pbr pedido, mas este player foi compilado sem a feature vulkan; nenhum frame CPU foi substituído.",
    ))
}

/// Frame gráfico da cena de entrada (fatia 1 da #127): importa os
/// glTF dos `mesh_renderer` a partir do `.pak` (dependências contidas
/// no pacote) e rasteriza com PBR por fatores no tier CPU. Mesh
/// ausente/inválido/hash divergente é erro estruturado, sem frame
/// parcial. Vista: câmera principal da cena (ortográfica ou
/// perspectiva, fatia 4 da #139); sem câmera de cena, primeira
/// câmera glTF alcançável dos `mesh_renderer` (fatia 15 da #161);
/// sem nenhuma, vista ortográfica default declarada com warning.
///
/// Animação (fatia 13 da #157): entidade com `mesh_renderer` e
/// `extensions["engine:animation"]` amostra a animação selecionada
/// em `animation_time_seconds` — o tempo determinístico da
/// simulação (`ticks / tick_rate_hz`), **não** o `time_seconds`
/// declarado, que só define o instante da captura MCP (frame 0).
/// Sem a extensão, pose de repouso legada. Seleção malformada, sem
/// `mesh_renderer` ou com índice fora do asset é
/// `EXPORT_PLAYER_INVALID_ANIMATION`, sem frame parcial.
fn render_scene_frame(
    pak: &Pak,
    entities: &[Entity],
    animation_time_seconds: f64,
) -> Result<(String, usize, Vec<u8>, Vec<String>), PlayerError> {
    let mut warnings = Vec::new();
    // Hierarquia resolvida por dependente (malha/câmera): inválida
    // sem relação não reprova o frame; dependente inválido nunca
    // cai para pose local.
    let scene_model = Scene::from_entities(entities.to_vec());
    let hierarchy_error = |id: &str| {
        PlayerError::invalid(
            "EXPORT_PLAYER_HIERARCHY_INVALID",
            format!("Hierarquia de pais da entidade '{id}' inválida (ciclo, pai ausente ou transform inválido)."),
        )
    };
    // Seleção de animação por entidade, validada antes do frame:
    // malformada ou sem mesh_renderer reprova fail-closed.
    let mut selections: Vec<Option<MeshAnimation>> = Vec::with_capacity(entities.len());
    for (entity_index, entity) in entities.iter().enumerate() {
        let selection = entity.animation_selection().map_err(|error| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_ANIMATION",
                format!(
                    "Entidade '{}' (/entities/{entity_index}/extensions/engine:animation): {error}.",
                    entity.id.as_str()
                ),
            )
        })?;
        if selection.is_some()
            && !entity
                .components
                .iter()
                .any(|c| matches!(c, Component::MeshRenderer { .. }))
        {
            return Err(PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_ANIMATION",
                format!(
                    "Entidade '{}' (/entities/{entity_index}/extensions/engine:animation) declara engine:animation sem mesh_renderer; não há asset para amostrar.",
                    entity.id.as_str()
                ),
            ));
        }
        selections.push(selection.map(|selection| MeshAnimation {
            index: usize::try_from(selection.index).unwrap_or(usize::MAX),
            time_seconds: animation_time_seconds,
        }));
    }
    // Backend declarado (fatia 19 da #169), validado antes do frame.
    let backend = resolve_render_backend(entities).map_err(|error| {
        PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_RENDER_BACKEND",
            format!("Seleção engine:render inválida: {error}."),
        )
    })?;
    // Vista a partir da câmera principal (ou primeira câmera).
    let mut camera_position = [0.0, 0.0, 0.0];
    let mut camera_rotation = [0.0, 0.0, 0.0, 1.0];
    // None = ortográfica default; Some = perspectiva da cena.
    let mut perspective: Option<(f64, f64, f64)> = None;
    let mut pixels_per_meter = 32.0;
    let mut has_scene_camera = false;
    let camera = entities
        .iter()
        .find_map(|entity| {
            entity
                .components
                .iter()
                .find_map(|component| match component {
                    Component::Camera { main, .. } if *main == Some(true) => {
                        Some((entity, component))
                    }
                    _ => None,
                })
        })
        .or_else(|| {
            entities.iter().find_map(|entity| {
                entity
                    .components
                    .iter()
                    .find_map(|component| match component {
                        Component::Camera { .. } => Some((entity, component)),
                        _ => None,
                    })
            })
        });
    if let Some((
        entity,
        Component::Camera {
            projection,
            fov_deg,
            ortho_size,
            near,
            far,
            ..
        },
    )) = camera
    {
        has_scene_camera = true;
        if entity.parent.is_some() {
            camera_position = scene_model
                .world_transform(entity.id.as_str())
                .map(|w| w.transform_point([0.0, 0.0, 0.0]))
                .ok_or_else(|| hierarchy_error(entity.id.as_str()))?;
            camera_rotation = scene_model
                .world_rotation(entity.id.as_str())
                .ok_or_else(|| hierarchy_error(entity.id.as_str()))?;
        } else {
            camera_position = entity.transform.position;
            camera_rotation = entity.transform.rotation;
        }
        match projection {
            Projection::Orthographic => {
                if let Some(size) = ortho_size.filter(|s| s.is_finite() && *s > 0.0) {
                    pixels_per_meter = f64::from(FRAME_HEIGHT) / size;
                }
            }
            Projection::Perspective => {
                // FOV ausente: default declarado de 60 graus.
                perspective = Some((fov_deg.unwrap_or(60.0), *near, *far));
            }
        }
    }
    let mut lights = Vec::new();
    for entity in entities {
        for component in &entity.components {
            if let Component::Light {
                kind,
                color,
                intensity,
                range,
                angle_deg,
                cast_shadow,
            } = component
            {
                let world = scene_model
                    .world_transform(entity.id.as_str())
                    .ok_or_else(|| hierarchy_error(entity.id.as_str()))?;
                lights.push(MeshLight {
                    kind: match kind {
                        LightKind::Directional => MeshLightKind::Directional,
                        LightKind::Point => MeshLightKind::Point,
                        LightKind::Spot => MeshLightKind::Spot,
                    },
                    position: world.transform_point([0.0; 3]),
                    direction: world.transform_direction([0.0, 0.0, -1.0]),
                    color: [color[0], color[1], color[2]],
                    intensity: *intensity,
                    range: *range,
                    angle_deg: *angle_deg,
                    inner_angle_deg: None,
                    cast_shadow: cast_shadow.unwrap_or(false),
                });
            }
        }
    }

    // Importa cada mesh distinto uma vez, contido no pacote.
    let importer = GltfImporter::new(importer_toolchain()?, "standalone-player");
    let mut imported: BTreeMap<String, ImportedAsset> = BTreeMap::new();
    let mut draws: Vec<(String, AffineTransform, Option<MeshAnimation>)> = Vec::new();
    for (entity_index, entity) in entities.iter().enumerate() {
        for component in &entity.components {
            let Component::MeshRenderer { mesh, material, .. } = component else {
                continue;
            };
            if pak.get(material).is_none() {
                return Err(PlayerError::invalid(
                    "EXPORT_PLAYER_ASSET_MISSING",
                    format!("Material '{material}' referenciado pela cena ausente no .pak."),
                ));
            }
            if !imported.contains_key(&mesh.path) {
                let bytes = pak.get(&mesh.path).ok_or_else(|| {
                    PlayerError::invalid(
                        "EXPORT_PLAYER_ASSET_MISSING",
                        format!(
                            "Mesh '{}' referenciado pela cena ausente no .pak.",
                            mesh.path
                        ),
                    )
                })?;
                if let Some(declared) = &mesh.sha256 {
                    if sha256_prefixed(bytes) != *declared {
                        return Err(PlayerError::invalid(
                            "EXPORT_PLAYER_ASSET_HASH_MISMATCH",
                            format!("Mesh '{}' diverge do sha256 declarado na cena.", mesh.path),
                        ));
                    }
                }
                let dir = mesh
                    .path
                    .rsplit_once('/')
                    .map_or("", |(dir, _)| dir)
                    .to_owned();
                let resolver = |uri: &str, limit: usize| -> Option<Vec<u8>> {
                    let path = join_pak_path(&dir, uri)?;
                    let content = pak.get(&path)?;
                    // Sentinela limite+1 do contrato do resolver.
                    Some(content.iter().take(limit + 1).copied().collect())
                };
                let asset =
                    importer
                        .import(&mesh.path, bytes, &resolver)
                        .map_err(|diagnostics| {
                            PlayerError::invalid(
                                "EXPORT_PLAYER_ASSET_INVALID",
                                format!(
                                    "Mesh '{}' inválido: {}",
                                    mesh.path,
                                    diagnostics
                                        .iter()
                                        .map(|d| format!("{}: {}", d.code, d.message))
                                        .collect::<Vec<_>>()
                                        .join("; ")
                                ),
                            )
                        })?;
                imported.insert(mesh.path.clone(), asset);
            }
            // Índice conferido contra o asset importado (cada
            // mesh_renderer da entidade), antes de qualquer frame.
            if let Some(animation) = selections[entity_index] {
                let asset = &imported[&mesh.path];
                if animation.index >= asset.animations.len() || asset.nodes.is_empty() {
                    return Err(PlayerError::invalid(
                        "EXPORT_PLAYER_INVALID_ANIMATION",
                        format!(
                            "Entidade '{}' (/entities/{entity_index}/extensions/engine:animation): index {} fora do asset '{}' ({} animações).",
                            entity.id.as_str(),
                            animation.index,
                            mesh.path,
                            asset.animations.len()
                        ),
                    ));
                }
            }
            draws.push((
                mesh.path.clone(),
                scene_model
                    .world_transform(entity.id.as_str())
                    .ok_or_else(|| hierarchy_error(entity.id.as_str()))?,
                selections[entity_index],
            ));
        }
    }
    let mesh_draws: Vec<MeshDraw<'_>> = draws
        .iter()
        .map(|(path, transform, animation)| MeshDraw {
            asset: &imported[path],
            transform: *transform,
            animation: *animation,
        })
        .collect();
    // Fatia 16 da #163: luzes KHR_lights_punctual alcançáveis de
    // cada draw somam às luzes declaradas na cena, com warning
    // explícito; teto total fail-closed, sem truncar em silêncio.
    let mut gltf_light_count = 0_usize;
    for (index, draw) in mesh_draws.iter().enumerate() {
        let resolved = asset_lights(index, draw).map_err(|error| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_LIGHT",
                format!("Luz glTF do draw {index} inválida: {error}."),
            )
        })?;
        gltf_light_count += resolved.len();
        if lights.len() + resolved.len() > MAX_MESH_LIGHTS {
            return Err(PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_LIGHT",
                format!(
                    "Total de luzes ({} cena + {} glTF) excede o teto de {MAX_MESH_LIGHTS}.",
                    lights.len(),
                    resolved.len()
                ),
            ));
        }
        lights.extend(resolved);
    }
    if gltf_light_count > 0 {
        warnings.push(format!(
            "{gltf_light_count} luz(es) glTF KHR_lights_punctual somada(s) às luzes da cena no frame"
        ));
    }
    // Sem câmera de cena: primeira câmera glTF alcançável na ordem
    // dos draws (fatia 15 da #161). Pose inválida reprova estruturado.
    let asset_camera = if has_scene_camera {
        None
    } else {
        let mut found = None;
        for (index, draw) in mesh_draws.iter().enumerate() {
            match asset_camera_view(index, draw, FRAME_WIDTH, FRAME_HEIGHT) {
                Ok(Some(view)) => {
                    found = Some(view);
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(PlayerError::invalid(
                        "EXPORT_PLAYER_INVALID_CAMERA",
                        format!("Câmera glTF do draw {index} inválida: {error}."),
                    ));
                }
            }
        }
        if found.is_none() {
            warnings.push(
                "cena sem câmera; frame na vista ortográfica default da fatia 1 da #127".to_owned(),
            );
        }
        found
    };
    let rendered = if backend == RenderBackend::VulkanPbr {
        let view = match (perspective, asset_camera) {
            (Some((fov_deg, near, far)), _) => Some(MeshPerspectiveView {
                width: FRAME_WIDTH,
                height: FRAME_HEIGHT,
                fov_deg,
                near,
                far,
                camera_position,
                camera_rotation,
            }),
            (None, Some(view)) => view.perspective_view(),
            (None, None) => None,
        };
        let rendered = render_vulkan_pbr(&mesh_draws, view, &lights)?;
        warnings.push(
            "frame color renderizado no backend Vulkan PBR (engine:render vulkan-pbr)".to_owned(),
        );
        rendered
    } else {
        match (perspective, asset_camera) {
            (Some((fov_deg, near, far)), _) => render_meshes_perspective_with_lights(
                &mesh_draws,
                MeshPerspectiveView {
                    width: FRAME_WIDTH,
                    height: FRAME_HEIGHT,
                    fov_deg,
                    near,
                    far,
                    camera_position,
                    camera_rotation,
                },
                &lights,
            ),
            (None, Some(view)) => render_meshes_camera_view(&mesh_draws, view, &lights),
            (None, None) => render_meshes_ortho_with_lights(
                &mesh_draws,
                MeshView {
                    view: OrthoView {
                        width: FRAME_WIDTH,
                        height: FRAME_HEIGHT,
                        pixels_per_meter,
                        center: [0.0, 0.0],
                    },
                    camera_position,
                    camera_rotation,
                },
                &lights,
            ),
        }
        .map_err(|error| PlayerError::invalid("EXPORT_PLAYER_RENDER_FAILED", error.to_string()))?
    };
    warnings.extend(rendered.warnings);
    let frame_hash = {
        let mut hasher = Sha256::new();
        hasher.update(rendered.frame.pixels.as_slice());
        let digest = hasher.finalize();
        let mut hash = String::from("sha256:");
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(hash, "{byte:02x}");
        }
        hash
    };
    let frame_png = encode_png(&rendered.frame)
        .map_err(|error| PlayerError::invalid("EXPORT_PLAYER_RENDER_FAILED", error.to_string()))?;
    Ok((frame_hash, draws.len(), frame_png, warnings))
}

/// Executa o jogo empacotado: verifica o `.pak`, carrega a cena de
/// entrada, anexa o script WASM referenciado (no máximo um módulo
/// distinto por cena nesta fatia — mais de um é erro explícito, nunca
/// descarte silencioso) e roda `ticks` ticks.
pub fn run_pak(
    pak_bytes: &[u8],
    ticks: u64,
    seed_override: Option<u64>,
) -> Result<PlayerReport, PlayerError> {
    if ticks == 0 || ticks > MAX_TICKS {
        return Err(PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_TICKS",
            format!("ticks deve estar entre 1 e {MAX_TICKS}."),
        ));
    }
    let pak = read_pak(pak_bytes)?;
    let manifest = parse_pak_document(&pak, DocumentKind::Project, "project.toml")?;
    let entry_scene = manifest
        .get("entry_scene")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                "Manifesto empacotado sem entry_scene.",
            )
        })?;
    let scene_path = manifest
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|scenes| {
            scenes
                .iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(entry_scene))
        })
        .and_then(|s| s.get("path").and_then(Value::as_str))
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                format!("Cena de entrada '{entry_scene}' não declarada no manifesto empacotado."),
            )
        })?
        .to_owned();
    let tick_rate_hz = manifest
        .pointer("/determinism/tick_rate_hz")
        .and_then(Value::as_u64)
        .filter(|rate| (1..=1000).contains(rate))
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                "determinism.tick_rate_hz ausente ou fora de 1..=1000 no manifesto empacotado.",
            )
        })?;
    let seed = seed_override
        .or_else(|| {
            manifest
                .pointer("/determinism/default_seed")
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let dt = 1.0 / tick_rate_hz as f64;

    let scene_document = parse_pak_document(&pak, DocumentKind::Scene, &scene_path)?;
    let raw_entities = scene_document
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                format!("Cena '{scene_path}' sem entities."),
            )
        })?;
    let mut entities = Vec::with_capacity(raw_entities.len());
    for raw in raw_entities {
        let entity: Entity = serde_json::from_value(raw.clone()).map_err(|e| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                format!("Entidade inválida em '{scene_path}': {e}"),
            )
        })?;
        entities.push(entity);
    }
    // A ABI de scripts (ADR 0009) expõe só `on_tick`; entry declarada
    // diferente é erro explícito, nunca execução silenciosa do on_tick.
    for component in entities.iter().flat_map(|entity| entity.components.iter()) {
        if let Component::Script {
            entry: Some(entry), ..
        } = component
        {
            if entry != "on_tick" {
                return Err(PlayerError::invalid(
                    "EXPORT_PLAYER_UNSUPPORTED_SCRIPT_ENTRY",
                    format!("Entry de script '{entry}' não suportada; a ABI expõe só on_tick."),
                ));
            }
        }
    }
    let script_modules: BTreeSet<String> = entities
        .iter()
        .flat_map(|entity| entity.components.iter())
        .filter_map(|component| match component {
            Component::Script { module, .. } => Some(module.clone()),
            _ => None,
        })
        .collect();
    if script_modules.len() > 1 {
        return Err(PlayerError::invalid(
            "EXPORT_PLAYER_MULTIPLE_SCRIPTS",
            format!(
                "A cena de entrada referencia {} módulos de script distintos; o player anexa no máximo um nesta fatia.",
                script_modules.len()
            ),
        ));
    }

    let config = world_config(&pak, dt, seed)?;
    let frame_entities = entities.clone();
    let mut runtime = Runtime::new_with_config(Scene::from_entities(entities), config)?;
    let script_module = script_modules.into_iter().next();
    if let Some(module) = &script_module {
        let wasm = pak.get(module).ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_ASSET_MISSING",
                format!("Script '{module}' referenciado pela cena ausente no .pak."),
            )
        })?;
        runtime.attach_script(wasm)?;
    }
    let mut warnings = runtime.warnings().to_vec();
    runtime.run(ticks)?;
    // Instante da animação no frame final: tempo determinístico da
    // simulação, não o time_seconds declarado (fatia 13 da #157).
    let animation_time_seconds = ticks as f64 / tick_rate_hz as f64;
    let (frame_hash, rendered_meshes, frame_png, frame_warnings) =
        render_scene_frame(&pak, &frame_entities, animation_time_seconds)?;
    warnings.extend(frame_warnings);
    Ok(PlayerReport {
        scene_id: entry_scene.to_owned(),
        seed,
        ticks,
        state_hash: runtime.state_hash(),
        script_module,
        frame_hash,
        frame_size: [FRAME_WIDTH, FRAME_HEIGHT],
        rendered_meshes,
        frame_png,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_ir::pak::write_pak;

    #[cfg(feature = "vulkan")]
    #[test]
    fn vulkan_shader_temp_dirs_are_unique_under_concurrency_and_cleaned() {
        let workers: Vec<_> = (0..16)
            .map(|_| {
                std::thread::spawn(|| {
                    VulkanShaderTempDir::create("engine-player-test")
                        .unwrap_or_else(|_| std::process::abort())
                })
            })
            .collect();
        let dirs: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or_else(|_| std::process::abort()))
            .collect();
        let mut paths: Vec<_> = dirs.iter().map(|dir| dir.path().to_path_buf()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(
            paths.len(),
            dirs.len(),
            "cada invocação precisa de diretório próprio"
        );
        assert!(paths.iter().all(|path| path.is_dir()));
        drop(dirs);
        assert!(
            paths.iter().all(|path| !path.exists()),
            "diretórios devem ser removidos no drop"
        );
    }

    const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
    const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

    fn pak_with(extra: Vec<(String, Vec<u8>)>) -> Vec<u8> {
        let mut files = vec![
            ("project.toml".to_owned(), MANIFEST.as_bytes().to_vec()),
            (
                "scenes/main.scene.json".to_owned(),
                SCENE.as_bytes().to_vec(),
            ),
            ("world.physics.json".to_owned(), PHYSICS.as_bytes().to_vec()),
        ];
        files.extend(extra);
        write_pak(&files).unwrap_or_default()
    }

    #[test]
    fn runs_entry_scene_deterministically() {
        let pak = pak_with(Vec::new());
        let first = run_pak(&pak, 60, None);
        assert!(first.is_ok(), "{first:?}");
        let second = run_pak(&pak, 60, None).unwrap_or_else(|_| PlayerReport {
            scene_id: String::new(),
            seed: 0,
            ticks: 0,
            state_hash: String::new(),
            script_module: None,
            frame_hash: String::new(),
            frame_size: [0, 0],
            rendered_meshes: 0,
            frame_png: Vec::new(),
            warnings: Vec::new(),
        });
        let first = first.unwrap_or(second.clone());
        assert_eq!(first, second);
        assert_eq!(first.scene_id, "main_hall");
        assert_eq!(first.seed, 42, "seed do manifesto");
        assert!(first.state_hash.starts_with("sha256:"));
        // Seed sobrescrita muda a execução registrada, não o manifesto.
        let overridden = run_pak(&pak, 60, Some(7));
        assert_eq!(overridden.map(|r| r.seed), Ok(7));
    }

    #[test]
    fn tampered_or_missing_pieces_fail() {
        let pak = pak_with(Vec::new());
        let mut tampered = pak.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert_eq!(
            run_pak(&tampered, 60, None).err().map(|e| e.code()),
            Some("EXPORT_PAK_HASH_MISMATCH")
        );
        assert!(run_pak(&pak[..pak.len() - 3], 60, None).is_err());
        assert_eq!(
            run_pak(&pak, 0, None).err().map(|e| e.code()),
            Some("EXPORT_PLAYER_INVALID_TICKS")
        );
        // Sem project.toml o player não inventa cena.
        let no_manifest =
            write_pak(&[("scenes/main.scene.json".to_owned(), SCENE.into())]).unwrap_or_default();
        assert_eq!(
            run_pak(&no_manifest, 60, None).err().map(|e| e.code()),
            Some("EXPORT_PLAYER_ASSET_MISSING")
        );
    }

    fn pak_from(files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
        write_pak(
            &files
                .into_iter()
                .map(|(path, content)| (path.to_owned(), content))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default()
    }

    fn code_of(pak: &[u8]) -> Option<&'static str> {
        run_pak(pak, 60, None).err().map(|e| e.code())
    }

    #[test]
    fn invalid_manifest_variants_fail_structured() {
        // Manifesto ilegível (TOML quebrado).
        let pak = pak_from(vec![("project.toml", b"[[[quebrado".to_vec())]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Sem entry_scene.
        let manifest = MANIFEST.replace("entry_scene = \"main_hall\"\n", "");
        let pak = pak_from(vec![
            ("project.toml", manifest.into_bytes()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // entry_scene não declarada em scenes.
        let manifest = MANIFEST.replace(
            "entry_scene = \"main_hall\"",
            "entry_scene = \"outra_cena\"",
        );
        let pak = pak_from(vec![
            ("project.toml", manifest.into_bytes()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // tick_rate_hz fora da faixa.
        let manifest = MANIFEST.replace("tick_rate_hz = 60", "tick_rate_hz = 0");
        let pak = pak_from(vec![
            ("project.toml", manifest.into_bytes()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Cena declarada ausente no pacote.
        let pak = pak_from(vec![("project.toml", MANIFEST.into())]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_ASSET_MISSING"));
        // Documento não-UTF8.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", vec![0xff, 0xfe]),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
    }

    #[test]
    fn invalid_scene_variants_fail_structured() {
        // Cena sem entities.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            (
                "scenes/main.scene.json",
                br#"{"schema_version":1,"scene":{"id":"main_hall"}}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Entidade malformada para o modelo de cena.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            (
                "scenes/main.scene.json",
                br#"{"schema_version":1,"entities":[{"id":"hero","components":[{"type":"desconhecido"}]}]}"#
                    .to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Cena sem rigid_body: runtime recusa.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            (
                "scenes/main.scene.json",
                br#"{"schema_version":1,"entities":[{"id":"hero","components":[]}]}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("RUNTIME_NO_BODIES"));
    }

    #[test]
    fn script_reference_variants_fail_structured() {
        let scene_with = |components: &str| {
            format!(
                r#"{{"schema_version":1,"entities":[{{"id":"hero","transform":{{"position":[0.0,2.0,0.0]}},"components":[{{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{{"kind":"sphere","radius":0.5}}}},{components}]}}]}}"#
            )
        };
        // Script referenciado ausente no pacote.
        let scene = scene_with(r#"{"type":"script","module":"logic/hero.wasm"}"#);
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_ASSET_MISSING"));
        // Dois módulos distintos na cena de entrada.
        let scene = scene_with(
            r#"{"type":"script","module":"logic/a.wasm"},{"type":"script","module":"logic/b.wasm"}"#,
        );
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
            ("logic/a.wasm", vec![0, 97, 115, 109]),
            ("logic/b.wasm", vec![0, 97, 115, 109]),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_MULTIPLE_SCRIPTS"));
        // Entry diferente de on_tick.
        let scene = scene_with(r#"{"type":"script","module":"logic/a.wasm","entry":"on_start"}"#);
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
            ("logic/a.wasm", vec![0, 97, 115, 109]),
        ]);
        assert_eq!(
            code_of(&pak),
            Some("EXPORT_PLAYER_UNSUPPORTED_SCRIPT_ENTRY")
        );
        // WASM inválido anexado: runtime recusa.
        let scene = scene_with(r#"{"type":"script","module":"logic/a.wasm","entry":"on_tick"}"#);
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
            ("logic/a.wasm", b"nao e wasm".to_vec()),
        ]);
        assert!(code_of(&pak).is_some_and(|c| c.starts_with("RUNTIME_")));
    }

    #[test]
    fn physics_document_variants_fail_structured() {
        // Dois documentos de física: mundo ambíguo.
        let pak = pak_with(vec![(
            "outro.physics.json".to_owned(),
            PHYSICS.as_bytes().to_vec(),
        )]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_AMBIGUOUS_WORLD"));
        // Gravidade malformada.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", SCENE.into()),
            (
                "world.physics.json",
                br#"{"schema_version":1,"world":{"gravity":[0.0,-9.81]}}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Substeps acima de u32.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", SCENE.into()),
            (
                "world.physics.json",
                br#"{"schema_version":1,"tick":{"substeps":4294967296}}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Sem documento de física: gravidade nula, roda igual.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert!(run_pak(&pak, 10, None).is_ok());
        // Ticks acima do teto.
        assert_eq!(
            run_pak(&pak, MAX_TICKS + 1, None).err().map(|e| e.code()),
            Some("EXPORT_PLAYER_INVALID_TICKS")
        );
    }

    #[test]
    fn error_display_and_codes_are_stable() {
        let pak = pak_with(Vec::new());
        let mut tampered = pak;
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        let error = run_pak(&tampered, 60, None).err();
        assert!(error
            .as_ref()
            .is_some_and(|e| e.to_string().starts_with("EXPORT_PAK_HASH_MISMATCH: ")));
        assert!(error.is_some_and(|e| !e.message().is_empty()));
    }
}
