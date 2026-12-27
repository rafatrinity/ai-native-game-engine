//! `scene_patch`: escrita atômica de uma cena com controle otimista e idempotência.
//!
//! - A revisão é persistida em `extensions["engine:revision"]` do documento da
//!   cena (ausente = 0). A chave é namespaced porque o schema do IR v1 rejeita
//!   chaves de `extensions` sem `:`.
//! - O registro de idempotência vive na memória do processo: não sobrevive a
//!   reinício, não é compartilhado entre processos e cresce com o número de
//!   patches aplicados. Só respostas de sucesso são registradas. Após reinício,
//!   repetir um patch já aplicado falha com `SCENE_REVISION_CONFLICT`.
//! - Escritas são serializadas dentro do processo. Não há lock entre processos.
//! - `set_transform` substitui o transform inteiro; campos omitidos assumem os
//!   defaults do IR v1.
//! - `upsert_component` substitui o primeiro componente do mesmo tipo (ou
//!   anexa); `remove_component` remove todos os componentes do tipo.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use engine_ir::{validate_document, validate_project, Diagnostic, DocumentKind, Severity};
use engine_scene::{Component, Entity, EntityId, Scene, Transform};
use serde_json::{json, Map, Value};

use super::{hash_project, io_error, load_project, project_root, ToolError};

const REVISION_KEY: &str = "engine:revision";
const REVISION_POINTER: &str = "/extensions/engine:revision";

/// Chave de idempotência → (request completa, response). O mutex também
/// serializa as escritas do processo.
static APPLIED: Mutex<BTreeMap<String, (Value, Value)>> = Mutex::new(BTreeMap::new());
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

/// Grava via arquivo temporário no mesmo diretório seguido de `rename`.
fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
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
        .open(&temp)?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.set_permissions(fs::metadata(target)?.permissions()))
        .and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(super) fn scene_patch(request: &Value) -> Result<Value, ToolError> {
    let key = text(request, "idempotency_key")?;
    let mut applied = APPLIED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((previous, response)) = applied.get(key) {
        if previous == request {
            return Ok(response.clone());
        }
        return Err(ToolError::new(
            "INTERNAL_IDEMPOTENCY_KEY_REUSE",
            "idempotency_key já usada com outro payload.",
            Some("Gere uma nova chave para um patch diferente."),
        )
        .pointer("/idempotency_key"));
    }
    let response = execute(request)?;
    applied.insert(key.to_owned(), (request.clone(), response.clone()));
    Ok(response)
}

fn execute(request: &Value) -> Result<Value, ToolError> {
    let project_path = text(request, "project_path")?;
    let scene_id = text(request, "scene_id")?;
    let mut loaded = load_project(project_path)?;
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
    let target = project_root(project_path)?.join(&scene_path);
    loaded.raw.insert(scene_path.clone(), bytes.clone());
    let response = json!({
        "applied": true,
        "new_revision": new_revision,
        "new_ir_hash": hash_project(&loaded.raw),
        "changed_files": [scene_path],
        "diagnostics": diagnostics.iter().map(diagnostic_value).collect::<Vec<_>>()
    });
    write_atomic(&target, &bytes).map_err(io_error)?;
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
}
