//! `scene_patch`: escrita atômica de uma cena com controle otimista e idempotência.
//!
//! - A revisão é persistida em `extensions["engine:revision"]` do documento da
//!   cena (ausente = 0). A chave é namespaced porque o schema do IR v1 rejeita
//!   chaves de `extensions` sem `:`.
//! - O registro de idempotência vive na memória do processo: não sobrevive a
//!   reinício nem é compartilhado entre processos. Teto de 1_024 entradas
//!   (evicção da mais antiga) e TTL de 1 h desde a aplicação; replay dentro
//!   do TTL devolve a resposta original e, após expirar/evictar, a chave
//!   pode ser reusada como nova — a janela de retry segura é o TTL. Só
//!   respostas de sucesso são registradas. Após reinício, repetir um patch
//!   já aplicado falha com `SCENE_REVISION_CONFLICT`.
//! - Single-writer explícito: escritas são serializadas dentro do processo
//!   pelo mutex do registro (espera limitada pelo deadline da chamada). Não
//!   há lock entre processos; rodar duas instâncias sobre o mesmo projeto
//!   não é suportado nesta fatia.
//! - A escrita exige contenção: o diretório alvo é canonicalizado, precisa
//!   estar dentro da raiz do projeto e nenhum componente do caminho pode
//!   ser symlink; a checagem repete imediatamente antes do `rename`.
//! - `set_transform` substitui o transform inteiro; campos omitidos assumem os
//!   defaults do IR v1.
//! - `upsert_component` substitui o primeiro componente do mesmo tipo (ou
//!   anexa); `remove_component` remove todos os componentes do tipo.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component as PathComponent, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

use engine_ir::{validate_document, validate_project, Diagnostic, DocumentKind, Severity};
use engine_scene::{Component, Entity, EntityId, Scene, Transform};
use serde_json::{json, Map, Value};

use super::{hash_project, io_error, load_project, project_root, Clock, Deadline, ToolError};

const REVISION_KEY: &str = "engine:revision";
const REVISION_POINTER: &str = "/extensions/engine:revision";
/// Teto de entradas do registro de idempotência.
const IDEMPOTENCY_CAPACITY: usize = 1_024;
/// TTL de uma entrada de idempotência desde a aplicação.
const IDEMPOTENCY_TTL: Duration = Duration::from_secs(60 * 60);

struct AppliedEntry {
    request: Value,
    response: Value,
    applied_at: Clock,
    sequence: u64,
}

/// Registro de idempotência com teto e TTL. Separado do mutex para ser
/// testável com capacidade/TTL pequenos e relógio injetado.
#[derive(Default)]
struct IdempotencyStore {
    entries: BTreeMap<String, AppliedEntry>,
    next_sequence: u64,
}

impl IdempotencyStore {
    fn purge_expired(&mut self, now: Clock, ttl: Duration) {
        self.entries
            .retain(|_, entry| now.duration_since(entry.applied_at) < ttl);
    }

    /// Entrada vigente para a chave, expurgando expiradas antes.
    fn get(&mut self, key: &str, now: Clock, ttl: Duration) -> Option<&AppliedEntry> {
        self.purge_expired(now, ttl);
        self.entries.get(key)
    }

    fn insert(
        &mut self,
        key: String,
        request: Value,
        response: Value,
        now: Clock,
        ttl: Duration,
        capacity: usize,
    ) {
        self.purge_expired(now, ttl);
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.entries.insert(
            key,
            AppliedEntry {
                request,
                response,
                applied_at: now,
                sequence,
            },
        );
        while self.entries.len() > capacity {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.sequence)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

/// Registro global de idempotência. O mutex também serializa as escritas do
/// processo (single-writer).
static APPLIED: Mutex<IdempotencyStore> = Mutex::new(IdempotencyStore {
    entries: BTreeMap::new(),
    next_sequence: 0,
});
static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

/// Entidade conhecida e seu JSON de origem, para preservar `extensions` e
/// não reescrever entidades que o patch não alterou.
type Sources = BTreeMap<String, (Entity, Value)>;

/// Revisão declarada por um documento de cena; `None` se o valor for inválido.
pub(super) fn document_revision(document: &Value) -> Option<u64> {
    match document
        .get("extensions")
        .and_then(|extensions| extensions.get(REVISION_KEY))
    {
        None => Some(0),
        Some(value) => value.as_u64(),
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    value.get(key).and_then(Value::as_str).ok_or_else(|| {
        ToolError::new(
            "SCENE_OPERATION_INVALID",
            format!("Campo obrigatório ausente: {key}."),
            None,
        )
    })
}

fn conflict(message: String) -> ToolError {
    let mut error = ToolError::new(
        "SCENE_REVISION_CONFLICT",
        message,
        Some("Releia o projeto com project_validate e reaplique o patch."),
    );
    error.retryable = true;
    error
}

fn from_diagnostics(diagnostics: &[&Diagnostic], file: &str) -> ToolError {
    let message = diagnostics
        .iter()
        .map(|d| {
            format!(
                "{} {} {}: {}",
                d.code,
                d.file.as_deref().unwrap_or(file),
                d.json_pointer.as_deref().unwrap_or(""),
                d.message
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let first = diagnostics.first();
    let mut error = ToolError::new(
        first.map_or("SCENE_VALIDATION_FAILED", |d| d.code.as_str()),
        message,
        Some("Corrija as operations; nenhum arquivo foi escrito."),
    );
    error.file = Some(first.and_then(|d| d.file.as_deref()).unwrap_or(file).into());
    error.line = first.and_then(|d| d.line);
    error.json_pointer = first
        .and_then(|d| d.json_pointer.clone())
        .map(String::into_boxed_str);
    error
}

fn diagnostic_value(d: &Diagnostic) -> Value {
    let severity = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    };
    json!({"code":d.code,"severity":severity,"file":d.file,"line":d.line,"json_pointer":d.json_pointer,"message":d.message,"suggestion":d.suggestion,"retryable":d.retryable})
}

/// Valida um fragmento (entidade ou componente) embrulhando-o numa cena mínima,
/// para que campos desconhecidos sejam erro em vez de descartados pelo serde.
fn check_entity_schema(entity: &Value, pointer: &str) -> Result<(), ToolError> {
    let probe =
        json!({"schema_version":1,"scene":{"id":"probe","name":"probe"},"entities":[entity]});
    let diagnostics = validate_document(DocumentKind::Scene, "probe.scene.json", &probe);
    if diagnostics.is_empty() {
        return Ok(());
    }
    let message = diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect::<Vec<_>>()
        .join("; ");
    Err(ToolError::new(
        "IR_SCHEMA_VIOLATION",
        message,
        Some("Envie o objeto conforme scene.schema.json do IR v1."),
    )
    .pointer(pointer))
}

fn component_type(component: &Component) -> &'static str {
    match component {
        Component::MeshRenderer { .. } => "mesh_renderer",
        Component::Camera { .. } => "camera",
        Component::Light { .. } => "light",
        Component::RigidBody { .. } => "rigid_body",
        Component::AudioSource { .. } => "audio_source",
        Component::Script { .. } => "script",
    }
}

fn entity_mut<'a>(
    scene: &'a mut Scene,
    id: &str,
    pointer: &str,
) -> Result<&'a mut Entity, ToolError> {
    scene
        .entities
        .iter_mut()
        .find(|entity| entity.id.as_str() == id)
        .ok_or_else(|| {
            ToolError::new(
                "SCENE_ENTITY_NOT_FOUND",
                format!("Entidade inexistente: {id}."),
                Some("Use o id de uma entidade da cena."),
            )
            .pointer(pointer)
        })
}

fn decode<T>(result: Result<T, serde_json::Error>, pointer: &str) -> Result<T, ToolError> {
    result.map_err(|e| {
        ToolError::new("SCENE_OPERATION_INVALID", e.to_string(), None).pointer(pointer)
    })
}

fn required<'a>(operation: &'a Value, key: &str, pointer: &str) -> Result<&'a Value, ToolError> {
    operation.get(key).ok_or_else(|| {
        ToolError::new(
            "SCENE_OPERATION_INVALID",
            format!("A operação exige o campo '{key}'."),
            None,
        )
        .pointer(pointer)
    })
}

fn apply(
    scene: &mut Scene,
    sources: &mut Sources,
    index: usize,
    operation: &Value,
) -> Result<(), ToolError> {
    let pointer = format!("/operations/{index}");
    let op = text(operation, "op")?;
    let id = text(operation, "entity_id")?;
    let allowed: &[&str] = match op {
        "add_entity" => &["entity"],
        "remove_entity" => &[],
        "set_transform" => &["transform"],
        "upsert_component" => &["component", "component_type"],
        "remove_component" => &["component_type"],
        "set_parent" => &["parent"],
        _ => {
            return Err(
                ToolError::new("SCENE_OPERATION_INVALID", "op desconhecida.", None)
                    .pointer(pointer),
            )
        }
    };
    if let Some(extra) = operation.as_object().and_then(|object| {
        object.keys().find(|key| {
            !["op", "entity_id"].contains(&key.as_str()) && !allowed.contains(&key.as_str())
        })
    }) {
        return Err(ToolError::new(
            "SCENE_OPERATION_INVALID",
            format!("Campo '{extra}' não se aplica a {op}."),
            Some("Remova o campo da operação."),
        )
        .pointer(format!("{pointer}/{extra}")));
    }
    match op {
        "add_entity" => {
            let raw = required(operation, "entity", &pointer)?;
            check_entity_schema(raw, &pointer)?;
            let entity: Entity = decode(serde_json::from_value(raw.clone()), &pointer)?;
            if entity.id.as_str() != id {
                return Err(ToolError::new(
                    "SCENE_OPERATION_INVALID",
                    "entity.id difere de entity_id.",
                    None,
                )
                .pointer(pointer));
            }
            if scene.get(&entity.id).is_some() {
                return Err(ToolError::new(
                    "SCENE_ENTITY_ID_DUPLICATE",
                    format!("Entidade já existe: {id}."),
                    None,
                )
                .pointer(pointer));
            }
            sources.insert(id.to_owned(), (entity.clone(), raw.clone()));
            scene.entities.push(entity);
        }
        "remove_entity" => {
            entity_mut(scene, id, &pointer)?;
            scene.entities.retain(|entity| entity.id.as_str() != id);
            sources.remove(id);
        }
        "set_transform" => {
            let raw = required(operation, "transform", &pointer)?;
            let transform: Transform = decode(serde_json::from_value(raw.clone()), &pointer)?;
            entity_mut(scene, id, &pointer)?.transform = transform;
        }
        "upsert_component" => {
            let raw = required(operation, "component", &pointer)?;
            check_entity_schema(&json!({"id":"probe","components":[raw]}), &pointer)?;
            let component: Component = decode(serde_json::from_value(raw.clone()), &pointer)?;
            let kind = component_type(&component);
            if operation
                .get("component_type")
                .and_then(Value::as_str)
                .is_some_and(|declared| declared != kind)
            {
                return Err(ToolError::new(
                    "SCENE_OPERATION_INVALID",
                    "component_type difere de component.type.",
                    None,
                )
                .pointer(pointer));
            }
            let entity = entity_mut(scene, id, &pointer)?;
            match entity
                .components
                .iter_mut()
                .find(|existing| component_type(existing) == kind)
            {
                Some(existing) => *existing = component,
                None => entity.components.push(component),
            }
        }
        "remove_component" => {
            let kind = required(operation, "component_type", &pointer)?;
            let entity = entity_mut(scene, id, &pointer)?;
            let before = entity.components.len();
            entity
                .components
                .retain(|existing| Some(component_type(existing)) != kind.as_str());
            if entity.components.len() == before {
                return Err(ToolError::new(
                    "SCENE_COMPONENT_NOT_FOUND",
                    format!("Entidade '{id}' não tem o componente informado."),
                    None,
                )
                .pointer(pointer));
            }
        }
        _ => {
            // Só resta `set_parent`; `parent` ausente não é tratado como null.
            let parent = required(operation, "parent", &pointer)?;
            entity_mut(scene, id, &pointer)?.parent = parent.as_str().map(EntityId::from_raw);
        }
    }
    Ok(())
}

fn entity_value(entity: &Entity, sources: &Sources) -> Result<Value, ToolError> {
    let source = sources.get(entity.id.as_str());
    if let Some((original, raw)) = source {
        if original == entity {
            return Ok(raw.clone());
        }
    }
    let mut value = serde_json::to_value(entity).map_err(io_error)?;
    if let Some(extensions) = source.and_then(|(_, raw)| raw.get("extensions")) {
        value["extensions"] = extensions.clone();
    }
    Ok(value)
}

fn unsafe_write_path(message: String) -> ToolError {
    ToolError::new(
        "SCENE_WRITE_PATH_UNSAFE",
        message,
        Some("Remova o symlink ou aponte a cena para dentro do projeto."),
    )
}

/// Resolve o alvo de escrita dentro da raiz canonicalizada do projeto:
/// rejeita caminho absoluto/`..`, symlink em qualquer componente abaixo da
/// raiz (inclusive o arquivo alvo) e diretório que canonicaliza para fora.
/// Resta uma janela TOCTOU teórica entre a última checagem e o `rename`
/// (std não expõe `openat2`); o single-writer documentado é a mitigação
/// desta fatia.
fn contained_write_target(root: &Path, relative: &str) -> Result<PathBuf, ToolError> {
    let rel = Path::new(relative);
    if rel.as_os_str().is_empty()
        || rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                PathComponent::ParentDir | PathComponent::RootDir | PathComponent::Prefix(_)
            )
        })
    {
        return Err(unsafe_write_path(format!(
            "Caminho de cena fora do projeto: {relative}."
        )));
    }
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        let PathComponent::Normal(part) = component else {
            continue;
        };
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(unsafe_write_path(format!(
                    "Symlink no caminho de escrita recusado: {}.",
                    cursor.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    let parent = root
        .join(rel)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf());
    let canonical_parent = parent.canonicalize().map_err(io_error)?;
    if !canonical_parent.starts_with(root) {
        return Err(unsafe_write_path(format!(
            "Diretório da cena resolve para fora do projeto: {relative}."
        )));
    }
    let name = rel
        .file_name()
        .ok_or_else(|| unsafe_write_path(format!("Caminho de cena sem arquivo: {relative}.")))?;
    Ok(canonical_parent.join(name))
}

/// Grava via arquivo temporário no mesmo diretório seguido de `rename`,
/// revalidando a contenção imediatamente antes do `rename`.
fn write_atomic(root: &Path, relative: &str, bytes: &[u8]) -> Result<(), ToolError> {
    let target = contained_write_target(root, relative)?;
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = target.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TEMP_NONCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(io_error)?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.set_permissions(fs::metadata(&target)?.permissions()))
        .and_then(|()| file.sync_all())
        .map_err(io_error);
    drop(file);
    let result = result.and_then(|()| {
        // TOCTOU: se o caminho virou symlink/fora da raiz, não renomeia.
        let rechecked = contained_write_target(root, relative)?;
        if rechecked != target {
            return Err(unsafe_write_path(
                "Caminho de escrita mudou durante a gravação.".to_owned(),
            ));
        }
        fs::rename(&temp, &target).map_err(io_error)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(super) fn scene_patch(request: &Value, deadline: Deadline) -> Result<Value, ToolError> {
    let key = text(request, "idempotency_key")?;
    // Single-writer: espera o mutex só até o deadline da chamada.
    let mut applied = loop {
        match APPLIED.try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                deadline.check()?;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    if let Some(entry) = applied.get(key, Clock::now(), IDEMPOTENCY_TTL) {
        if entry.request == *request {
            return Ok(entry.response.clone());
        }
        return Err(ToolError::new(
            "INTERNAL_IDEMPOTENCY_KEY_REUSE",
            "idempotency_key já usada com outro payload.",
            Some("Gere uma nova chave para um patch diferente."),
        )
        .pointer("/idempotency_key"));
    }
    let response = execute(request, deadline)?;
    applied.insert(
        key.to_owned(),
        request.clone(),
        response.clone(),
        Clock::now(),
        IDEMPOTENCY_TTL,
        IDEMPOTENCY_CAPACITY,
    );
    Ok(response)
}

fn execute(request: &Value, deadline: Deadline) -> Result<Value, ToolError> {
    deadline.check()?;
    let project_path = text(request, "project_path")?;
    let scene_id = text(request, "scene_id")?;
    let mut loaded = load_project(project_path, deadline)?;
    let scene_path = loaded
        .project
        .manifest
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|scenes| {
            scenes
                .iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(scene_id))
        })
        .and_then(|s| s.get("path").and_then(Value::as_str))
        .map(str::to_owned)
        .ok_or_else(|| {
            ToolError::new(
                "SCENE_NOT_FOUND",
                format!("Cena '{scene_id}' não declarada no manifesto."),
                Some("Use um scene_id declarado em project.toml."),
            )
            .pointer("/scene_id")
        })?;
    let mut document = loaded
        .project
        .documents
        .get(&scene_path)
        .cloned()
        .ok_or_else(|| {
            ToolError::new(
                "SCENE_NOT_FOUND",
                format!("Documento de cena ausente: {scene_path}."),
                None,
            )
        })?;

    let revision = document_revision(&document).ok_or_else(|| {
        ToolError::new(
            "SCENE_REVISION_INVALID",
            "A revisão da cena deve ser um inteiro não negativo.",
            None,
        )
        .file(scene_path.clone())
        .pointer(REVISION_POINTER)
    })?;
    if request.get("expected_revision").and_then(Value::as_u64) != Some(revision) {
        return Err(conflict(format!(
            "expected_revision diverge da revisão atual ({revision})."
        ))
        .pointer("/expected_revision"));
    }
    if request.get("base_ir_hash").and_then(Value::as_str)
        != Some(hash_project(&loaded.raw).as_str())
    {
        return Err(
            conflict("base_ir_hash diverge do IR atual.".to_owned()).pointer("/base_ir_hash")
        );
    }

    // Sem isto, o serde descartaria campos desconhecidos de entidades alteradas.
    let diagnostics = validate_document(DocumentKind::Scene, &scene_path, &document);
    if !diagnostics.is_empty() {
        return Err(from_diagnostics(
            &diagnostics.iter().collect::<Vec<_>>(),
            &scene_path,
        ));
    }
    let mut original = Scene::new();
    let mut sources = Sources::new();
    for raw in document
        .get("entities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let entity: Entity = decode(serde_json::from_value(raw.clone()), "/entities")?;
        sources.insert(entity.id.as_str().to_owned(), (entity.clone(), raw.clone()));
        original.entities.push(entity);
    }

    let mut scene = original.clone();
    let operations = request
        .get("operations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for (index, operation) in operations.enumerate() {
        apply(&mut scene, &mut sources, index, operation)?;
    }
    let diagnostics = scene.validate();
    if !diagnostics.is_empty() {
        return Err(from_diagnostics(
            &diagnostics.iter().collect::<Vec<_>>(),
            &scene_path,
        ));
    }

    let new_revision = revision
        .checked_add(1)
        .ok_or_else(|| ToolError::new("SCENE_REVISION_INVALID", "Revisão esgotada.", None))?;
    let entities = scene
        .entities
        .iter()
        .map(|entity| entity_value(entity, &sources))
        .collect::<Result<Vec<_>, _>>()?;
    let object = document.as_object_mut().ok_or_else(|| {
        ToolError::new("SCENE_DOCUMENT_INVALID", "Cena não é um objeto JSON.", None)
    })?;
    object.insert("entities".to_owned(), Value::Array(entities));
    let extensions = object
        .entry("extensions")
        .or_insert_with(|| Value::Object(Map::new()));
    extensions[REVISION_KEY] = json!(new_revision);

    // Schema e referências cruzadas do projeto resultante, antes de gravar.
    loaded
        .project
        .documents
        .insert(scene_path.clone(), document.clone());
    let diagnostics = validate_project(&loaded.project);
    let errors: Vec<&Diagnostic> = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    if !errors.is_empty() {
        return Err(from_diagnostics(&errors, &scene_path));
    }

    let mut bytes = serde_json::to_vec_pretty(&document).map_err(io_error)?;
    bytes.push(b'\n');
    let root = project_root(project_path)?;
    loaded.raw.insert(scene_path.clone(), bytes.clone());
    let response = json!({
        "applied": true,
        "new_revision": new_revision,
        "new_ir_hash": hash_project(&loaded.raw),
        "changed_files": [scene_path],
        "diagnostics": diagnostics.iter().map(diagnostic_value).collect::<Vec<_>>()
    });
    // Não grava depois do deadline: timeout aqui não deixa escrita parcial
    // nem resposta de sucesso atrasada.
    deadline.check()?;
    write_atomic(&root, &scene_path, &bytes)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::{dispatch_tool, list_tools};

    static TEST_NONCE: AtomicUsize = AtomicUsize::new(0);

    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","components":[],"extensions":{"test:tag":1}}],"extensions":{"test:keep":true}}"#;

    /// Fixture descartável. Fica sob o cwd do teste porque `project_path` deve
    /// ser relativo ao workspace do servidor.
    struct Fixture {
        dir: String,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
            let dir = format!(".mcp-patch-test-{}-{nonce}", std::process::id());
            let fixture = Self { dir };
            let manifest = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
            assert!(fs::create_dir_all(fixture.scenes()).is_ok());
            assert!(fs::write(PathBuf::from(&fixture.dir).join("project.toml"), manifest).is_ok());
            assert!(fs::write(fixture.scene(), SCENE).is_ok());
            fixture
        }
        fn scenes(&self) -> PathBuf {
            PathBuf::from(&self.dir).join("scenes")
        }
        fn scene(&self) -> PathBuf {
            self.scenes().join("main.scene.json")
        }
        fn read(&self) -> String {
            fs::read_to_string(self.scene()).unwrap_or_default()
        }
        fn validate(&self) -> Value {
            dispatch_tool(
                "project_validate",
                json!({"contract_version":1,"project_path":self.dir}),
            )
            .unwrap_or(Value::Null)
        }
        fn request(&self, key: &str, revision: u64, operations: Value) -> Value {
            json!({
                "contract_version": 1,
                "project_path": self.dir,
                "scene_id": "main_hall",
                "base_ir_hash": self.validate()["ir_hash"],
                "expected_revision": revision,
                "idempotency_key": format!("{}-{key}", self.dir.trim_start_matches('.')),
                "operations": operations
            })
        }
    }

    fn patch(request: Value) -> Value {
        dispatch_tool("scene_patch", request).unwrap_or_else(|error| error)
    }

    fn move_hero(x: f64) -> Value {
        json!([{"op":"set_transform","entity_id":"hero","transform":{"position":[x,0.0,0.0]}}])
    }

    #[test]
    fn three_tools_are_discovered() {
        let tools = list_tools();
        let names: Vec<&str> = tools["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names, ["project_validate", "physics_step", "scene_patch"]);
        assert!(tools["tools"][2]["inputSchema"].is_object());
    }

    #[test]
    fn success_persists_revision_and_preserves_extensions() {
        let fixture = Fixture::new();
        assert_eq!(fixture.validate()["revision"], 0);
        let response = patch(fixture.request("first", 0, move_hero(1.0)));
        assert_eq!(response["applied"], true, "{response}");
        assert_eq!(response["new_revision"], 1);
        assert_eq!(response["changed_files"], json!(["scenes/main.scene.json"]));
        let validation = fixture.validate();
        assert_eq!(validation["revision"], 1);
        assert_eq!(validation["valid"], true, "{validation}");
        assert_eq!(validation["ir_hash"], response["new_ir_hash"]);
        let saved: Value = serde_json::from_str(&fixture.read()).unwrap_or(Value::Null);
        assert_eq!(saved["extensions"]["test:keep"], true);
        assert_eq!(saved["entities"][0]["extensions"]["test:tag"], 1);
        assert_eq!(
            saved["entities"][0]["transform"]["position"],
            json!([1.0, 0.0, 0.0])
        );
        let files = fs::read_dir(fixture.scenes()).map_or(0, Iterator::count);
        assert_eq!(files, 1, "arquivo temporário não pode sobrar");
    }

    #[test]
    fn all_operations_apply_in_order() {
        let fixture = Fixture::new();
        let light =
            json!({"type":"light","kind":"point","color":[1.0,1.0,1.0,1.0],"intensity":2.0});
        let response = patch(fixture.request(
            "all",
            0,
            json!([
                {"op":"add_entity","entity_id":"lamp","entity":{"id":"lamp","components":[]}},
                {"op":"upsert_component","entity_id":"lamp","component":light},
                {"op":"set_parent","entity_id":"lamp","parent":"hero"},
                {"op":"set_parent","entity_id":"lamp","parent":null},
                {"op":"remove_component","entity_id":"lamp","component_type":"light"},
                {"op":"remove_entity","entity_id":"hero"}
            ]),
        ));
        assert_eq!(response["applied"], true, "{response}");
        let saved: Value = serde_json::from_str(&fixture.read()).unwrap_or(Value::Null);
        assert_eq!(saved["entities"].as_array().map(Vec::len), Some(1));
        assert_eq!(saved["entities"][0]["id"], "lamp");
    }

    #[test]
    fn revision_and_hash_conflicts_are_retryable_and_write_nothing() {
        let fixture = Fixture::new();
        let stale_revision = patch(fixture.request("rev", 7, move_hero(1.0)));
        let mut request = fixture.request("hash", 0, move_hero(1.0));
        request["base_ir_hash"] = json!(format!("sha256:{}", "a".repeat(64)));
        for error in [stale_revision, patch(request)] {
            assert_eq!(error["code"], "SCENE_REVISION_CONFLICT", "{error}");
            assert_eq!(error["retryable"], true);
        }
        assert_eq!(fixture.read(), SCENE);
    }

    #[test]
    fn invalid_operations_write_nothing() {
        let fixture = Fixture::new();
        let cases = [
            (
                "SCENE_PARENT_MISSING",
                json!({"op":"set_parent","entity_id":"hero","parent":"ghost"}),
            ),
            (
                "SCENE_ENTITY_NOT_FOUND",
                json!({"op":"remove_entity","entity_id":"ghost"}),
            ),
            (
                "SCENE_OPERATION_INVALID",
                json!({"op":"set_parent","entity_id":"hero"}),
            ),
            (
                "IR_SCHEMA_VIOLATION",
                json!({"op":"add_entity","entity_id":"x","entity":{"id":"x","components":[],"bogus":1}}),
            ),
            (
                "IR_UNRESOLVED_REFERENCE",
                json!({"op":"upsert_component","entity_id":"hero","component":{"type":"mesh_renderer","mesh":{"path":"a.glb"},"material":"missing.material.json"}}),
            ),
        ];
        for (index, (code, operation)) in cases.into_iter().enumerate() {
            // A primeira operação é válida: a falha posterior deve descartá-la.
            let mut operations = move_hero(3.0);
            if let Some(list) = operations.as_array_mut() {
                list.push(operation);
            }
            let error = patch(fixture.request(&format!("bad-{index}"), 0, operations));
            assert_eq!(error["code"], code, "{error}");
            assert_eq!(fixture.read(), SCENE);
        }
    }

    #[test]
    fn idempotency_replays_without_reapplying_and_rejects_key_reuse() {
        let fixture = Fixture::new();
        let request = fixture.request("same", 0, move_hero(1.0));
        let first = patch(request.clone());
        let saved = fixture.read();
        assert_eq!(patch(request.clone()), first);
        assert_eq!(fixture.read(), saved);
        let mut different = request;
        different["operations"] = move_hero(2.0);
        let error = patch(different);
        assert_eq!(error["code"], "INTERNAL_IDEMPOTENCY_KEY_REUSE", "{error}");
        assert_eq!(error["retryable"], false);
        assert_eq!(fixture.read(), saved);
    }
    #[test]
    fn duplicate_entity_missing_component_and_unknown_scene_error() {
        let fixture = Fixture::new();
        let dup = patch(fixture.request(
            "dup",
            0,
            json!([{"op":"add_entity","entity_id":"hero","entity":{"id":"hero","components":[]}}]),
        ));
        assert_eq!(dup["code"], "SCENE_ENTITY_ID_DUPLICATE", "{dup}");
        let missing = patch(fixture.request(
            "missing-comp",
            0,
            json!([{"op":"remove_component","entity_id":"hero","component_type":"camera"}]),
        ));
        assert_eq!(missing["code"], "SCENE_COMPONENT_NOT_FOUND", "{missing}");
        let mut unknown = fixture.request("unknown-scene", 0, move_hero(2.0));
        unknown["scene_id"] = json!("nope");
        let response = patch(unknown);
        assert_eq!(response["code"], "SCENE_NOT_FOUND", "{response}");
        assert_eq!(fixture.validate()["revision"], 0);
    }

    #[test]
    fn idempotency_limits_match_the_spec() {
        assert_eq!(IDEMPOTENCY_CAPACITY, 1_024);
        assert_eq!(IDEMPOTENCY_TTL, Duration::from_secs(60 * 60));
    }

    #[test]
    fn idempotency_store_evicts_oldest_and_expires_by_ttl() {
        let now = Clock::now();
        let ttl = Duration::from_secs(60);
        let mut store = IdempotencyStore::default();
        for key in ["a", "b", "c"] {
            store.insert(
                key.to_owned(),
                json!({"key": key}),
                json!({"applied": true}),
                now,
                ttl,
                2,
            );
        }
        // Teto de 2: a mais antiga ("a") foi evictada e pode ser reusada.
        assert!(store.get("a", now, ttl).is_none());
        assert!(store.get("b", now, ttl).is_some());
        assert!(store.get("c", now, ttl).is_some());
        // Dentro do TTL replaya; depois do TTL a chave expira.
        assert!(store.get("c", now + Duration::from_secs(59), ttl).is_some());
        assert!(store.get("c", now + Duration::from_secs(61), ttl).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn write_through_symlink_is_refused_and_outside_file_untouched() {
        let fixture = Fixture::new();
        let root = fs::canonicalize(&fixture.dir).unwrap_or_default();
        let outside = PathBuf::from(format!("{}-outside", fixture.dir));
        assert!(fs::create_dir_all(&outside).is_ok());
        let outside_file = outside.join("main.scene.json");
        assert!(fs::write(&outside_file, "fora").is_ok());
        // Diretório da cena vira symlink para fora do projeto.
        assert!(fs::remove_dir_all(fixture.scenes()).is_ok());
        let outside_canonical = fs::canonicalize(&outside).unwrap_or_default();
        assert!(std::os::unix::fs::symlink(&outside_canonical, fixture.scenes()).is_ok());
        let error = write_atomic(&root, "scenes/main.scene.json", b"novo").err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("SCENE_WRITE_PATH_UNSAFE")
        );
        assert_eq!(
            fs::read_to_string(&outside_file).ok().as_deref(),
            Some("fora")
        );
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn write_to_symlinked_file_and_parent_escape_are_refused() {
        let fixture = Fixture::new();
        let root = fs::canonicalize(&fixture.dir).unwrap_or_default();
        let outside = PathBuf::from(format!("{}-outside-file", fixture.dir));
        assert!(fs::write(&outside, "fora").is_ok());
        assert!(fs::remove_file(fixture.scene()).is_ok());
        let outside_canonical = fs::canonicalize(&outside).unwrap_or_default();
        assert!(std::os::unix::fs::symlink(&outside_canonical, fixture.scene()).is_ok());
        let error = write_atomic(&root, "scenes/main.scene.json", b"novo").err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("SCENE_WRITE_PATH_UNSAFE")
        );
        assert_eq!(fs::read_to_string(&outside).ok().as_deref(), Some("fora"));
        let escape = contained_write_target(&root, "../evil.scene.json").err();
        assert_eq!(
            escape.as_ref().map(|e| e.code.as_ref()),
            Some("SCENE_WRITE_PATH_UNSAFE")
        );
        let _ = fs::remove_file(&outside);
    }

    #[test]
    fn expired_deadline_while_waiting_the_writer_lock_times_out() {
        let fixture = Fixture::new();
        let request = fixture.request("locked", 0, move_hero(1.0));
        let _guard = APPLIED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let expired = Deadline {
            end: Clock::now() - Duration::from_millis(1),
        };
        let error = scene_patch(&request, expired).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("INTERNAL_TIMEOUT")
        );
        assert_eq!(fixture.read(), SCENE);
    }
}
