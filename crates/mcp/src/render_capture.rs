//! `render_capture` (Fase 1, fatia 2 da #91; passes de debug na fatia
//! da #48): captura determinística dos passes `color`, `albedo`,
//! `normal` e `depth` sobre o raster CPU de `engine-render`, sem GPU e
//! sem ampliar o schema v1 congelado.
//!
//! Convenções documentadas (o schema não as expressa; contrato completo em
//! `docs/architecture/03-mcp-contract.md`): a vista é ortográfica sobre o
//! plano XY, centrada na posição declarada da entidade `camera_entity`,
//! com extensão vertical fixa de [`VIEW_HEIGHT_METERS`] metros (a largura
//! em metros deriva do aspect da resolução pedida); rotação/projeção/FOV
//! da câmera só valem para malhas glTF (fatia 5 da #141); corpos AABB
//! seguem na vista legada e cadeia de `parent` é composta para malhas/câmera (fatia 6 da #143);
//! corpos AABB seguem posições declaradas, como no `physics_step`. Com
//! `mesh_renderer`, o pass `color` é o frame PBR CPU das malhas
//! (importação contida no projeto) e corpos ficam fora dele com
//! diagnóstico; debug segue AABB com diagnóstico explícito. Corpos são as
//! entidades com `rigid_body`+`shape` (box/esfera/cápsula viram AABB pela
//! mesma conversão do C1, meia-extensões multiplicadas por `|scale|`),
//! pintados estáticos → cinemáticos → dinâmicos, desempate por id, para o
//! dinâmico ficar sobre o estático como no golden do C1. Os passes de
//! debug `albedo`/`normal`/`depth` usam o produtor CPU da #48, com
//! depth test pela face frontal; `color` continua no raster legado por
//! ordem de pintura, byte a byte como antes, mesmo quando pedido junto
//! com debug (o alias `color` nunca muda de significado conforme os
//! passes vizinhos). O intervalo de `depth` deriva da câmera:
//! `depth_near_z = camera_z - near`, `depth_far_z = camera_z - far`
//! (câmera em `+z`); sem componente `camera`, o intervalo declarado é
//! `camera_z ± VIEW_HEIGHT_METERS/2`, junto do warning já existente.
//! `roughness`/`metallic`/`motion` não têm dado no snapshot: cada um
//! vira diagnóstico `RENDER_PASS_NOT_SUPPORTED`, nunca imagem fingida
//! nem descarte silencioso; os demais passes no mesmo pedido capturam
//! normalmente (parcialidade espelhando os targets do `shader_check`).
//! `frame > 0` é `RENDER_FRAME_NOT_SUPPORTED` sem captura (não há
//! simulação nesta ferramenta). Seleção declarativa de animação
//! (fatia 13 da #157): entidade com `mesh_renderer` e
//! `extensions["engine:animation"] = {"index": u64, "time_seconds":
//! finito >= 0 (default 0)}` amostra essa animação em `time_seconds`
//! no frame 0; sem a extensão, pose de repouso legada byte a byte.
//! Seleção malformada, sem `mesh_renderer` ou com índice fora do
//! asset é `RENDER_INVALID_ANIMATION` com pointer da entidade, antes
//! de publicar qualquer PNG (inclusive debug-only). Câmera glTF
//! (fatia 15 da #161): se `camera_entity` não tem componente
//! `camera` mas tem `mesh_renderer` cujo asset declara câmera
//! alcançável da cena default, o pass `color` usa essa câmera
//! (pose/projeção do asset, animação selecionada incluída) com
//! diagnóstico `RENDER_GLTF_CAMERA_USED` no lugar do warning de
//! componente ausente; sem câmera glTF, warning/legado atuais;
//! debug AABB segue legado. Backend (fatia 19 da #169):
//! `extensions["engine:render"] = {"backend": "vulkan-pbr"}` numa
//! entidade liga o PBR por fragmento no Vulkan lavapipe no pass
//! `color` de mesh (feature `vulkan` deste crate + slangc pinado),
//! com diagnóstico `RENDER_VULKAN_PBR_USED`; ausente/`cpu` é o
//! legado byte a byte, e pedido sem feature/vista perspectiva/mesh
//! reprova estruturado antes de publicar PNG, sem fallback CPU. `seed` não altera o raster estático
//! determinístico e `budget` é trivialmente atendido (custo e GPU são
//! zero no caminho CPU). Sem frame `color` nem `albedo` produzido,
//! `black_frame` é `true` — nenhum dos dois finge sucesso; com um
//! deles, `black_frame` é `mean_luma < 0,01` desse frame (limiar do
//! baseline do gate visual; `color` tem precedência).
//!
//! Artefato: PNG em `artifacts/render/<scene_id>-<pass>-<hash16>.png`
//! dentro do projeto, onde `hash16` são os 16 primeiros hex do sha256 dos
//! bytes do PNG — caminho determinístico e endereçado por conteúdo (mesma
//! cena+resolução ⇒ mesmo PNG, mesmo caminho, mesmo hash), que é o
//! caminho devolvido na resposta, na ordem dos passes pedidos (sem
//! duplicatas). Cada captura publica primeiro, atomicamente, os aliases
//! estáveis `artifacts/render/<scene_id>-<pass>.png` de todos os passes
//! produzidos, com os mesmos bytes (#97), e só depois os artefatos por
//! conteúdo: é o alias que o `regression_diff` pareia por cena, e
//! falha/deadline entre as publicações deixa os aliases já com a
//! captura atual e artefatos ausentes — nunca alias antigo aprovando
//! cena mudada. A escrita é
//! atômica (temporário no mesmo diretório + `rename`) recusando symlink
//! em qualquer componente do destino e alvo que não seja arquivo regular.
//!
//! Limites e deadline: resolução de até [`MAX_AXIS_PIXELS`] por eixo e
//! [`MAX_PIXELS`] pixels (`color`); com pass de debug, até
//! [`MAX_DEBUG_PIXELS`] pixels, porque o produtor mantém quatro frames
//! mais o buffer de profundidade e os PNGs aguardam a publicação dos
//! aliases. Cena de até [`MAX_RENDER_ENTITIES`] entidades,
//! trabalho de raster de até [`MAX_RASTER_WORK`] pixel-corpos e PNG de
//! até [`MAX_PNG_BYTES`] bytes, todos com erro estruturado estável. O
//! deadline efetivo é `min(timeout_ms, 30 s, restante da chamada)`,
//! checado cooperativamente na carga, na coleta de corpos e **dentro**
//! do raster e do encode via checkpoints de `engine-render` (blocos de
//! linhas/corpos e de bytes; o núcleo não lê relógio, quem decide é o
//! checkpoint ligado ao deadline). A escrita grava em blocos com
//! checkpoint entre eles e imediatamente antes do `sync_all` e do
//! `rename` — deadline vencido durante a escrita não sincroniza nem
//! renomeia, e o temporário é removido. Só `sync_all` e `rename` são
//! unidades não-interrompíveis (documentado).
//!
//! Modelo de ameaça: servidor local single-writer, sem lock entre
//! processos; mutação concorrente do workspace durante a chamada (trocar
//! diretório/arquivo por symlink entre validação e `rename` — janela
//! TOCTOU) está fora do modelo, como no `shader_check` e no
//! `scene_patch` (contrato em `docs/architecture/03-mcp-contract.md`). A
//! contenção é revalidada imediatamente antes do `rename` e, no par
//! transacional do `export_build`, a identidade (dev+ino, Unix) de
//! cada destino original é registrada na preparação e revalidada
//! antes de cada `rename`: destino substituído concorrentemente
//! aborta com rollback preservando o arquivo concorrente
//! (REV-005). Modificação in-place do mesmo inode não muda a
//! identidade e segue fora do modelo single-writer, sem lock novo;
//! a janela residual entre revalidar e renomear idem.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{ArtifactToolchain, GltfImporter, ImportedAsset};
use engine_ir::pak::is_valid_pak_path;
use engine_physics::sha256_prefixed;
use engine_render::{
    asset_camera_view, asset_lights, encode_png_cancellable, rasterize_debug_ortho_cancellable,
    rasterize_ortho_cancellable, render_meshes_camera_view, render_meshes_ortho_with_lights,
    render_meshes_perspective_with_lights, CpuDebugView, MeshAnimation, MeshDraw, MeshLight,
    MeshLightKind, MeshPerspectiveView, MeshRender, MeshView, OrthoView, PngError, RasterError,
    SnapshotBody, SnapshotBodyKind, MAX_MESH_LIGHTS,
};
use engine_scene::{
    parse_animation_selection, parse_render_backend, AffineTransform, Component as SceneComponent,
    Entity, LightKind, RenderBackend, Scene,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{load_project, shape_half_extents, Clock, Deadline, ToolError, DEFAULT_TIMEOUT};

/// Extensão vertical fixa da vista ortográfica, em metros.
const VIEW_HEIGHT_METERS: f64 = 10.0;
/// Teto de pixels por eixo da resolução pedida.
const MAX_AXIS_PIXELS: u64 = 4_096;
/// Teto de pixels totais do frame (4096×2048).
const MAX_PIXELS: u64 = 8_388_608;
/// Teto de pixels com pass de debug (2048×1024; cobre 1920×1080): o
/// produtor de debug mantém color/albedo/normal/depth + `best_z` e os
/// PNGs produzidos aguardam a publicação de todos os aliases.
const MAX_DEBUG_PIXELS: u64 = 2_097_152;
/// Teto de entidades da cena capturada (como `entity_list`).
const MAX_RENDER_ENTITIES: usize = 10_000;
/// Teto de trabalho do raster: pixels × corpos. O raster CPU testa cada
/// pixel contra cada corpo; acima disso a chamada falha antes de alocar
/// em vez de travar o servidor single-writer.
const MAX_RASTER_WORK: u64 = 268_435_456;
/// Teto de bytes do PNG gravado. O encoder stored gera ~4 bytes/pixel,
/// então o teto de pixels já limita a ~33,6 MiB; este é a defesa final
/// antes da escrita.
const MAX_PNG_BYTES: usize = 36 * 1024 * 1024;
/// Limiar de black-frame: luminância média abaixo disso (baseline do
/// gate visual, `min_mean_luma`).
const BLACK_FRAME_MIN_MEAN_LUMA: f64 = 0.01;
/// Passes de debug do schema v1 com produtor CPU (#48).
const DEBUG_PASSES: [&str; 3] = ["albedo", "normal", "depth"];
/// Passes do schema v1 sem dado no snapshot CPU: diagnóstico estável,
/// nunca imagem fingida.
const UNSUPPORTED_PASSES: [&str; 3] = ["roughness", "metallic", "motion"];

/// Diagnóstico no formato de `error.schema.json`, para a lista
/// `diagnostics` da resposta.
fn diagnostic(
    code: &str,
    severity: &str,
    file: Option<&str>,
    json_pointer: Option<&str>,
    message: String,
    suggestion: &str,
    details: Option<Value>,
) -> Value {
    let mut value = json!({
        "code": code,
        "severity": severity,
        "file": file,
        "line": Value::Null,
        "json_pointer": json_pointer,
        "message": message,
        "suggestion": suggestion,
        "retryable": false,
    });
    if let Some(details) = details {
        value["details"] = details;
    }
    value
}

fn resolution_error(code: &str, message: String) -> ToolError {
    ToolError::new(
        code,
        message,
        Some("Peça resolução de até 4096 por eixo e 8388608 pixels no total."),
    )
    .pointer("/resolution")
}

/// Valida a resolução pedida contra os tetos antes de carregar o projeto
/// (falha barata, como o teto de ticks do `physics_step`).
fn parse_resolution(request: &Value) -> Result<(u32, u32), ToolError> {
    let resolution = request.get("resolution");
    let axis = |name: &str| resolution.and_then(|r| r.get(name)).and_then(Value::as_u64);
    let (Some(width), Some(height)) = (axis("width"), axis("height")) else {
        return Err(resolution_error(
            "RENDER_INVALID_RESOLUTION",
            "resolution.width/height devem ser inteiros positivos.".to_owned(),
        ));
    };
    if width == 0 || height == 0 {
        return Err(resolution_error(
            "RENDER_INVALID_RESOLUTION",
            format!("Resolução {width}x{height} tem eixo zero."),
        ));
    }
    if width > MAX_AXIS_PIXELS || height > MAX_AXIS_PIXELS || width * height > MAX_PIXELS {
        return Err(resolution_error(
            "RENDER_RESOLUTION_TOO_LARGE",
            format!(
                "Resolução {width}x{height} excede o teto de {MAX_AXIS_PIXELS} por eixo e {MAX_PIXELS} pixels."
            ),
        ));
    }
    Ok((width as u32, height as u32))
}

/// Vetor `[x, y, z]` declarado do transform, com default do IR v1.
/// Componente não-finita ou comprimento errado é erro estruturado,
/// nunca fallback silencioso.
fn transform_vec3(
    entity: &Value,
    field: &str,
    default: [f64; 3],
    scene_path: &str,
    pointer: &str,
) -> Result<[f64; 3], ToolError> {
    let Some(value) = entity
        .get("transform")
        .and_then(|transform| transform.get(field))
    else {
        return Ok(default);
    };
    let invalid = || {
        ToolError::new(
            "RENDER_INVALID_TRANSFORM",
            format!("transform.{field} deve ter três componentes finitas."),
            Some("Informe exatamente três números finitos."),
        )
        .file(scene_path.to_owned())
        .pointer(pointer.to_owned())
    };
    let components = value
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(invalid)?;
    let mut result = [0.0; 3];
    for (slot, component) in result.iter_mut().zip(components) {
        *slot = component
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(invalid)?;
    }
    Ok(result)
}

/// Corpo coletado com a chave de ordem de pintura (tipo, id).
struct CollectedBody {
    rank: u8,
    id: String,
    body: SnapshotBody,
}

/// Mesmo erro de destino inseguro com código/pointer do chamador
/// (`render_capture` e `export_build` compartilham a escrita contida).
pub(super) fn artifact_path_unsafe_as(
    code: &str,
    pointer: &str,
    suggestion: &str,
    detail: &str,
) -> ToolError {
    ToolError::new(
        code,
        format!("Destino do artefato inseguro ({detail})."),
        Some(suggestion),
    )
    .pointer(pointer)
}

/// Garante os diretórios pais de `relative` dentro da raiz, recusando
/// symlink ou não-diretório em qualquer componente, e devolve o pai
/// canonicalizado contido na raiz.
pub(super) struct ArtifactDestination<'a> {
    pub code: &'a str,
    pub pointer: &'a str,
    pub suggestion: &'a str,
    pub executable: bool,
}

impl ArtifactDestination<'_> {
    fn unsafe_error(&self, detail: &str) -> ToolError {
        artifact_path_unsafe_as(self.code, self.pointer, self.suggestion, detail)
    }
}

const RENDER_DESTINATION: ArtifactDestination<'static> = ArtifactDestination {
    code: "RENDER_ARTIFACT_PATH_UNSAFE",
    pointer: "/project_path",
    suggestion:
        "Remova symlink/arquivo de artifacts/render ou aponte o projeto para dentro do workspace.",
    executable: false,
};

fn ensure_artifact_parent(
    root: &Path,
    relative: &str,
    destination: &ArtifactDestination<'_>,
) -> Result<PathBuf, ToolError> {
    let rel = Path::new(relative);
    if rel.as_os_str().is_empty()
        || relative.contains('\\')
        || rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(destination.unsafe_error("relativo sem '..'"));
    }
    let parent = rel
        .parent()
        .ok_or_else(|| destination.unsafe_error("sem diretório pai"))?;
    let mut cursor = root.to_path_buf();
    for component in parent.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(destination.unsafe_error("componente symlink"));
            }
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(destination.unsafe_error("componente não é diretório")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match fs::create_dir(&cursor) {
                    Ok(()) => {}
                    // Outro escritor criou no meio: revalida como dir
                    // regular antes de seguir (sem aceitar symlink).
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        let metadata = fs::symlink_metadata(&cursor).map_err(super::io_error)?;
                        if metadata.file_type().is_symlink() || !metadata.is_dir() {
                            return Err(destination.unsafe_error("componente symlink"));
                        }
                    }
                    Err(e) => return Err(super::io_error(e)),
                }
            }
            Err(e) => return Err(super::io_error(e)),
        }
    }
    let canonical = cursor.canonicalize().map_err(super::io_error)?;
    if !canonical.starts_with(root) {
        return Err(destination.unsafe_error("resolve para fora do projeto"));
    }
    Ok(canonical)
}

/// Identidade de arquivo no Unix: `(dev, ino)`. Distingue o
/// destino original de substituto concorrente com o mesmo
/// caminho/tipo (REV-005); modificação in-place mantém a
/// identidade e está fora do modelo single-writer.
type FileIdentity = (u64, u64);

fn file_identity(metadata: &fs::Metadata) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

fn path_identity(path: &Path) -> Option<FileIdentity> {
    fs::symlink_metadata(path)
        .ok()
        .and_then(|metadata| file_identity(&metadata))
}

/// Estado do alvo na preparação: existência + identidade do
/// original (Unix), revalidados antes de cada `rename`.
struct ArtifactTargetState {
    existed: bool,
    identity: Option<FileIdentity>,
}

/// Alvo existente só pode ser arquivo regular (captura/export
/// repetido); symlink/FIFO/dispositivo/diretório é recusado, nunca
/// seguido pelo rename. Devolve existência e identidade do alvo.
fn validate_artifact_target(
    target: &Path,
    destination: &ArtifactDestination<'_>,
) -> Result<ArtifactTargetState, ToolError> {
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(destination.unsafe_error("alvo não é arquivo regular"))
        }
        Ok(metadata) => Ok(ArtifactTargetState {
            existed: true,
            identity: file_identity(&metadata),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ArtifactTargetState {
            existed: false,
            identity: None,
        }),
        Err(e) => Err(super::io_error(e)),
    }
}

/// Artefato preparado para publicação: temporário completo no
/// mesmo diretório (escrito em blocos com deadline, sincronizado,
/// permissões aplicadas) e, no par transacional, backup por hard
/// link do original. Publicar é só `rename` após revalidar
/// contenção/alvo e a identidade (dev+ino) do destino original
/// registrada na preparação (REV-004/REV-005).
pub(super) struct PreparedArtifact<'a> {
    relative: String,
    parent: PathBuf,
    target: PathBuf,
    temp: PathBuf,
    backup: Option<PathBuf>,
    existed: bool,
    /// Identidade do destino original na preparação (Unix).
    original_identity: Option<FileIdentity>,
    /// Identidade do temporário criado por esta chamada: é o
    /// arquivo publicado pelo `rename` e o único que o rollback
    /// pode remover/substituir.
    temp_identity: Option<FileIdentity>,
    /// Identidade do backup criado por esta chamada.
    backup_identity: Option<FileIdentity>,
    destination: &'a ArtifactDestination<'a>,
}

impl PreparedArtifact<'_> {
    /// Remove `path` só se ele ainda é o arquivo de identidade
    /// registrada (arquivo concorrente que ocupou o caminho fica).
    /// Sem identidade (não-Unix), mantém o comportamento anterior.
    fn remove_if_identity(path: &Path, identity: Option<FileIdentity>) {
        if identity.is_none() || path_identity(path) == identity {
            let _ = fs::remove_file(path);
        }
    }

    /// Remove temporário e backup desta chamada sem tocar o alvo.
    /// Se o alvo foi substituído concorrentemente e o backup é a
    /// cópia de recuperação do original, ele é preservado e a
    /// nota devolvida nomeia o caminho para o erro.
    pub(super) fn discard(&self) -> Option<String> {
        Self::remove_if_identity(&self.temp, self.temp_identity);
        let backup = self.backup.as_ref()?;
        let recovery = self.backup_identity.is_some()
            && self.backup_identity == self.original_identity
            && path_identity(&self.target) != self.original_identity;
        if recovery {
            return Some(format!(
                "original de {} preservado em {}",
                self.relative,
                backup.display()
            ));
        }
        Self::remove_if_identity(backup, self.backup_identity);
        None
    }

    /// Limpeza após publicação bem-sucedida: backup não é mais
    /// necessário (removido só se ainda é o criado aqui).
    fn discard_after_success(&self) {
        Self::remove_if_identity(&self.temp, self.temp_identity);
        if let Some(backup) = &self.backup {
            Self::remove_if_identity(backup, self.backup_identity);
        }
    }

    /// Desfaz a publicação: restaura o original pelo backup ou
    /// remove o arquivo criado. Se o alvo já não é o arquivo
    /// publicado (substituído concorrentemente), o rollback é
    /// barrado para não sobrescrever/remover o arquivo
    /// concorrente e o backup é preservado e nomeado no erro,
    /// nunca apagado em silêncio.
    fn rollback(
        &self,
        rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let current = path_identity(&self.target);
        let substituted =
            self.temp_identity.is_some() && current.is_some() && current != self.temp_identity;
        if substituted {
            let recovery = match &self.backup {
                Some(backup) => format!("; original preservado em {}", backup.display()),
                None => String::new(),
            };
            return Err(format!(
                "rollback de {} barrado: destino substituído concorrentemente e preservado{recovery}",
                self.relative
            ));
        }
        match &self.backup {
            Some(backup) => {
                if self.backup_identity.is_some() && path_identity(backup) != self.backup_identity {
                    return Err(format!(
                        "rollback de {} barrado: backup substituído concorrentemente e preservado em {}",
                        self.relative,
                        backup.display()
                    ));
                }
                rename(backup, &self.target).map_err(|error| {
                    format!(
                        "rollback de {} falhou ({error}); original preservado em {}",
                        self.relative,
                        backup.display()
                    )
                })
            }
            None => match fs::remove_file(&self.target) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!(
                    "rollback de {} falhou ao remover arquivo criado: {error}",
                    self.relative
                )),
            },
        }
    }
}

/// Valida destino e prepara o temporário completo, sem publicar.
pub(super) fn prepare_artifact<'a>(
    root: &Path,
    relative: &str,
    bytes: &[u8],
    deadline: &Deadline,
    destination: &'a ArtifactDestination<'a>,
) -> Result<PreparedArtifact<'a>, ToolError> {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let parent = ensure_artifact_parent(root, relative, destination)?;
    let name = Path::new(relative)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| destination.unsafe_error("sem arquivo"))?;
    let target = parent.join(&name);
    let target_state = validate_artifact_target(&target, destination)?;
    // REV-003: temporário sempre com create_new (nunca trunca
    // arquivo preexistente, que pode ser asset do projeto plantado
    // no caminho previsível); em colisão, tenta nome único com
    // contador atômico até o teto de tentativas. Só o temp criado
    // por esta chamada é removido em falha.
    let pid = std::process::id();
    let mut created = None;
    for attempt in 0..128_u64 {
        let candidate = if attempt == 0 {
            parent.join(format!(".{name}.tmp-{pid}"))
        } else {
            let unique = NONCE.fetch_add(1, Ordering::Relaxed);
            parent.join(format!(".{name}.tmp-{pid}-{unique}"))
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                created = Some((candidate, file));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(super::io_error(error)),
        }
    }
    let (temp, mut file) = created.ok_or_else(|| {
        super::io_error(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "sem nome temporário livre após 128 tentativas",
        ))
    })?;
    let temp_identity = match file.metadata() {
        Ok(metadata) => file_identity(&metadata),
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(super::io_error(error));
        }
    };
    let prepared = PreparedArtifact {
        relative: relative.to_owned(),
        parent,
        target,
        temp: temp.clone(),
        backup: None,
        existed: target_state.existed,
        original_identity: target_state.identity,
        temp_identity,
        backup_identity: None,
        destination,
    };
    // Escrita em blocos com checkpoint de deadline entre eles e
    // imediatamente antes do sync_all (deadline vencido durante a
    // escrita não sincroniza nem renomeia: o temporário é removido).
    // Só sync_all e rename são unidades não-interrompíveis
    // (documentado no módulo).
    let mut result: Result<(), ToolError> = Ok(());
    for block in bytes.chunks(256 * 1024) {
        if let Err(error) = deadline.check() {
            result = Err(error);
            break;
        }
        if let Err(error) = file.write_all(block) {
            result = Err(super::io_error(error));
            break;
        }
    }
    let result = result
        .and_then(|()| deadline.check())
        .and_then(|()| file.sync_all().map_err(super::io_error));
    drop(file);
    let result = result.and_then(|()| {
        #[cfg(unix)]
        if destination.executable {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))
                .map_err(super::io_error)?;
        }
        Ok(())
    });
    if let Err(error) = result {
        let _ = prepared.discard();
        return Err(error);
    }
    Ok(prepared)
}

/// Cria o backup (hard link) do original, se o alvo existia. Hard
/// link falha se o nome já existe: nenhum arquivo preexistente é
/// truncado/substituído (REV-003); em colisão tenta nome único.
pub(super) fn prepare_artifact_backup(
    prepared: &mut PreparedArtifact<'_>,
) -> Result<(), ToolError> {
    if !prepared.existed {
        return Ok(());
    }
    // Não fazer backup de substituto concorrente: a identidade
    // registrada na preparação precisa ainda ser a do alvo.
    let state = validate_artifact_target(&prepared.target, prepared.destination)?;
    if !state.existed || state.identity != prepared.original_identity {
        return Err(prepared
            .destination
            .unsafe_error("destino substituído concorrentemente durante a preparação"));
    }
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let name = prepared
        .target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_owned());
    let pid = std::process::id();
    for attempt in 0..128_u64 {
        let backup = if attempt == 0 {
            prepared.parent.join(format!(".{name}.bak-{pid}"))
        } else {
            let unique = NONCE.fetch_add(1, Ordering::Relaxed);
            prepared.parent.join(format!(".{name}.bak-{pid}-{unique}"))
        };
        match fs::hard_link(&prepared.target, &backup) {
            Ok(()) => {
                prepared.backup_identity = path_identity(&backup);
                prepared.backup = Some(backup);
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(super::io_error(error)),
        }
    }
    Err(super::io_error(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "sem nome de backup livre após 128 tentativas",
    )))
}

/// Revalida contenção, alvo e identidade imediatamente antes do
/// `rename` (REV-005: destino que virou symlink/fora da raiz, que
/// apareceu/desapareceu ou que foi substituído por outro inode
/// não é renomeado; o temporário também precisa ainda ser o
/// criado aqui). Modificação in-place do mesmo inode não muda a
/// identidade e está fora do modelo single-writer.
fn revalidate_prepared(root: &Path, prepared: &PreparedArtifact<'_>) -> Result<(), ToolError> {
    let rechecked = ensure_artifact_parent(root, &prepared.relative, prepared.destination)?;
    if rechecked != prepared.parent {
        return Err(prepared
            .destination
            .unsafe_error("destino mudou durante a gravação"));
    }
    let state = validate_artifact_target(&prepared.target, prepared.destination)?;
    if state.existed != prepared.existed || state.identity != prepared.original_identity {
        return Err(prepared
            .destination
            .unsafe_error("destino substituído concorrentemente durante a gravação"));
    }
    if prepared.temp_identity.is_some() && path_identity(&prepared.temp) != prepared.temp_identity {
        return Err(prepared
            .destination
            .unsafe_error("temporário substituído concorrentemente durante a gravação"));
    }
    Ok(())
}

/// Grava o artefato via temporário no mesmo diretório + `rename`,
/// revalidando a contenção imediatamente antes do `rename` (mesma
/// postura da escrita do `scene_patch`).
pub(super) fn write_artifact(
    root: &Path,
    relative: &str,
    bytes: &[u8],
    deadline: &Deadline,
    destination: &ArtifactDestination<'_>,
) -> Result<(), ToolError> {
    let prepared = prepare_artifact(root, relative, bytes, deadline, destination)?;
    let result = deadline
        .check()
        .and_then(|()| revalidate_prepared(root, &prepared))
        .and_then(|()| fs::rename(&prepared.temp, &prepared.target).map_err(super::io_error));
    if result.is_err() {
        let _ = prepared.discard();
    }
    result
}

/// Um arquivo do par transacional de [`write_artifact_pair`].
pub(super) struct ArtifactWrite<'a> {
    pub relative: &'a str,
    pub bytes: &'a [u8],
    pub destination: &'a ArtifactDestination<'a>,
}

/// Publica o par preparado (primeiro, depois segundo). A
/// identidade de cada destino é revalidada imediatamente antes
/// do seu `rename` (REV-005): substituição concorrente — antes
/// da publicação ou entre os dois renames — aborta preservando o
/// arquivo concorrente. Qualquer falha (deadline, revalidação,
/// rename) faz rollback do primeiro pelo backup; backup que
/// virou cópia de recuperação do original (destino substituído
/// ou rollback barrado/falho) é preservado e nomeado no erro.
/// `rename` é injetável para os testes de falha/substituição
/// entre publicações.
pub(super) fn publish_artifact_pair(
    root: &Path,
    first: &PreparedArtifact<'_>,
    second: &PreparedArtifact<'_>,
    deadline: &Deadline,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), ToolError> {
    let mut result = (|| -> Result<(), ToolError> {
        deadline.check()?;
        revalidate_prepared(root, second)?;
        revalidate_prepared(root, first)?;
        rename(&first.temp, &first.target).map_err(super::io_error)?;
        // Antes do segundo rename, deadline e identidade do
        // segundo destino são revalidados de novo: substituição
        // entre os renames aborta e o rollback restaura o
        // primeiro original.
        let second_result = deadline
            .check()
            .and_then(|()| revalidate_prepared(root, second))
            .and_then(|()| rename(&second.temp, &second.target).map_err(super::io_error));
        if let Err(mut error) = second_result {
            if let Err(rollback_error) = first.rollback(rename) {
                error.message = format!("{}; {rollback_error}", error.message).into_boxed_str();
            }
            return Err(error);
        }
        Ok(())
    })();
    if result.is_ok() {
        first.discard_after_success();
        second.discard_after_success();
    } else {
        let mut notes = Vec::new();
        if let Some(note) = first.discard() {
            notes.push(note);
        }
        if let Some(note) = second.discard() {
            notes.push(note);
        }
        if let Err(error) = &mut result {
            for note in notes {
                if !error.message.contains(&note) {
                    error.message = format!("{}; {note}", error.message).into_boxed_str();
                }
            }
        }
    }
    result
}

/// Escreve o par transacionalmente (REV-004): valida os dois
/// destinos e prepara os dois temporários e backups antes de
/// publicar qualquer um; falha em qualquer etapa preserva a
/// versão anterior dos dois arquivos.
pub(super) fn write_artifact_pair(
    root: &Path,
    first: &ArtifactWrite<'_>,
    second: &ArtifactWrite<'_>,
    deadline: &Deadline,
) -> Result<(), ToolError> {
    // Validar os dois destinos antes de preparar/publicar: destino
    // diretório de um lado não pode custar o outro lado.
    for write in [first, second] {
        let parent = ensure_artifact_parent(root, write.relative, write.destination)?;
        let name = Path::new(write.relative)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| write.destination.unsafe_error("sem arquivo"))?;
        validate_artifact_target(&parent.join(name), write.destination)?;
    }
    let mut first_prepared = prepare_artifact(
        root,
        first.relative,
        first.bytes,
        deadline,
        first.destination,
    )?;
    let mut second_prepared = match prepare_artifact(
        root,
        second.relative,
        second.bytes,
        deadline,
        second.destination,
    ) {
        Ok(prepared) => prepared,
        Err(mut error) => {
            if let Some(note) = first_prepared.discard() {
                error.message = format!("{}; {note}", error.message).into_boxed_str();
            }
            return Err(error);
        }
    };
    let backups = prepare_artifact_backup(&mut first_prepared)
        .and_then(|()| prepare_artifact_backup(&mut second_prepared));
    if let Err(mut error) = backups {
        let notes: Vec<String> = [first_prepared.discard(), second_prepared.discard()]
            .into_iter()
            .flatten()
            .collect();
        for note in notes {
            error.message = format!("{}; {note}", error.message).into_boxed_str();
        }
        return Err(error);
    }
    publish_artifact_pair(
        root,
        &first_prepared,
        &second_prepared,
        deadline,
        &mut |from, to| fs::rename(from, to),
    )
}

/// Black-frame do frame produzido: luminância média abaixo do limiar
/// do gate visual, com warning estruturado (o PNG é gravado mesmo
/// assim). Separado para o limiar ser testável com frame sintético —
/// a paleta atual do raster (fundo azul-marinho) nunca cai abaixo dele.
fn black_frame_diagnostic(
    frame: &engine_render::Rgba8Frame,
    pass: &str,
    scene_path: &str,
) -> Option<Value> {
    if frame.mean_luma() >= BLACK_FRAME_MIN_MEAN_LUMA {
        return None;
    }
    Some(diagnostic(
        "RENDER_BLACK_FRAME",
        "warning",
        Some(scene_path),
        None,
        format!(
            "Frame {pass} com luminância média abaixo de {BLACK_FRAME_MIN_MEAN_LUMA} (black-frame)."
        ),
        "Verifique câmera/corpos da cena; o PNG foi gravado mesmo assim.",
        Some(json!({ "pass": pass })),
    ))
}

/// Intervalo de profundidade do pass `depth`: câmera em `+z`, logo
/// `depth_near_z = camera_z - near` e `depth_far_z = camera_z - far`.
/// Sem componente `camera` (warning já emitido), intervalo declarado
/// `camera_z ± VIEW_HEIGHT_METERS/2`. Componente presente com
/// `near`/`far` inválidos ou intervalo não-finito é erro estruturado,
/// nunca intervalo inventado em silêncio.
fn depth_interval(
    camera: &Value,
    camera_position: [f64; 3],
    scene_path: &str,
    camera_pointer: &str,
) -> Result<(f64, f64), ToolError> {
    let component = camera
        .get("components")
        .and_then(Value::as_array)
        .and_then(|components| {
            components
                .iter()
                .find(|c| c.get("type").and_then(Value::as_str) == Some("camera"))
        });
    let Some(component) = component else {
        let half = VIEW_HEIGHT_METERS / 2.0;
        let interval = (camera_position[2] + half, camera_position[2] - half);
        if interval.0.is_finite() && interval.1.is_finite() && interval.0 > interval.1 {
            return Ok(interval);
        }
        return Err(ToolError::new(
            "RENDER_INVALID_CAMERA",
            "Posição da câmera não define intervalo de profundidade finito.",
            Some("Use posição de câmera finita e componente camera com near/far válidos."),
        )
        .file(scene_path.to_owned())
        .pointer(camera_pointer.to_owned()));
    };
    let near = component.get("near").and_then(Value::as_f64);
    let far = component.get("far").and_then(Value::as_f64);
    let interval = match (near, far) {
        (Some(near), Some(far))
            if near.is_finite() && far.is_finite() && near > 0.0 && near < far =>
        {
            (camera_position[2] - near, camera_position[2] - far)
        }
        _ => (f64::NAN, f64::NAN),
    };
    if interval.0.is_finite() && interval.1.is_finite() && interval.0 > interval.1 {
        Ok(interval)
    } else {
        Err(ToolError::new(
            "RENDER_INVALID_CAMERA",
            "Componente camera sem near/far válidos para o pass depth.",
            Some("Declare 0 < near < far finitos no componente camera."),
        )
        .file(scene_path.to_owned())
        .pointer(camera_pointer.to_owned()))
    }
}

/// Teto de bytes do PNG antes da escrita (defesa final: o teto de
/// pixels já limita o encoder stored a ~33,6 MiB).
fn check_png_size(len: usize) -> Result<(), ToolError> {
    if len > MAX_PNG_BYTES {
        return Err(ToolError::new(
            "RENDER_CAPTURE_TOO_LARGE",
            format!("PNG de {len} bytes excede o teto de {MAX_PNG_BYTES}."),
            Some("Reduza a resolução pedida."),
        )
        .pointer("/resolution"));
    }
    Ok(())
}

/// Erro de timeout da chamada para cancelamento por checkpoint: reusa o
/// `check` do deadline (que já venceu); se ele ainda não venceu por
/// corrida de relógio, o timeout é reportado do mesmo jeito.
fn deadline_error(deadline: &Deadline) -> ToolError {
    match deadline.check() {
        Err(error) => error,
        Ok(()) => ToolError::new(
            "INTERNAL_TIMEOUT",
            "A chamada excedeu o deadline e foi cancelada durante a captura.",
            Some("Reduza a resolução ou aumente timeout_ms."),
        ),
    }
}

/// Especificação de malha coletada da cena (`mesh_renderer`).
struct MeshSpec {
    path: String,
    sha256: Option<String>,
    transform: AffineTransform,
    pointer: String,
    /// Seleção `engine:animation` da entidade (fatia 13 da #157);
    /// `None` = pose de repouso legada.
    animation: Option<MeshAnimation>,
    /// Índice da entidade na cena, p/ pointer do erro de seleção.
    entity_index: usize,
}

/// Diretório exclusivo por invocação para os shaders Slang.
#[cfg(feature = "vulkan")]
struct VulkanShaderTempDir(std::path::PathBuf);

#[cfg(feature = "vulkan")]
impl VulkanShaderTempDir {
    fn create(prefix: &str) -> std::io::Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        // create_dir é exclusivo/atômico: chamadas simultâneas nunca
        // compartilham arquivos; colisões residuais avançam o contador.
        for _ in 0..128 {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "não foi possível reservar diretório temporário exclusivo para shaders",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(feature = "vulkan")]
impl Drop for VulkanShaderTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Frame Vulkan PBR opt-in (fatia 19 da #169). Sem a feature
/// `vulkan`, ou sem vista perspectiva compatível, reprova
/// estruturado antes de publicar PNG — nunca cai para CPU.
#[cfg(feature = "vulkan")]
fn render_vulkan_pbr(
    draws: &[MeshDraw<'_>],
    view: Option<MeshPerspectiveView>,
    lights: &[MeshLight],
    scene_path: &str,
) -> Result<MeshRender, ToolError> {
    let view = view.ok_or_else(|| {
        ToolError::new(
            "RENDER_VULKAN_REQUIRES_PERSPECTIVE",
            "engine:render vulkan-pbr exige câmera perspectiva da cena ou câmera glTF perspectiva com far e aspecto do frame.",
            Some("Declare projection perspective com near/far ou volte o backend para cpu."),
        )
        .file(scene_path.to_owned())
        .pointer("/entities".to_owned())
    })?;
    let work = VulkanShaderTempDir::create("engine-mcp-vulkan-pbr").map_err(|error| {
        ToolError::new(
            "RENDER_MESH_FAILED",
            format!("Diretório temporário exclusivo de shaders inacessível: {error}."),
            None,
        )
        .file(scene_path.to_owned())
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
        .map_err(|error| {
            ToolError::new(
                "RENDER_MESH_FAILED",
                error.to_string(),
                Some("Corrija câmera/transform/mesh da cena ou o ambiente Vulkan/slangc."),
            )
            .file(scene_path.to_owned())
        })
}

#[cfg(not(feature = "vulkan"))]
fn render_vulkan_pbr(
    _draws: &[MeshDraw<'_>],
    _view: Option<MeshPerspectiveView>,
    _lights: &[MeshLight],
    scene_path: &str,
) -> Result<MeshRender, ToolError> {
    Err(ToolError::new(
        "RENDER_VULKAN_NOT_COMPILED",
        "engine:render vulkan-pbr pedido, mas este servidor MCP foi compilado sem a feature vulkan; nenhum PNG CPU foi substituído.",
        Some("Recompile com a feature vulkan ou declare backend cpu."),
    )
    .file(scene_path.to_owned())
    .pointer("/entities".to_owned()))
}

/// Erro estruturado de seleção de animação, com pointer da entidade.
fn animation_error(scene_path: &str, entity_index: usize, message: String) -> ToolError {
    ToolError::new(
        "RENDER_INVALID_ANIMATION",
        message,
        Some(
            "Declare extensions[\"engine:animation\"] = {\"index\": <u64>, \"time_seconds\": <finito >= 0>} numa entidade com mesh_renderer, com índice dentro das animations do asset.",
        ),
    )
    .file(scene_path.to_owned())
    .pointer(format!(
        "/entities/{entity_index}/extensions/engine:animation"
    ))
}

/// Quaternion `[x,y,z,w]` declarado, default identidade.
fn transform_rotation(
    entity: &Value,
    scene_path: &str,
    pointer: &str,
) -> Result<[f64; 4], ToolError> {
    let Some(value) = entity
        .get("transform")
        .and_then(|transform| transform.get("rotation"))
    else {
        return Ok([0.0, 0.0, 0.0, 1.0]);
    };
    let invalid = || {
        ToolError::new(
            "RENDER_INVALID_TRANSFORM",
            "transform.rotation deve ter quatro componentes finitas e não-nulas.",
            Some("Informe quaternion [x, y, z, w] finito e não-nulo."),
        )
        .file(scene_path.to_owned())
        .pointer(pointer.to_owned())
    };
    let components = value
        .as_array()
        .filter(|a| a.len() == 4)
        .ok_or_else(invalid)?;
    let mut result = [0.0; 4];
    for (slot, component) in result.iter_mut().zip(components) {
        *slot = component
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(invalid)?;
    }
    if result.iter().all(|v| *v == 0.0) {
        return Err(invalid());
    }
    Ok(result)
}

/// Lê asset contido na raiz: path válido, nenhum componente symlink,
/// arquivo regular canonicalizado dentro da raiz, leitura com teto.
fn read_contained_asset(root: &Path, relative: &str, cap: u64) -> Result<Vec<u8>, ToolError> {
    let missing = |code: &str, message: String| {
        ToolError::new(
            code,
            message,
            Some("Adicione o arquivo ao projeto, sem symlink, ou corrija a referência."),
        )
        .file(relative.to_owned())
    };
    if !is_valid_pak_path(relative) {
        return Err(missing(
            "RENDER_MESH_PATH_UNSAFE",
            format!("Mesh com path inválido/escapando do projeto: '{relative}'."),
        ));
    }
    let mut cursor = root.to_path_buf();
    for part in relative.split('/') {
        cursor.push(part);
        let metadata = fs::symlink_metadata(&cursor).map_err(|_| {
            missing(
                "RENDER_MESH_ASSET_MISSING",
                format!("Asset de mesh ausente no projeto: '{relative}'."),
            )
        })?;
        if metadata.file_type().is_symlink() {
            return Err(missing(
                "RENDER_MESH_PATH_UNSAFE",
                format!("Asset de mesh atravessa symlink: '{relative}'."),
            ));
        }
    }
    let metadata = fs::symlink_metadata(&cursor).map_err(super::io_error)?;
    if !metadata.is_file() {
        return Err(missing(
            "RENDER_MESH_ASSET_MISSING",
            format!("Asset de mesh não é arquivo regular: '{relative}'."),
        ));
    }
    let canonical = cursor.canonicalize().map_err(super::io_error)?;
    if !canonical.starts_with(root) {
        return Err(missing(
            "RENDER_MESH_PATH_UNSAFE",
            format!("Asset de mesh resolve para fora do projeto: '{relative}'."),
        ));
    }
    let file = fs::File::open(&canonical).map_err(super::io_error)?;
    let mut content = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut content)
        .map_err(super::io_error)?;
    if content.len() as u64 > cap {
        return Err(missing(
            "RENDER_MESH_ASSET_TOO_LARGE",
            format!("Asset de mesh '{relative}' excede o teto de {cap} bytes."),
        ));
    }
    Ok(content)
}

/// Normaliza `dir + uri` dentro do projeto; `None` se escapa.
fn join_project_path(dir: &str, uri: &str) -> Option<String> {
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

/// Toolchain honesta do importador: checksum do executável do
/// processo em fluxo (SHA-256 otimizado, sem carregar o binário),
/// cacheado por processo sob mutex para não hashear em duplicidade.
fn importer_toolchain() -> Result<ArtifactToolchain, ToolError> {
    static CACHE: std::sync::Mutex<Option<ArtifactToolchain>> = std::sync::Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(cached) = cache.as_ref() {
        return Ok(cached.clone());
    }
    let exe = std::env::current_exe().map_err(super::io_error)?;
    let mut file = fs::File::open(&exe).map_err(super::io_error)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(super::io_error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut checksum = String::from("sha256:");
    for byte in hasher.finalize() {
        use std::fmt::Write as _;
        let _ = write!(checksum, "{byte:02x}");
    }
    let toolchain = ArtifactToolchain {
        name: "engine-mcp".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        checksum,
    };
    *cache = Some(toolchain.clone());
    Ok(toolchain)
}

/// Importa as malhas distintas contidas no projeto; qualquer falha é
/// erro estruturado antes de publicar PNG.
fn import_meshes(
    root: &Path,
    specs: &[MeshSpec],
    deadline: &Deadline,
) -> Result<BTreeMap<String, ImportedAsset>, ToolError> {
    let importer = GltfImporter::new(importer_toolchain()?, "mcp-render-capture");
    let mut imported: BTreeMap<String, ImportedAsset> = BTreeMap::new();
    // Hash real por path: dedup reusa o import, nunca pula a
    // validação do sha256 declarado de cada referência.
    let mut actual_hashes: BTreeMap<String, String> = BTreeMap::new();
    for spec in specs {
        deadline.check()?;
        if let Some(actual) = actual_hashes.get(&spec.path) {
            if let Some(declared) = &spec.sha256 {
                if actual != declared {
                    return Err(ToolError::new(
                        "RENDER_MESH_HASH_MISMATCH",
                        format!("Mesh '{}' diverge do sha256 declarado na cena.", spec.path),
                        Some("Atualize o sha256 declarado ou restaure o asset."),
                    )
                    .file(spec.path.clone())
                    .pointer(spec.pointer.clone()));
                }
            }
            continue;
        }
        let bytes = read_contained_asset(root, &spec.path, 64 * 1024 * 1024)?;
        let actual = sha256_prefixed(&bytes);
        if let Some(declared) = &spec.sha256 {
            if actual != *declared {
                return Err(ToolError::new(
                    "RENDER_MESH_HASH_MISMATCH",
                    format!("Mesh '{}' diverge do sha256 declarado na cena.", spec.path),
                    Some("Atualize o sha256 declarado ou restaure o asset."),
                )
                .file(spec.path.clone())
                .pointer(spec.pointer.clone()));
            }
        }
        actual_hashes.insert(spec.path.clone(), actual);
        let dir = spec
            .path
            .rsplit_once('/')
            .map_or("", |(dir, _)| dir)
            .to_owned();
        let root_owned = root.to_path_buf();
        let resolver = move |uri: &str, limit: usize| -> Option<Vec<u8>> {
            let path = join_project_path(&dir, uri)?;
            let content =
                read_contained_asset(&root_owned, &path, limit.saturating_add(1) as u64).ok()?;
            Some(content)
        };
        let asset = importer
            .import(&spec.path, &bytes, &resolver)
            .map_err(|diagnostics| {
                let detail = diagnostics
                    .iter()
                    .map(|d| format!("{}: {}", d.code, d.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                ToolError::new(
                    "RENDER_MESH_ASSET_INVALID",
                    format!("Mesh '{}' inválido: {detail}", spec.path),
                    Some("Corrija o glTF/dependências contidas no projeto."),
                )
                .file(spec.path.clone())
                .pointer(spec.pointer.clone())
            })?;
        imported.insert(spec.path.clone(), asset);
    }
    Ok(imported)
}

pub(super) fn render_capture(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let started = Clock::now();
    // Deadline efetivo da captura: min(timeout_ms, 30 s, restante).
    let capped = deadline.capped(DEFAULT_TIMEOUT);
    let deadline = &capped;
    deadline.check()?;
    let (width, height) = parse_resolution(request)?;
    let project_path = request
        .get("project_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_INVALID_PROJECT_PATH", "project_path ausente.", None))?;
    let scene_id = request
        .get("scene_id")
        .and_then(Value::as_str)
        .ok_or_else(|| super::scene_not_found(""))?;
    let camera_entity = request
        .get("camera_entity")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolError::new("RENDER_CAMERA_NOT_FOUND", "camera_entity ausente.", None)
                .pointer("/camera_entity")
        })?;

    // Projeto inválido é erro de ferramenta, pelo mesmo caminho das
    // outras leituras: carrega/valida e devolve o primeiro diagnóstico
    // de erro antes de qualquer captura/escrita.
    let loaded = load_project(project_path, deadline)?;
    deadline.check()?;
    if let Some(d) = loaded
        .diagnostics
        .iter()
        .find(|d| d.severity == engine_ir::Severity::Error)
    {
        let mut error = ToolError::new(&d.code, &d.message, d.suggestion.as_deref());
        error.file = d.file.clone().map(String::into_boxed_str);
        error.line = d.line;
        error.json_pointer = d.json_pointer.clone().map(String::into_boxed_str);
        return Err(error);
    }
    let scene_path = loaded
        .project
        .manifest
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|scenes| {
            scenes
                .iter()
                .find(|scene| scene.get("id").and_then(Value::as_str) == Some(scene_id))
        })
        .and_then(|scene| scene.get("path").and_then(Value::as_str))
        .map(str::to_owned)
        .ok_or_else(|| super::scene_not_found(scene_id))?;
    let document = loaded.project.documents.get(&scene_path).ok_or_else(|| {
        ToolError::new(
            "SCENE_NOT_FOUND",
            format!("Documento de cena ausente: {scene_path}."),
            Some("Inclua o documento declarado no manifesto ou corrija o caminho."),
        )
        .file(scene_path.clone())
    })?;
    let entities = document
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ToolError::new("SCENE_DOCUMENT_INVALID", "Cena sem entities.", None)
                .file(scene_path.clone())
                .pointer("/entities")
        })?;
    if entities.len() > MAX_RENDER_ENTITIES {
        return Err(ToolError::new(
            "RENDER_SCENE_TOO_LARGE",
            format!(
                "{} entidades excedem o teto de {MAX_RENDER_ENTITIES} da captura.",
                entities.len()
            ),
            Some("Divida a cena em cenas menores."),
        )
        .pointer("/scene_id"));
    }

    // Hierarquia (fatia 6 da #143): mundo composto uma vez; inválida
    // só reprova quando mesh/câmera dependem dela (legado AABB intacto).
    let scene_model = Scene::from_entities(
        entities
            .iter()
            .filter_map(|e| serde_json::from_value::<Entity>(e.clone()).ok())
            .collect(),
    );

    // Backend declarado (fatia 19 da #169) sobre as entidades cruas:
    // malformado ou declarado em mais de uma entidade reprova antes
    // de qualquer captura, mesmo debug-only.
    let mut backend = RenderBackend::Cpu;
    let mut backend_entity: Option<usize> = None;
    for (entity_index, entity) in entities.iter().enumerate() {
        let declared = parse_render_backend(entity.get("extensions")).map_err(|error| {
            ToolError::new(
                "RENDER_INVALID_RENDER_BACKEND",
                format!("Seleção engine:render inválida: {error}."),
                Some("Declare extensions[\"engine:render\"] = {\"backend\": \"cpu\" | \"vulkan-pbr\"} em uma só entidade."),
            )
            .file(scene_path.clone())
            .pointer(format!("/entities/{entity_index}/extensions/engine:render"))
        })?;
        if let Some(declared) = declared {
            if let Some(first) = backend_entity {
                return Err(ToolError::new(
                    "RENDER_INVALID_RENDER_BACKEND",
                    format!(
                        "engine:render declarado nas entidades {first} e {entity_index}; declare em uma só."
                    ),
                    Some("Remova a declaração duplicada."),
                )
                .file(scene_path.clone())
                .pointer(format!("/entities/{entity_index}/extensions/engine:render")));
            }
            backend_entity = Some(entity_index);
            backend = declared;
        }
    }

    // Câmera: a entidade precisa existir na cena; o centro da vista é a
    // posição declarada dela. Sem componente camera é warning, não
    // silêncio — a vista continua ancorada na entidade nomeada.
    let mut diagnostics: Vec<Value> = Vec::new();
    let (camera_index, camera) = entities
        .iter()
        .enumerate()
        .find(|(_, entity)| entity.get("id").and_then(Value::as_str) == Some(camera_entity))
        .ok_or_else(|| {
            ToolError::new(
                "RENDER_CAMERA_NOT_FOUND",
                format!("camera_entity '{camera_entity}' não existe na cena '{scene_id}'."),
                Some("Use o id de uma entidade da cena, idealmente com componente camera."),
            )
            .file(scene_path.clone())
            .pointer("/camera_entity")
        })?;
    let camera_position = transform_vec3(
        camera,
        "position",
        [0.0, 0.0, 0.0],
        &scene_path,
        &format!("/entities/{camera_index}/transform/position"),
    )?;
    let camera_rotation = transform_rotation(
        camera,
        &scene_path,
        &format!("/entities/{camera_index}/transform/rotation"),
    )?;
    let camera_component = camera
        .get("components")
        .and_then(Value::as_array)
        .and_then(|components| {
            components
                .iter()
                .find(|c| c.get("type").and_then(Value::as_str) == Some("camera"))
        })
        .cloned();
    let has_camera_component = camera
        .get("components")
        .and_then(Value::as_array)
        .is_some_and(|components| {
            components
                .iter()
                .any(|c| c.get("type").and_then(Value::as_str) == Some("camera"))
        });
    if !has_camera_component {
        diagnostics.push(diagnostic(
            "RENDER_CAMERA_COMPONENT_MISSING",
            "warning",
            Some(&scene_path),
            Some("/camera_entity"),
            format!(
                "Entidade '{camera_entity}' não tem componente camera; a vista usa só a posição declarada dela."
            ),
            "Adicione um componente camera à entidade nomeada.",
            Some(json!({ "camera_entity": camera_entity })),
        ));
    }

    // Passes e frame: o que não tem produtor é diagnóstico estável.
    // Ordem pedida preservada, duplicata direta (schema exige únicos)
    // não produz imagem nem diagnóstico repetido.
    let passes: Vec<&str> = request
        .get("passes")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut supported: Vec<&str> = Vec::new();
    for pass in &passes {
        if *pass == "color" || DEBUG_PASSES.contains(pass) {
            if !supported.contains(pass) {
                supported.push(pass);
            }
        } else if UNSUPPORTED_PASSES.contains(pass) {
            if diagnostics
                .iter()
                .any(|d| d["details"]["pass"].as_str() == Some(pass))
            {
                continue;
            }
            diagnostics.push(diagnostic(
                "RENDER_PASS_NOT_SUPPORTED",
                "error",
                Some(&scene_path),
                Some("/passes"),
                format!(
                    "Pass '{pass}' não tem dado no snapshot CPU; nenhuma imagem foi gerada para ele."
                ),
                "Peça 'color', 'albedo', 'normal' ou 'depth'.",
                Some(json!({ "pass": pass })),
            ));
        } else {
            // Fora do enum do schema: o despacho já recusou; direto aqui
            // também não vira imagem nem descarte silencioso.
            if diagnostics
                .iter()
                .any(|d| d["details"]["pass"].as_str() == Some(pass))
            {
                continue;
            }
            diagnostics.push(diagnostic(
                "RENDER_PASS_NOT_SUPPORTED",
                "error",
                Some(&scene_path),
                Some("/passes"),
                format!("Pass '{pass}' desconhecido; nenhuma imagem foi gerada para ele."),
                "Use passes do contrato v1.",
                Some(json!({ "pass": pass })),
            ));
        }
    }
    let wants_color = supported.contains(&"color");
    let wants_debug = supported.iter().any(|pass| DEBUG_PASSES.contains(pass));
    let frame = request.get("frame").and_then(Value::as_u64).unwrap_or(0);
    if frame == 0 && wants_debug && u64::from(width) * u64::from(height) > MAX_DEBUG_PIXELS {
        return Err(resolution_error(
            "RENDER_RESOLUTION_TOO_LARGE",
            format!(
                "Resolução {width}x{height} com pass de debug excede o teto de {MAX_DEBUG_PIXELS} pixels."
            ),
        ));
    }
    if frame > 0 {
        diagnostics.push(diagnostic(
            "RENDER_FRAME_NOT_SUPPORTED",
            "error",
            Some(&scene_path),
            Some("/frame"),
            format!(
                "frame {frame} exige simulação; a captura CPU é da cena como declarada (frame 0). Nada foi capturado."
            ),
            "Peça frame 0 ou omita frame; avance a simulação com physics_step.",
            Some(json!({ "frame": frame })),
        ));
    }

    let mut images: Vec<Value> = Vec::new();
    let mut black_frame = true;
    if !supported.is_empty() && frame == 0 {
        // Corpos: rigid_body+shape, mesma conversão AABB do C1.
        let mut collected: Vec<CollectedBody> = Vec::new();
        let mut mesh_specs: Vec<MeshSpec> = Vec::new();
        let mut lights: Vec<MeshLight> = Vec::new();
        for entity in &scene_model.entities {
            for component in &entity.components {
                if let SceneComponent::Light {
                    kind,
                    color,
                    intensity,
                    range,
                    angle_deg,
                    cast_shadow,
                } = component
                {
                    let world =
                        scene_model
                            .world_transform(entity.id.as_str())
                            .ok_or_else(|| {
                                ToolError::new(
                                    "RENDER_HIERARCHY_INVALID",
                                    format!("Hierarquia da luz '{}' inválida.", entity.id.as_str()),
                                    Some("Corrija parent/transform."),
                                )
                                .file(scene_path.clone())
                            })?;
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
        for (entity_index, entity) in entities.iter().enumerate() {
            deadline.check()?;
            let id = entity.get("id").and_then(Value::as_str).unwrap_or_default();
            let components = entity
                .get("components")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            // Fatia 13 da #157: seleção declarativa validada antes de
            // qualquer PNG; malformada ou sem mesh_renderer reprova
            // fail-closed (nunca pose de repouso silenciosa).
            let animation = parse_animation_selection(entity.get("extensions"))
                .map_err(|error| {
                    animation_error(
                        &scene_path,
                        entity_index,
                        format!("Entidade '{id}': {error}."),
                    )
                })?
                .map(|selection| MeshAnimation {
                    index: usize::try_from(selection.index).unwrap_or(usize::MAX),
                    time_seconds: selection.time_seconds,
                });
            if animation.is_some()
                && !components
                    .iter()
                    .any(|c| c.get("type").and_then(Value::as_str) == Some("mesh_renderer"))
            {
                return Err(animation_error(
                    &scene_path,
                    entity_index,
                    format!(
                        "Entidade '{id}' declara engine:animation sem mesh_renderer; não há asset para amostrar."
                    ),
                ));
            }
            for (component_index, component) in components.iter().enumerate() {
                if component.get("type").and_then(Value::as_str) != Some("mesh_renderer") {
                    continue;
                }
                let pointer = format!("/entities/{entity_index}/components/{component_index}");
                let mesh = component.get("mesh");
                let Some(path) = mesh.and_then(|m| m.get("path")).and_then(Value::as_str) else {
                    return Err(ToolError::new(
                        "RENDER_INVALID_ENTITY",
                        format!("Entidade '{id}' tem mesh_renderer sem mesh.path."),
                        Some("Declare mesh.path relativo ao projeto."),
                    )
                    .file(scene_path.clone())
                    .pointer(pointer));
                };
                mesh_specs.push(MeshSpec {
                    path: path.to_owned(),
                    sha256: mesh
                        .and_then(|m| m.get("sha256"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    transform: scene_model.world_transform(id).ok_or_else(|| ToolError::new("RENDER_HIERARCHY_INVALID", format!("Hierarquia da entidade '{id}' inválida (ciclo, pai ausente ou transform inválido)."), Some("Corrija parent/transform dos ancestrais.")).file(scene_path.clone()).pointer(format!("/entities/{entity_index}/parent")))?,
                    pointer,
                    animation,
                    entity_index,
                });
            }
            for (component_index, component) in components.iter().enumerate() {
                if component.get("type").and_then(Value::as_str) != Some("rigid_body") {
                    continue;
                }
                let component_pointer =
                    format!("/entities/{entity_index}/components/{component_index}");
                let Some(shape) = component.get("shape").filter(|v| !v.is_null()) else {
                    return Err(ToolError::new(
                        "RENDER_INVALID_ENTITY",
                        format!("Entidade '{id}' tem rigid_body sem shape."),
                        Some("Declare shape box/sphere/capsule no rigid_body."),
                    )
                    .file(scene_path.clone())
                    .pointer(component_pointer));
                };
                let (half, _, _) = shape_half_extents(shape, id).map_err(|error| {
                    ToolError::new(
                        "RENDER_INVALID_ENTITY",
                        error.message.to_string(),
                        Some("Informe dimensões positivas e finitas para o shape."),
                    )
                    .file(scene_path.clone())
                    .pointer(format!("{component_pointer}/shape"))
                })?;
                let Some(half) = half else {
                    diagnostics.push(diagnostic(
                        "RENDER_SHAPE_UNSUPPORTED",
                        "warning",
                        Some(&scene_path),
                        Some(&format!("{component_pointer}/shape")),
                        format!(
                            "Entidade '{id}' tem shape mesh sem extensão AABB; não é desenhada no raster CPU."
                        ),
                        "Use shape box/sphere/capsule para a entidade aparecer na captura.",
                        Some(json!({ "entity_id": id })),
                    ));
                    continue;
                };
                let position = transform_vec3(
                    entity,
                    "position",
                    [0.0, 0.0, 0.0],
                    &scene_path,
                    &format!("/entities/{entity_index}/transform/position"),
                )?;
                let scale = transform_vec3(
                    entity,
                    "scale",
                    [1.0, 1.0, 1.0],
                    &scene_path,
                    &format!("/entities/{entity_index}/transform/scale"),
                )?;
                let half_extents = [
                    half.x * scale[0].abs(),
                    half.y * scale[1].abs(),
                    half.z * scale[2].abs(),
                ];
                if !half_extents.iter().all(|v| v.is_finite()) {
                    return Err(ToolError::new(
                        "RENDER_INVALID_ENTITY",
                        format!("Entidade '{id}' com extensão não-finita após scale."),
                        Some("Reduza shape/scale para valores finitos."),
                    )
                    .file(scene_path.clone())
                    .pointer(format!("/entities/{entity_index}/transform/scale")));
                }
                let (rank, kind) = match component.get("body_type").and_then(Value::as_str) {
                    Some("static") => (0, SnapshotBodyKind::Static),
                    // Cinemático se move sem ser simulado: cor de dinâmico,
                    // pintado entre estático e dinâmico.
                    Some("kinematic") => (1, SnapshotBodyKind::Dynamic),
                    _ => (2, SnapshotBodyKind::Dynamic),
                };
                collected.push(CollectedBody {
                    rank,
                    id: id.to_owned(),
                    body: SnapshotBody {
                        position,
                        half_extents,
                        kind,
                    },
                });
            }
        }
        collected.sort_by(|a, b| a.rank.cmp(&b.rank).then_with(|| a.id.cmp(&b.id)));
        // Color legado e produtor de debug são varreduras separadas.
        let scans = u64::from(wants_color && mesh_specs.is_empty()) + u64::from(wants_debug);
        let work = u64::from(width) * u64::from(height) * (collected.len() as u64).max(1) * scans;
        if work > MAX_RASTER_WORK {
            return Err(ToolError::new(
                "RENDER_SCENE_TOO_LARGE",
                format!(
                    "Trabalho de raster de {work} pixel-corpos excede o teto de {MAX_RASTER_WORK}."
                ),
                Some("Reduza a resolução ou o número de corpos da cena."),
            )
            .pointer("/resolution"));
        }

        // Fatia 5 da #141: com mesh_renderer, `color` é o frame PBR
        // das malhas; corpos/debug seguem AABB com diagnóstico.
        let mut mesh_color = None;
        if backend == RenderBackend::VulkanPbr && wants_color && mesh_specs.is_empty() {
            return Err(ToolError::new(
                "RENDER_VULKAN_REQUIRES_MESH",
                "engine:render vulkan-pbr exige ao menos um mesh_renderer no pass color.",
                Some("Declare mesh_renderer ou volte o backend para cpu."),
            )
            .file(scene_path.clone())
            .pointer("/entities".to_owned()));
        }
        if !mesh_specs.is_empty() {
            if wants_debug {
                diagnostics.push(diagnostic(
                    "RENDER_MESH_NOT_IN_DEBUG_PASSES",
                    "warning",
                    Some(&scene_path),
                    Some("/passes"),
                    "Passes de debug desta fatia mostram só corpos AABB; malhas glTF entram no pass color.".to_owned(),
                    "Peça color para ver as malhas; debug de mesh é fatia seguinte.",
                    None,
                ));
            }
            // Com seleção de animação declarada, o asset é importado
            // e o índice conferido mesmo em debug-only: índice fora
            // reprova antes de publicar qualquer PNG (fatia 13).
            let has_animation = mesh_specs.iter().any(|spec| spec.animation.is_some());
            let imported = if wants_color || has_animation {
                let imported = import_meshes(&loaded.root, &mesh_specs, deadline)?;
                deadline.check()?;
                for spec in &mesh_specs {
                    if let Some(animation) = spec.animation {
                        let asset = &imported[&spec.path];
                        if animation.index >= asset.animations.len() || asset.nodes.is_empty() {
                            return Err(animation_error(
                                &scene_path,
                                spec.entity_index,
                                format!(
                                    "engine:animation index {} fora do asset '{}' ({} animações).",
                                    animation.index,
                                    spec.path,
                                    asset.animations.len()
                                ),
                            ));
                        }
                    }
                }
                Some(imported)
            } else {
                None
            };
            if wants_color {
                if !collected.is_empty() {
                    diagnostics.push(diagnostic(
                        "RENDER_BODIES_NOT_IN_MESH_COLOR",
                        "warning",
                        Some(&scene_path),
                        Some("/passes"),
                        "Com mesh_renderer, o pass color é o frame PBR das malhas; corpos AABB ficam fora dele nesta fatia.".to_owned(),
                        "Use passes de debug para os corpos ou aguarde composição com depth comum.",
                        None,
                    ));
                }
                // wants_color sempre importa acima.
                let imported = imported.unwrap_or_default();
                let draws: Vec<MeshDraw<'_>> = mesh_specs
                    .iter()
                    .map(|spec| MeshDraw {
                        asset: &imported[&spec.path],
                        transform: spec.transform,
                        animation: spec.animation,
                    })
                    .collect();
                // Fatia 16 da #163: luzes KHR_lights_punctual
                // alcançáveis somam às da cena, diagnóstico explícito,
                // teto fail-closed sem PNG parcial.
                let mut gltf_light_count = 0_usize;
                for (index, draw) in draws.iter().enumerate() {
                    let resolved = asset_lights(index, draw).map_err(|error| {
                        ToolError::new(
                            "RENDER_INVALID_LIGHT",
                            format!("Luz glTF do draw {index} inválida: {error}."),
                            Some("Corrija luzes/pose do asset glTF."),
                        )
                        .file(scene_path.clone())
                        .pointer("/entities".to_owned())
                    })?;
                    gltf_light_count += resolved.len();
                    if lights.len() + resolved.len() > MAX_MESH_LIGHTS {
                        return Err(ToolError::new(
                            "RENDER_INVALID_LIGHT",
                            format!(
                                "Total de luzes ({} cena + {} glTF) excede o teto de {MAX_MESH_LIGHTS}.",
                                lights.len(),
                                resolved.len()
                            ),
                            Some("Reduza luzes da cena ou do asset."),
                        )
                        .file(scene_path.clone())
                        .pointer("/entities".to_owned()));
                    }
                    lights.extend(resolved);
                }
                if gltf_light_count > 0 {
                    diagnostics.push(diagnostic(
                        "RENDER_GLTF_LIGHTS_USED",
                        "info",
                        Some(&scene_path),
                        Some("/entities"),
                        format!(
                            "{gltf_light_count} luz(es) glTF KHR_lights_punctual somada(s) às luzes da cena no pass color."
                        ),
                        "Remova as luzes do asset ou declare-as na cena para controlar pela cena.",
                        Some(json!({ "gltf_light_count": gltf_light_count })),
                    ));
                }
                let projection = camera_component
                    .as_ref()
                    .and_then(|c| c.get("projection"))
                    .and_then(Value::as_str);
                // Câmera com pai: pose de mundo obrigatória, sem
                // fallback silencioso para a pose local. Sem pai,
                // pose local declarada (legado).
                let (camera_position, camera_rotation) = if camera
                    .get("parent")
                    .is_some_and(|p| !p.is_null())
                {
                    let hierarchy_error = || {
                        ToolError::new(
                                "RENDER_HIERARCHY_INVALID",
                                format!("Hierarquia da câmera '{camera_entity}' inválida (ciclo, pai ausente ou transform inválido)."),
                                Some("Corrija parent/transform dos ancestrais da câmera."),
                            )
                            .file(scene_path.clone())
                            .pointer(format!("/entities/{camera_index}/parent"))
                    };
                    (
                        scene_model
                            .world_transform(camera_entity)
                            .map(|w| w.transform_point([0.0, 0.0, 0.0]))
                            .ok_or_else(hierarchy_error)?,
                        scene_model
                            .world_rotation(camera_entity)
                            .ok_or_else(hierarchy_error)?,
                    )
                } else {
                    (camera_position, camera_rotation)
                };
                // Fatia 15 da #161: sem componente camera, câmera
                // glTF alcançável do asset da própria entidade.
                let gltf_camera = if has_camera_component {
                    None
                } else if let Some(index) = mesh_specs
                    .iter()
                    .position(|spec| spec.entity_index == camera_index)
                {
                    match asset_camera_view(index, &draws[index], width, height) {
                        Ok(view) => view,
                        Err(error) => {
                            return Err(ToolError::new(
                                "RENDER_INVALID_CAMERA",
                                format!("Câmera glTF de '{camera_entity}' inválida: {error}."),
                                Some("Corrija câmeras/pose do asset glTF."),
                            )
                            .file(scene_path.clone())
                            .pointer(format!("/entities/{camera_index}/components")));
                        }
                    }
                } else {
                    None
                };
                if gltf_camera.is_some() {
                    diagnostics.retain(|d| d["code"] != "RENDER_CAMERA_COMPONENT_MISSING");
                    diagnostics.push(diagnostic(
                        "RENDER_GLTF_CAMERA_USED",
                        "info",
                        Some(&scene_path),
                        Some("/camera_entity"),
                        format!(
                            "Entidade '{camera_entity}' sem componente camera; pass color usa a câmera glTF alcançável do asset dela."
                        ),
                        "Declare um componente camera para controlar a vista pela cena.",
                        Some(json!({ "camera_entity": camera_entity })),
                    ));
                }
                let rendered = if backend == RenderBackend::VulkanPbr {
                    let view = match (projection, gltf_camera) {
                        (_, Some(view)) => view.perspective_view(),
                        (Some("perspective"), None) => {
                            let component = camera_component.as_ref();
                            let near = component
                                .and_then(|c| c.get("near"))
                                .and_then(Value::as_f64);
                            let far = component.and_then(|c| c.get("far")).and_then(Value::as_f64);
                            match (near, far) {
                                (Some(near), Some(far)) => Some(MeshPerspectiveView {
                                    width,
                                    height,
                                    fov_deg: component
                                        .and_then(|c| c.get("fov_deg"))
                                        .and_then(Value::as_f64)
                                        .unwrap_or(60.0),
                                    near,
                                    far,
                                    camera_position,
                                    camera_rotation,
                                }),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    deadline.check()?;
                    let rendered = render_vulkan_pbr(&draws, view, &lights, &scene_path)?;
                    diagnostics.push(diagnostic(
                        "RENDER_VULKAN_PBR_USED",
                        "info",
                        Some(&scene_path),
                        Some("/entities"),
                        "Pass color renderizado no backend Vulkan PBR (engine:render vulkan-pbr)."
                            .to_owned(),
                        "Remova engine:render ou declare backend cpu para o raster CPU legado.",
                        Some(json!({ "backend": "vulkan-pbr" })),
                    ));
                    rendered
                } else {
                    match (projection, gltf_camera) {
                        (_, Some(view)) => render_meshes_camera_view(&draws, view, &lights),
                        (Some("perspective"), None) => {
                            let component = camera_component.as_ref().ok_or_else(|| {
                                ToolError::new(
                                    "RENDER_INVALID_CAMERA",
                                    "Câmera perspectiva ausente.",
                                    None,
                                )
                            })?;
                            let near = component.get("near").and_then(Value::as_f64);
                            let far = component.get("far").and_then(Value::as_f64);
                            let (Some(near), Some(far)) = (near, far) else {
                                return Err(ToolError::new(
                                    "RENDER_INVALID_CAMERA",
                                    "Câmera perspectiva sem near/far para render de mesh.",
                                    Some("Declare 0 < near < far finitos no componente camera."),
                                )
                                .file(scene_path.clone())
                                .pointer(format!("/entities/{camera_index}/components")));
                            };
                            render_meshes_perspective_with_lights(
                                &draws,
                                MeshPerspectiveView {
                                    width,
                                    height,
                                    fov_deg: component
                                        .get("fov_deg")
                                        .and_then(Value::as_f64)
                                        .unwrap_or(60.0),
                                    near,
                                    far,
                                    camera_position,
                                    camera_rotation,
                                },
                                &lights,
                            )
                        }
                        (_, None) => {
                            let ortho_size = camera_component
                                .as_ref()
                                .and_then(|c| c.get("ortho_size"))
                                .and_then(Value::as_f64)
                                .filter(|v| v.is_finite() && *v > 0.0);
                            render_meshes_ortho_with_lights(
                                &draws,
                                MeshView {
                                    view: OrthoView {
                                        width,
                                        height,
                                        pixels_per_meter: f64::from(height)
                                            / ortho_size.unwrap_or(VIEW_HEIGHT_METERS),
                                        center: [0.0, 0.0],
                                    },
                                    camera_position,
                                    camera_rotation,
                                },
                                &lights,
                            )
                        }
                    }
                    .map_err(|error| {
                        ToolError::new(
                            "RENDER_MESH_FAILED",
                            error.to_string(),
                            Some("Corrija câmera/transform/mesh da cena."),
                        )
                        .file(scene_path.clone())
                    })?
                };
                deadline.check()?;
                for warning in rendered.warnings {
                    diagnostics.push(diagnostic(
                        "RENDER_MESH_WARNING",
                        "warning",
                        Some(&scene_path),
                        None,
                        warning,
                        "Veja docs/architecture/08-assets-gltf.md.",
                        None,
                    ));
                }
                mesh_color = Some(rendered.frame);
            }
        }
        let bodies: Vec<SnapshotBody> = collected.into_iter().map(|c| c.body).collect();
        let view = OrthoView {
            width,
            height,
            pixels_per_meter: f64::from(height) / VIEW_HEIGHT_METERS,
            center: [camera_position[0], camera_position[1]],
        };
        // Frames produzidos na ordem pedida. `color` vem do raster
        // legado; debug, do produtor com depth test. Nenhum PNG é
        // publicado antes de todos os frames pedidos existirem.
        let mut frames: Vec<(&str, engine_render::Rgba8Frame)> = Vec::new();
        let mut debug_albedo = None;
        let mut debug_normal = None;
        let mut debug_depth = None;
        for pass in &supported {
            deadline.check()?;
            let frame_image = if *pass == "color" && mesh_color.is_some() {
                mesh_color.take().ok_or_else(|| {
                    ToolError::new("RENDER_RASTER_FAILED", "Frame de mesh ausente.", None)
                })?
            } else if *pass == "color" {
                match rasterize_ortho_cancellable(&bodies, view, &mut || deadline.check().is_ok()) {
                    Ok(frame) => frame,
                    Err(RasterError::Cancelled) => return Err(deadline_error(deadline)),
                    Err(error) => {
                        return Err(ToolError::new(
                            "RENDER_RASTER_FAILED",
                            error.to_string(),
                            Some("Reporte como bug do servidor MCP se a cena é válida."),
                        ))
                    }
                }
            } else {
                if debug_albedo.is_none() {
                    // Intervalo estrito só quando depth é pedido;
                    // albedo/normal não dependem de near/far.
                    let (depth_near_z, depth_far_z) = if supported.contains(&"depth") {
                        depth_interval(
                            camera,
                            camera_position,
                            &scene_path,
                            &format!("/entities/{camera_index}/components"),
                        )?
                    } else {
                        (1.0, 0.0)
                    };
                    let produced = match rasterize_debug_ortho_cancellable(
                        &bodies,
                        CpuDebugView {
                            view,
                            depth_near_z,
                            depth_far_z,
                        },
                        &mut || deadline.check().is_ok(),
                    ) {
                        Ok(frames) => frames,
                        Err(RasterError::Cancelled) => return Err(deadline_error(deadline)),
                        Err(error) => {
                            return Err(ToolError::new(
                                "RENDER_RASTER_FAILED",
                                error.to_string(),
                                Some("Reporte como bug do servidor MCP se a cena é válida."),
                            ))
                        }
                    };
                    debug_albedo = Some(produced.albedo);
                    debug_normal = Some(produced.normal);
                    debug_depth = Some(produced.depth);
                }
                let slot = match *pass {
                    "albedo" => &mut debug_albedo,
                    "normal" => &mut debug_normal,
                    _ => &mut debug_depth,
                };
                slot.take().ok_or_else(|| {
                    ToolError::new("RENDER_RASTER_FAILED", "Pass de debug ausente.", None)
                })?
            };
            frames.push((pass, frame_image));
        }
        drop(debug_albedo);
        drop(debug_normal);
        drop(debug_depth);
        deadline.check()?;
        // black_frame: color tem precedência; sem color, albedo.
        // Normal/depth sozinhos não fingem sucesso (true).
        for (pass, frame_image) in &frames {
            if *pass == "color" || (!wants_color && *pass == "albedo") {
                if let Some(warning) = black_frame_diagnostic(frame_image, pass, &scene_path) {
                    black_frame = true;
                    diagnostics.push(warning);
                } else {
                    black_frame = false;
                }
                break;
            }
        }
        struct ProducedImage<'a> {
            pass: &'a str,
            relative: String,
            alias: String,
            sha256: String,
            png: Vec<u8>,
        }
        let mut produced: Vec<ProducedImage<'_>> = Vec::new();
        for (pass, frame_image) in &frames {
            let png = match encode_png_cancellable(frame_image, &mut || deadline.check().is_ok()) {
                Ok(png) => png,
                Err(PngError::Cancelled) => return Err(deadline_error(deadline)),
                Err(error) => {
                    return Err(ToolError::new(
                        "RENDER_ENCODE_FAILED",
                        error.to_string(),
                        Some("Reporte como bug do servidor MCP se a cena é válida."),
                    ))
                }
            };
            check_png_size(png.len())?;
            deadline.check()?;
            let sha256 = sha256_prefixed(&png);
            let short = sha256
                .strip_prefix("sha256:")
                .map(|hex| &hex[..16])
                .unwrap_or_default();
            produced.push(ProducedImage {
                pass,
                relative: format!("artifacts/render/{scene_id}-{pass}-{short}.png"),
                alias: format!("artifacts/render/{scene_id}-{pass}.png"),
                sha256,
                png,
            });
        }
        // Aliases estáveis de todos os passes ANTES dos artefatos por
        // conteúdo (#97): falha/deadline entre publicações deixa os
        // aliases já com a captura atual e artefatos ausentes — o
        // regression_diff compara alias novo (reprova cena mudada),
        // nunca aprova captura antiga.
        for image in &produced {
            write_artifact(
                &loaded.root,
                &image.alias,
                &image.png,
                deadline,
                &RENDER_DESTINATION,
            )?;
            deadline.check()?;
        }
        for image in &produced {
            write_artifact(
                &loaded.root,
                &image.relative,
                &image.png,
                deadline,
                &RENDER_DESTINATION,
            )?;
            deadline.check()?;
            images.push(json!({
                "pass": image.pass,
                "path": image.relative,
                "sha256": image.sha256,
                "width": width,
                "height": height,
            }));
        }
    }

    Ok(json!({
        "images": images,
        "render_ms": started.elapsed().as_secs_f64() * 1000.0,
        "black_frame": black_frame,
        "diagnostics": diagnostics,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[cfg(feature = "vulkan")]
    #[test]
    fn vulkan_shader_temp_dirs_are_unique_under_concurrency_and_cleaned() {
        let workers: Vec<_> = (0..16)
            .map(|_| {
                std::thread::spawn(|| {
                    VulkanShaderTempDir::create("engine-mcp-test")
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
            "cada captura precisa de diretório próprio"
        );
        assert!(paths.iter().all(|path| path.is_dir()));
        drop(dirs);
        assert!(
            paths.iter().all(|path| !path.exists()),
            "diretórios devem ser removidos no drop"
        );
    }

    static NONCE: AtomicUsize = AtomicUsize::new(0);

    const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.5,8.0]},"components":[{"type":"camera","projection":"perspective","fov_deg":60.0,"near":0.1,"far":100.0,"main":true}]},{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,0.5,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;

    struct Fixture {
        dir: String,
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
            let dir = format!(".mcp-render-test-{}-{nonce}", std::process::id());
            let root = PathBuf::from(&dir);
            assert!(fs::create_dir_all(root.join("scenes")).is_ok());
            assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
            assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
            Self { dir, root }
        }

        fn request(&self, extra: Value) -> Value {
            let mut request = json!({
                "contract_version": 1,
                "project_path": self.dir,
                "scene_id": "main_hall",
                "camera_entity": "main_camera",
                "resolution": { "width": 128, "height": 96 },
                "passes": ["color"],
                "seed": 42,
            });
            if let (Some(base), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
                for (key, value) in extra {
                    base.insert(key.clone(), value.clone());
                }
            }
            request
        }

        fn capture(&self, extra: Value) -> Result<Value, ToolError> {
            render_capture(&self.request(extra), &Deadline::from_request(&json!({})))
        }
    }

    fn codes(response: &Value) -> Vec<&str> {
        response["diagnostics"]
            .as_array()
            .map(|items| items.iter().filter_map(|d| d["code"].as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn capture_is_deterministic_and_artifact_matches_hash() {
        let fixture = Fixture::new();
        let first = fixture.capture(json!({})).unwrap_or(Value::Null);
        let second = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(first["black_frame"], false, "{first}");
        assert_eq!(first["diagnostics"], json!([]));
        assert!(first["render_ms"].as_f64().is_some_and(|ms| ms >= 0.0));
        let image = &first["images"][0];
        assert_eq!(image["pass"], "color");
        assert_eq!(image["width"], 128);
        assert_eq!(image["height"], 96);
        // Determinismo: mesma cena+resolução ⇒ mesmo caminho e hash.
        assert_eq!(image["path"], second["images"][0]["path"]);
        assert_eq!(image["sha256"], second["images"][0]["sha256"]);
        let path = image["path"].as_str().unwrap_or_default();
        assert!(
            path.starts_with("artifacts/render/main_hall-color-") && path.ends_with(".png"),
            "{path}"
        );
        let bytes = fs::read(fixture.root.join(path)).unwrap_or_default();
        assert_eq!(
            sha256_prefixed(&bytes),
            image["sha256"].as_str().unwrap_or_default()
        );
        // Alias estável da cena (#97) com os mesmos bytes.
        let alias_bytes =
            fs::read(fixture.root.join("artifacts/render/main_hall-color.png")).unwrap_or_default();
        assert_eq!(alias_bytes, bytes);
        let decoded = engine_render::decode_png(&bytes);
        assert!(decoded.is_ok());
        if let Ok(frame) = decoded {
            assert_eq!((frame.width, frame.height), (128, 96));
            assert!(frame.mean_luma() >= BLACK_FRAME_MIN_MEAN_LUMA);
        }
        // Resolução diferente ⇒ PNG e caminho diferentes.
        let other = fixture
            .capture(json!({ "resolution": { "width": 64, "height": 64 } }))
            .unwrap_or(Value::Null);
        assert_ne!(other["images"][0]["sha256"], image["sha256"]);
        assert_ne!(other["images"][0]["path"], image["path"]);
    }

    #[test]
    fn debug_passes_capture_and_unsupported_are_diagnostics_not_fake_images() {
        let fixture = Fixture::new();
        // Só passes de debug: imagens reais na ordem pedida, sem
        // diagnóstico; sem color/albedo, black_frame não finge sucesso.
        let value = fixture
            .capture(json!({ "passes": ["normal", "depth"] }))
            .unwrap_or(Value::Null);
        let images = value["images"].as_array().cloned().unwrap_or_default();
        assert_eq!(images.len(), 2, "{value}");
        assert_eq!(images[0]["pass"], "normal");
        assert_eq!(images[1]["pass"], "depth");
        assert_eq!(value["black_frame"], true);
        assert_eq!(codes(&value), Vec::<&str>::new());
        for image in &images {
            let pass = image["pass"].as_str().unwrap_or_default();
            let path = image["path"].as_str().unwrap_or_default();
            assert!(
                path.starts_with(&format!("artifacts/render/main_hall-{pass}-"))
                    && path.ends_with(".png"),
                "{path}"
            );
            let bytes = fs::read(fixture.root.join(path)).unwrap_or_default();
            assert_eq!(
                sha256_prefixed(&bytes),
                image["sha256"].as_str().unwrap_or_default()
            );
            // Alias estável do pass com os mesmos bytes.
            let alias = fs::read(
                fixture
                    .root
                    .join(format!("artifacts/render/main_hall-{pass}.png")),
            )
            .unwrap_or_default();
            assert_eq!(alias, bytes);
            let decoded = engine_render::decode_png(&bytes);
            assert!(decoded.is_ok());
            if let Ok(frame) = decoded {
                assert_eq!((frame.width, frame.height), (128, 96));
                let center = ((48 * 128 + 64) * 4) as usize;
                if pass == "normal" {
                    assert_eq!(&frame.pixels[center..center + 4], &[128, 128, 255, 255]);
                } else {
                    // Hero em z=0, câmera z=8 near=0.1 far=100: cinza
                    // perto do fundo, mas corpo desenhado (não preto).
                    assert!(
                        frame.pixels[center] > 0,
                        "{:?}",
                        &frame.pixels[center..center + 4]
                    );
                    assert_eq!(frame.pixels[center], frame.pixels[center + 1]);
                }
            }
        }

        // color + albedo + motion: captura os dois com produtor e
        // diagnostica só o sem dado; color legado inalterado.
        let value = fixture
            .capture(json!({ "passes": ["color", "albedo", "motion"] }))
            .unwrap_or(Value::Null);
        let images = value["images"].as_array().cloned().unwrap_or_default();
        assert_eq!(images.len(), 2, "{value}");
        assert_eq!(images[0]["pass"], "color");
        assert_eq!(images[1]["pass"], "albedo");
        assert_eq!(value["black_frame"], false);
        assert_eq!(codes(&value), ["RENDER_PASS_NOT_SUPPORTED"]);
        assert_eq!(value["diagnostics"][0]["details"]["pass"], "motion");
        let color_only = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(
            images[0]["sha256"], color_only["images"][0]["sha256"],
            "pedir debug junto não muda o color legado"
        );

        // Só albedo: black_frame avalia o albedo.
        let value = fixture
            .capture(json!({ "passes": ["albedo"] }))
            .unwrap_or(Value::Null);
        assert_eq!(value["images"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["black_frame"], false);

        // frame > 0 não é fingido com a cena declarada.
        let value = fixture
            .capture(json!({ "frame": 12 }))
            .unwrap_or(Value::Null);
        assert_eq!(value["images"], json!([]));
        assert_eq!(value["black_frame"], true);
        assert_eq!(codes(&value), ["RENDER_FRAME_NOT_SUPPORTED"]);
    }

    #[test]
    fn debug_pixel_cap_and_depth_interval_fail_closed() {
        let fixture = Fixture::new();
        // 2048x2048 passa no teto color, mas excede o teto debug.
        let error = fixture
            .capture(json!({
                "passes": ["depth"],
                "resolution": { "width": 2048, "height": 2048 }
            }))
            .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_RESOLUTION_TOO_LARGE".to_owned())
        );
        // Intervalo derivado da câmera e fallback sem componente.
        let camera = json!({ "components": [
            { "type": "camera", "near": 0.1, "far": 100.0 }
        ]});
        assert_eq!(
            depth_interval(&camera, [0.0, 0.5, 8.0], "s", "/c").ok(),
            Some((7.9, -92.0))
        );
        assert_eq!(
            depth_interval(&json!({ "components": [] }), [0.0, 0.0, 8.0], "s", "/c").ok(),
            Some((13.0, 3.0))
        );
        for invalid in [
            json!({ "components": [{ "type": "camera", "near": 100.0, "far": 0.1 }] }),
            json!({ "components": [{ "type": "camera", "near": 0.0, "far": 100.0 }] }),
            json!({ "components": [{ "type": "camera" }] }),
        ] {
            let error = depth_interval(&invalid, [0.0, 0.0, 8.0], "s", "/c").err();
            assert_eq!(
                error.map(|e| e.code.to_string()),
                Some("RENDER_INVALID_CAMERA".to_owned()),
                "{invalid}"
            );
        }
    }

    #[test]
    fn missing_camera_and_scene_are_stable_tool_errors() {
        let fixture = Fixture::new();
        let error = fixture.capture(json!({ "camera_entity": "nope" })).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_CAMERA_NOT_FOUND")
        );
        assert_eq!(
            error.as_ref().and_then(|e| e.json_pointer.as_deref()),
            Some("/camera_entity")
        );
        let error = fixture.capture(json!({ "scene_id": "nope" })).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("SCENE_NOT_FOUND".to_owned())
        );
        assert!(!fixture.root.join("artifacts").exists());
    }

    #[test]
    fn resolution_caps_fail_before_loading() {
        let fixture = Fixture::new();
        for resolution in [
            json!({ "width": 4097, "height": 10 }),
            json!({ "width": 4096, "height": 4096 }),
            json!({ "width": 10, "height": 3000 }),
        ] {
            // 10x3000 cabe nos tetos: não entra no laço de erro abaixo.
            if resolution["width"] == 10 {
                continue;
            }
            let error = fixture.capture(json!({ "resolution": resolution })).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("RENDER_RESOLUTION_TOO_LARGE"),
                "{resolution}"
            );
            assert_eq!(
                error.as_ref().and_then(|e| e.json_pointer.as_deref()),
                Some("/resolution")
            );
        }
        let error = fixture
            .capture(json!({ "resolution": { "width": 0, "height": 10 } }))
            .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_INVALID_RESOLUTION".to_owned())
        );
        // No teto exato de pixels a resolução é aceita pelo parse.
        assert!(matches!(
            parse_resolution(&json!({ "resolution": { "width": 4096, "height": 2048 } })),
            Ok((4096, 2048))
        ));
    }

    #[test]
    fn artifact_traversal_and_symlink_are_refused() {
        let fixture = Fixture::new();
        let deadline = Deadline::from_request(&json!({}));
        let root = fixture.root.canonicalize().unwrap_or_default();
        for relative in [
            "../escape.png",
            "artifacts/../../escape.png",
            "/tmp/escape.png",
        ] {
            let error =
                write_artifact(&root, relative, b"png", &deadline, &RENDER_DESTINATION).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("RENDER_ARTIFACT_PATH_UNSAFE"),
                "{relative}"
            );
        }
        // artifacts/render como symlink para fora: captura recusa e o
        // diretório externo continua vazio.
        #[cfg(unix)]
        {
            let outside = std::env::temp_dir()
                .join(format!("engine-mcp-render-outside-{}", std::process::id()));
            let _ = fs::remove_dir_all(&outside);
            assert!(fs::create_dir_all(&outside).is_ok());
            assert!(fs::create_dir_all(fixture.root.join("artifacts")).is_ok());
            assert!(
                std::os::unix::fs::symlink(&outside, fixture.root.join("artifacts/render")).is_ok()
            );
            let error = fixture.capture(json!({})).err();
            assert_eq!(
                error.map(|e| e.code.to_string()),
                Some("RENDER_ARTIFACT_PATH_UNSAFE".to_owned())
            );
            assert_eq!(
                fs::read_dir(&outside)
                    .map(|entries| entries.count())
                    .unwrap_or(usize::MAX),
                0,
                "nada pode ser gravado fora do projeto"
            );
            let _ = fs::remove_dir_all(&outside);
        }
    }

    /// JPEG baseline 16x16 verde sólido (0,200,0), qualidade 95
    /// (mesmo fixture de `crates/assets/tests/textures.rs`).
    fn jpeg_green_bytes() -> Vec<u8> {
        let text = concat!(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAIBAQEBAQIBAQECAgICAgQDAgICAgUEBAMEBgUGBgYFBgYGBwkIBgcJBwYGCAsICQoKCgoKBggLDA",
            "sKDAkKCgr/2wBDAQICAgICAgUDAwUKBwYHCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgr/wAARCAAQ",
            "ABADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhBy",
            "JxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKT",
            "lJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAA",
            "AAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRom",
            "JygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExc",
            "bHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDk6KKK/wA9z/K8/9k="
        );
        let value = |byte: u8| -> u32 {
            match byte {
                b'A'..=b'Z' => u32::from(byte - b'A'),
                b'a'..=b'z' => u32::from(byte - b'a') + 26,
                b'0'..=b'9' => u32::from(byte - b'0') + 52,
                b'+' => 62,
                b'/' => 63,
                _ => 0,
            }
        };
        let bytes: Vec<u8> = text.bytes().filter(|b| *b != b'=').collect();
        let mut out = Vec::new();
        for chunk in bytes.chunks(4) {
            let mut acc = 0u32;
            for (i, b) in chunk.iter().enumerate() {
                acc |= value(*b) << (18 - 6 * i);
            }
            out.push((acc >> 16) as u8);
            if chunk.len() > 2 {
                out.push((acc >> 8) as u8);
            }
            if chunk.len() > 3 {
                out.push(acc as u8);
            }
        }
        out
    }

    fn write_quad_mesh(fixture: &Fixture) {
        let mut bin = Vec::new();
        for position in [
            [-0.5f32, -0.5, 0.0],
            [0.5, -0.5, 0.0],
            [0.5, 0.5, 0.0],
            [-0.5, 0.5, 0.0],
        ] {
            for component in position {
                bin.extend_from_slice(&component.to_le_bytes());
            }
        }
        for _ in 0..4 {
            for component in [0.0f32, 0.0, 1.0] {
                bin.extend_from_slice(&component.to_le_bytes());
            }
        }
        for index in [0u16, 1, 2, 0, 2, 3] {
            bin.extend_from_slice(&index.to_le_bytes());
        }
        let gltf = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}},"indices":2,"material":0}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}}]}}"#,
            bin.len()
        );
        assert!(fs::create_dir_all(fixture.root.join("assets")).is_ok());
        assert!(fs::create_dir_all(fixture.root.join("materials")).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.bin"), bin).is_ok());
        assert!(fs::write(
            fixture.root.join("materials/hero.material.json"),
            r#"{"schema_version":1,"material":{"id":"hero","name":"Hero"},"shading_model":"pbr_metallic_roughness","base_color":[1.0,0.0,0.0,1.0],"metallic":0.0,"roughness":0.9}"#
        )
        .is_ok());
    }

    fn write_skinned_quad_mesh(fixture: &Fixture) {
        write_quad_mesh(fixture);
        let mut bin = fs::read(fixture.root.join("assets/hero.bin")).unwrap_or_default();
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        bin.extend_from_slice(&[0u8; 16]);
        for _ in 0..4 {
            for component in [1.0f32, 0.0, 0.0, 0.0] {
                bin.extend_from_slice(&component.to_le_bytes());
            }
        }
        for component in [
            1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ] {
            bin.extend_from_slice(&component.to_le_bytes());
        }
        let gltf = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],"nodes":[{{"mesh":0,"skin":0}},{{"translation":[0.75,0.0,0.0]}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"JOINTS_0":3,"WEIGHTS_0":4}},"indices":2,"material":0}}]}}],"skins":[{{"joints":[1],"skeleton":1,"inverseBindMatrices":5}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}},{{"buffer":0,"byteOffset":108,"byteLength":16}},{{"buffer":0,"byteOffset":124,"byteLength":64}},{{"buffer":0,"byteOffset":188,"byteLength":64}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}},{{"bufferView":3,"componentType":5121,"count":4,"type":"VEC4"}},{{"bufferView":4,"componentType":5126,"count":4,"type":"VEC4"}},{{"bufferView":5,"componentType":5126,"count":1,"type":"MAT4"}}]}}"#,
            bin.len()
        );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.bin"), bin).is_ok());
    }

    /// Quad skinned da fatia 12 + animação 0: junta (nó 1) translada
    /// x de +0.75 (t=0, igual ao repouso) até -0.75 (t=1), LINEAR.
    fn write_animated_skinned_quad_mesh(fixture: &Fixture) {
        write_skinned_quad_mesh(fixture);
        let mut bin = fs::read(fixture.root.join("assets/hero.bin")).unwrap_or_default();
        // offsets: tempos 252/8, translações 260/24 (bin skinned = 252).
        for component in [0.0f32, 1.0] {
            bin.extend_from_slice(&component.to_le_bytes());
        }
        for component in [0.75f32, 0.0, 0.0, -0.75, 0.0, 0.0] {
            bin.extend_from_slice(&component.to_le_bytes());
        }
        let gltf = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],"nodes":[{{"mesh":0,"skin":0}},{{"translation":[0.75,0.0,0.0]}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"JOINTS_0":3,"WEIGHTS_0":4}},"indices":2,"material":0}}]}}],"skins":[{{"joints":[1],"skeleton":1,"inverseBindMatrices":5}}],"animations":[{{"channels":[{{"sampler":0,"target":{{"node":1,"path":"translation"}}}}],"samplers":[{{"input":6,"output":7,"interpolation":"LINEAR"}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}},{{"buffer":0,"byteOffset":108,"byteLength":16}},{{"buffer":0,"byteOffset":124,"byteLength":64}},{{"buffer":0,"byteOffset":188,"byteLength":64}},{{"buffer":0,"byteOffset":252,"byteLength":8}},{{"buffer":0,"byteOffset":260,"byteLength":24}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}},{{"bufferView":3,"componentType":5121,"count":4,"type":"VEC4"}},{{"bufferView":4,"componentType":5126,"count":4,"type":"VEC4"}},{{"bufferView":5,"componentType":5126,"count":1,"type":"MAT4"}},{{"bufferView":6,"componentType":5126,"count":2,"type":"SCALAR"}},{{"bufferView":7,"componentType":5126,"count":2,"type":"VEC3"}}]}}"#,
            bin.len()
        );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.bin"), bin).is_ok());
    }

    #[test]
    fn mesh_renderer_color_draws_gltf_deterministically() {
        // Fatia 5 da #141: color é o frame PBR da malha real.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"perspective","fov_deg":60.0,"near":0.1,"far":100.0,"main":true}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[4.0,4.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]},{"id":"hero2","transform":{"position":[2.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let first = fixture.capture(json!({})).unwrap_or(Value::Null);
        let second = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(first["images"].as_array().map(Vec::len), Some(1), "{first}");
        assert_eq!(first["black_frame"], false, "{first}");
        assert_eq!(first["images"][0]["sha256"], second["images"][0]["sha256"]);
        assert!(
            !codes(&first).contains(&"RENDER_ENTITY_NOT_DRAWN"),
            "{first}"
        );
        // Debug explícito: mesh fora dos passes AABB.
        let debug = fixture
            .capture(json!({ "passes": ["color", "albedo"] }))
            .unwrap_or(Value::Null);
        assert!(
            codes(&debug).contains(&"RENDER_MESH_NOT_IN_DEBUG_PASSES"),
            "{debug}"
        );
    }

    #[test]
    fn render_backend_extension_opt_in_vulkan_pbr() {
        // Fatia 19 da #169: engine:render seleciona o backend do color.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene_with = |projection: &str, backend: &str| {
            format!(
                r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{{"id":"main_camera","transform":{{"position":[0.0,0.0,8.0]}},"components":[{{"type":"camera","projection":"{projection}","fov_deg":60.0,"ortho_size":4.0,"near":0.1,"far":100.0,"main":true}}]}},{{"id":"hero","transform":{{"position":[0.0,0.0,0.0],"scale":[4.0,4.0,1.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf"}},"material":"materials/hero.material.json"}}],"extensions":{{"engine:render":{{"backend":"{backend}"}}}}}}]}}"#
            )
        };
        let write_scene = |scene: &str| {
            assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        };
        // cpu explícito captura como o legado, sem diagnóstico Vulkan.
        write_scene(&scene_with("perspective", "cpu"));
        let cpu = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(cpu["images"].as_array().map(Vec::len), Some(1), "{cpu}");
        assert!(!codes(&cpu).contains(&"RENDER_VULKAN_PBR_USED"), "{cpu}");
        // Malformado reprova antes de publicar PNG novo.
        write_scene(&scene_with("perspective", "gpu"));
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_INVALID_RENDER_BACKEND")
        );
        // Duas declarações reprovam; vulkan-pbr sem mesh também.
        let duplicate = scene_with("perspective", "cpu").replace(
            r#""main":true}]"#,
            r#""main":true}],"extensions":{"engine:render":{"backend":"cpu"}}"#,
        );
        write_scene(&duplicate);
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_INVALID_RENDER_BACKEND")
        );
        write_scene(&SCENE.replace(
            r#"{"id":"hero","transform""#,
            r#"{"id":"hero","extensions":{"engine:render":{"backend":"vulkan-pbr"}},"transform""#,
        ));
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_VULKAN_REQUIRES_MESH")
        );
        // Ortográfica + vulkan-pbr: sem feature / sem perspectiva.
        write_scene(&scene_with("orthographic", "vulkan-pbr"));
        let error = fixture.capture(json!({})).err();
        #[cfg(not(feature = "vulkan"))]
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_VULKAN_NOT_COMPILED")
        );
        #[cfg(feature = "vulkan")]
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_VULKAN_REQUIRES_PERSPECTIVE")
        );
        // Perspectiva + vulkan-pbr.
        write_scene(&scene_with("perspective", "vulkan-pbr"));
        #[cfg(not(feature = "vulkan"))]
        {
            let error = fixture.capture(json!({})).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("RENDER_VULKAN_NOT_COMPILED")
            );
        }
        #[cfg(feature = "vulkan")]
        {
            if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
                println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida");
                return;
            }
            let first = fixture.capture(json!({})).unwrap_or(Value::Null);
            let second = fixture.capture(json!({})).unwrap_or(Value::Null);
            assert_eq!(first["black_frame"], false, "{first}");
            assert!(codes(&first).contains(&"RENDER_VULKAN_PBR_USED"), "{first}");
            assert_eq!(
                first["images"][0]["sha256"], second["images"][0]["sha256"],
                "determinismo no driver"
            );
        }
    }

    #[test]
    fn mesh_node_rotation_and_scale_transform_capture() {
        // Translação, rotação Z=90° e escala X=2 devem ser compostas no nó pai.
        // Sem rotação OU escala, o pixel alto amostrado abaixo fica no fundo.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let gltf = fs::read_to_string(fixture.root.join("assets/hero.gltf"))
            .unwrap_or_default()
            .replace(
                r#""nodes":[{"mesh":0}]"#,
                r#""nodes":[{"translation":[0.75,0.0,0.0],"rotation":[0.0,0.0,0.7071067811865475,0.7071067811865476],"scale":[2.0,1.0,1.0],"children":[1]},{"mesh":0}]"#,
            );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let first = fixture.capture(json!({})).unwrap_or(Value::Null);
        let second = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(first["images"][0]["sha256"], second["images"][0]["sha256"]);
        let path = first["images"][0]["path"].as_str().unwrap_or_default();
        let bytes = fs::read(fixture.root.join(path)).unwrap_or_default();
        let frame = engine_render::decode_png(&bytes).unwrap_or_else(|_| std::process::abort());
        assert_eq!((frame.width, frame.height), (128, 96));
        let center = ((48 * 128) + 64) * 4;
        assert_eq!(
            &frame.pixels[center..center + 4],
            &[16, 24, 40, 255],
            "centro livre: quad deslocado pelo nó"
        );
        let rotated_and_scaled = ((10 * 128) + 100) * 4;
        let px = &frame.pixels[rotated_and_scaled..rotated_and_scaled + 4];
        assert!(
            px[0] > 100 && px[0] > px[1],
            "quad vermelho no extremo vertical após rotação+escala: {px:?}"
        );
    }

    #[test]
    fn mesh_skinning_rest_pose_transforms_capture() {
        let fixture = Fixture::new();
        write_skinned_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let first = fixture.capture(json!({})).unwrap_or(Value::Null);
        let second = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(first["images"][0]["sha256"], second["images"][0]["sha256"]);
        let path = first["images"][0]["path"].as_str().unwrap_or_default();
        let bytes = fs::read(fixture.root.join(path)).unwrap_or_default();
        let frame = engine_render::decode_png(&bytes).unwrap_or_else(|_| std::process::abort());
        assert_eq!((frame.width, frame.height), (128, 96));
        let center = ((48 * 128) + 64) * 4;
        assert_eq!(
            &frame.pixels[center..center + 4],
            &[16, 24, 40, 255],
            "centro livre: skinning deslocou o quad"
        );
        let skinned = ((48 * 128) + 100) * 4;
        let px = &frame.pixels[skinned..skinned + 4];
        assert!(
            px[0] > 100 && px[0] > px[1],
            "quad vermelho deslocado pela junta: {px:?}"
        );
    }

    #[test]
    fn animation_extension_samples_time_and_legacy_is_untouched() {
        // Fatia 13 da #157: sem extensão, pose de repouso legada;
        // engine:animation amostra em time_seconds no frame 0.
        let fixture = Fixture::new();
        write_animated_skinned_quad_mesh(&fixture);
        let scene_with = |extensions: &str| {
            format!(
                r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{{"id":"main_camera","transform":{{"position":[0.0,0.0,8.0]}},"components":[{{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}}]}},{{"id":"hero","transform":{{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf"}},"material":"materials/hero.material.json"}}]{extensions}}}]}}"#
            )
        };
        let capture_hash = |extensions: &str| {
            assert!(fs::write(
                fixture.root.join("scenes/main.scene.json"),
                scene_with(extensions)
            )
            .is_ok());
            let value = fixture.capture(json!({})).unwrap_or(Value::Null);
            assert_eq!(value["black_frame"], false, "{value}");
            value["images"][0]["sha256"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        let legacy = capture_hash("");
        // Outra extensão e extensions vazia: frame legado byte a byte.
        assert_eq!(capture_hash(r#","extensions":{"test:tag":1}"#), legacy);
        assert_eq!(capture_hash(r#","extensions":{}"#), legacy);
        // Default time_seconds=0: pose de t=0, igual ao repouso aqui.
        assert_eq!(
            capture_hash(r#","extensions":{"engine:animation":{"index":0}}"#),
            legacy
        );
        // t=1 desloca a junta para o outro lado: frame diferente,
        // repetição idêntica e quad vermelho à esquerda.
        let animated =
            capture_hash(r#","extensions":{"engine:animation":{"index":0,"time_seconds":1.0}}"#);
        assert_ne!(animated, legacy);
        assert_eq!(
            capture_hash(r#","extensions":{"engine:animation":{"index":0,"time_seconds":1.0}}"#),
            animated
        );
        let bytes =
            fs::read(fixture.root.join("artifacts/render/main_hall-color.png")).unwrap_or_default();
        let frame = engine_render::decode_png(&bytes).unwrap_or_else(|_| std::process::abort());
        let left = ((48 * 128) + 28) * 4;
        let px = &frame.pixels[left..left + 4];
        assert!(
            px[0] > 100 && px[0] > px[1],
            "quad vermelho deslocado pela animação: {px:?}"
        );
        let right = ((48 * 128) + 100) * 4;
        assert_eq!(
            &frame.pixels[right..right + 4],
            &[16, 24, 40, 255],
            "lado do repouso livre em t=1"
        );
    }

    #[test]
    fn invalid_animation_extension_fails_closed_without_publishing() {
        let fixture = Fixture::new();
        write_animated_skinned_quad_mesh(&fixture);
        let scene_with = |extensions: &str| {
            format!(
                r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{{"id":"main_camera","transform":{{"position":[0.0,0.0,8.0]}},"components":[{{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}}]}},{{"id":"hero","transform":{{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf"}},"material":"materials/hero.material.json"}}],"extensions":{{"engine:animation":{extensions}}}}}]}}"#
            )
        };
        for invalid in [
            "0",
            "{}",
            r#"{"index":-1}"#,
            r#"{"index":1.0}"#,
            r#"{"index":0,"time_seconds":-1.0}"#,
            r#"{"index":0,"time_seconds":"1"}"#,
            r#"{"index":0,"loop":true}"#,
            // Índice fora do asset (só há a animação 0).
            r#"{"index":1}"#,
            r#"{"index":18446744073709551615}"#,
        ] {
            assert!(fs::write(
                fixture.root.join("scenes/main.scene.json"),
                scene_with(invalid)
            )
            .is_ok());
            let error = fixture.capture(json!({})).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("RENDER_INVALID_ANIMATION"),
                "{invalid}"
            );
            assert_eq!(
                error.as_ref().and_then(|e| e.json_pointer.as_deref()),
                Some("/entities/1/extensions/engine:animation"),
                "{invalid}"
            );
            assert!(
                !fixture
                    .root
                    .join("artifacts/render/main_hall-color.png")
                    .exists(),
                "sem PNG parcial: {invalid}"
            );
        }
        // Seleção em entidade sem mesh_renderer também reprova.
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","components":[],"extensions":{"engine:animation":{"index":0}}}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("RENDER_INVALID_ANIMATION")
        );
        assert_eq!(
            error.as_ref().and_then(|e| e.json_pointer.as_deref()),
            Some("/entities/1/extensions/engine:animation")
        );
        // Debug-only com índice fora também reprova (sem PNG debug).
        assert!(fs::write(
            fixture.root.join("scenes/main.scene.json"),
            scene_with(r#"{"index":9}"#)
        )
        .is_ok());
        let error = fixture.capture(json!({ "passes": ["albedo"] })).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_INVALID_ANIMATION".to_owned())
        );
        assert!(!fixture
            .root
            .join("artifacts/render/main_hall-albedo.png")
            .exists());
    }

    #[test]
    fn undrawn_entities_warn_and_capture_still_succeeds() {
        // Shape mesh segue sem extensão; mesh_renderer válido desenha
        // e corpos ficam fora do color com diagnóstico (fatia 5).
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[]},{"id":"statue","transform":{"position":[1.0,0.0,0.0],"scale":[4.0,4.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]},{"id":"ghost","transform":{"position":[-1.0,0.0,0.0]},"components":[{"type":"rigid_body","body_type":"kinematic","shape":{"kind":"mesh","mesh":{"path":"assets/ghost.gltf"}}}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,1.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"box","size":[1.0,1.0,1.0]}}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["images"].as_array().map(Vec::len), Some(1), "{value}");
        assert_eq!(
            codes(&value),
            [
                "RENDER_CAMERA_COMPONENT_MISSING",
                "RENDER_SHAPE_UNSUPPORTED",
                "RENDER_BODIES_NOT_IN_MESH_COLOR"
            ]
        );
    }

    #[test]
    fn gltf_camera_used_when_camera_entity_has_no_camera_component() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let gltf = fs::read_to_string(fixture.root.join("assets/hero.gltf"))
            .unwrap_or_default()
            .replace(r#""scenes":[{"nodes":[0]}]"#, r#""scenes":[{"nodes":[0,1]}]"#)
            .replace(
                r#""nodes":[{"mesh":0}]"#,
                r#""nodes":[{"mesh":0},{"camera":0,"translation":[0.0,0.0,4.0]}],"cameras":[{"type":"perspective","perspective":{"yfov":1.0471975511965976,"znear":0.1}}]"#,
            );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture
            .capture(json!({ "camera_entity": "hero" }))
            .unwrap_or(Value::Null);
        assert_eq!(value["black_frame"], false, "{value}");
        assert_eq!(codes(&value), ["RENDER_GLTF_CAMERA_USED"], "{value}");
        let again = fixture
            .capture(json!({ "camera_entity": "hero" }))
            .unwrap_or(Value::Null);
        assert_eq!(
            value["images"][0]["sha256"], again["images"][0]["sha256"],
            "hash determinístico via câmera glTF"
        );
    }

    #[test]
    fn gltf_lights_sum_into_color_with_diagnostic() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let gltf = fs::read_to_string(fixture.root.join("assets/hero.gltf"))
            .unwrap_or_default()
            .replace(
                r#""asset":{"version":"2.0"}"#,
                r#""asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"directional","intensity":2.0}]}}"#,
            )
            .replace(r#""scenes":[{"nodes":[0]}]"#, r#""scenes":[{"nodes":[0,1]}]"#)
            .replace(
                r#""nodes":[{"mesh":0}]"#,
                r#""nodes":[{"mesh":0},{"extensions":{"KHR_lights_punctual":{"light":0}}}]"#,
            );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["black_frame"], false, "{value}");
        assert!(
            codes(&value).contains(&"RENDER_GLTF_LIGHTS_USED"),
            "{value}"
        );
        let again = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["images"][0]["sha256"], again["images"][0]["sha256"]);
    }

    #[test]
    fn mesh_ortho_hash_mismatch_and_invalid_camera_fail_closed() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let ortho = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), ortho).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["black_frame"], false, "{value}");

        let bad_hash = ortho.replace(
            r#""path":"assets/hero.gltf""#,
            r#""path":"assets/hero.gltf","sha256":"sha256:0000000000000000000000000000000000000000000000000000000000000000""#,
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), bad_hash).is_ok());
        assert_eq!(
            fixture.capture(json!({})).err().map(|e| e.code.to_string()),
            Some("RENDER_MESH_HASH_MISMATCH".to_owned())
        );

        let bad_camera = ortho
            .replace(r#""near":0.1,"far":100.0"#, r#""near":100.0,"far":0.1"#)
            .replace("orthographic", "perspective");
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), bad_camera).is_ok());
        assert_eq!(
            fixture.capture(json!({})).err().map(|e| e.code.to_string()),
            Some("IR_SCHEMA_VIOLATION".to_owned())
        );
    }

    #[test]
    fn duplicate_mesh_with_divergent_hash_fails_closed_without_publishing() {
        // Dedup por path não pode pular o sha256 declarado da
        // segunda referência ao mesmo arquivo.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let correct =
            sha256_prefixed(&fs::read(fixture.root.join("assets/hero.gltf")).unwrap_or_default());
        let scene = format!(
            r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{{"id":"main_camera","transform":{{"position":[0.0,0.0,8.0]}},"components":[{{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}}]}},{{"id":"hero","transform":{{"position":[0.0,0.0,0.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf","sha256":"{correct}"}},"material":"materials/hero.material.json"}}]}},{{"id":"hero2","transform":{{"position":[2.0,0.0,0.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf","sha256":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}},"material":"materials/hero.material.json"}}]}}]}}"#
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        assert_eq!(
            fixture.capture(json!({})).err().map(|e| e.code.to_string()),
            Some("RENDER_MESH_HASH_MISMATCH".to_owned())
        );
        assert!(!fixture
            .root
            .join("artifacts/render/main_hall-color.png")
            .exists());
    }

    #[cfg(unix)]
    #[test]
    fn mesh_symlink_is_refused() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        assert!(fs::remove_file(fixture.root.join("assets/hero.bin")).is_ok());
        assert!(std::os::unix::fs::symlink(
            fixture.root.join("assets/hero.gltf"),
            fixture.root.join("assets/hero.bin")
        )
        .is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        assert_eq!(
            fixture.capture(json!({})).err().map(|e| e.code.to_string()),
            Some("RENDER_MESH_ASSET_INVALID".to_owned())
        );
    }

    #[test]
    fn mesh_parent_cycle_fails_closed_without_publishing() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"a","parent":"b","components":[]},{"id":"b","parent":"a","components":[]},{"id":"hero","parent":"a","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        assert!(fixture.capture(json!({})).is_err());
        assert!(!fixture
            .root
            .join("artifacts/render/main_hall-color.png")
            .exists());
    }

    #[test]
    fn camera_parent_world_overflow_fails_closed_without_publishing() {
        // Câmera dependente de hierarquia inválida nunca cai para a
        // pose local em silêncio.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"rig","transform":{"scale":[1e308,1.0,1.0]},"components":[]},{"id":"main_camera","parent":"rig","transform":{"position":[0.0,0.0,8.0],"scale":[1e308,1.0,1.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        assert_eq!(
            fixture.capture(json!({})).err().map(|e| e.code.to_string()),
            Some("RENDER_HIERARCHY_INVALID".to_owned())
        );
        assert!(!fixture
            .root
            .join("artifacts/render/main_hall-color.png")
            .exists());
    }

    #[test]
    fn unrelated_parent_world_overflow_does_not_block_mesh_capture() {
        // Hierarquia inválida sem relação com malha/câmera não reprova
        // a captura: só dependentes da hierarquia inválida falham.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"a","transform":{"scale":[1e308,1.0,1.0]},"components":[]},{"id":"b","parent":"a","transform":{"scale":[1e308,1.0,1.0]},"components":[]},{"id":"hero","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["images"].as_array().map(Vec::len), Some(1), "{value}");
        assert_eq!(value["black_frame"], false, "{value}");
    }

    #[test]
    fn scene_light_cast_shadow_shadows_and_invalid_light_fails_closed() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        // Direcional inclinada: oclusor em (0.6,0.6,0) projeta sombra
        // no centro do receiver em z=-1.
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"sun","transform":{"rotation":[-0.2141865,0.2141865,0.0,0.9530206]},"components":[{"type":"light","kind":"directional","color":[1.0,1.0,1.0,1.0],"intensity":2.0,"cast_shadow":true}]},{"id":"receiver","transform":{"position":[0.0,0.0,-1.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]},{"id":"occluder","transform":{"position":[0.6,0.6,0.0],"scale":[0.5,0.5,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let center_red = |value: &Value| {
            let path = value["images"][0]["path"].as_str().unwrap_or_default();
            let bytes = fs::read(fixture.root.join(path)).unwrap_or_default();
            let frame = engine_render::decode_png(&bytes).unwrap_or(engine_render::Rgba8Frame {
                width: 0,
                height: 0,
                pixels: vec![],
            });
            let i =
                ((frame.height as usize / 2) * frame.width as usize + frame.width as usize / 2) * 4;
            frame.pixels.get(i).copied().unwrap_or(0)
        };
        let shadowed = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert!(
            !codes(&shadowed).contains(&"RENDER_MESH_WARNING"),
            "{shadowed}"
        );
        let lit_scene = scene.replace(r#""cast_shadow":true"#, r#""cast_shadow":false"#);
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), &lit_scene).is_ok());
        let lit = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert!(
            u16::from(center_red(&lit)) > u16::from(center_red(&shadowed)) + 30,
            "lit {} vs shadowed {}",
            center_red(&lit),
            center_red(&shadowed)
        );
        let scene = lit_scene
            .replace(
                r#""kind":"directional""#,
                r#""kind":"spot","range":10.0,"angle_deg":60.0"#,
            )
            .replace(r#""cast_shadow":false"#, r#""cast_shadow":true"#);
        for bad in [
            scene.replace(r#""intensity":2.0"#, r#""intensity":-1.0"#),
            scene
                .replace(r#""kind":"spot""#, r#""kind":"point""#)
                .replace(r#""range":10.0"#, r#""range":null"#),
            scene.replace(r#""angle_deg":60.0"#, r#""angle_deg":null"#),
        ] {
            assert!(fs::write(fixture.root.join("scenes/main.scene.json"), bad).is_ok());
            let _ = fixture.capture(json!({}));
        }
        let bad = scene.replace(r#""intensity":2.0"#, r#""intensity":-1.0"#);
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), bad).is_ok());
        assert!(fixture.capture(json!({})).is_err());
    }

    #[test]
    fn scene_point_light_cast_shadow_warns() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"lamp","transform":{"position":[0.0,0.0,2.0]},"components":[{"type":"light","kind":"point","color":[1.0,1.0,1.0,1.0],"intensity":2.0,"cast_shadow":true}]},{"id":"hero","components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert!(codes(&value).contains(&"RENDER_MESH_WARNING"), "{value}");
    }

    #[test]
    fn mesh_parent_light_and_containment_helpers() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"sun","transform":{"position":[2.0,0.0,0.0]},"components":[{"type":"light","kind":"directional","color":[1.0,1.0,1.0,1.0],"intensity":1.0}]},{"id":"hero","parent":"sun","transform":{"position":[-2.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert!(
            !codes(&value).contains(&"RENDER_MESH_PARENT_IGNORED"),
            "{value}"
        );
        assert!(
            !codes(&value).contains(&"RENDER_MESH_LIGHTS_IGNORED"),
            "{value}"
        );

        assert_eq!(
            join_project_path("assets", "../x.bin").as_deref(),
            Some("x.bin")
        );
        assert_eq!(join_project_path("", "../x.bin"), None);
        assert_eq!(
            join_project_path("assets", "./hero.bin").as_deref(),
            Some("assets/hero.bin")
        );
        let root = fixture.root.canonicalize().unwrap_or_default();
        assert_eq!(
            read_contained_asset(&root, "../escape.gltf", 10)
                .err()
                .map(|e| e.code.to_string()),
            Some("RENDER_MESH_PATH_UNSAFE".to_owned())
        );
        assert_eq!(
            read_contained_asset(&root, "assets/hero.gltf", 1)
                .err()
                .map(|e| e.code.to_string()),
            Some("RENDER_MESH_ASSET_TOO_LARGE".to_owned())
        );
        assert_eq!(
            read_contained_asset(&root, "assets", 10)
                .err()
                .map(|e| e.code.to_string()),
            Some("RENDER_MESH_ASSET_MISSING".to_owned())
        );
        assert_eq!(
            transform_rotation(
                &json!({"transform":{"rotation":[0.0,0.0,0.0,1.0]}}),
                "s",
                "/r"
            )
            .unwrap_or_default(),
            [0.0, 0.0, 0.0, 1.0]
        );
        assert!(transform_rotation(
            &json!({"transform":{"rotation":[0.0,0.0,0.0,0.0]}}),
            "s",
            "/r"
        )
        .is_err());
        assert!(
            transform_rotation(&json!({"transform":{"rotation":[0.0,0.0]}}), "s", "/r").is_err()
        );
        // Rotação inválida da câmera/mesh é erro estruturado.
        let bad = scene.replace(
            r#""position":[0.0,0.0,8.0]"#,
            r#""position":[0.0,0.0,8.0],"rotation":[0.0,0.0,0.0,0.0]"#,
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), bad).is_ok());
        assert!(fixture.capture(json!({})).is_err());
    }

    #[test]
    fn mesh_debug_only_and_invalid_gltf() {
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let debug = fixture
            .capture(json!({ "passes": ["albedo"] }))
            .unwrap_or(Value::Null);
        assert!(
            codes(&debug).contains(&"RENDER_MESH_NOT_IN_DEBUG_PASSES"),
            "{debug}"
        );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), b"nao-e-gltf").is_ok());
        assert_eq!(
            fixture.capture(json!({})).err().map(|e| e.code.to_string()),
            Some("RENDER_MESH_ASSET_INVALID".to_owned())
        );
    }

    #[test]
    fn mesh_warning_becomes_diagnostic() {
        // texCoord != 0 gera warning do render -> diagnóstico MCP.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let gltf = fs::read_to_string(fixture.root.join("assets/hero.gltf"))
            .unwrap_or_default()
            .replace(
                r#""baseColorFactor":[1.0,0.0,0.0,1.0]"#,
                r#""baseColorFactor":[1.0,0.0,0.0,1.0],"baseColorTexture":{"index":0,"texCoord":1}"#,
            )
            .replace(
                r#""buffers""#,
                r#""textures":[{"source":0}],"images":[{"uri":"hero.jpg","mimeType":"image/jpeg"}],"buffers""#,
            );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.jpg"), jpeg_green_bytes()).is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let value = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert!(codes(&value).contains(&"RENDER_MESH_WARNING"), "{value}");
    }

    #[test]
    fn mesh_jpeg_texture_samples_in_capture() {
        // Fatia 10 da #151: textura JPEG decodifica no import e é
        // amostrada no frame PBR (antes: Unsupported + warning, só
        // fatores). Quad com UV0 e baseColor branco: o centro tem de
        // sair verde do JPEG, sem diagnóstico de warning.
        let fixture = Fixture::new();
        write_quad_mesh(&fixture);
        let mut bin = Vec::new();
        for position in [
            [-0.5f32, -0.5, 0.0],
            [0.5, -0.5, 0.0],
            [0.5, 0.5, 0.0],
            [-0.5, 0.5, 0.0],
        ] {
            for component in position {
                bin.extend_from_slice(&component.to_le_bytes());
            }
        }
        for _ in 0..4 {
            for component in [0.0f32, 0.0, 1.0] {
                bin.extend_from_slice(&component.to_le_bytes());
            }
        }
        for uv in [[0.0f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]] {
            for component in uv {
                bin.extend_from_slice(&component.to_le_bytes());
            }
        }
        for index in [0u16, 1, 2, 0, 2, 3] {
            bin.extend_from_slice(&index.to_le_bytes());
        }
        let gltf = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}},"indices":3,"material":0}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,1.0,1.0,1.0],"baseColorTexture":{{"index":0}},"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"textures":[{{"source":0}}],"images":[{{"uri":"hero.jpg","mimeType":"image/jpeg"}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":32}},{{"buffer":0,"byteOffset":128,"byteLength":12}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5126,"count":4,"type":"VEC2"}},{{"bufferView":3,"componentType":5123,"count":6,"type":"SCALAR"}}]}}"#,
            bin.len()
        );
        assert!(fs::write(fixture.root.join("assets/hero.gltf"), gltf).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.bin"), bin).is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.jpg"), jpeg_green_bytes()).is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let first = fixture.capture(json!({})).unwrap_or(Value::Null);
        let second = fixture.capture(json!({})).unwrap_or(Value::Null);
        assert!(!codes(&first).contains(&"RENDER_MESH_WARNING"), "{first}");
        assert_eq!(first["images"][0]["sha256"], second["images"][0]["sha256"]);
        let path = first["images"][0]["path"].as_str().unwrap_or_default();
        let bytes = fs::read(fixture.root.join(path)).unwrap_or_default();
        let frame = engine_render::decode_png(&bytes).unwrap_or_else(|_| std::process::abort());
        let center = ((48 * 128) + 64) * 4;
        let px = &frame.pixels[center..center + 4];
        assert!(
            px[1] > 80 && px[1] > px[0] && px[1] > px[2],
            "centro verde da textura JPEG: {px:?}"
        );
    }

    #[test]
    fn missing_mesh_fails_closed_without_publishing() {
        // Antes (fatia anterior) mesh ausente era warning e captura
        // sucedia sem desenhar; agora color exige a malha real.
        let fixture = Fixture::new();
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[]},{"id":"statue","transform":{"position":[1.0,0.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/statue.gltf"},"material":"materials/statue.material.json"}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","shape":{"kind":"box","size":[1.0,1.0,1.0]}}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        assert!(fs::create_dir_all(fixture.root.join("materials")).is_ok());
        assert!(fs::write(
            fixture.root.join("materials/statue.material.json"),
            r#"{"schema_version":1,"material":{"id":"statue","name":"Statue"},"shading_model":"pbr_metallic_roughness","base_color":[0.5,0.5,0.5,1.0],"metallic":0.0,"roughness":0.5}"#
        )
        .is_ok());
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_MESH_ASSET_MISSING".to_owned())
        );
        assert!(!fixture
            .root
            .join("artifacts/render/main_hall-color.png")
            .exists());
    }

    #[test]
    fn raster_work_cap_and_expired_deadline_fail_closed() {
        let fixture = Fixture::new();
        // 300 corpos em 1280x720 = 276M pixel-corpos > teto de 268M.
        let mut entities = String::from(
            r#"{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":10.0,"near":0.1,"far":100.0}]}"#,
        );
        for index in 0..300 {
            entities.push_str(&format!(
                r#",{{"id":"body_{index}","transform":{{"position":[0.0,0.0,0.0]}},"components":[{{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{{"kind":"sphere","radius":0.5}}}}]}}"#
            ));
        }
        let scene = format!(
            r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{entities}]}}"#
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let error = fixture
            .capture(json!({ "resolution": { "width": 1280, "height": 720 } }))
            .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_SCENE_TOO_LARGE".to_owned())
        );

        let error = render_capture(&fixture.request(json!({})), &Deadline::expired()).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
    }

    #[test]
    fn deadline_expiring_during_long_raster_cancels_capture() {
        // B1: calibra as checagens de uma captura pequena completa; com
        // esse orçamento numa captura grande (prefixo idêntico até o
        // raster), o deadline vence dentro do raster/encode via
        // checkpoint — INTERNAL_TIMEOUT e nenhum artefato novo.
        let fixture = Fixture::new();
        let (calibration, successes) = Deadline::counting(None);
        assert!(render_capture(&fixture.request(json!({})), &calibration).is_ok());
        let complete_checks = successes.load(std::sync::atomic::Ordering::Relaxed);
        assert!(complete_checks > 0);
        let artifacts = fixture.root.join("artifacts/render");
        let before = fs::read_dir(&artifacts).map_or(0, Iterator::count);

        let (mid_raster, _) = Deadline::counting(Some(complete_checks));
        let error = render_capture(
            &fixture.request(json!({ "resolution": { "width": 2048, "height": 2048 } })),
            &mid_raster,
        )
        .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
        assert_eq!(fs::read_dir(&artifacts).map_or(0, Iterator::count), before);
    }

    #[test]
    fn deadline_expiring_during_artifact_write_publishes_nothing() {
        // Dois blocos de escrita consomem as duas checagens do
        // orçamento; a seguinte é o checkpoint imediatamente antes do
        // sync_all — vencido ali, nada é sincronizado/renomeado e o
        // temporário é removido (sem publicação parcial).
        let fixture = Fixture::new();
        let root = fixture.root.canonicalize().unwrap_or_default();
        let bytes = vec![0_u8; 256 * 1024 + 1];
        let (deadline, successes) = Deadline::counting(Some(2));
        let error = write_artifact(
            &root,
            "artifacts/render/late.png",
            &bytes,
            &deadline,
            &RENDER_DESTINATION,
        )
        .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
        assert_eq!(
            successes.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "expiração deve cair no checkpoint pré-sync_all"
        );
        assert!(!fixture.root.join("artifacts/render/late.png").exists());
        let leftovers = fs::read_dir(fixture.root.join("artifacts/render"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
                    .count()
            })
            .unwrap_or(usize::MAX);
        assert_eq!(leftovers, 0, "temporário não pode sobrar");
    }

    #[test]
    fn deadline_between_publications_never_approves_stale_capture() {
        // #97: o alias estável é publicado ANTES do artefato por
        // conteúdo. Deadline vencendo entre as duas publicações deixa
        // o alias já com a captura atual (cena mudada) e o artefato
        // por conteúdo ausente — o regression_diff compara o alias
        // novo e reprova por SSIM, nunca aprova a captura antiga.
        let fixture = Fixture::new();
        let first = fixture.capture(json!({})).unwrap_or(Value::Null);
        let old_path = first["images"][0]["path"].as_str().unwrap_or_default();
        let old_stem = old_path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".png")
            .to_owned();
        let alias_rel = "artifacts/render/main_hall-color.png";
        let old_bytes = fs::read(fixture.root.join(alias_rel)).unwrap_or_default();
        assert!(!old_bytes.is_empty());
        // Baseline = alias da cena original.
        assert!(fs::create_dir_all(fixture.root.join("golden")).is_ok());
        assert!(fs::write(fixture.root.join("golden/main_hall-color.png"), &old_bytes).is_ok());

        // Cena muda (hero desloca) e calibra as checagens de uma
        // captura completa da cena nova.
        let changed = SCENE.replace("[0.0,0.5,0.0]", "[2.0,0.5,0.0]");
        assert_ne!(changed, SCENE);
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), changed).is_ok());
        let (calibration, successes) = Deadline::counting(None);
        let second =
            render_capture(&fixture.request(json!({})), &calibration).unwrap_or(Value::Null);
        let complete_checks = successes.load(std::sync::atomic::Ordering::Relaxed);
        let new_path = second["images"][0]["path"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert_ne!(new_path, old_path);
        let new_bytes = fs::read(fixture.root.join(alias_rel)).unwrap_or_default();
        assert_ne!(new_bytes, old_bytes);

        // Restaura o estado pré-captura: alias antigo, sem o artefato
        // por conteúdo novo.
        assert!(fs::write(fixture.root.join(alias_rel), &old_bytes).is_ok());
        assert!(fs::remove_file(fixture.root.join(&new_path)).is_ok());

        // Orçamento que vence exatamente na checagem entre as duas
        // publicações (restam 5 checagens após a primeira: a do meio,
        // 3 da segunda escrita de 1 bloco e a final).
        let (between, between_successes) = Deadline::counting(Some(complete_checks - 5));
        let error = render_capture(&fixture.request(json!({})), &between).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
        assert_eq!(
            between_successes.load(std::sync::atomic::Ordering::Relaxed),
            complete_checks - 5,
            "expiração deve cair entre as publicações"
        );
        // Alias já é a captura atual; artefato por conteúdo ausente
        // não mascara nada.
        assert_eq!(
            sha256_prefixed(&fs::read(fixture.root.join(alias_rel)).unwrap_or_default()),
            sha256_prefixed(&new_bytes)
        );
        assert!(!fixture.root.join(&new_path).exists());

        // Gate sobre esse estado: reprova por SSIM contra o alias
        // novo, no explícito no nome antigo e no automático.
        for extra in [json!({ "tests": [old_stem] }), json!({})] {
            let mut request = json!({
                "project_path": fixture.dir,
                "baseline_ref": "golden",
            });
            if let (Some(base), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
                for (key, value) in extra {
                    base.insert(key.clone(), value.clone());
                }
            }
            let value = super::super::regression_diff::regression_diff(
                &request,
                &Deadline::from_request(&json!({})),
            )
            .unwrap_or(Value::Null);
            assert_eq!(value["passed"], false, "{value}");
            let results = value["results"].as_array().cloned().unwrap_or_default();
            assert_eq!(results.len(), 1, "{value}");
            assert_eq!(results[0]["status"], "failed", "{value}");
        }
    }

    #[test]
    fn invalid_project_is_tool_error_before_writing() {
        let fixture = Fixture::new();
        assert!(fs::write(fixture.root.join("project.toml"), "schema_version = 1\n").is_ok());
        let error = fixture.capture(json!({})).err();
        assert!(
            error.is_some(),
            "projeto inválido deveria ser erro de ferramenta"
        );
        assert!(!fixture.root.join("artifacts").exists());
    }

    #[test]
    fn missing_fields_unknown_pass_and_invalid_transform_are_structured() {
        let fixture = Fixture::new();
        let deadline = Deadline::from_request(&json!({}));
        // Campos obrigatórios ausentes (o despacho/schema recusa antes;
        // direto aqui também é erro estruturado, nunca panic).
        for (request, code) in [
            (
                json!({ "resolution": { "width": 8, "height": 8 } }),
                "IR_INVALID_PROJECT_PATH",
            ),
            (
                json!({ "resolution": { "width": 8, "height": 8 }, "project_path": fixture.dir }),
                "SCENE_NOT_FOUND",
            ),
            (
                json!({
                    "resolution": { "width": 8, "height": 8 },
                    "project_path": fixture.dir,
                    "scene_id": "main_hall"
                }),
                "RENDER_CAMERA_NOT_FOUND",
            ),
            (json!({}), "RENDER_INVALID_RESOLUTION"),
        ] {
            let error = render_capture(&request, &deadline).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some(code),
                "{request}"
            );
        }
        // Pass fora do enum: diagnóstico, nenhuma imagem.
        let value = fixture
            .capture(json!({ "passes": ["bogus"] }))
            .unwrap_or(Value::Null);
        assert_eq!(value["images"], json!([]));
        assert_eq!(codes(&value), ["RENDER_PASS_NOT_SUPPORTED"]);
        assert_eq!(value["diagnostics"][0]["details"]["pass"], "bogus");
        // Transform malformado: erro estável com arquivo/ponteiro.
        for position in [json!([1.0, 2.0]), json!(["x", 0.0, 0.0]), json!(7)] {
            let entity = json!({ "transform": { "position": position } });
            let error = transform_vec3(
                &entity,
                "position",
                [0.0, 0.0, 0.0],
                "scenes/main.scene.json",
                "/entities/0/transform/position",
            )
            .err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("RENDER_INVALID_TRANSFORM")
            );
            assert_eq!(
                error.as_ref().and_then(|e| e.file.as_deref()),
                Some("scenes/main.scene.json")
            );
        }
        // Sem transform declarado valem os defaults do IR v1.
        assert!(matches!(
            transform_vec3(&json!({}), "scale", [1.0, 1.0, 1.0], "s", "/p"),
            Ok([1.0, 1.0, 1.0])
        ));
    }

    #[test]
    fn entity_cap_and_non_finite_extent_fail_closed() {
        let fixture = Fixture::new();
        // 10.001 entidades excedem o teto da captura.
        let mut entities = String::from(
            r#"{"id":"main_camera","components":[{"type":"camera","projection":"orthographic","near":0.1,"far":100.0}]}"#,
        );
        for index in 0..MAX_RENDER_ENTITIES {
            entities.push_str(&format!(r#",{{"id":"entity_{index}","components":[]}}"#));
        }
        let scene = format!(
            r#"{{"schema_version":1,"scene":{{"id":"main_hall","name":"Main Hall"}},"entities":[{entities}]}}"#
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_SCENE_TOO_LARGE".to_owned())
        );

        // scale extrema × shape transborda para infinito: erro, não frame.
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","components":[{"type":"camera","projection":"orthographic","near":0.1,"far":100.0}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[1e308,1.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"box","size":[10.0,1.0,1.0]}}]}]}"#;
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_INVALID_ENTITY".to_owned())
        );
    }

    #[test]
    fn artifact_destination_variants_are_refused() {
        let fixture = Fixture::new();
        let deadline = Deadline::from_request(&json!({}));
        let root = fixture.root.canonicalize().unwrap_or_default();
        // Componente pai é arquivo, não diretório.
        assert!(fs::write(fixture.root.join("artifacts"), "não é diretório").is_ok());
        let error = fixture.capture(json!({})).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_ARTIFACT_PATH_UNSAFE".to_owned())
        );
        assert!(fs::remove_file(fixture.root.join("artifacts")).is_ok());

        // Alvo existente como diretório é recusado sem rename.
        assert!(fs::create_dir_all(fixture.root.join("artifacts/render/target.png")).is_ok());
        let error = write_artifact(
            &root,
            "artifacts/render/target.png",
            b"png",
            &deadline,
            &RENDER_DESTINATION,
        )
        .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_ARTIFACT_PATH_UNSAFE".to_owned())
        );

        // Deadline vencido antes do rename: temporário limpo, sem alvo.
        let error = write_artifact(
            &root,
            "artifacts/render/late.png",
            b"png",
            &Deadline::expired(),
            &RENDER_DESTINATION,
        )
        .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
        assert!(!fixture.root.join("artifacts/render/late.png").exists());
        let leftovers = fs::read_dir(fixture.root.join("artifacts/render"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
                    .count()
            })
            .unwrap_or(usize::MAX);
        assert_eq!(leftovers, 0, "temporário não pode sobrar");

        // Alvo virado symlink após a primeira captura: recusa e não
        // escreve no arquivo externo apontado.
        #[cfg(unix)]
        {
            let value = fixture.capture(json!({})).unwrap_or(Value::Null);
            let path = value["images"][0]["path"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let outside = std::env::temp_dir()
                .join(format!("engine-mcp-render-target-{}", std::process::id()));
            assert!(fs::write(&outside, "intacto").is_ok());
            assert!(fs::remove_file(fixture.root.join(&path)).is_ok());
            assert!(std::os::unix::fs::symlink(&outside, fixture.root.join(&path)).is_ok());
            let error = fixture.capture(json!({})).err();
            assert_eq!(
                error.map(|e| e.code.to_string()),
                Some("RENDER_ARTIFACT_PATH_UNSAFE".to_owned())
            );
            assert_eq!(
                fs::read_to_string(&outside).unwrap_or_default(),
                "intacto",
                "arquivo externo não pode ser sobrescrito"
            );
            let _ = fs::remove_file(&outside);
        }
    }

    #[test]
    fn black_frame_and_png_size_thresholds() {
        let black = engine_render::Rgba8Frame {
            width: 2,
            height: 2,
            pixels: [0, 0, 0, 255].repeat(4),
        };
        let warning = black_frame_diagnostic(&black, "color", "scenes/main.scene.json");
        assert_eq!(
            warning.as_ref().and_then(|d| d["code"].as_str()),
            Some("RENDER_BLACK_FRAME")
        );
        assert_eq!(
            warning.as_ref().and_then(|d| d["severity"].as_str()),
            Some("warning")
        );
        let lit = engine_render::Rgba8Frame {
            width: 1,
            height: 1,
            pixels: vec![16, 24, 40, 255],
        };
        assert!(black_frame_diagnostic(&lit, "color", "scenes/main.scene.json").is_none());

        assert!(check_png_size(MAX_PNG_BYTES).is_ok());
        let error = check_png_size(MAX_PNG_BYTES + 1).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("RENDER_CAPTURE_TOO_LARGE".to_owned())
        );
    }

    #[test]
    fn effective_deadline_is_capped_at_thirty_seconds() {
        let huge = Deadline::from_request(&json!({ "timeout_ms": 3_600_000 }));
        let capped = huge.capped(DEFAULT_TIMEOUT);
        assert!(capped.remaining() <= DEFAULT_TIMEOUT);
        assert!(capped.remaining() > std::time::Duration::from_secs(29));
        let small = Deadline::from_request(&json!({ "timeout_ms": 250 }));
        assert!(small.capped(DEFAULT_TIMEOUT).remaining() <= std::time::Duration::from_millis(250));
    }
}
