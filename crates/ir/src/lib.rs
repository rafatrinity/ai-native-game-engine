//! IR v1 declarativo e validação de contratos (zero I/O, zero nuvem).
//!
//! Parser, validador (JSON Schema congelado em `schemas/ir/v1/` + regras
//! semânticas de `docs/architecture/01-ir-and-schemas.md`), migrações
//! forward-only de `schema_version` e diagnósticos estruturados no formato
//! do erro MCP v1 (`schemas/mcp/v1/error.schema.json`).
//!
//! Zero I/O: tudo opera sobre `&str`/`serde_json::Value` em memória. Quem
//! lê arquivos é o chamador (CLI/MCP); este crate nunca toca disco ou rede
//! (o validador de schema roda offline, com registry embutido).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

pub mod pak;

/// Versão maior atual do IR. Mudança incompatível exige nova versão + ADR.
pub const CURRENT_SCHEMA_VERSION: u64 = 1;

/// Severidade de um diagnóstico (mesmos valores do erro MCP v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Impede o uso do documento/projeto.
    Error,
    /// Não impede, mas deve ser corrigido.
    Warning,
    /// Informação.
    Info,
}

/// Diagnóstico estruturado e acionável (formato do erro MCP v1).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    /// Código estável com namespace (ex.: `IR_SCHEMA_VIOLATION`).
    pub code: String,
    /// Severidade.
    pub severity: Severity,
    /// Arquivo relativo ao projeto, quando aplicável.
    pub file: Option<String>,
    /// Linha (1-based), quando aplicável.
    pub line: Option<u32>,
    /// JSON Pointer (RFC 6901) para o ponto exato, quando aplicável.
    pub json_pointer: Option<String>,
    /// O fato, em linguagem direta.
    pub message: String,
    /// Correção mínima sugerida.
    pub suggestion: Option<String>,
    /// Repetir a mesma operação pode funcionar?
    pub retryable: bool,
}

impl Diagnostic {
    fn error(
        code: &str,
        file: &str,
        json_pointer: Option<String>,
        message: String,
        suggestion: Option<String>,
    ) -> Self {
        Self {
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
}

/// Tipos de documento do IR v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    /// `project.toml` (manifesto).
    Project,
    /// `scenes/*.scene.json` (inclui chunks).
    Scene,
    /// `materials/*.material.json`.
    Material,
    /// `physics/*.physics.json`.
    Physics,
    /// `tests/cameras/*.json`.
    TestCamera,
    /// `tests/scenarios/*.json`.
    TestScenario,
}

impl DocumentKind {
    /// Detecta o tipo pelo caminho relativo ao projeto.
    pub fn from_path(path: &str) -> Option<Self> {
        if path == "project.toml" {
            Some(Self::Project)
        } else if path.ends_with(".scene.json") {
            Some(Self::Scene)
        } else if path.ends_with(".material.json") {
            Some(Self::Material)
        } else if path.ends_with(".physics.json") {
            Some(Self::Physics)
        } else if path.starts_with("tests/cameras/") && path.ends_with(".json") {
            Some(Self::TestCamera)
        } else if path.starts_with("tests/scenarios/") && path.ends_with(".json") {
            Some(Self::TestScenario)
        } else {
            None
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Project => 0,
            Self::Scene => 1,
            Self::Material => 2,
            Self::Physics => 3,
            Self::TestCamera => 4,
            Self::TestScenario => 5,
        }
    }

    fn schema_json(self) -> &'static str {
        match self {
            Self::Project => include_str!("../../../schemas/ir/v1/project.schema.json"),
            Self::Scene => include_str!("../../../schemas/ir/v1/scene.schema.json"),
            Self::Material => include_str!("../../../schemas/ir/v1/material.schema.json"),
            Self::Physics => include_str!("../../../schemas/ir/v1/physics.schema.json"),
            Self::TestCamera => include_str!("../../../schemas/ir/v1/test-camera.schema.json"),
            Self::TestScenario => include_str!("../../../schemas/ir/v1/test-scenario.schema.json"),
        }
    }
}

const COMMON_SCHEMA: &str = include_str!("../../../schemas/ir/v1/common.schema.json");
const ALL_KINDS: [DocumentKind; 6] = [
    DocumentKind::Project,
    DocumentKind::Scene,
    DocumentKind::Material,
    DocumentKind::Physics,
    DocumentKind::TestCamera,
    DocumentKind::TestScenario,
];

/// Faz parse de um documento do IR (JSON, ou TOML para `project.toml`).
///
/// Não valida schema; use [`parse_and_validate`] para os dois passos.
pub fn parse_document(
    kind: DocumentKind,
    file: &str,
    content: &str,
) -> Result<Value, Vec<Diagnostic>> {
    match kind {
        DocumentKind::Project => {
            let parsed: Result<toml::Value, _> = toml::from_str(content);
            match parsed {
                Ok(toml_value) => serde_json::to_value(toml_value).map_err(|e| {
                    vec![Diagnostic::error(
                        "IR_PARSE_ERROR",
                        file,
                        None,
                        format!("project.toml nao converte para JSON: {e}"),
                        None,
                    )]
                }),
                Err(e) => {
                    let mut d = Diagnostic::error(
                        "IR_PARSE_ERROR",
                        file,
                        None,
                        format!("TOML invalido: {}", e.message()),
                        Some("Corrija a sintaxe do TOML na linha indicada.".to_string()),
                    );
                    d.line = e
                        .span()
                        .map(|span| content[..span.start].matches('\n').count() as u32 + 1);
                    Err(vec![d])
                }
            }
        }
        _ => serde_json::from_str(content).map_err(|e| {
            let mut d = Diagnostic::error(
                "IR_PARSE_ERROR",
                file,
                None,
                format!("JSON invalido: {e}"),
                Some("Corrija a sintaxe do JSON na linha/coluna indicada.".to_string()),
            );
            d.line = u32::try_from(e.line()).ok().filter(|l| *l > 0);
            vec![d]
        }),
    }
}

fn schema_version_of(value: &Value) -> Option<u64> {
    value.get("schema_version").and_then(Value::as_u64)
}

fn version_diagnostic(file: &str, value: &Value) -> Option<Diagnostic> {
    match value.get("schema_version") {
        None => Some(Diagnostic::error(
            "IR_SCHEMA_VIOLATION",
            file,
            Some("/schema_version".to_string()),
            "campo obrigatorio ausente: schema_version".to_string(),
            Some(format!(
                "Adicione \"schema_version\": {CURRENT_SCHEMA_VERSION} ao documento."
            )),
        )),
        Some(v) => match v.as_u64() {
            Some(CURRENT_SCHEMA_VERSION) => None,
            Some(other) => Some(Diagnostic::error(
                "IR_UNSUPPORTED_VERSION",
                file,
                Some("/schema_version".to_string()),
                format!(
                    "schema_version {other} nao suportada (atual: {CURRENT_SCHEMA_VERSION}); \
                     migracao e forward-only e nao existe caminho de {other} para {CURRENT_SCHEMA_VERSION}"
                ),
                Some(
                    "Atualize a engine ou migre o documento com uma versao que suporte esse schema_version."
                        .to_string(),
                ),
            )),
            None => Some(Diagnostic::error(
                "IR_SCHEMA_VIOLATION",
                file,
                Some("/schema_version".to_string()),
                "schema_version deve ser um inteiro".to_string(),
                Some(format!("Use \"schema_version\": {CURRENT_SCHEMA_VERSION}.")),
            )),
        },
    }
}

/// Valida um documento já parseado contra o schema congelado do IR v1.
///
/// Retorna diagnósticos ordenados deterministicamente (pointer, código,
/// mensagem); vazio significa válido.
pub fn validate_document(kind: DocumentKind, file: &str, value: &Value) -> Vec<Diagnostic> {
    if let Some(d) = version_diagnostic(file, value) {
        return vec![d];
    }
    let validator = match cached_validator(kind) {
        Ok(v) => v,
        Err(mut diagnostics) => {
            for diagnostic in &mut diagnostics {
                diagnostic.file = Some(file.to_string());
            }
            return diagnostics;
        }
    };
    let mut diagnostics: Vec<Diagnostic> = validator
        .iter_errors(value)
        .map(|e| {
            let pointer = e.instance_path().to_string();
            Diagnostic::error(
                "IR_SCHEMA_VIOLATION",
                file,
                Some(pointer),
                e.to_string(),
                Some(
                    "Ajuste o campo conforme schemas/ir/v1/ e docs/architecture/01-ir-and-schemas.md."
                        .to_string(),
                ),
            )
        })
        .collect();
    sort_diagnostics(&mut diagnostics);
    diagnostics
}

fn add_schema<'a>(
    registry: jsonschema::RegistryBuilder<'a>,
    text: &str,
) -> Result<jsonschema::RegistryBuilder<'a>, Vec<Diagnostic>> {
    let schema: Value = serde_json::from_str(text).map_err(|e| {
        vec![Diagnostic::error(
            "INTERNAL_SCHEMA_INVALID",
            "schemas/ir/v1",
            None,
            format!("schema embutido nao parseia: {e}"),
            None,
        )]
    })?;
    let id = schema
        .get("$id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    registry.add(&id, schema).map_err(|e| {
        vec![Diagnostic::error(
            "INTERNAL_SCHEMA_INVALID",
            "schemas/ir/v1",
            None,
            format!("registry de schemas falhou: {e}"),
            None,
        )]
    })
}

fn build_registry() -> Result<jsonschema::Registry<'static>, Vec<Diagnostic>> {
    let mut registry = add_schema(jsonschema::Registry::new(), COMMON_SCHEMA)?;
    for kind in ALL_KINDS {
        registry = add_schema(registry, kind.schema_json())?;
    }
    registry.prepare().map_err(|e| {
        vec![Diagnostic::error(
            "INTERNAL_SCHEMA_INVALID",
            "schemas/ir/v1",
            None,
            format!("registry de schemas falhou: {e}"),
            None,
        )]
    })
}

/// Registry embutido construído uma única vez por processo (issue #67:
/// validar documento não pode recompilar os schemas a cada chamada).
fn cached_registry() -> Result<&'static jsonschema::Registry<'static>, Vec<Diagnostic>> {
    static REGISTRY: OnceLock<Result<jsonschema::Registry<'static>, Vec<Diagnostic>>> =
        OnceLock::new();
    match REGISTRY.get_or_init(build_registry) {
        Ok(registry) => Ok(registry),
        Err(diagnostics) => Err(diagnostics.clone()),
    }
}

/// Validador compilado por tipo de documento, cacheado com `OnceLock` no
/// mesmo padrão do registry do MCP.
fn cached_validator(kind: DocumentKind) -> Result<&'static jsonschema::Validator, Vec<Diagnostic>> {
    static VALIDATORS: OnceLock<[Result<jsonschema::Validator, Vec<Diagnostic>>; 6]> =
        OnceLock::new();
    let validators = VALIDATORS.get_or_init(|| {
        ALL_KINDS.map(|kind| {
            let registry = cached_registry()?;
            let schema: Value = serde_json::from_str(kind.schema_json()).map_err(|e| {
                vec![Diagnostic::error(
                    "INTERNAL_SCHEMA_INVALID",
                    "schemas/ir/v1",
                    None,
                    format!("schema embutido nao parseia: {e}"),
                    None,
                )]
            })?;
            jsonschema::options()
                .with_registry(registry)
                .offline()
                .build(&schema)
                .map_err(|e| {
                    vec![Diagnostic::error(
                        "INTERNAL_SCHEMA_INVALID",
                        "schemas/ir/v1",
                        None,
                        format!("schema embutido nao compila: {e}"),
                        None,
                    )]
                })
        })
    });
    match &validators[kind.index()] {
        Ok(validator) => Ok(validator),
        Err(diagnostics) => Err(diagnostics.clone()),
    }
}

/// Parse + validação de schema em um passo.
pub fn parse_and_validate(
    kind: DocumentKind,
    file: &str,
    content: &str,
) -> Result<Value, Vec<Diagnostic>> {
    let value = parse_document(kind, file, content)?;
    let diagnostics = validate_document(kind, file, &value);
    if diagnostics.is_empty() {
        Ok(value)
    } else {
        Err(diagnostics)
    }
}

/// Um passo de migração: transforma um documento da versão N para N+1.
pub type MigrationStep = fn(Value) -> Result<Value, Vec<Diagnostic>>;

/// Migra um documento para [`CURRENT_SCHEMA_VERSION`], forward-only.
///
/// Na v1 ainda não existe versão anterior: documento atual passa intacto e
/// qualquer outra versão é erro estruturado. Quando a v2 existir, o passo
/// 1 → 2 entra na tabela de passos e documentos v1 migram automaticamente.
pub fn migrate_document(
    _kind: DocumentKind,
    file: &str,
    value: Value,
) -> Result<Value, Vec<Diagnostic>> {
    migrate_with_steps(file, value, &[])
}

fn migrate_with_steps(
    file: &str,
    value: Value,
    steps: &[(u64, MigrationStep)],
) -> Result<Value, Vec<Diagnostic>> {
    let Some(mut version) = schema_version_of(&value) else {
        return Err(vec![Diagnostic::error(
            "IR_SCHEMA_VIOLATION",
            file,
            Some("/schema_version".to_string()),
            "campo obrigatorio ausente: schema_version".to_string(),
            Some(format!(
                "Adicione \"schema_version\": {CURRENT_SCHEMA_VERSION} ao documento."
            )),
        )]);
    };
    if version > CURRENT_SCHEMA_VERSION {
        return Err(vec![Diagnostic::error(
            "IR_UNSUPPORTED_VERSION",
            file,
            Some("/schema_version".to_string()),
            format!(
                "schema_version {version} e mais nova que a suportada ({CURRENT_SCHEMA_VERSION}); \
                 downgrade nao existe"
            ),
            Some("Atualize a engine para ler este documento.".to_string()),
        )]);
    }
    let mut current = value;
    while version < CURRENT_SCHEMA_VERSION {
        let Some((_, step)) = steps.iter().find(|(from, _)| *from == version) else {
            return Err(vec![Diagnostic::error(
                "IR_UNSUPPORTED_VERSION",
                file,
                Some("/schema_version".to_string()),
                format!(
                    "sem caminho de migracao de schema_version {version} para {CURRENT_SCHEMA_VERSION}"
                ),
                None,
            )]);
        };
        current = step(current)?;
        version += 1;
        if let Some(obj) = current.as_object_mut() {
            obj.insert("schema_version".to_string(), Value::from(version));
        }
    }
    Ok(current)
}

/// Conjunto de documentos de um projeto, já parseados (zero I/O).
///
/// `documents` mapeia caminho relativo → documento parseado, incluindo as
/// cenas/chunks do manifesto, materiais, física e testes. `BTreeMap`
/// garante iteração determinística.
#[derive(Debug, Clone)]
pub struct ProjectDocuments {
    /// Caminho do manifesto (normalmente `project.toml`).
    pub manifest_path: String,
    /// Manifesto parseado.
    pub manifest: Value,
    /// Demais documentos por caminho relativo.
    pub documents: BTreeMap<String, Value>,
}

/// Validação completa e determinística de um projeto multi-cena/chunk:
/// schema de todos os documentos + regras semânticas (IDs únicos,
/// `entry_scene`, pais sem ciclo, câmera principal única, referências,
/// quaternion normalizado, `near < far`, bounds).
///
/// Diagnósticos ordenados por (arquivo, pointer, código, mensagem).
pub fn validate_project(project: &ProjectDocuments) -> Vec<Diagnostic> {
    let mut out = validate_document(
        DocumentKind::Project,
        &project.manifest_path,
        &project.manifest,
    );
    for (path, doc) in &project.documents {
        match DocumentKind::from_path(path) {
            Some(kind) => out.extend(validate_document(kind, path, doc)),
            None => out.push(Diagnostic::error(
                "IR_UNKNOWN_DOCUMENT",
                path,
                None,
                "documento nao reconhecido pelo IR v1".to_string(),
                Some(
                    "Use project.toml, *.scene.json, *.material.json, *.physics.json ou tests/{cameras,scenarios}/*.json."
                        .to_string(),
                ),
            )),
        }
    }
    out.extend(semantic_checks(project));
    sort_diagnostics(&mut out);
    out.dedup();
    out
}

fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|a, b| {
        (
            a.file.as_deref().unwrap_or_default(),
            a.json_pointer.as_deref().unwrap_or_default(),
            a.code.as_str(),
            a.message.as_str(),
        )
            .cmp(&(
                b.file.as_deref().unwrap_or_default(),
                b.json_pointer.as_deref().unwrap_or_default(),
                b.code.as_str(),
                b.message.as_str(),
            ))
    });
}

fn as_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn as_array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn duplicate_check(
    out: &mut Vec<Diagnostic>,
    file: &str,
    pointer_prefix: &str,
    ids: &[(usize, &str)],
    what: &str,
) {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (index, id) in ids {
        if !seen.insert(id) {
            out.push(Diagnostic::error(
                "IR_DUPLICATE_ID",
                file,
                Some(format!("{pointer_prefix}/{index}/id")),
                format!("{what} duplicado: {id}"),
                Some("IDs sao unicos no escopo e imutaveis; escolha outro ID.".to_string()),
            ));
        }
    }
}

fn semantic_checks(project: &ProjectDocuments) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let manifest = &project.manifest;
    let mfile = project.manifest_path.as_str();

    let scenes = as_array(manifest, "scenes");
    let scene_ids: Vec<(usize, &str)> = scenes
        .iter()
        .enumerate()
        .filter_map(|(i, s)| as_str(s, "id").map(|id| (i, id)))
        .collect();
    duplicate_check(&mut out, mfile, "/scenes", &scene_ids, "id de cena");
    let scene_id_set: BTreeSet<&str> = scene_ids.iter().map(|(_, id)| *id).collect();

    if let Some(entry) = as_str(manifest, "entry_scene") {
        if !scene_id_set.contains(entry) {
            out.push(Diagnostic::error(
                "IR_UNRESOLVED_REFERENCE",
                mfile,
                Some("/entry_scene".to_string()),
                format!("entry_scene nao existe no manifesto: {entry}"),
                Some("Aponte entry_scene para uma cena listada em scenes.".to_string()),
            ));
        }
    }
    if let Some(export) = manifest.get("export") {
        if let Some(default) = as_str(export, "default_target") {
            let targets: BTreeSet<&str> = as_array(export, "targets")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            if !targets.contains(default) {
                out.push(Diagnostic::error(
                    "IR_UNRESOLVED_REFERENCE",
                    mfile,
                    Some("/export/default_target".to_string()),
                    format!("default_target fora de targets: {default}"),
                    None,
                ));
            }
        }
    }

    let mut chunk_ids: Vec<(String, usize, &str)> = Vec::new();
    let mut expected_scene_id: BTreeMap<&str, &str> = BTreeMap::new();
    for (i, scene) in scenes.iter().enumerate() {
        if let (Some(id), Some(path)) = (as_str(scene, "id"), as_str(scene, "path")) {
            expected_scene_id.insert(path, id);
            if !project.documents.contains_key(path) {
                out.push(Diagnostic::error(
                    "IR_UNRESOLVED_REFERENCE",
                    mfile,
                    Some(format!("/scenes/{i}/path")),
                    format!("arquivo de cena nao fornecido: {path}"),
                    None,
                ));
            }
        }
        for (j, chunk) in as_array(scene, "chunks").iter().enumerate() {
            if let Some(id) = as_str(chunk, "id") {
                chunk_ids.push((format!("/scenes/{i}/chunks"), j, id));
            }
            if let (Some(id), Some(path)) = (as_str(chunk, "id"), as_str(chunk, "path")) {
                expected_scene_id.insert(path, id);
                if !project.documents.contains_key(path) {
                    out.push(Diagnostic::error(
                        "IR_UNRESOLVED_REFERENCE",
                        mfile,
                        Some(format!("/scenes/{i}/chunks/{j}/path")),
                        format!("arquivo de chunk nao fornecido: {path}"),
                        None,
                    ));
                }
            }
            if let Some(bounds) = chunk.get("bounds") {
                let min = bounds.get("min").and_then(Value::as_array);
                let max = bounds.get("max").and_then(Value::as_array);
                if let (Some(min), Some(max)) = (min, max) {
                    let inverted = min
                        .iter()
                        .zip(max.iter())
                        .any(|(a, b)| a.as_f64().unwrap_or(0.0) > b.as_f64().unwrap_or(0.0));
                    if inverted {
                        out.push(Diagnostic::error(
                            "IR_SCHEMA_VIOLATION",
                            mfile,
                            Some(format!("/scenes/{i}/chunks/{j}/bounds")),
                            "bounds.min deve ser <= bounds.max em todos os eixos".to_string(),
                            None,
                        ));
                    }
                }
            }
        }
    }
    {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for (prefix, index, id) in &chunk_ids {
            if !seen.insert(id) || scene_id_set.contains(id) {
                out.push(Diagnostic::error(
                    "IR_DUPLICATE_ID",
                    mfile,
                    Some(format!("{prefix}/{index}/id")),
                    format!("id de chunk duplicado ou colide com cena: {id}"),
                    None,
                ));
            }
        }
    }

    let mut physics_materials: BTreeSet<&str> = BTreeSet::new();
    let mut physics_layers: BTreeSet<&str> = BTreeSet::new();
    for (path, doc) in &project.documents {
        if DocumentKind::from_path(path) != Some(DocumentKind::Physics) {
            continue;
        }
        let materials: Vec<(usize, &str)> = as_array(doc, "materials")
            .iter()
            .enumerate()
            .filter_map(|(i, m)| as_str(m, "id").map(|id| (i, id)))
            .collect();
        duplicate_check(
            &mut out,
            path,
            "/materials",
            &materials,
            "id de material fisico",
        );
        physics_materials.extend(materials.iter().map(|(_, id)| *id));
        let layers: Vec<(usize, &str)> = as_array(doc, "layers")
            .iter()
            .enumerate()
            .filter_map(|(i, l)| as_str(l, "id").map(|id| (i, id)))
            .collect();
        duplicate_check(
            &mut out,
            path,
            "/layers",
            &layers,
            "id de camada de colisao",
        );
        physics_layers.extend(layers.iter().map(|(_, id)| *id));
    }
    for (path, doc) in &project.documents {
        if DocumentKind::from_path(path) != Some(DocumentKind::Physics) {
            continue;
        }
        for (i, layer) in as_array(doc, "layers").iter().enumerate() {
            for (j, other) in as_array(layer, "collides_with").iter().enumerate() {
                if let Some(other) = other.as_str() {
                    if !physics_layers.contains(other) {
                        out.push(Diagnostic::error(
                            "IR_UNRESOLVED_REFERENCE",
                            path,
                            Some(format!("/layers/{i}/collides_with/{j}")),
                            format!("camada de colisao nao existe: {other}"),
                            None,
                        ));
                    }
                }
            }
        }
    }

    let mut all_entity_ids: BTreeSet<&str> = BTreeSet::new();
    let mut scene_entities: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (path, doc) in &project.documents {
        if DocumentKind::from_path(path) != Some(DocumentKind::Scene) {
            continue;
        }
        if let Some(expected) = expected_scene_id.get(path.as_str()) {
            let actual = doc.get("scene").and_then(|s| as_str(s, "id"));
            if actual != Some(*expected) {
                out.push(Diagnostic::error(
                    "IR_UNRESOLVED_REFERENCE",
                    path,
                    Some("/scene/id".to_string()),
                    format!(
                        "scene.id ({}) difere do id do manifesto ({expected})",
                        actual.unwrap_or("<ausente>")
                    ),
                    None,
                ));
            }
        }
        let entities = as_array(doc, "entities");
        let entity_ids: Vec<(usize, &str)> = entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| as_str(e, "id").map(|id| (i, id)))
            .collect();
        duplicate_check(&mut out, path, "/entities", &entity_ids, "id de entidade");
        let entity_set: BTreeSet<&str> = entity_ids.iter().map(|(_, id)| *id).collect();
        all_entity_ids.extend(entity_set.iter().copied());
        if let Some(scene_id) = doc.get("scene").and_then(|s| as_str(s, "id")) {
            scene_entities.insert(scene_id, entity_set.clone());
        }

        let parent_of: BTreeMap<&str, Option<&str>> = entities
            .iter()
            .filter_map(|e| as_str(e, "id").map(|id| (id, as_str(e, "parent"))))
            .collect();
        let mut main_cameras = 0usize;
        for (i, entity) in entities.iter().enumerate() {
            if let Some(parent) = as_str(entity, "parent") {
                if !entity_set.contains(parent) {
                    out.push(Diagnostic::error(
                        "IR_UNRESOLVED_REFERENCE",
                        path,
                        Some(format!("/entities/{i}/parent")),
                        format!("parent nao existe na cena: {parent}"),
                        None,
                    ));
                }
            }
            if let Some(rotation) = entity
                .get("transform")
                .and_then(|t| t.get("rotation"))
                .and_then(Value::as_array)
            {
                let norm: f64 = rotation
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(|c| c * c)
                    .sum::<f64>()
                    .sqrt();
                if (norm - 1.0).abs() > 1e-3 {
                    out.push(Diagnostic::error(
                        "IR_SCHEMA_VIOLATION",
                        path,
                        Some(format!("/entities/{i}/transform/rotation")),
                        format!("quaternion nao normalizado (norma {norm:.4})"),
                        Some("Normalize o quaternion [x, y, z, w].".to_string()),
                    ));
                }
            }
            for (j, component) in as_array(entity, "components").iter().enumerate() {
                let pointer = format!("/entities/{i}/components/{j}");
                match as_str(component, "type") {
                    Some("camera") => {
                        if component.get("main").and_then(Value::as_bool) == Some(true) {
                            main_cameras += 1;
                        }
                        let near = component.get("near").and_then(Value::as_f64);
                        let far = component.get("far").and_then(Value::as_f64);
                        if let (Some(near), Some(far)) = (near, far) {
                            if near >= far {
                                out.push(Diagnostic::error(
                                    "IR_SCHEMA_VIOLATION",
                                    path,
                                    Some(pointer.clone()),
                                    format!("camera near ({near}) deve ser < far ({far})"),
                                    None,
                                ));
                            }
                        }
                    }
                    Some("mesh_renderer") => {
                        if let Some(material) = as_str(component, "material") {
                            if !project.documents.contains_key(material) {
                                out.push(Diagnostic::error(
                                    "IR_UNRESOLVED_REFERENCE",
                                    path,
                                    Some(format!("{pointer}/material")),
                                    format!("material nao fornecido: {material}"),
                                    None,
                                ));
                            }
                        }
                    }
                    Some("rigid_body") => {
                        if let Some(material) = as_str(component, "physics_material") {
                            if !physics_materials.contains(material) {
                                out.push(Diagnostic::error(
                                    "IR_UNRESOLVED_REFERENCE",
                                    path,
                                    Some(format!("{pointer}/physics_material")),
                                    format!("material fisico nao existe: {material}"),
                                    None,
                                ));
                            }
                        }
                        if let Some(layer) = as_str(component, "collision_layer") {
                            if !physics_layers.contains(layer) {
                                out.push(Diagnostic::error(
                                    "IR_UNRESOLVED_REFERENCE",
                                    path,
                                    Some(format!("{pointer}/collision_layer")),
                                    format!("camada de colisao nao existe: {layer}"),
                                    None,
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if main_cameras > 1 {
            out.push(Diagnostic::error(
                "IR_SCHEMA_VIOLATION",
                path,
                Some("/entities".to_string()),
                format!("cena com {main_cameras} cameras main; no maximo uma"),
                None,
            ));
        }
        for entity in entities {
            let Some(start) = as_str(entity, "id") else {
                continue;
            };
            let mut visited: BTreeSet<&str> = BTreeSet::new();
            let mut cursor = Some(start);
            while let Some(id) = cursor {
                if !visited.insert(id) {
                    out.push(Diagnostic::error(
                        "IR_SCHEMA_VIOLATION",
                        path,
                        Some("/entities".to_string()),
                        format!("ciclo de parent envolvendo a entidade: {start}"),
                        Some("Quebre o ciclo ajustando parent.".to_string()),
                    ));
                    break;
                }
                cursor = parent_of.get(id).copied().flatten();
            }
        }
    }

    for (path, doc) in &project.documents {
        if DocumentKind::from_path(path) != Some(DocumentKind::Physics) {
            continue;
        }
        for (i, constraint) in as_array(doc, "constraints").iter().enumerate() {
            for key in ["body_a", "body_b"] {
                if let Some(body) = as_str(constraint, key) {
                    if !all_entity_ids.contains(body) {
                        out.push(Diagnostic::error(
                            "IR_UNRESOLVED_REFERENCE",
                            path,
                            Some(format!("/constraints/{i}/{key}")),
                            format!("entidade da constraint nao existe: {body}"),
                            None,
                        ));
                    }
                }
            }
        }
    }

    for (path, doc) in &project.documents {
        let kind = DocumentKind::from_path(path);
        if kind != Some(DocumentKind::TestCamera) && kind != Some(DocumentKind::TestScenario) {
            continue;
        }
        let scene_id = doc.get("test").and_then(|t| as_str(t, "scene"));
        if let Some(scene_id) = scene_id {
            if !scene_id_set.contains(scene_id) {
                out.push(Diagnostic::error(
                    "IR_UNRESOLVED_REFERENCE",
                    path,
                    Some("/test/scene".to_string()),
                    format!("cena do teste nao existe no manifesto: {scene_id}"),
                    None,
                ));
            } else if kind == Some(DocumentKind::TestCamera) {
                if let Some(camera) = as_str(doc, "camera_entity") {
                    let known = scene_entities
                        .get(scene_id)
                        .is_some_and(|set| set.contains(camera));
                    if !known {
                        out.push(Diagnostic::error(
                            "IR_UNRESOLVED_REFERENCE",
                            path,
                            Some("/camera_entity".to_string()),
                            format!("camera_entity nao existe na cena {scene_id}: {camera}"),
                            None,
                        ));
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(e) => unreachable!("esperado Ok, veio Err: {e:?}"),
        }
    }

    fn must_err<T: std::fmt::Debug, E>(result: Result<T, E>) -> E {
        match result {
            Ok(value) => unreachable!("esperado Err, veio Ok: {value:?}"),
            Err(e) => e,
        }
    }

    fn must_some<T>(option: Option<T>) -> T {
        match option {
            Some(value) => value,
            None => unreachable!("esperado Some, veio None"),
        }
    }

    fn valid_scene() -> Value {
        json!({
            "schema_version": 1,
            "scene": {"id": "main_hall", "name": "Main Hall"},
            "entities": [
                {"id": "hero", "parent": null,
                 "transform": {"position": [0, 1, 0], "rotation": [0, 0, 0, 1]},
                 "components": [
                     {"type": "mesh_renderer",
                      "mesh": {"path": "assets/models/hero.gltf"},
                      "material": "materials/hero.material.json"},
                     {"type": "rigid_body", "body_type": "dynamic", "mass_kg": 80,
                      "physics_material": "default",
                      "shape": {"kind": "capsule", "radius": 0.35, "height": 1.8},
                      "collision_layer": "characters"}
                 ]},
                {"id": "main_camera", "parent": null,
                 "components": [{"type": "camera", "projection": "perspective",
                                 "fov_deg": 60, "near": 0.1, "far": 500, "main": true}]}
            ]
        })
    }

    fn valid_project() -> ProjectDocuments {
        let manifest = parse_and_validate(
            DocumentKind::Project,
            "project.toml",
            r#"
schema_version = 1
entry_scene = "main_hall"

[project]
id = "demo"
name = "Demo"
version = "0.1.0"

[[scenes]]
id = "main_hall"
path = "scenes/main_hall.scene.json"

[[scenes.chunks]]
id = "main_hall_west"
path = "scenes/chunks/west.scene.json"

[determinism]
tick_rate_hz = 60

[export]
targets = ["linux-x64"]
default_target = "linux-x64"
"#,
        );
        let manifest = must(manifest);
        let mut documents = BTreeMap::new();
        documents.insert("scenes/main_hall.scene.json".to_string(), valid_scene());
        documents.insert(
            "scenes/chunks/west.scene.json".to_string(),
            json!({"schema_version": 1,
                   "scene": {"id": "main_hall_west", "name": "West"},
                   "entities": []}),
        );
        documents.insert(
            "materials/hero.material.json".to_string(),
            json!({"schema_version": 1,
                   "material": {"id": "hero", "name": "Hero"},
                   "shading_model": "pbr_metallic_roughness", "roughness": 0.4}),
        );
        documents.insert(
            "physics/default.physics.json".to_string(),
            json!({"schema_version": 1,
                   "world": {"id": "default_world", "gravity": [0, -9.81, 0]},
                   "tick": {"rate_hz": 60},
                   "materials": [{"id": "default", "friction": 0.6, "restitution": 0.1}],
                   "layers": [{"id": "characters", "collides_with": ["characters"]}],
                   "constraints": []}),
        );
        documents.insert(
            "tests/cameras/main_hall.json".to_string(),
            json!({"schema_version": 1,
                   "test": {"id": "main_hall_hero", "scene": "main_hall"},
                   "camera_entity": "main_camera",
                   "resolution": {"width": 640, "height": 480},
                   "passes": ["color"],
                   "golden": {"path": "tests/golden/main_hall.png",
                              "sha256": format!("sha256:{}", "0".repeat(64))}}),
        );
        ProjectDocuments {
            manifest_path: "project.toml".to_string(),
            manifest,
            documents,
        }
    }

    #[test]
    fn schema_registry_and_validators_are_cached_once() {
        let first = must(cached_registry());
        let second = must(cached_registry());
        assert!(std::ptr::eq(first, second));
        for kind in ALL_KINDS {
            let first = must(cached_validator(kind));
            let second = must(cached_validator(kind));
            assert!(std::ptr::eq(first, second), "{kind:?}");
        }
    }

    #[test]
    fn valid_project_multi_scene_chunk_passes() {
        assert_eq!(validate_project(&valid_project()), Vec::new());
    }

    #[test]
    fn schema_violation_has_code_and_pointer() {
        let mut scene = valid_scene();
        scene["entities"][0]["id"] = json!("Hero!");
        let diagnostics =
            validate_document(DocumentKind::Scene, "scenes/main_hall.scene.json", &scene);
        assert!(!diagnostics.is_empty());
        assert!(diagnostics
            .iter()
            .all(|d| d.code == "IR_SCHEMA_VIOLATION" && d.json_pointer.is_some()));
    }

    #[test]
    fn missing_and_future_schema_version() {
        let missing = json!({"scene": {"id": "s", "name": "S"}, "entities": []});
        let d = validate_document(DocumentKind::Scene, "s.scene.json", &missing);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].json_pointer.as_deref(), Some("/schema_version"));

        let future =
            json!({"schema_version": 2, "scene": {"id": "s", "name": "S"}, "entities": []});
        let d = validate_document(DocumentKind::Scene, "s.scene.json", &future);
        assert_eq!(d[0].code, "IR_UNSUPPORTED_VERSION");
    }

    #[test]
    fn parse_error_reports_line() {
        let err = must_err(parse_document(
            DocumentKind::Scene,
            "s.scene.json",
            "{\n  \"a\": }",
        ));
        assert_eq!(err[0].code, "IR_PARSE_ERROR");
        assert_eq!(err[0].line, Some(2));
    }

    #[test]
    fn duplicate_entity_and_parent_cycle_are_semantic_errors() {
        let mut project = valid_project();
        let scene = must_some(project.documents.get_mut("scenes/main_hall.scene.json"));
        must_some(scene["entities"].as_array_mut()).push(json!({
            "id": "hero", "parent": "loop_a", "components": []
        }));
        must_some(scene["entities"].as_array_mut()).push(json!({
            "id": "loop_a", "parent": "loop_b", "components": []
        }));
        must_some(scene["entities"].as_array_mut()).push(json!({
            "id": "loop_b", "parent": "loop_a", "components": []
        }));
        let diagnostics = validate_project(&project);
        assert!(diagnostics.iter().any(|d| d.code == "IR_DUPLICATE_ID"));
        assert!(diagnostics
            .iter()
            .any(|d| d.message.contains("ciclo de parent")));
    }

    #[test]
    fn unresolved_references_are_reported() {
        let mut project = valid_project();
        project.manifest["entry_scene"] = json!("nao_existe");
        project.documents.remove("materials/hero.material.json");
        let diagnostics = validate_project(&project);
        assert!(diagnostics
            .iter()
            .any(|d| d.code == "IR_UNRESOLVED_REFERENCE"
                && d.json_pointer.as_deref() == Some("/entry_scene")));
        assert!(diagnostics
            .iter()
            .any(|d| d.message.contains("material nao fornecido")));
    }

    #[test]
    fn diagnostics_are_deterministic_and_mcp_shaped() {
        let mut project = valid_project();
        project.manifest["entry_scene"] = json!("nao_existe");
        let a = validate_project(&project);
        let b = validate_project(&project);
        assert_eq!(a, b);
        let serialized = must(serde_json::to_value(&a[0]));
        for key in [
            "code",
            "severity",
            "file",
            "line",
            "json_pointer",
            "message",
            "suggestion",
            "retryable",
        ] {
            assert!(serialized.get(key).is_some(), "faltou {key}");
        }
        assert_eq!(serialized["severity"], json!("error"));
    }

    fn step_v0_to_v1(mut value: Value) -> Result<Value, Vec<Diagnostic>> {
        value["migrated"] = json!(true);
        Ok(value)
    }

    #[test]
    fn migration_current_version_passes_and_future_fails() {
        let doc = valid_scene();
        assert_eq!(
            must(migrate_document(
                DocumentKind::Scene,
                "s.scene.json",
                doc.clone()
            )),
            doc
        );
        let future = json!({"schema_version": 99});
        let err = must_err(migrate_document(
            DocumentKind::Scene,
            "s.scene.json",
            future,
        ));
        assert_eq!(err[0].code, "IR_UNSUPPORTED_VERSION");
    }

    #[test]
    fn migration_chain_applies_steps_forward_only() {
        let doc = json!({"schema_version": 0, "scene": {"id": "s", "name": "S"}, "entities": []});
        let migrated = must(migrate_with_steps(
            "s.scene.json",
            doc,
            &[(0, step_v0_to_v1)],
        ));
        assert_eq!(migrated["schema_version"], json!(1));
        assert_eq!(migrated["migrated"], json!(true));

        let doc = json!({"schema_version": 0});
        let err = must_err(migrate_with_steps("s.scene.json", doc, &[]));
        assert_eq!(err[0].code, "IR_UNSUPPORTED_VERSION");
    }
}
