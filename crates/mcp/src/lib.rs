//! Núcleo MCP v1 local: despacho validado e transporte JSON-RPC 2.0 por stdio.
//!
//! Limites de hardening (issue #67, sem mudar o schema v1): linha stdio de
//! até 1 MiB, `physics_step` de até 100_000 ticks, scan de projeto de até
//! 10_000 arquivos e 64 MiB somados, e deadline por chamada (`timeout_ms`
//! da request ou teto interno de 30 s) checado cooperativamente no scan, no
//! despacho e a cada tick da simulação. Estourar o deadline cancela o
//! trabalho com `INTERNAL_TIMEOUT`, não só a resposta. O servidor é
//! single-writer: escritas são serializadas neste processo e, para
//! `scene_patch`/`export_build`, entre processos pelo lock
//! `.engine.lock` na raiz do projeto (ver `scene_patch`). Cada chamada
//! gera uma linha de log JSON em `stderr` (ferramenta, duração, ok/erro, id
//! de correlação, sem payload); `stdout` carrega só JSON-RPC.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use engine_ir::{parse_document, validate_project, Diagnostic, DocumentKind, ProjectDocuments};
use engine_physics::{
    build_world, sha256_prefixed, validate_body_metadata, BodyKind, BodySpec, BuildWorldError,
    Vec3, World, WorldConfig,
};
use serde_json::{json, Value};

mod export_build;
mod regression_diff;
mod render_capture;
mod scene_patch;
mod shader_check;

const MCP_COMMON: &str = include_str!("../../../schemas/mcp/v1/common.schema.json");
const MCP_ERROR: &str = include_str!("../../../schemas/mcp/v1/error.schema.json");
const PROJECT_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/project-validate.request.schema.json");
const PROJECT_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/project-validate.response.schema.json");
const PHYSICS_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/physics-step.request.schema.json");
const PHYSICS_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/physics-step.response.schema.json");
const PATCH_REQUEST: &str = include_str!("../../../schemas/mcp/v1/scene-patch.request.schema.json");
const PATCH_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/scene-patch.response.schema.json");
const SCENE_GET_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/scene-get.request.schema.json");
const SCENE_GET_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/scene-get.response.schema.json");
const ENTITY_LIST_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/entity-list.request.schema.json");
const ENTITY_LIST_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/entity-list.response.schema.json");
const SHADER_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/shader-check.request.schema.json");
const SHADER_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/shader-check.response.schema.json");
const RENDER_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/render-capture.request.schema.json");
const RENDER_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/render-capture.response.schema.json");
const REGRESSION_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/regression-diff.request.schema.json");
const REGRESSION_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/regression-diff.response.schema.json");
const EXPORT_REQUEST: &str =
    include_str!("../../../schemas/mcp/v1/export-build.request.schema.json");
const EXPORT_RESPONSE: &str =
    include_str!("../../../schemas/mcp/v1/export-build.response.schema.json");
const IR_COMMON: &str = include_str!("../../../schemas/ir/v1/common.schema.json");
const IR_SCENE: &str = include_str!("../../../schemas/ir/v1/scene.schema.json");

/// Teto de bytes por linha do transporte stdio (sem o `\n`).
const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Teto de ticks por chamada de `physics_step`.
const MAX_TICKS: u64 = 100_000;
/// Teto de arquivos encontrados no scan de um projeto.
const MAX_SCAN_FILES: usize = 10_000;
/// Teto de bytes somados dos documentos lidos no scan de um projeto.
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
/// Deadline interno quando a request não traz `timeout_ms`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Teto de entidades devolvidas por `scene_get` (payload completo).
const MAX_SCENE_GET_ENTITIES: usize = 1_000;
/// Teto de entidades resumidas devolvidas por `entity_list`.
const MAX_ENTITY_LIST_ENTITIES: usize = 10_000;
/// Teto de bytes do módulo WASM lido para o `physics_step` com script:
/// módulo de gameplay legítimo é ordens de magnitude menor; acima
/// disso a leitura limitada recusa sem carregar o arquivo inteiro.
const MAX_SCRIPT_MODULE_BYTES: u64 = 16 * 1024 * 1024;
/// Teto de bytes da resposta JSON serializada das leituras de cena.
/// Acima disso a chamada falha sem truncar a cena em silêncio.
const MAX_SCENE_RESPONSE_BYTES: usize = 1024 * 1024;

/// Relógio monotônico do transporte (exceção documentada em
/// `crates/mcp/clippy.toml`): só mede deadline/TTL/duração de log e
/// nunca entra em simulação, hash ou estado persistido.
type Clock = std::time::Instant;

/// Deadline cooperativo de uma chamada: os pontos de checagem chamam
/// [`Deadline::check`] e abortam com `INTERNAL_TIMEOUT` ao estourar.
#[derive(Debug, Clone)]
struct Deadline {
    end: Clock,
    /// Gancho determinístico de teste: conta checagens bem-sucedidas e,
    /// com orçamento, faz a checagem seguinte ao orçamento estourar como
    /// se o relógio tivesse vencido naquele ponto — sem depender de
    /// timing real para provar cancelamento no meio do trabalho.
    #[cfg(test)]
    check_hook: Option<TestCheckHook>,
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct TestCheckHook {
    successes: std::sync::Arc<AtomicU64>,
    budget: Option<u64>,
}

impl Deadline {
    fn from_request(request: &Value) -> Self {
        let timeout = request
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_TIMEOUT, Duration::from_millis);
        Self {
            end: Clock::now() + timeout,
            #[cfg(test)]
            check_hook: None,
        }
    }

    #[cfg(test)]
    fn expired() -> Self {
        Self {
            end: Clock::now() - Duration::from_millis(1),
            check_hook: None,
        }
    }

    /// Deadline que só vence pelo orçamento de checagens: as primeiras
    /// `budget` checagens passam (ou todas, sem orçamento) e a seguinte
    /// estoura. Devolve o contador de checagens bem-sucedidas.
    #[cfg(test)]
    fn counting(budget: Option<u64>) -> (Self, std::sync::Arc<AtomicU64>) {
        let successes = std::sync::Arc::new(AtomicU64::new(0));
        let deadline = Self {
            end: Clock::now() + DEFAULT_TIMEOUT,
            check_hook: Some(TestCheckHook {
                successes: std::sync::Arc::clone(&successes),
                budget,
            }),
        };
        (deadline, successes)
    }

    /// Tempo restante até o deadline (zero se já venceu); o
    /// `shader_check` repassa `min(timeout_ms, 30 s, restante)` à
    /// compilação (fatia 1 da #91).
    fn remaining(&self) -> Duration {
        self.end.saturating_duration_since(Clock::now())
    }

    /// Deadline com teto adicional: `min(restante, cap)` a partir de
    /// agora. O `render_capture` usa `capped(30 s)` para o deadline
    /// efetivo ser `min(timeout_ms, 30 s, restante da chamada)` mesmo
    /// quando a request pede `timeout_ms` maior que o teto interno.
    fn capped(&self, cap: Duration) -> Self {
        Self {
            end: self.end.min(Clock::now() + cap),
            #[cfg(test)]
            check_hook: self.check_hook.clone(),
        }
    }

    fn check(&self) -> Result<(), ToolError> {
        #[cfg(test)]
        let budget_exceeded = self.check_hook.as_ref().is_some_and(|hook| {
            let done = hook.successes.load(Ordering::Relaxed);
            if hook.budget.is_some_and(|budget| done >= budget) {
                true
            } else {
                hook.successes.store(done + 1, Ordering::Relaxed);
                false
            }
        });
        #[cfg(not(test))]
        let budget_exceeded = false;
        if budget_exceeded || Clock::now() >= self.end {
            let mut error = ToolError::new(
                "INTERNAL_TIMEOUT",
                "A chamada excedeu o deadline (timeout_ms ou teto interno de 30 s) e foi cancelada.",
                Some("Reduza o trabalho (ticks/scan) ou aumente timeout_ms."),
            );
            error.retryable = true;
            Err(error)
        } else {
            Ok(())
        }
    }
}

/// Erro MCP estruturado, com todos os campos obrigatórios do contrato.
#[derive(Debug, Clone)]
pub struct ToolError {
    /// Código estável com namespace.
    pub code: Box<str>,
    /// Mensagem factual.
    pub message: Box<str>,
    /// Sugestão acionável.
    pub suggestion: Option<Box<str>>,
    /// Arquivo relativo, quando aplicável.
    pub file: Option<Box<str>>,
    /// Linha 1-based, quando aplicável.
    pub line: Option<u32>,
    /// JSON Pointer, quando aplicável.
    pub json_pointer: Option<Box<str>>,
    /// Se repetir a chamada pode funcionar.
    pub retryable: bool,
}

impl ToolError {
    fn new(code: &str, message: impl Into<String>, suggestion: Option<&str>) -> Self {
        Self {
            code: code.into(),
            message: message.into().into_boxed_str(),
            suggestion: suggestion.map(|value| value.to_owned().into_boxed_str()),
            file: None,
            line: None,
            json_pointer: None,
            retryable: false,
        }
    }
    fn file(mut self, value: impl Into<String>) -> Self {
        self.file = Some(value.into().into_boxed_str());
        self
    }
    fn pointer(mut self, value: impl Into<String>) -> Self {
        self.json_pointer = Some(value.into().into_boxed_str());
        self
    }
    fn value(&self) -> Value {
        json!({"code":self.code,"severity":"error","file":self.file,"line":self.line,"json_pointer":self.json_pointer,"message":self.message,"suggestion":self.suggestion,"retryable":self.retryable})
    }
}

fn error_value(error: ToolError) -> Value {
    let value = error.value();
    if validate_schema(MCP_ERROR, &value).is_ok() {
        value
    } else {
        ToolError::new(
            "INTERNAL_ERROR_SCHEMA_INVALID",
            "O erro interno não satisfez error.schema.json.",
            None,
        )
        .value()
    }
}

fn io_error(error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        "INTERNAL_IO_ERROR",
        error.to_string(),
        Some("Verifique o caminho do projeto e as permissões de leitura."),
    )
}

fn build_registry() -> Result<jsonschema::Registry<'static>, ToolError> {
    let mut result = jsonschema::Registry::new();
    for text in [
        MCP_COMMON,
        MCP_ERROR,
        PROJECT_REQUEST,
        PROJECT_RESPONSE,
        PHYSICS_REQUEST,
        PHYSICS_RESPONSE,
        PATCH_REQUEST,
        PATCH_RESPONSE,
        SCENE_GET_REQUEST,
        SCENE_GET_RESPONSE,
        ENTITY_LIST_REQUEST,
        ENTITY_LIST_RESPONSE,
        SHADER_REQUEST,
        SHADER_RESPONSE,
        RENDER_REQUEST,
        RENDER_RESPONSE,
        REGRESSION_REQUEST,
        REGRESSION_RESPONSE,
        EXPORT_REQUEST,
        EXPORT_RESPONSE,
        IR_COMMON,
        IR_SCENE,
    ] {
        let schema: Value = serde_json::from_str(text)
            .map_err(|e| ToolError::new("INTERNAL_SCHEMA_INVALID", e.to_string(), None))?;
        let id = schema
            .get("$id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ToolError::new("INTERNAL_SCHEMA_INVALID", "Schema sem $id.", None))?;
        result = result
            .add(&id, schema)
            .map_err(|e| ToolError::new("INTERNAL_SCHEMA_INVALID", e.to_string(), None))?;
    }
    result
        .prepare()
        .map_err(|e| ToolError::new("INTERNAL_SCHEMA_INVALID", e.to_string(), None))
}

fn registry_result<'a>(
    result: &'a Result<jsonschema::Registry<'static>, String>,
) -> Result<&'a jsonschema::Registry<'static>, ToolError> {
    match result {
        Ok(registry) => Ok(registry),
        Err(message) => Err(ToolError::new(
            "INTERNAL_SCHEMA_INVALID",
            message.clone(),
            None,
        )),
    }
}

fn registry() -> Result<&'static jsonschema::Registry<'static>, ToolError> {
    static REGISTRY: OnceLock<Result<jsonschema::Registry<'static>, String>> = OnceLock::new();
    registry_result(
        REGISTRY.get_or_init(|| build_registry().map_err(|error| error.message.to_string())),
    )
}

fn validate_schema(text: &str, value: &Value) -> Result<(), ToolError> {
    let schema: Value = serde_json::from_str(text)
        .map_err(|e| ToolError::new("INTERNAL_SCHEMA_INVALID", e.to_string(), None))?;
    let registry = registry()?;
    let validator = jsonschema::options()
        .with_registry(registry)
        .offline()
        .build(&schema)
        .map_err(|e| ToolError::new("INTERNAL_SCHEMA_INVALID", e.to_string(), None))?;
    let mut errors: Vec<String> = validator
        .iter_errors(value)
        .map(|e| format!("{}: {}", e.instance_path(), e))
        .collect();
    errors.sort();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ToolError::new(
            "IR_SCHEMA_VIOLATION",
            errors.join("; "),
            Some("Corrija a request conforme o schema MCP v1 correspondente."),
        ))
    }
}

/// Lista exclusivamente as ferramentas implementadas.
pub fn list_tools() -> Value {
    json!({"tools":[
        {"name":"project_validate","description":"Carrega e valida os documentos IR v1 de um projeto local.","inputSchema":serde_json::from_str::<Value>(PROJECT_REQUEST).unwrap_or(Value::Null)},
        {"name":"physics_step","description":"Simula em memória a cena indicada, sem persistir alterações; cena com componente script executa o módulo WASM pelo runtime (simulation-result-v2; script_reload opcional pré-visualiza hot-reload transacional, simulation-result-v3).","inputSchema":serde_json::from_str::<Value>(PHYSICS_REQUEST).unwrap_or(Value::Null)},
        {"name":"scene_get","description":"Lê uma cena validada com entidades, revisão global e hashes, sem persistir alterações.","inputSchema":serde_json::from_str::<Value>(SCENE_GET_REQUEST).unwrap_or(Value::Null)},
        {"name":"entity_list","description":"Lista resumidamente as entidades de uma cena validada, sem persistir alterações.","inputSchema":serde_json::from_str::<Value>(ENTITY_LIST_REQUEST).unwrap_or(Value::Null)},
        {"name":"scene_patch","description":"Aplica operações atômicas a uma cena, com controle otimista e idempotência.","inputSchema":serde_json::from_str::<Value>(PATCH_REQUEST).unwrap_or(Value::Null)},
        {"name":"shader_check","description":"Compila um shader Slang do projeto (entry main, stage fragment) para SPIR-V e devolve bindings/hashes, sem persistir alterações.","inputSchema":serde_json::from_str::<Value>(SHADER_REQUEST).unwrap_or(Value::Null)},
        {"name":"render_capture","description":"Captura os passes color/albedo/normal/depth da cena no raster CPU determinístico e grava os PNGs em artifacts/render/ do projeto; roughness/metallic/motion são diagnóstico estruturado.","inputSchema":serde_json::from_str::<Value>(RENDER_REQUEST).unwrap_or(Value::Null)},
        {"name":"regression_diff","description":"Compara PNGs baseline x candidato (diretórios do projeto; candidato default artifacts/render) pelo gate visual C1 (SSIM janela/canal e pior bloco), sem persistir alterações.","inputSchema":serde_json::from_str::<Value>(REGRESSION_REQUEST).unwrap_or(Value::Null)},
        {"name":"export_build","description":"Exporta o jogo standalone linux-x64: game.pak determinístico (documentos IR + .wasm referenciados) ao lado da cópia do player em output_path; idempotente por chave, demais targets são diagnóstico estruturado.","inputSchema":serde_json::from_str::<Value>(EXPORT_REQUEST).unwrap_or(Value::Null)}
    ]})
}

/// Despacha uma ferramenta, validando versão, request e response pelos schemas congelados.
pub fn dispatch_tool(name: &str, request: Value) -> Result<Value, Value> {
    let (request_schema, response_schema) = match name {
        "project_validate" => (PROJECT_REQUEST, PROJECT_RESPONSE),
        "physics_step" => (PHYSICS_REQUEST, PHYSICS_RESPONSE),
        "scene_get" => (SCENE_GET_REQUEST, SCENE_GET_RESPONSE),
        "entity_list" => (ENTITY_LIST_REQUEST, ENTITY_LIST_RESPONSE),
        "scene_patch" => (PATCH_REQUEST, PATCH_RESPONSE),
        "shader_check" => (SHADER_REQUEST, SHADER_RESPONSE),
        "render_capture" => (RENDER_REQUEST, RENDER_RESPONSE),
        "regression_diff" => (REGRESSION_REQUEST, REGRESSION_RESPONSE),
        "export_build" => (EXPORT_REQUEST, EXPORT_RESPONSE),
        _ => {
            return Err(error_value(ToolError::new(
                "INTERNAL_UNKNOWN_TOOL",
                format!("Ferramenta desconhecida: {name}."),
                Some("Consulte tools/list."),
            )))
        }
    };
    if request.get("contract_version").and_then(Value::as_u64) != Some(1) {
        return Err(error_value(
            ToolError::new(
                "IR_UNSUPPORTED_VERSION",
                "contract_version deve ser exatamente 1.",
                Some("Envie contract_version: 1."),
            )
            .pointer("/contract_version"),
        ));
    }
    validate_schema(request_schema, &request).map_err(error_value)?;
    let deadline = Deadline::from_request(&request);
    let response = match name {
        "project_validate" => project_validate(&request, &deadline),
        "physics_step" => physics_step(&request, &deadline),
        "scene_get" => scene_get(&request, &deadline),
        "entity_list" => entity_list(&request, &deadline),
        "scene_patch" => scene_patch::scene_patch(&request, &deadline),
        "shader_check" => shader_check::shader_check(&request, &deadline),
        "render_capture" => render_capture::render_capture(&request, &deadline),
        "regression_diff" => regression_diff::regression_diff(&request, &deadline),
        "export_build" => export_build::export_build(&request, &deadline),
        _ => Err(ToolError::new(
            "INTERNAL_UNKNOWN_TOOL",
            "Ferramenta desconhecida.",
            None,
        )),
    }
    .map_err(error_value)?;
    validate_schema(response_schema, &response).map_err(|e| {
        error_value(ToolError::new(
            "INTERNAL_RESPONSE_INVALID",
            format!("Resposta não satisfaz o schema: {}", e.message),
            Some("Reporte como bug do servidor MCP."),
        ))
    })?;
    Ok(response)
}

struct Loaded {
    root: PathBuf,
    project: ProjectDocuments,
    raw: BTreeMap<String, Vec<u8>>,
    diagnostics: Vec<Diagnostic>,
}

fn project_root(value: &str) -> Result<PathBuf, ToolError> {
    let relative = Path::new(value);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(ToolError::new(
            "IR_INVALID_PROJECT_PATH",
            "project_path deve ser relativo e não pode conter '..'.",
            Some("Use um diretório relativo dentro do workspace."),
        )
        .pointer("/project_path"));
    }
    let cwd = std::env::current_dir().map_err(io_error)?;
    let root = cwd.join(relative).canonicalize().map_err(|e| {
        ToolError::new(
            "IR_PROJECT_NOT_FOUND",
            e.to_string(),
            Some("Verifique project_path e project.toml."),
        )
    })?;
    let canonical_cwd = cwd.canonicalize().map_err(io_error)?;
    if !root.starts_with(canonical_cwd) {
        return Err(ToolError::new(
            "IR_INVALID_PROJECT_PATH",
            "O projeto resolve para fora do workspace.",
            Some("Use um diretório contido no workspace atual."),
        ));
    }
    Ok(root)
}

/// Tetos do scan; parametrizáveis para teste negativo sem criar 10_001
/// arquivos nem 64 MiB de fixture.
#[derive(Debug, Clone, Copy)]
struct ScanLimits {
    max_files: usize,
    max_bytes: u64,
}

const SCAN_LIMITS: ScanLimits = ScanLimits {
    max_files: MAX_SCAN_FILES,
    max_bytes: MAX_SCAN_BYTES,
};

#[derive(Debug, Default)]
struct ScanBudget {
    files: usize,
    bytes: u64,
}

fn project_too_large(what: &str) -> ToolError {
    ToolError::new(
        "IR_PROJECT_TOO_LARGE",
        format!("Scan do projeto excedeu o teto de {what}."),
        Some("Reduza o projeto ou remova arquivos/documentos do diretório."),
    )
    .pointer("/project_path")
}

fn scan(
    root: &Path,
    dir: &Path,
    raw: &mut BTreeMap<String, Vec<u8>>,
    limits: ScanLimits,
    budget: &mut ScanBudget,
    deadline: &Deadline,
) -> Result<(), ToolError> {
    for entry in fs::read_dir(dir).map_err(io_error)? {
        deadline.check()?;
        let entry = entry.map_err(io_error)?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            scan(root, &path, raw, limits, budget, deadline)?;
        } else if metadata.is_file() {
            budget.files += 1;
            if budget.files > limits.max_files {
                return Err(project_too_large(&format!("{} arquivos", limits.max_files)));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(io_error)?
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "project.toml" || DocumentKind::from_path(&rel).is_some() {
                // Leitura limitada de verdade: no máximo o orçamento
                // restante + 1 byte entra em memória, então um arquivo
                // gigante (ou que cresceu após o metadata) é recusado
                // sem leitura integral.
                let remaining = limits.max_bytes.saturating_sub(budget.bytes);
                let file = fs::File::open(&path).map_err(io_error)?;
                let mut content = Vec::new();
                file.take(remaining.saturating_add(1))
                    .read_to_end(&mut content)
                    .map_err(io_error)?;
                if content.len() as u64 > remaining {
                    return Err(project_too_large(&format!(
                        "{} bytes somados de documentos",
                        limits.max_bytes
                    )));
                }
                budget.bytes = budget.bytes.saturating_add(content.len() as u64);
                raw.insert(rel, content);
            }
        }
    }
    Ok(())
}

fn load_project(path: &str, deadline: &Deadline) -> Result<Loaded, ToolError> {
    load_project_with_limits(path, deadline, SCAN_LIMITS)
}

fn load_project_with_limits(
    path: &str,
    deadline: &Deadline,
    limits: ScanLimits,
) -> Result<Loaded, ToolError> {
    deadline.check()?;
    let root = project_root(path)?;
    let mut raw = BTreeMap::new();
    let mut budget = ScanBudget::default();
    scan(&root, &root, &mut raw, limits, &mut budget, deadline)?;
    let manifest_bytes = raw.get("project.toml").ok_or_else(|| {
        ToolError::new(
            "IR_PROJECT_MANIFEST_MISSING",
            "project.toml ausente.",
            Some("Inclua project.toml na raiz do projeto."),
        )
        .file("project.toml")
    })?;
    let manifest_text = std::str::from_utf8(manifest_bytes).map_err(|e| {
        ToolError::new(
            "IR_PARSE_ERROR",
            e.to_string(),
            Some("Salve project.toml em UTF-8."),
        )
        .file("project.toml")
    })?;
    let manifest =
        parse_document(DocumentKind::Project, "project.toml", manifest_text).map_err(|ds| {
            ToolError::new(
                "IR_PARSE_ERROR",
                ds.iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                Some("Corrija a sintaxe do manifesto."),
            )
        })?;
    let mut documents = BTreeMap::new();
    for (file, bytes) in &raw {
        if file == "project.toml" {
            continue;
        }
        if let Some(kind) = DocumentKind::from_path(file) {
            let content = std::str::from_utf8(bytes).map_err(|e| {
                ToolError::new(
                    "IR_PARSE_ERROR",
                    e.to_string(),
                    Some("Salve o documento em UTF-8."),
                )
                .file(file.clone())
            })?;
            let parsed = parse_document(kind, file, content).map_err(|ds| {
                let mut error = ToolError::new(
                    "IR_PARSE_ERROR",
                    ds.iter()
                        .map(|d| d.message.as_str())
                        .collect::<Vec<_>>()
                        .join("; "),
                    Some("Corrija a sintaxe do documento."),
                );
                error.file = Some(file.clone().into_boxed_str());
                if let Some(first) = ds.first() {
                    error.line = first.line;
                    error.json_pointer = first.json_pointer.clone().map(String::into_boxed_str);
                }
                error
            })?;
            documents.insert(file.clone(), parsed);
        }
    }
    let project = ProjectDocuments {
        manifest_path: "project.toml".to_owned(),
        manifest,
        documents,
    };
    let diagnostics = validate_project(&project);
    Ok(Loaded {
        root,
        project,
        raw,
        diagnostics,
    })
}

/// Rotações no `state_hash`: por entidade em ordem de id, `id` UTF-8, byte
/// `0x00` e os 4 componentes do quaternion como bits canônicos big-endian
/// (#68; antes era texto JSON, onde `-0.0` diferia de `0.0`).
fn append_canonical_rotations(
    hash_input: &mut Vec<u8>,
    rotations: &BTreeMap<String, Value>,
) -> Result<(), ToolError> {
    // Valida tudo antes de anexar: rotação malformada é erro estruturado,
    // nunca fallback silencioso para 0.0 nem omissão no hash.
    let mut validated: Vec<(&String, [f64; 4])> = Vec::with_capacity(rotations.len());
    for (id, rotation) in rotations {
        let invalid = || {
            ToolError::new(
                "PHYSICS_INVALID_TRANSFORM",
                format!("Quaternion inválido na entidade '{id}'."),
                Some("Informe um quaternion unitário com quatro componentes finitas."),
            )
        };
        let components = rotation.as_array().ok_or_else(invalid)?;
        if components.len() != 4 {
            return Err(invalid());
        }
        let mut quaternion = [0.0; 4];
        for (slot, component) in quaternion.iter_mut().zip(components) {
            *slot = component
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(invalid)?;
        }
        validated.push((id, quaternion));
    }
    for (id, quaternion) in validated {
        hash_input.extend_from_slice(id.as_bytes());
        hash_input.push(0);
        for component in quaternion {
            engine_core::write_canonical_f64_be(hash_input, component);
        }
    }
    Ok(())
}

fn hash_project(raw: &BTreeMap<String, Vec<u8>>) -> String {
    let mut bytes = Vec::new();
    for (path, content) in raw {
        bytes.extend_from_slice(&(path.len() as u64).to_be_bytes());
        bytes.extend_from_slice(path.as_bytes());
        bytes.extend_from_slice(&(content.len() as u64).to_be_bytes());
        bytes.extend_from_slice(content);
    }
    sha256_prefixed(&bytes)
}

fn project_validate(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let path = request
        .get("project_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_INVALID_PROJECT_PATH", "project_path ausente.", None))?;
    let loaded = load_project(path, deadline)?;
    deadline.check()?;
    let mut diagnostics = loaded.diagnostics.clone();
    if request.get("strict").and_then(Value::as_bool) == Some(true) {
        for d in &mut diagnostics {
            if d.severity == engine_ir::Severity::Warning {
                d.severity = engine_ir::Severity::Error;
            }
        }
    }
    let valid = !diagnostics
        .iter()
        .any(|d| d.severity == engine_ir::Severity::Error);
    let scenes = loaded
        .project
        .manifest
        .get("scenes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let entities = loaded
        .project
        .documents
        .values()
        .map(|doc| {
            doc.get("entities")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        })
        .sum::<usize>();
    let diagnostics: Vec<Value> = diagnostics
        .iter()
        .map(|d: &Diagnostic| serde_json::to_value(d).unwrap_or(Value::Null))
        .collect();
    let revision = scene_patch::project_revision(&loaded.root, &loaded.project)?;
    Ok(
        json!({"valid":valid,"revision":revision,"ir_hash":hash_project(&loaded.raw),"diagnostics":diagnostics,"stats":{"scenes":scenes,"entities":entities}}),
    )
}

/// Cena carregada para as leituras `scene_get`/`entity_list`, já com a
/// mesma carga/validação das outras ferramentas e entidades em ordem
/// estável de id.
struct SceneRead {
    scene_id: String,
    scene_name: String,
    scene_path: String,
    revision: u64,
    ir_hash: String,
    scene_revision_hash: String,
    environment: Value,
    entities: Vec<Value>,
    extensions: Value,
    diagnostics: Vec<Value>,
}

fn scene_not_found(scene_id: &str) -> ToolError {
    ToolError::new(
        "SCENE_NOT_FOUND",
        format!("Cena '{scene_id}' não declarada no manifesto."),
        Some("Use um scene_id declarado em project.toml."),
    )
    .pointer("/scene_id")
}

fn scene_response_too_large(tool: &str, detail: String, suggestion: &str) -> ToolError {
    ToolError::new(
        "SCENE_RESPONSE_TOO_LARGE",
        format!("{tool} excedeu o limite de payload: {detail}."),
        Some(suggestion),
    )
    .pointer("/scene_id")
}

/// Materializa os defaults do transform do IR v1 sem descartar os demais
/// campos declarados da entidade (nome, parent, componentes, extensions).
fn normalize_entity_transform(entity: &mut Value) {
    let Some(object) = entity.as_object_mut() else {
        return;
    };
    let transform = object
        .entry("transform".to_owned())
        .or_insert_with(|| json!({}));
    if let Some(transform) = transform.as_object_mut() {
        transform
            .entry("position".to_owned())
            .or_insert_with(|| json!([0.0, 0.0, 0.0]));
        transform
            .entry("rotation".to_owned())
            .or_insert_with(|| json!([0.0, 0.0, 0.0, 1.0]));
        transform
            .entry("scale".to_owned())
            .or_insert_with(|| json!([1.0, 1.0, 1.0]));
    }
}

fn load_scene_for_read(
    request: &Value,
    deadline: &Deadline,
    tool: &str,
    max_entities: usize,
) -> Result<SceneRead, ToolError> {
    deadline.check()?;
    let path = request
        .get("project_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_INVALID_PROJECT_PATH", "project_path ausente.", None))?;
    let scene_id = request
        .get("scene_id")
        .and_then(Value::as_str)
        .ok_or_else(|| scene_not_found(""))?;
    let loaded = load_project(path, deadline)?;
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
        .ok_or_else(|| scene_not_found(scene_id))?;
    let document = loaded.project.documents.get(&scene_path).ok_or_else(|| {
        ToolError::new(
            "SCENE_NOT_FOUND",
            format!("Documento de cena ausente: {scene_path}."),
            Some("Inclua o documento declarado no manifesto ou corrija o caminho."),
        )
        .file(scene_path.clone())
    })?;
    let scene_name = document
        .pointer("/scene/name")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolError::new("SCENE_DOCUMENT_INVALID", "Cena sem scene.name.", None)
                .file(scene_path.clone())
                .pointer("/scene/name")
        })?
        .to_owned();
    let raw_entities = document
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ToolError::new("SCENE_DOCUMENT_INVALID", "Cena sem entities.", None)
                .file(scene_path.clone())
                .pointer("/entities")
        })?;
    if raw_entities.len() > max_entities {
        return Err(scene_response_too_large(
            tool,
            format!(
                "{} entidades excedem o teto de {max_entities}",
                raw_entities.len()
            ),
            if tool == "scene_get" {
                "Use entity_list para o resumo ou divida a cena."
            } else {
                "Divida a cena em cenas menores."
            },
        ));
    }
    let mut entities = raw_entities.clone();
    entities.sort_by(|a, b| {
        a.get("id")
            .and_then(Value::as_str)
            .cmp(&b.get("id").and_then(Value::as_str))
    });
    for entity in &mut entities {
        deadline.check()?;
        normalize_entity_transform(entity);
    }
    // O hash semântico é o `revision_hash` já estabelecido de
    // `engine-scene` (entidades canônicas, independente da ordem no
    // arquivo); `ir_hash` continua sendo a identidade de bytes do
    // projeto inteiro, conforme o ADR 0010.
    let typed_entities = entities
        .iter()
        .map(|entity| serde_json::from_value::<engine_scene::Entity>(entity.clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            ToolError::new(
                "SCENE_DOCUMENT_INVALID",
                format!("Entidade não decodifica para o modelo de cena: {error}"),
                Some("Corrija a entidade conforme o schema de cena do IR v1."),
            )
            .file(scene_path.clone())
            .pointer("/entities")
        })?;
    let scene_revision_hash = engine_scene::Scene::from_entities(typed_entities).revision_hash();
    let revision = scene_patch::project_revision(&loaded.root, &loaded.project)?;
    let diagnostics = loaded
        .diagnostics
        .iter()
        .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
        .collect();
    deadline.check()?;
    Ok(SceneRead {
        scene_id: scene_id.to_owned(),
        scene_name,
        scene_path,
        revision,
        ir_hash: hash_project(&loaded.raw),
        scene_revision_hash,
        environment: document.get("environment").cloned().unwrap_or(Value::Null),
        entities,
        extensions: document.get("extensions").cloned().unwrap_or(Value::Null),
        diagnostics,
    })
}

fn enforce_scene_response_limit(
    tool: &str,
    response: Value,
    deadline: &Deadline,
) -> Result<Value, ToolError> {
    let bytes = serde_json::to_vec(&response).map_err(io_error)?.len();
    if bytes > MAX_SCENE_RESPONSE_BYTES {
        return Err(scene_response_too_large(
            tool,
            format!("{bytes} bytes serializados excedem o teto de {MAX_SCENE_RESPONSE_BYTES}"),
            if tool == "scene_get" {
                "Use entity_list para o resumo ou divida a cena."
            } else {
                "Divida a cena em cenas menores."
            },
        ));
    }
    deadline.check()?;
    Ok(response)
}

fn scene_get(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let scene = load_scene_for_read(request, deadline, "scene_get", MAX_SCENE_GET_ENTITIES)?;
    let response = json!({
        "scene_id": scene.scene_id,
        "scene_name": scene.scene_name,
        "scene_path": scene.scene_path,
        "revision": scene.revision,
        "ir_hash": scene.ir_hash,
        "scene_revision_hash": scene.scene_revision_hash,
        "entity_count": scene.entities.len(),
        "environment": scene.environment,
        "entities": scene.entities,
        "extensions": scene.extensions,
        "diagnostics": scene.diagnostics
    });
    enforce_scene_response_limit("scene_get", response, deadline)
}

fn entity_list(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let scene = load_scene_for_read(request, deadline, "entity_list", MAX_ENTITY_LIST_ENTITIES)?;
    let mut entities = Vec::with_capacity(scene.entities.len());
    for entity in &scene.entities {
        deadline.check()?;
        let component_types: std::collections::BTreeSet<&str> = entity
            .get("components")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|component| component.get("type").and_then(Value::as_str))
            .collect();
        let mut summary = json!({
            "entity_id": entity.get("id").cloned().unwrap_or(Value::Null),
            "parent": entity.get("parent").cloned().unwrap_or(Value::Null),
            "component_types": component_types.into_iter().collect::<Vec<_>>()
        });
        if let Some(name) = entity.get("name") {
            summary["name"] = name.clone();
        }
        entities.push(summary);
    }
    let response = json!({
        "scene_id": scene.scene_id,
        "scene_name": scene.scene_name,
        "scene_path": scene.scene_path,
        "revision": scene.revision,
        "ir_hash": scene.ir_hash,
        "scene_revision_hash": scene.scene_revision_hash,
        "entity_count": entities.len(),
        "entities": entities,
        "diagnostics": scene.diagnostics
    });
    enforce_scene_response_limit("entity_list", response, deadline)
}

fn vec3(
    value: Option<&Value>,
    default: [f64; 3],
    file: &str,
    pointer: &str,
) -> Result<Vec3, ToolError> {
    let Some(a) = value.and_then(Value::as_array) else {
        return Ok(Vec3::new(default[0], default[1], default[2]));
    };
    if a.len() != 3 {
        return Err(ToolError::new(
            "PHYSICS_INVALID_TRANSFORM",
            "Vector3 exige três componentes.",
            Some("Informe exatamente três componentes numéricas."),
        )
        .file(file)
        .pointer(pointer));
    }
    let mut v = [0.0; 3];
    for (index, component) in a.iter().enumerate() {
        v[index] = component.as_f64().ok_or_else(|| {
            ToolError::new(
                "PHYSICS_INVALID_TRANSFORM",
                "Componente de Vector3 inválida.",
                Some("Informe um número finito para cada componente."),
            )
            .file(file)
            .pointer(pointer)
        })?;
        if !v[index].is_finite() {
            return Err(ToolError::new(
                "PHYSICS_INVALID_TRANSFORM",
                "Transform não finito.",
                Some("Substitua NaN ou infinito por um número finito."),
            )
            .file(file)
            .pointer(pointer));
        }
    }
    Ok(Vec3::new(v[0], v[1], v[2]))
}

/// Traduz os documentos `.physics.json` carregados para a configuração
/// comum do construtor único. Sem documento, sem `world.gravity` ou sem
/// `tick.substeps`, valem os defaults históricos: gravidade zero e um
/// substep. `dt`/`seed` vêm da request do `physics_step`.
fn world_config_from_physics_documents(
    dt: f64,
    seed: u64,
    physics_documents: &[(&str, &Value)],
) -> Result<WorldConfig, ToolError> {
    if physics_documents.len() > 1 {
        return Err(ToolError::new(
            "PHYSICS_AMBIGUOUS_WORLD",
            "O projeto contém mais de um documento de física; não há seleção de mundo definida.",
            Some("Mantenha um único documento .physics.json nesta fatia."),
        ));
    }
    let mut config = WorldConfig::new(dt, seed);
    if let Some((physics_file, document)) = physics_documents.first() {
        if let Some(world_config) = document.get("world") {
            config = config.with_gravity(vec3(
                world_config.get("gravity"),
                [0.0, 0.0, 0.0],
                physics_file,
                "/world/gravity",
            )?);
        }
        if let Some(value) = document.pointer("/tick/substeps").and_then(Value::as_u64) {
            config = config.with_substeps(u32::try_from(value).map_err(|_| {
                ToolError::new("PHYSICS_INVALID_SUBSTEPS", "substeps excede u32.", None)
            })?);
        }
    }
    Ok(config)
}

/// Mapeia cada falha estruturada do construtor único para o código e a
/// mensagem históricos do MCP v1. Separado da montagem para a regressão
/// de cada variante ser testável sem depender de um projeto inteiro.
fn map_build_world_error(error: BuildWorldError, scene_id: &str) -> ToolError {
    match error {
        BuildWorldError::NoBodies => ToolError::new(
            "PHYSICS_NO_BODIES",
            format!("Cena '{scene_id}' não contém rigid_body."),
            Some("Adicione ao menos uma entidade com componente rigid_body."),
        ),
        BuildWorldError::UnsupportedBodyType { entity_id } => ToolError::new(
            "PHYSICS_UNSUPPORTED_BODY_TYPE",
            format!(
                "Corpo '{entity_id}' é kinematic e não pode ser representado pelo World atual."
            ),
            Some("Use dynamic ou static nesta fatia."),
        ),
        BuildWorldError::InvalidMass { entity_id } => ToolError::new(
            "PHYSICS_INVALID_MASS",
            format!("Corpo '{entity_id}' requer mass_kg positivo."),
            None,
        ),
        BuildWorldError::World(source) => {
            ToolError::new("PHYSICS_INVALID_WORLD", source.to_string(), None)
        }
        BuildWorldError::Body { source, .. } => {
            // ID inválido mantinha código próprio no caminho histórico.
            let code = if matches!(source, engine_physics::PhysicsError::InvalidId { .. }) {
                "PHYSICS_INVALID_BODY_ID"
            } else {
                "PHYSICS_INVALID_BODY"
            };
            ToolError::new(code, source.to_string(), None)
        }
    }
}

/// Converte o `shape` JSON em half-extents AABB (#70), espelhando o
/// runtime: box `size*0.5`, esfera `radius`, cápsula
/// `[r, height*0.5 + r, r]`, mesh sem colisor. Devolve também o código
/// de warning das aproximações restantes. Valores inválidos são erro
/// estruturado, nunca colisor silenciosamente errado.
fn shape_half_extents(
    shape: &Value,
    entity_id: &str,
) -> Result<(Option<Vec3>, &'static str, &'static str), ToolError> {
    const AABB: (&str, &str) = (
        "PHYSICS_SHAPE_AABB_APPROXIMATION",
        "shape declarado vira colisor AABB dinâmico-estático; dinâmico-dinâmico, rotação e atrito são ignorados",
    );
    let invalid = || {
        ToolError::new(
            "PHYSICS_INVALID_BODY",
            format!("Shape inválido na entidade '{entity_id}'."),
            Some("Informe dimensões positivas e finitas para o shape."),
        )
    };
    let positive = |value: Option<&Value>| -> Result<f64, ToolError> {
        value
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .ok_or_else(invalid)
    };
    match shape.get("kind").and_then(Value::as_str) {
        Some("box") => {
            let size = shape
                .get("size")
                .and_then(Value::as_array)
                .filter(|a| a.len() == 3)
                .ok_or_else(invalid)?;
            let half = Vec3::new(
                positive(size.first())? * 0.5,
                positive(size.get(1))? * 0.5,
                positive(size.get(2))? * 0.5,
            );
            Ok((Some(half), AABB.0, AABB.1))
        }
        Some("sphere") => {
            let radius = positive(shape.get("radius"))?;
            Ok((Some(Vec3::new(radius, radius, radius)), AABB.0, AABB.1))
        }
        Some("capsule") => {
            let radius = positive(shape.get("radius"))?;
            let height = positive(shape.get("height"))?;
            Ok((
                Some(Vec3::new(radius, height * 0.5 + radius, radius)),
                AABB.0,
                AABB.1,
            ))
        }
        Some("mesh") => Ok((
            None,
            "PHYSICS_SHAPE_MESH_UNSUPPORTED",
            "shape mesh ainda não tem colisor; o corpo é simulado como ponto",
        )),
        _ => Err(invalid()),
    }
}

/// Mundo montado para o `physics_step`, rotações declaradas e warnings.
type McpWorldBuild = (World, BTreeMap<String, Value>, Vec<Value>);

/// Monta o mundo do `physics_step` pela construção única de
/// `engine-physics` (#68): traduz os documentos para a entrada comum e
/// mapeia os erros estruturados para os códigos históricos do MCP v1.
/// Devolve também rotações declaradas e warnings de campos sem efeito.
fn build_mcp_world(
    scene: &Value,
    scene_path: &str,
    scene_id: &str,
    config: &WorldConfig,
) -> Result<McpWorldBuild, ToolError> {
    // Precedência histórica do MCP v1: o mundo era construído (e a
    // configuração validada) antes de coletar corpos/rotações. Config
    // inválida vence quaternion inválido e cena sem corpos.
    config
        .validate()
        .map_err(|error| map_build_world_error(error, scene_id))?;
    let mut rotations: BTreeMap<String, Value> = BTreeMap::new();
    // Campos declarados do rigid_body sem efeito nesta fatia viram warning
    // estruturado (espelha os warnings do runtime), nunca descarte silencioso.
    let mut warnings: Vec<Value> = Vec::new();
    let mut specs: Vec<BodySpec> = Vec::new();
    let entities = scene
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::new("IR_SCENE_INVALID", "Cena sem entities.", None))?;
    for (entity_index, entity) in entities.iter().enumerate() {
        let Some(id) = entity.get("id").and_then(Value::as_str) else {
            continue;
        };
        let components = entity
            .get("components")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for (component_index, component) in components.iter().enumerate() {
            if component.get("type").and_then(Value::as_str) != Some("rigid_body") {
                continue;
            }
            let component_pointer =
                format!("/entities/{entity_index}/components/{component_index}");
            let mut half_extents = None;
            if let Some(shape) = component.get("shape").filter(|v| !v.is_null()) {
                let (half, code, message) = shape_half_extents(shape, id).map_err(|error| {
                    error
                        .file(scene_path)
                        .pointer(format!("{component_pointer}/shape"))
                })?;
                half_extents = half;
                warnings.push(json!({
                    "code": code, "severity": "warning", "file": scene_path,
                    "line": null, "json_pointer": format!("{component_pointer}/shape"),
                    "message": format!("Entidade '{id}': {message}."),
                    "suggestion": "Colisão mínima do C1: apenas dinâmico contra estático, sem atrito nem restituição.",
                    "retryable": false
                }));
            }
            for (field, code, message) in [
                (
                    "physics_material",
                    "PHYSICS_MATERIAL_IGNORED",
                    "physics_material declarado ainda não tem efeito na simulação",
                ),
                (
                    "collision_layer",
                    "PHYSICS_COLLISION_LAYER_IGNORED",
                    "collision_layer declarada ainda não tem efeito na simulação",
                ),
            ] {
                if component.get(field).is_some_and(|v| !v.is_null()) {
                    warnings.push(json!({
                        "code": code, "severity": "warning", "file": scene_path,
                        "line": null, "json_pointer": format!("{component_pointer}/{field}"),
                        "message": format!("Entidade '{id}': {message}."),
                        "suggestion": "O campo é aceito pelo IR, mas não altera o resultado até a colisão mínima (C1).",
                        "retryable": false
                    }));
                }
            }
            let kind = match component.get("body_type").and_then(Value::as_str) {
                Some("static") => BodyKind::Static,
                Some("kinematic") => BodyKind::Kinematic,
                _ => BodyKind::Dynamic,
            };
            let mass_kg = component.get("mass_kg").and_then(Value::as_f64);
            // Precedência histórica por entidade: tipo cinemático e
            // massa inválida vencem posição/quaternion inválidos da
            // mesma entidade. A regra é a do construtor único, reusada
            // aqui antes de coletar a transformação.
            validate_body_metadata(id, kind, mass_kg)
                .map_err(|error| map_build_world_error(error, scene_id))?;
            let transform = entity.get("transform");
            let position = vec3(
                transform.and_then(|v| v.get("position")),
                [0.0, 0.0, 0.0],
                scene_path,
                &format!("/entities/{entity_index}/transform/position"),
            )?;
            let rotation = transform
                .and_then(|v| v.get("rotation"))
                .cloned()
                .unwrap_or(json!([0.0, 0.0, 0.0, 1.0]));
            let rotation_valid = rotation.as_array().is_some_and(|a| {
                a.len() == 4 && a.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
            });
            if !rotation_valid {
                return Err(ToolError::new(
                    "PHYSICS_INVALID_TRANSFORM",
                    format!("Quaternion inválido na entidade '{id}'."),
                    Some("Informe um quaternion unitário com quatro componentes finitas."),
                )
                .file(scene_path)
                .pointer(format!("/entities/{entity_index}/transform/rotation")));
            }
            specs.push(BodySpec {
                id: id.to_owned(),
                position,
                kind,
                mass_kg,
                half_extents,
            });
            rotations.insert(id.to_owned(), rotation);
        }
    }
    let world =
        build_world(config, &specs).map_err(|error| map_build_world_error(error, scene_id))?;
    Ok((world, rotations, warnings))
}

/// Script referenciado pela cena, já lido e identificado por hash.
struct SceneScript {
    module: String,
    wasm: Vec<u8>,
    hash: String,
}

/// Pedido de hot-reload já lido/identificado: candidato + ponto da
/// simulação em que a troca transacional é tentada (ADR 0012).
struct ScriptReload {
    script: SceneScript,
    after_ticks: u64,
}

/// Lê o módulo `.wasm` contido na raiz do projeto: caminho relativo,
/// sem `..`/backslash, symlink em qualquer componente recusado e
/// leitura limitada a [`MAX_SCRIPT_MODULE_BYTES`] (mesma postura do
/// `shader_check`). Ausente é erro estruturado nomeando o módulo.
fn read_script_module(root: &Path, module: &str) -> Result<Vec<u8>, ToolError> {
    let unsafe_path = |detail: &str| {
        let error = ToolError::new(
            "PHYSICS_SCRIPT_PATH_UNSAFE",
            format!("Módulo de script inseguro ({detail}): {module}"),
            Some("Use um caminho relativo .wasm dentro do projeto, sem '..' e sem symlink."),
        );
        // `file` do erro MCP é relativePath: caminho com traversal/
        // absoluto/backslash não pode ir no campo sem quebrar o schema
        // de erro; ele já vai nomeado na mensagem.
        let relative = Path::new(module);
        if module.contains('\\')
            || relative.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            error
        } else {
            error.file(module.to_owned())
        }
    };
    let relative = Path::new(module);
    if module.is_empty()
        || !module.ends_with(".wasm")
        || module.contains('\\')
        || relative.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(unsafe_path("relativo .wasm sem '..'"));
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(unsafe_path("componente symlink"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ToolError::new(
                    "PHYSICS_SCRIPT_NOT_FOUND",
                    format!("Script '{module}' não encontrado no projeto."),
                    Some("Inclua o módulo .wasm no caminho declarado ou corrija o caminho."),
                )
                .file(module.to_owned()));
            }
            Err(e) => return Err(io_error(e)),
        }
    }
    let canonical = current.canonicalize().map_err(io_error)?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return Err(unsafe_path("resolve para fora do projeto"));
    }
    let file = fs::File::open(&canonical).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(MAX_SCRIPT_MODULE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > MAX_SCRIPT_MODULE_BYTES {
        return Err(ToolError::new(
            "PHYSICS_SCRIPT_TOO_LARGE",
            format!("Módulo '{module}' excede o teto de {MAX_SCRIPT_MODULE_BYTES} bytes."),
            Some("Reduza o módulo WASM ou divida a lógica."),
        )
        .file(module.to_owned()));
    }
    Ok(bytes)
}

/// Coleta o script da cena (no máximo um módulo distinto, entry só
/// `on_tick` — espelha o player; nunca descarte silencioso) e lê o
/// módulo. `None` quando a cena não referencia script.
fn scene_script(
    root: &Path,
    scene: &Value,
    scene_path: &str,
) -> Result<Option<SceneScript>, ToolError> {
    let mut modules: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let entities = scene
        .get("entities")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for (entity_index, entity) in entities.iter().enumerate() {
        let components = entity
            .get("components")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for (component_index, component) in components.iter().enumerate() {
            if component.get("type").and_then(Value::as_str) != Some("script") {
                continue;
            }
            let pointer = format!("/entities/{entity_index}/components/{component_index}");
            if let Some(entry) = component.get("entry").and_then(Value::as_str) {
                if entry != "on_tick" {
                    return Err(ToolError::new(
                        "PHYSICS_SCRIPT_UNSUPPORTED_ENTRY",
                        format!("Entry de script '{entry}' não suportada; a ABI expõe só on_tick."),
                        Some("Use entry on_tick ou omita o campo."),
                    )
                    .file(scene_path.to_owned())
                    .pointer(format!("{pointer}/entry")));
                }
            }
            let Some(module) = component.get("module").and_then(Value::as_str) else {
                return Err(ToolError::new(
                    "PHYSICS_SCRIPT_INVALID",
                    "Componente script sem module.",
                    Some("Informe o caminho relativo do módulo .wasm."),
                )
                .file(scene_path.to_owned())
                .pointer(format!("{pointer}/module")));
            };
            modules.insert(module.to_owned());
        }
    }
    if modules.len() > 1 {
        return Err(ToolError::new(
            "PHYSICS_SCRIPT_MULTIPLE_MODULES",
            format!(
                "A cena referencia {} módulos de script distintos; o physics_step anexa no máximo um nesta fatia.",
                modules.len()
            ),
            Some("Mantenha um único módulo de script por cena nesta fatia."),
        )
        .file(scene_path.to_owned()));
    }
    let Some(module) = modules.into_iter().next() else {
        return Ok(None);
    };
    let wasm = read_script_module(root, &module)?;
    let hash = sha256_prefixed(&wasm);
    Ok(Some(SceneScript { module, wasm, hash }))
}

/// `physics_step` com script: mesmo motor de passo do runtime
/// (ADR 0010 — nenhum caminho paralelo no MCP). Trap/limite do guest
/// é erro estruturado sem sucesso parcial; nada é persistido.
/// Entradas da simulação com script (agrupadas para a assinatura
/// ficar legível sem suprimir lint).
struct ScriptStep<'a> {
    loaded: &'a Loaded,
    scene: &'a Value,
    scene_path: &'a str,
    scene_id: &'a str,
    config: WorldConfig,
    rotations: &'a BTreeMap<String, Value>,
    warnings: Vec<Value>,
    script: SceneScript,
    reload: Option<ScriptReload>,
    parameters: SimulationParameters,
    deadline: &'a Deadline,
}

fn physics_step_with_script(step: ScriptStep<'_>) -> Result<Value, ToolError> {
    let ScriptStep {
        loaded,
        scene,
        scene_path,
        scene_id,
        config,
        rotations,
        warnings,
        script,
        reload,
        parameters,
        deadline,
    } = step;
    let raw_entities = scene
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::new("IR_SCENE_INVALID", "Cena sem entities.", None))?;
    let entities = raw_entities
        .iter()
        .map(|entity| serde_json::from_value::<engine_scene::Entity>(entity.clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            ToolError::new(
                "IR_SCENE_INVALID",
                format!("Entidade não decodifica para o modelo de cena: {error}"),
                Some("Corrija a entidade conforme o schema de cena do IR v1."),
            )
            .file(scene_path.to_owned())
            .pointer("/entities")
        })?;
    // Códigos do runtime não têm namespace do schema de erro MCP:
    // mapeiam para PHYSICS_SCRIPT_* preservando código e mensagem
    // originais no texto, nunca descartados.
    let runtime_error = |error: engine_runtime::RuntimeError| {
        let code = match error {
            engine_runtime::RuntimeError::ScriptFailed { .. } => "PHYSICS_SCRIPT_FAILED",
            engine_runtime::RuntimeError::ScriptInvalid { .. } => "PHYSICS_SCRIPT_INVALID",
            engine_runtime::RuntimeError::InvalidScene { .. } => "PHYSICS_SCRIPT_INVALID_SCENE",
            _ => "PHYSICS_SCRIPT_RUNTIME_FAILED",
        };
        ToolError::new(
            code,
            format!("{}: {}", error.code(), error.message()),
            Some("Corrija o módulo/cena e repita a chamada; nada foi persistido."),
        )
        .file(script.module.clone())
    };
    let mut runtime = engine_runtime::Runtime::new_with_config(
        engine_scene::Scene::from_entities(entities),
        config,
    )
    .map_err(runtime_error)?;
    deadline.check()?;
    runtime.attach_script(&script.wasm).map_err(runtime_error)?;
    let mut ticks_simulated = 0_u64;
    let mut nan_detected = false;
    let mut reload_attempted = false;
    let mut reload_applied = false;
    let mut reload_diagnostics: Vec<Value> = Vec::new();
    // Hot-reload como evento explícito da execução (ADR 0012): sem
    // sessão escondida, a chamada segue pura/idempotente. Candidato
    // inválido mantém o módulo anterior ativo (rollback do runtime) e
    // vira diagnóstico; os ticks restantes executam com o anterior.
    fn attempt_reload(
        runtime: &mut engine_runtime::Runtime,
        reload: &ScriptReload,
        deadline: &Deadline,
    ) -> Result<(bool, Option<Value>), ToolError> {
        deadline.check()?;
        let outcome = match runtime.reload_script(&reload.script.wasm) {
            Ok(()) => (true, None),
            Err(error) => (
                false,
                Some(json!({
                    "code": "PHYSICS_SCRIPT_RELOAD_FAILED", "severity": "error",
                    "file": reload.script.module, "line": null,
                    "json_pointer": "/script_reload/module",
                    "message": format!(
                        "Hot-reload recusado; módulo anterior permanece ativo. {}: {}",
                        error.code(),
                        error.message()
                    ),
                    "suggestion": "Corrija o candidato (ABI/imports/região de estado) e repita; nada foi persistido.",
                    "retryable": false
                })),
            ),
        };
        deadline.check()?;
        Ok(outcome)
    }
    for _ in 0..parameters.ticks_requested {
        if let Some(reload) = &reload {
            if !reload_attempted && ticks_simulated == reload.after_ticks {
                reload_attempted = true;
                let (applied, diagnostic) = attempt_reload(&mut runtime, reload, deadline)?;
                reload_applied = applied;
                reload_diagnostics.extend(diagnostic);
            }
        }
        deadline.check()?;
        match runtime.step() {
            Ok(_) => ticks_simulated += 1,
            Err(engine_runtime::RuntimeError::NonFiniteState) => {
                // Tick não confirmado pelo runtime: o estado devolvido
                // é o último confirmado, com halt declarado. Se o halt
                // veio antes do ponto de reload, ele não é tentado.
                nan_detected = true;
                break;
            }
            Err(error) => return Err(runtime_error(error)),
        }
        deadline.check()?;
    }
    if !nan_detected {
        if let Some(reload) = &reload {
            if !reload_attempted && ticks_simulated == reload.after_ticks {
                reload_attempted = true;
                let (applied, diagnostic) = attempt_reload(&mut runtime, reload, deadline)?;
                reload_applied = applied;
                reload_diagnostics.extend(diagnostic);
            }
        }
    }
    let entities: Vec<Value> = runtime
        .render_snapshot()
        .bodies()
        .iter()
        .map(|body| {
            json!({
                "entity_id": body.id(), "position": body.position(),
                "rotation": rotations.get(body.id()).cloned().unwrap_or(json!([0.0,0.0,0.0,1.0]))
            })
        })
        .collect();
    let canonical = runtime.canonical_world_bytes();
    let ir_hash = hash_project(&loaded.raw);
    let mut hash_input = canonical.clone();
    hash_input.extend_from_slice(ir_hash.as_bytes());
    hash_input.extend_from_slice(scene_id.as_bytes());
    append_canonical_rotations(&mut hash_input, rotations)?;
    let state_hash = sha256_prefixed(&hash_input);
    let world_state_hash = runtime.state_hash();
    let simulation_result = SimulationResultV2 {
        canonical_world: &canonical,
        ir_hash: &ir_hash,
        scene_id,
        rotations,
        parameters: SimulationParameters {
            ticks_simulated,
            ..parameters
        },
        substeps: config.substeps,
        gravity: config.gravity,
        script: &script,
    };
    let simulation_result_hash = match &reload {
        Some(reload) => {
            simulation_result_hash_v3(&simulation_result, reload, reload_attempted, reload_applied)?
        }
        None => simulation_result_hash_v2(&simulation_result)?,
    };
    let mut diagnostics: Vec<Value> = Vec::new();
    if nan_detected {
        diagnostics.push(json!({
            "code": "PHYSICS_NON_FINITE_STATE", "severity": "error", "file": null, "line": null,
            "json_pointer": null,
            "message": "A física detectou estado não finito e interrompeu a simulação.",
            "suggestion": "Reduza dt ou corrija o estado inicial do corpo.", "retryable": false
        }));
    }
    diagnostics.extend(reload_diagnostics);
    diagnostics.extend(warnings);
    let mut response = json!({
        "state_hash": state_hash, "world_state_hash": world_state_hash,
        "simulation_result_hash": simulation_result_hash,
        "script_module": script.module, "script_hash": script.hash,
        "ticks_simulated": ticks_simulated, "nan_detected": nan_detected,
        "diagnostics": diagnostics
    });
    if let Some(reload) = &reload {
        response["script_reload_module"] = json!(reload.script.module);
        response["script_reload_hash"] = json!(reload.script.hash);
        response["script_reload_after_ticks"] = json!(reload.after_ticks);
        response["script_reload_attempted"] = json!(reload_attempted);
        response["script_reload_applied"] = json!(reload_applied);
    }
    if !nan_detected {
        response["entities"] = json!(entities);
    }
    deadline.check()?;
    Ok(response)
}

fn physics_step(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let path = request
        .get("project_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_INVALID_PROJECT_PATH", "project_path ausente.", None))?;
    let scene_id = request
        .get("scene_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("PHYSICS_SCENE_NOT_FOUND", "scene_id ausente.", None))?;
    let seed = request.get("seed").and_then(Value::as_u64).ok_or_else(|| {
        ToolError::new(
            "PHYSICS_INVALID_SEED",
            "seed deve ser inteiro não negativo.",
            None,
        )
    })?;
    let dt = request.get("dt").and_then(Value::as_f64).ok_or_else(|| {
        ToolError::new(
            "PHYSICS_INVALID_DT",
            "dt deve ser numérico e positivo.",
            None,
        )
    })?;
    let ticks = request
        .get("ticks")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            ToolError::new(
                "PHYSICS_INVALID_TICKS",
                "ticks deve ser inteiro positivo.",
                None,
            )
        })?;
    if !dt.is_finite() || dt <= 0.0 {
        return Err(ToolError::new(
            "PHYSICS_INVALID_DT",
            "dt deve ser finito e positivo.",
            Some("Use um dt fixo, por exemplo 1/60."),
        ));
    }
    if ticks == 0 {
        return Err(ToolError::new(
            "PHYSICS_INVALID_TICKS",
            "ticks deve ser maior que zero.",
            None,
        ));
    }
    if ticks > MAX_TICKS {
        return Err(ToolError::new(
            "PHYSICS_INVALID_TICKS",
            format!("ticks excede o teto de {MAX_TICKS} por chamada."),
            Some("Divida a simulação em chamadas de até 100000 ticks."),
        )
        .pointer("/ticks"));
    }
    let reload_request = match request.get("script_reload") {
        None => None,
        Some(value) => {
            let module = value.get("module").and_then(Value::as_str).ok_or_else(|| {
                ToolError::new(
                    "PHYSICS_SCRIPT_RELOAD_INVALID",
                    "script_reload.module ausente.",
                    Some("Informe o caminho relativo do candidato .wasm."),
                )
                .pointer("/script_reload/module")
            })?;
            let after_ticks = value
                .get("after_ticks")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    ToolError::new(
                        "PHYSICS_SCRIPT_RELOAD_INVALID_TICK",
                        "script_reload.after_ticks deve ser inteiro não negativo.",
                        None,
                    )
                    .pointer("/script_reload/after_ticks")
                })?;
            if after_ticks > ticks {
                return Err(ToolError::new(
                    "PHYSICS_SCRIPT_RELOAD_INVALID_TICK",
                    format!("script_reload.after_ticks ({after_ticks}) excede ticks ({ticks})."),
                    Some("Use after_ticks entre 0 e ticks, inclusive."),
                )
                .pointer("/script_reload/after_ticks"));
            }
            Some((module.to_owned(), after_ticks))
        }
    };
    deadline.check()?;
    if request
        .get("inputs")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return Err(ToolError::new(
            "PHYSICS_UNSUPPORTED_INPUT",
            "A fatia 1 não executa ações de gameplay.",
            Some("Omita inputs ou envie array vazio."),
        ));
    }
    let loaded = load_project(path, deadline)?;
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
    let scene_entry = loaded
        .project
        .manifest
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(scene_id))
        })
        .ok_or_else(|| {
            ToolError::new(
                "PHYSICS_SCENE_NOT_FOUND",
                format!("Cena '{scene_id}' não declarada no manifesto."),
                Some("Use um scene_id declarado em project.toml."),
            )
        })?;
    let scene_path = scene_entry
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_PROJECT_INVALID", "Cena sem path no manifesto.", None))?;
    let scene = loaded.project.documents.get(scene_path).ok_or_else(|| {
        ToolError::new(
            "IR_SCENE_NOT_FOUND",
            format!("Documento de cena ausente: {scene_path}."),
            None,
        )
    })?;
    let physics_documents: Vec<(&str, &Value)> = loaded
        .project
        .documents
        .iter()
        .filter(|(file, _)| DocumentKind::from_path(file) == Some(DocumentKind::Physics))
        .map(|(file, document)| (file.as_str(), document))
        .collect();
    let config = world_config_from_physics_documents(dt, seed, &physics_documents)?;
    let (mut world, rotations, warnings) = build_mcp_world(scene, scene_path, scene_id, &config)?;
    // Cena com script roda pelo motor de passo do runtime (ADR 0010);
    // sem script, o caminho e os hashes v1 abaixo ficam intactos.
    let scene_script = scene_script(&loaded.root, scene, scene_path)?;
    if scene_script.is_none() && reload_request.is_some() {
        return Err(ToolError::new(
            "PHYSICS_SCRIPT_RELOAD_WITHOUT_SCRIPT",
            "script_reload exige componente script na cena.",
            Some("Adicione o componente script à cena ou omita script_reload."),
        )
        .file(scene_path.to_owned())
        .pointer("/script_reload"));
    }
    if let Some(script) = scene_script {
        let reload = match reload_request {
            None => None,
            Some((module, after_ticks)) => {
                let wasm = read_script_module(&loaded.root, &module)?;
                let hash = sha256_prefixed(&wasm);
                Some(ScriptReload {
                    script: SceneScript { module, wasm, hash },
                    after_ticks,
                })
            }
        };
        return physics_step_with_script(ScriptStep {
            loaded: &loaded,
            scene,
            scene_path,
            scene_id,
            config,
            rotations: &rotations,
            warnings,
            script,
            reload,
            parameters: SimulationParameters {
                seed,
                dt,
                ticks_requested: ticks,
                ticks_simulated: 0,
            },
            deadline,
        });
    }
    // Um tick por vez para o deadline cancelar o trabalho de fato, não só a
    // resposta. O resultado é idêntico a `step(ticks)`: mesma integração,
    // mesmo halt em NaN com ticks_simulated até a falha.
    let mut ticks_simulated = 0_u64;
    let mut nan_detected = false;
    let mut step_diagnostics = Vec::new();
    for _ in 0..ticks {
        deadline.check()?;
        let report = world
            .step(1)
            .map_err(|e| ToolError::new("PHYSICS_STEP_FAILED", e.to_string(), None))?;
        ticks_simulated += report.ticks_simulated;
        if report.nan_detected {
            nan_detected = true;
            step_diagnostics = report.diagnostics;
        }
        // Deadline que vence durante o tick cancela aqui, não devolve
        // sucesso parcial nem espera o próximo tick para ser notado.
        deadline.check()?;
        if nan_detected {
            break;
        }
    }
    let entities: Vec<Value> = world
        .bodies()
        .iter()
        .map(|(id, body)| {
            json!({
                "entity_id":id.as_str(),"position":body.position().to_array(),
                "rotation":rotations.get(id.as_str()).cloned().unwrap_or(json!([0.0,0.0,0.0,1.0]))
            })
        })
        .collect();
    // Hashes do ADR 0010 (#68, fatia 3):
    // - `world_state_hash`: hash interno do mundo físico, idêntico ao
    //   `Runtime::state_hash` — é o hash de paridade pública.
    // - `simulation_result_hash`: composto versionado com framing por
    //   campo (mundo canônico + `ir_hash` + cena + rotações canônicas +
    //   parâmetros da simulação).
    // - `state_hash` (deprecated): fórmula histórica preservada — estado
    //   físico canônico + `ir_hash` (hash de bytes do projeto) + cena +
    //   rotações canônicas. O valor só muda para entradas com `-0.0`/NaN,
    //   pela canonicalização das fatias anteriores da #68; não usar em
    //   código novo.
    let ir_hash = hash_project(&loaded.raw);
    let mut hash_input = world.canonical_bytes();
    hash_input.extend_from_slice(ir_hash.as_bytes());
    hash_input.extend_from_slice(scene_id.as_bytes());
    append_canonical_rotations(&mut hash_input, &rotations)?;
    let state_hash = sha256_prefixed(&hash_input);
    let world_state_hash = world.state_hash();
    let simulation_result_hash = simulation_result_hash(
        &world,
        &ir_hash,
        scene_id,
        &rotations,
        SimulationParameters {
            seed,
            dt,
            ticks_requested: ticks,
            ticks_simulated,
        },
    )?;
    let mut diagnostics: Vec<Value> = step_diagnostics
        .iter()
        .map(|d| {
            json!({
                "code":d.code,"severity":"error","file":null,"line":null,"json_pointer":null,
                "message":d.message,"suggestion":"Reduza dt ou corrija o estado inicial do corpo.","retryable":false
            })
        })
        .collect();
    diagnostics.extend(warnings);
    let mut response = json!({"state_hash":state_hash,"world_state_hash":world_state_hash,"simulation_result_hash":simulation_result_hash,"ticks_simulated":ticks_simulated,"nan_detected":nan_detected,"diagnostics":diagnostics});
    if !nan_detected {
        response["entities"] = json!(entities);
    }
    // Última checagem antes do sucesso: montar entidades/hash também
    // consome o orçamento da chamada.
    deadline.check()?;
    Ok(response)
}

/// Versão do formato do `simulation_result_hash` (ADR 0010).
const SIMULATION_RESULT_HASH_VERSION: &str = "simulation-result-v1";

/// Anexa um campo com framing inequívoco: tag ASCII, byte `0x00`,
/// comprimento do payload em u64 big-endian e o payload. Sem isso, a
/// concatenação de campos variáveis (mundo, `ir_hash`, cena, rotações)
/// admitiria colisões por deslocamento de fronteira entre campos.
fn append_framed_field(input: &mut Vec<u8>, tag: &str, payload: &[u8]) {
    input.extend_from_slice(tag.as_bytes());
    input.push(0);
    input.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    input.extend_from_slice(payload);
}

/// Serialização `simulation-result-v1` (ADR 0010): cabeçalho de versão
/// seguido dos campos com framing (tag + comprimento u64 BE + payload),
/// nesta ordem: `world` (bytes canônicos do mundo), `ir_hash` (hash de
/// bytes do projeto), `scene_id`, `rotations` (rotações canônicas) e
/// `parameters` (`seed` u64 BE, `dt` bits canônicos BE, ticks
/// solicitados u64 BE, ticks simulados u64 BE, substeps u32 BE,
/// gravidade em bits canônicos BE por componente — largura fixa dentro
/// do payload). Solicitado e simulado entram os dois: um halt por NaN
/// no meio do caminho não colide com uma execução que pediu só o
/// prefixo executado.
/// Parâmetros da execução que entram no composto `simulation-result-v1`.
#[derive(Debug, Clone, Copy)]
struct SimulationParameters {
    seed: u64,
    dt: f64,
    ticks_requested: u64,
    ticks_simulated: u64,
}

fn simulation_result_hash_input(
    world: &World,
    ir_hash: &str,
    scene_id: &str,
    rotations: &BTreeMap<String, Value>,
    parameters: SimulationParameters,
) -> Result<Vec<u8>, ToolError> {
    let mut rotation_bytes = Vec::new();
    append_canonical_rotations(&mut rotation_bytes, rotations)?;
    let parameter_bytes = simulation_parameter_bytes(parameters, world.substeps(), world.gravity());
    let mut input = Vec::new();
    input.extend_from_slice(SIMULATION_RESULT_HASH_VERSION.as_bytes());
    input.push(0);
    append_framed_field(&mut input, "world", &world.canonical_bytes());
    append_framed_field(&mut input, "ir_hash", ir_hash.as_bytes());
    append_framed_field(&mut input, "scene_id", scene_id.as_bytes());
    append_framed_field(&mut input, "rotations", &rotation_bytes);
    append_framed_field(&mut input, "parameters", &parameter_bytes);
    Ok(input)
}

/// Payload `parameters` dos compostos v1/v2: largura fixa por campo
/// (`seed` u64 BE, `dt` bits canônicos BE, ticks solicitado/simulado
/// u64 BE, substeps u32 BE, gravidade bits canônicos BE).
fn simulation_parameter_bytes(
    parameters: SimulationParameters,
    substeps: u32,
    gravity: Vec3,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&parameters.seed.to_be_bytes());
    engine_core::write_canonical_f64_be(&mut bytes, parameters.dt);
    bytes.extend_from_slice(&parameters.ticks_requested.to_be_bytes());
    bytes.extend_from_slice(&parameters.ticks_simulated.to_be_bytes());
    bytes.extend_from_slice(&substeps.to_be_bytes());
    for component in gravity.to_array() {
        engine_core::write_canonical_f64_be(&mut bytes, component);
    }
    bytes
}

/// Versão do composto com script (ADR 0010).
const SIMULATION_RESULT_HASH_VERSION_V2: &str = "simulation-result-v2";

/// Composto `simulation-result-v2` (ADR 0010): os campos da v1 na
/// mesma ordem, mais `script` (módulo + hash do artefato compilado,
/// com framing interno) e `inputs` canônicos (vazio nesta fatia —
/// `inputs` não-vazio segue recusado antes da simulação). Sem a
/// identidade do artefato, duas execuções com scripts diferentes e
/// mesmo mundo final colidiriam no hash de execução.
/// Entradas do composto v2 (agrupadas; ver
/// [`simulation_result_hash_v2`]).
struct SimulationResultV2<'a> {
    canonical_world: &'a [u8],
    ir_hash: &'a str,
    scene_id: &'a str,
    rotations: &'a BTreeMap<String, Value>,
    parameters: SimulationParameters,
    substeps: u32,
    gravity: Vec3,
    script: &'a SceneScript,
}

fn simulation_result_hash_v2(result: &SimulationResultV2<'_>) -> Result<String, ToolError> {
    let SimulationResultV2 {
        canonical_world,
        ir_hash,
        scene_id,
        rotations,
        parameters,
        substeps,
        gravity,
        script,
    } = *result;
    let mut rotation_bytes = Vec::new();
    append_canonical_rotations(&mut rotation_bytes, rotations)?;
    let mut script_bytes = Vec::new();
    append_framed_field(&mut script_bytes, "module", script.module.as_bytes());
    append_framed_field(&mut script_bytes, "hash", script.hash.as_bytes());
    let mut input = Vec::new();
    input.extend_from_slice(SIMULATION_RESULT_HASH_VERSION_V2.as_bytes());
    input.push(0);
    append_framed_field(&mut input, "world", canonical_world);
    append_framed_field(&mut input, "ir_hash", ir_hash.as_bytes());
    append_framed_field(&mut input, "scene_id", scene_id.as_bytes());
    append_framed_field(&mut input, "rotations", &rotation_bytes);
    append_framed_field(
        &mut input,
        "parameters",
        &simulation_parameter_bytes(parameters, substeps, gravity),
    );
    append_framed_field(&mut input, "script", &script_bytes);
    append_framed_field(&mut input, "inputs", &[]);
    Ok(sha256_prefixed(&input))
}

/// Versão do composto com hot-reload (ADR 0012).
const SIMULATION_RESULT_HASH_VERSION_V3: &str = "simulation-result-v3";

/// Composto `simulation-result-v3` (ADR 0012): campos da v2 na mesma
/// ordem, mais `script_reload` (candidato, ponto e desfecho da
/// tentativa, com framing interno). Só existe quando a request pede
/// `script_reload`; sem ele, o composto segue v2 byte a byte.
fn simulation_result_hash_v3(
    result: &SimulationResultV2<'_>,
    reload: &ScriptReload,
    attempted: bool,
    applied: bool,
) -> Result<String, ToolError> {
    let mut rotation_bytes = Vec::new();
    append_canonical_rotations(&mut rotation_bytes, result.rotations)?;
    let mut script_bytes = Vec::new();
    append_framed_field(&mut script_bytes, "module", result.script.module.as_bytes());
    append_framed_field(&mut script_bytes, "hash", result.script.hash.as_bytes());
    let mut reload_bytes = Vec::new();
    append_framed_field(&mut reload_bytes, "module", reload.script.module.as_bytes());
    append_framed_field(&mut reload_bytes, "hash", reload.script.hash.as_bytes());
    append_framed_field(
        &mut reload_bytes,
        "after_ticks",
        &reload.after_ticks.to_be_bytes(),
    );
    append_framed_field(&mut reload_bytes, "attempted", &[u8::from(attempted)]);
    append_framed_field(&mut reload_bytes, "applied", &[u8::from(applied)]);
    let mut input = Vec::new();
    input.extend_from_slice(SIMULATION_RESULT_HASH_VERSION_V3.as_bytes());
    input.push(0);
    append_framed_field(&mut input, "world", result.canonical_world);
    append_framed_field(&mut input, "ir_hash", result.ir_hash.as_bytes());
    append_framed_field(&mut input, "scene_id", result.scene_id.as_bytes());
    append_framed_field(&mut input, "rotations", &rotation_bytes);
    append_framed_field(
        &mut input,
        "parameters",
        &simulation_parameter_bytes(result.parameters, result.substeps, result.gravity),
    );
    append_framed_field(&mut input, "script", &script_bytes);
    append_framed_field(&mut input, "inputs", &[]);
    append_framed_field(&mut input, "script_reload", &reload_bytes);
    Ok(sha256_prefixed(&input))
}

/// Hash composto do resultado de uma simulação (ADR 0010): identifica a
/// execução inteira, não só o mundo final.
fn simulation_result_hash(
    world: &World,
    ir_hash: &str,
    scene_id: &str,
    rotations: &BTreeMap<String, Value>,
    parameters: SimulationParameters,
) -> Result<String, ToolError> {
    Ok(sha256_prefixed(&simulation_result_hash_input(
        world, ir_hash, scene_id, rotations, parameters,
    )?))
}

enum LineRead {
    Eof,
    Line(Vec<u8>),
    TooLarge,
}

/// Lê uma linha com teto de [`MAX_LINE_BYTES`] antes do parse: acima do teto
/// descarta até o `\n` sem acumular, para a próxima linha seguir servível.
fn read_line_limited<R: BufRead>(reader: &mut R) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut too_large = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(if too_large {
                LineRead::TooLarge
            } else if buf.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Line(buf)
            });
        }
        let (take, done) = match chunk.iter().position(|byte| *byte == b'\n') {
            Some(index) => (index, true),
            None => (chunk.len(), false),
        };
        if !too_large {
            if buf.len() + take > MAX_LINE_BYTES {
                too_large = true;
                buf = Vec::new();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        reader.consume(if done { take + 1 } else { take });
        if done {
            return Ok(if too_large {
                LineRead::TooLarge
            } else {
                LineRead::Line(buf)
            });
        }
    }
}

/// Serve JSON-RPC 2.0 em linhas até EOF, sem tokio nem rede. Log de chamada
/// vai para `stderr`; `writer` (stdout) carrega só JSON-RPC.
pub fn serve_stdio<R: BufRead, W: Write>(reader: R, writer: W) -> io::Result<()> {
    let stderr = io::stderr();
    serve_stdio_with_log(reader, writer, stderr.lock())
}

fn serve_stdio_with_log<R: BufRead, W: Write, L: Write>(
    mut reader: R,
    mut writer: W,
    mut log: L,
) -> io::Result<()> {
    loop {
        let buf = match read_line_limited(&mut reader)? {
            LineRead::Eof => break,
            LineRead::TooLarge => {
                let value = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":format!("Invalid Request: line exceeds {MAX_LINE_BYTES} bytes"),"data":{"code":"INTERNAL_REQUEST_TOO_LARGE","limit_bytes":MAX_LINE_BYTES}}});
                serde_json::to_writer(&mut writer, &value)?;
                writer.write_all(b"\n")?;
                writer.flush()?;
                continue;
            }
            LineRead::Line(buf) => buf,
        };
        let line = match std::str::from_utf8(&buf) {
            Ok(text) => text,
            Err(_) => {
                let value = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error: invalid UTF-8"}});
                serde_json::to_writer(&mut writer, &value)?;
                writer.write_all(b"\n")?;
                writer.flush()?;
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(line) {
            Ok(message) => rpc(message, &mut log),
            Err(error) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("Parse error: {error}")}}),
            ),
        };
        if let Some(value) = response {
            serde_json::to_writer(&mut writer, &value)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Id de correlação opaco gerado pelo servidor: o id JSON-RPC é do
/// cliente e pode conter qualquer string, então nunca vai para o log.
fn next_correlation_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("srv-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn rpc<L: Write>(message: Value, log: &mut L) -> Option<Value> {
    let id = message.get("id").cloned();
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || message.get("method").and_then(Value::as_str).is_none()
    {
        return Some(
            json!({"jsonrpc":"2.0","id":id.unwrap_or(Value::Null),"error":{"code":-32600,"message":"Invalid Request"}}),
        );
    }
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(
            json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"ai-native-game-engine","version":env!("CARGO_PKG_VERSION")}}),
        ),
        "notifications/initialized" => return None,
        "tools/list" => Ok(list_tools()),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return id.map(|id| {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Invalid Params: name must be a string"}})
                });
            };
            if params.get("arguments").is_some_and(|a| !a.is_object()) {
                return id.map(|id| {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Invalid Params: arguments must be an object"}})
                });
            }
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let started = Clock::now();
            let outcome = dispatch_tool(name, args);
            // Log JSON por chamada em stderr: sem payload nem segredos.
            let entry = json!({
                "event": "mcp_tool_call",
                "tool": name,
                "correlation_id": next_correlation_id(),
                "duration_ms": started.elapsed().as_millis() as u64,
                "ok": outcome.is_ok(),
                "error_code": outcome.as_ref().err().and_then(|e| e.get("code").cloned()),
            });
            let _ = writeln!(log, "{entry}");
            let _ = log.flush();
            match outcome {
                Ok(value) => Ok(
                    json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value,"isError":false}),
                ),
                Err(error) => Ok(
                    json!({"content":[{"type":"text","text":error.to_string()}],"structuredContent":error,"isError":true}),
                ),
            }
        }
        _ => Err((-32601, format!("Method not found: {method}"))),
    };
    id.map(|id| match result {
        Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
        Err((code, message)) => {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_NONCE: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn mcp_and_runtime_worlds_are_identical_tick_by_tick() {
        // #68 fatia 2: mesma cena, gravidade e substeps fora do default;
        // caminho MCP (documentos) e caminho runtime (cena tipada) montam
        // o mesmo mundo pela construção única e evoluem idênticos.
        use engine_runtime::Runtime;
        use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape, Transform};

        let config = WorldConfig::new(1.0 / 60.0, 99)
            .with_gravity(Vec3::new(0.0, -9.81, 0.0))
            .with_substeps(4);
        let scene_json = json!({"entities":[
            {"id":"hero","transform":{"position":[0.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},
             "components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":2.0,
                            "shape":{"kind":"sphere","radius":0.5}}]},
            {"id":"wall","transform":{"position":[3.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},
             "components":[{"type":"rigid_body","body_type":"static",
                            "shape":{"kind":"box","size":[1.0,1.0,1.0]}}]}
        ]});
        let mcp = build_mcp_world(&scene_json, "scenes/main.scene.json", "main", &config);
        assert!(mcp.is_ok());
        let mut entity = Entity::new(EntityId::from_raw("hero"));
        entity.transform = Transform {
            position: [0.0, 2.0, 0.0],
            ..Transform::default()
        };
        entity.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: Some(2.0),
            physics_material: None,
            shape: Shape::Sphere { radius: 0.5 },
            collision_layer: None,
        });
        let mut wall = Entity::new(EntityId::from_raw("wall"));
        wall.transform = Transform {
            position: [3.0, 0.0, 0.0],
            ..Transform::default()
        };
        wall.components.push(Component::RigidBody {
            body_type: BodyType::Static,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Box {
                size: [1.0, 1.0, 1.0],
            },
            collision_layer: None,
        });
        let runtime = Runtime::new_with_config(Scene::from_entities(vec![entity, wall]), config);
        assert!(runtime.is_ok());
        if let (Ok((mut mcp_world, _, _)), Ok(mut runtime)) = (mcp, runtime) {
            assert_eq!(mcp_world.state_hash(), runtime.state_hash());
            for _ in 0..12 {
                let report = mcp_world.step(1);
                assert!(report.is_ok());
                let runtime_hash = runtime.step();
                assert!(runtime_hash.is_ok());
                assert_eq!(mcp_world.state_hash(), runtime.state_hash());
                let snapshot = runtime.render_snapshot();
                for (id, body) in mcp_world.bodies() {
                    let rendered = snapshot.bodies().iter().find(|b| b.id() == id.as_str());
                    assert!(rendered.is_some());
                    if let Some(rendered) = rendered {
                        assert_eq!(body.position().to_array(), rendered.position());
                    }
                }
            }
            // Gravidade de verdade: hero caiu dos 2 m iniciais.
            let hero = mcp_world.bodies().values().next();
            assert!(hero.is_some_and(|body| body.position().y < 2.0));
        }
    }

    const PARITY_MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
    const PARITY_SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":2.0,"shape":{"kind":"sphere","radius":0.5}}]},{"id":"wall","transform":{"position":[3.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[1.0,1.0,1.0]}}]}]}"#;
    const PARITY_PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

    fn write_parity_project() -> (
        String,
        std::path::PathBuf,
        TestProjectCleanup,
        BTreeMap<String, Vec<u8>>,
    ) {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-parity-project-{}-{nonce}", std::process::id());
        let root = std::path::PathBuf::from(&dir);
        assert!(fs::create_dir(&root).is_ok());
        let cleanup = TestProjectCleanup(root.clone());
        assert!(fs::create_dir(root.join("scenes")).is_ok());
        assert!(fs::write(root.join("project.toml"), PARITY_MANIFEST).is_ok());
        assert!(fs::write(root.join("scenes/main.scene.json"), PARITY_SCENE).is_ok());
        assert!(fs::write(root.join("world.physics.json"), PARITY_PHYSICS).is_ok());
        let raw = BTreeMap::from([
            (
                "project.toml".to_owned(),
                PARITY_MANIFEST.as_bytes().to_vec(),
            ),
            (
                "scenes/main.scene.json".to_owned(),
                PARITY_SCENE.as_bytes().to_vec(),
            ),
            (
                "world.physics.json".to_owned(),
                PARITY_PHYSICS.as_bytes().to_vec(),
            ),
        ]);
        (dir, root, cleanup, raw)
    }

    fn parity_runtime_scene() -> engine_scene::Scene {
        use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape, Transform};

        let mut hero = Entity::new(EntityId::from_raw("hero"));
        hero.transform = Transform {
            position: [0.0, 2.0, 0.0],
            ..Transform::default()
        };
        hero.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: Some(2.0),
            physics_material: None,
            shape: Shape::Sphere { radius: 0.5 },
            collision_layer: None,
        });
        let mut wall = Entity::new(EntityId::from_raw("wall"));
        wall.transform = Transform {
            position: [3.0, 0.0, 0.0],
            ..Transform::default()
        };
        wall.components.push(Component::RigidBody {
            body_type: BodyType::Static,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Box {
                size: [1.0, 1.0, 1.0],
            },
            collision_layer: None,
        });
        Scene::from_entities(vec![hero, wall])
    }

    #[test]
    fn mcp_dispatch_and_runtime_are_identical_tick_by_tick_from_physics_document() {
        // Paridade real da #68: o lado MCP não monta WorldConfig à mão.
        // A configuração nasce do `.physics.json` pela tradução de
        // documentos e a resposta pública vem de dispatch_tool; o mundo
        // interno traduzido só expõe o hash interno para comparação.
        use engine_runtime::Runtime;

        let (dir, _root, _cleanup, raw) = write_parity_project();
        let scene_document: Value = serde_json::from_str(PARITY_SCENE).unwrap_or(Value::Null);
        let physics_document: Value = serde_json::from_str(PARITY_PHYSICS).unwrap_or(Value::Null);
        let dt = 1.0 / 60.0;
        let seed = 99;
        let mcp_config = world_config_from_physics_documents(
            dt,
            seed,
            &[("world.physics.json", &physics_document)],
        );
        assert!(mcp_config.is_ok());
        let Some(mcp_config) = mcp_config.ok() else {
            return;
        };
        assert_eq!(mcp_config.gravity, Vec3::new(0.0, -9.81, 0.0));
        assert_eq!(mcp_config.substeps, 4);
        assert_eq!(mcp_config.dt, dt);
        assert_eq!(mcp_config.seed, seed);

        let mcp = build_mcp_world(
            &scene_document,
            "scenes/main.scene.json",
            "main_hall",
            &mcp_config,
        );
        assert!(mcp.is_ok());
        // O runtime recebe a configuração equivalente explícita; quem
        // prova a tradução documento -> config é o lado MCP acima.
        let runtime_config = WorldConfig::new(dt, seed)
            .with_gravity(Vec3::new(0.0, -9.81, 0.0))
            .with_substeps(4);
        let runtime = Runtime::new_with_config(parity_runtime_scene(), runtime_config);
        assert!(runtime.is_ok());
        let (Ok((mut mcp_world, rotations, _warnings)), Ok(mut runtime)) = (mcp, runtime) else {
            return;
        };

        // Hash interno do mundo físico: é este que deve ser idêntico
        // entre MCP e runtime. O `state_hash` público do MCP ainda tem
        // a composição histórica (mundo + ir_hash + cena + rotações)
        // até o ADR da fatia 3 separar os nomes/contratos.
        assert_eq!(mcp_world.state_hash(), runtime.state_hash());
        for tick in 1..=12_u64 {
            assert!(mcp_world.step(1).is_ok());
            assert!(runtime.step().is_ok());
            let internal_world_hash = runtime.state_hash();
            assert_eq!(mcp_world.state_hash(), internal_world_hash);

            let response = dispatch_tool(
                "physics_step",
                json!({
                    "contract_version": 1,
                    "project_path": dir,
                    "scene_id": "main_hall",
                    "seed": seed,
                    "dt": dt,
                    "ticks": tick
                }),
            );
            assert!(response.is_ok(), "tick {tick}: {response:?}");
            let Ok(response) = response else {
                return;
            };
            assert_eq!(response["ticks_simulated"], tick);
            assert_eq!(response["nan_detected"], false);

            let snapshot = runtime.render_snapshot();
            let entities = response["entities"].as_array();
            assert!(entities.is_some_and(|entities| entities.len() == snapshot.bodies().len()));
            if let Some(entities) = entities {
                for body in snapshot.bodies() {
                    let entity = entities
                        .iter()
                        .find(|entity| entity["entity_id"] == body.id());
                    assert!(entity.is_some(), "tick {tick}, corpo {}", body.id());
                    if let Some(entity) = entity {
                        let position = entity["position"].as_array().map(|components| {
                            components
                                .iter()
                                .filter_map(Value::as_f64)
                                .collect::<Vec<_>>()
                        });
                        assert_eq!(
                            position,
                            Some(body.position().to_vec()),
                            "tick {tick}, corpo {}",
                            body.id()
                        );
                    }
                }
            }

            // Relação esperada até o ADR da fatia 3: o state_hash
            // público é derivado do mesmo mundo interno, mas não é o
            // hash interno; ele embute ir_hash, cena e rotações.
            let mut expected_public_input = mcp_world.canonical_bytes();
            expected_public_input.extend_from_slice(hash_project(&raw).as_bytes());
            expected_public_input.extend_from_slice(b"main_hall");
            assert!(append_canonical_rotations(&mut expected_public_input, &rotations).is_ok());
            assert_eq!(
                response["state_hash"],
                sha256_prefixed(&expected_public_input)
            );
            assert_ne!(response["state_hash"], internal_world_hash);
        }
        let hero = mcp_world.bodies().values().next();
        assert!(hero.is_some_and(|body| body.position().y < 2.0));
    }

    #[test]
    fn physics_step_hashes_follow_adr_0010() {
        // ADR 0010: world_state_hash é o hash interno do mundo (paridade
        // pública com o runtime), simulation_result_hash identifica a
        // execução e state_hash mantém a composição histórica exata.
        use engine_runtime::Runtime;

        let (dir, _root, _cleanup, raw) = write_parity_project();
        let dt = 1.0 / 60.0;
        let run = |seed: u64, ticks: u64| {
            dispatch_tool(
                "physics_step",
                json!({
                    "contract_version": 1,
                    "project_path": dir,
                    "scene_id": "main_hall",
                    "seed": seed,
                    "dt": dt,
                    "ticks": ticks
                }),
            )
        };
        let base = run(99, 12);
        assert!(base.is_ok(), "{base:?}");
        let Ok(base) = base else { return };

        // Paridade pública: runtime com a mesma configuração chega ao
        // mesmo world_state_hash após os mesmos ticks.
        let runtime_config = WorldConfig::new(dt, 99)
            .with_gravity(Vec3::new(0.0, -9.81, 0.0))
            .with_substeps(4);
        let runtime = Runtime::new_with_config(parity_runtime_scene(), runtime_config);
        assert!(runtime.is_ok());
        let Ok(mut runtime) = runtime else { return };
        for _ in 0..12 {
            assert!(runtime.step().is_ok());
        }
        assert_eq!(base["world_state_hash"], runtime.state_hash());

        // simulation_result_hash: estável entre repetições idênticas e
        // sensível a seed e a ticks.
        let repeat = run(99, 12);
        let other_seed = run(100, 12);
        let other_ticks = run(99, 13);
        assert!(repeat.is_ok() && other_seed.is_ok() && other_ticks.is_ok());
        if let (Ok(repeat), Ok(other_seed), Ok(other_ticks)) = (repeat, other_seed, other_ticks) {
            assert_eq!(
                base["simulation_result_hash"],
                repeat["simulation_result_hash"]
            );
            assert_ne!(
                base["simulation_result_hash"],
                other_seed["simulation_result_hash"]
            );
            assert_ne!(
                base["simulation_result_hash"],
                other_ticks["simulation_result_hash"]
            );
            assert_ne!(base["simulation_result_hash"], base["world_state_hash"]);
            assert_ne!(base["simulation_result_hash"], base["state_hash"]);
        }

        // state_hash: fórmula histórica preservada (o valor só muda para
        // entradas com -0.0/NaN, pela canonicalização das fatias
        // anteriores); aqui, calculado pela fórmula histórica
        // (mundo canônico + ir_hash + cena + rotações canônicas).
        let scene_document: Value = serde_json::from_str(PARITY_SCENE).unwrap_or(Value::Null);
        let physics_document: Value = serde_json::from_str(PARITY_PHYSICS).unwrap_or(Value::Null);
        let config = world_config_from_physics_documents(
            dt,
            99,
            &[("world.physics.json", &physics_document)],
        );
        assert!(config.is_ok());
        let Ok(config) = config else { return };
        let built = build_mcp_world(
            &scene_document,
            "scenes/main.scene.json",
            "main_hall",
            &config,
        );
        assert!(built.is_ok());
        let Ok((mut world, rotations, _warnings)) = built else {
            return;
        };
        for _ in 0..12 {
            assert!(world.step(1).is_ok());
        }
        let mut historical = world.canonical_bytes();
        historical.extend_from_slice(hash_project(&raw).as_bytes());
        historical.extend_from_slice(b"main_hall");
        assert!(append_canonical_rotations(&mut historical, &rotations).is_ok());
        assert_eq!(base["state_hash"], sha256_prefixed(&historical));
        assert_eq!(base["world_state_hash"], world.state_hash());
    }

    #[test]
    fn simulation_result_hash_framing_and_sensitivity() {
        // ADR 0010: cada campo variável entra com tag + comprimento
        // u64 BE; mudar dt, substeps, gravidade, cena ou rotação muda o
        // composto, e a serialização segue o vetor esperado.
        let rotations = BTreeMap::from([("hero".to_owned(), json!([0.0, 0.0, 0.0, 1.0]))]);
        let hash_for = |gravity: Vec3,
                        dt: f64,
                        substeps: u32,
                        scene_id: &str,
                        rotations: &BTreeMap<String, Value>| {
            let world = World::new(gravity, dt, substeps, 99);
            assert!(world.is_ok());
            world.ok().and_then(|world| {
                simulation_result_hash(
                    &world,
                    "sha256:ir",
                    scene_id,
                    rotations,
                    SimulationParameters {
                        seed: 99,
                        dt,
                        ticks_requested: 12,
                        ticks_simulated: 12,
                    },
                )
                .ok()
            })
        };
        let gravity = Vec3::new(0.0, -9.81, 0.0);
        let base = hash_for(gravity, 1.0 / 60.0, 4, "main_hall", &rotations);
        assert!(base.is_some());
        let other_rotation = BTreeMap::from([(
            "hero".to_owned(),
            json!([0.0, 0.0, 0.5, 0.8660254037844386]),
        )]);
        for variant in [
            hash_for(gravity, 1.0 / 30.0, 4, "main_hall", &rotations),
            hash_for(gravity, 1.0 / 60.0, 2, "main_hall", &rotations),
            hash_for(
                Vec3::new(0.0, -1.62, 0.0),
                1.0 / 60.0,
                4,
                "main_hall",
                &rotations,
            ),
            hash_for(gravity, 1.0 / 60.0, 4, "other_hall", &rotations),
            hash_for(gravity, 1.0 / 60.0, 4, "main_hall", &other_rotation),
        ] {
            assert!(variant.is_some());
            assert_ne!(base, variant);
        }

        // Vetor de serialização: cabeçalho + campos com framing, na
        // ordem documentada, sem ambiguidade de fronteira.
        let world = World::new(gravity, 1.0 / 60.0, 4, 99);
        assert!(world.is_ok());
        let Ok(world) = world else { return };
        let input = simulation_result_hash_input(
            &world,
            "sha256:ir",
            "main_hall",
            &rotations,
            SimulationParameters {
                seed: 99,
                dt: 1.0 / 60.0,
                ticks_requested: 12,
                ticks_simulated: 12,
            },
        );
        assert!(input.is_ok());
        let Ok(input) = input else { return };
        let mut expected = b"simulation-result-v1\0".to_vec();
        let mut rotation_bytes = Vec::new();
        assert!(append_canonical_rotations(&mut rotation_bytes, &rotations).is_ok());
        let mut parameters = Vec::new();
        parameters.extend_from_slice(&99_u64.to_be_bytes());
        engine_core::write_canonical_f64_be(&mut parameters, 1.0 / 60.0);
        parameters.extend_from_slice(&12_u64.to_be_bytes());
        parameters.extend_from_slice(&12_u64.to_be_bytes());
        parameters.extend_from_slice(&4_u32.to_be_bytes());
        for component in gravity.to_array() {
            engine_core::write_canonical_f64_be(&mut parameters, component);
        }
        for (tag, payload) in [
            ("world", world.canonical_bytes()),
            ("ir_hash", b"sha256:ir".to_vec()),
            ("scene_id", b"main_hall".to_vec()),
            ("rotations", rotation_bytes),
            ("parameters", parameters),
        ] {
            expected.extend_from_slice(tag.as_bytes());
            expected.push(0);
            expected.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            expected.extend_from_slice(&payload);
        }
        assert_eq!(input, expected);
        assert_eq!(base, Some(sha256_prefixed(&expected)));

        // Halt no meio do caminho: mesmo prefixo executado (12 ticks
        // simulados) com ticks solicitado diferente não colide com a
        // execução que pediu só o prefixo.
        let halted = simulation_result_hash(
            &world,
            "sha256:ir",
            "main_hall",
            &rotations,
            SimulationParameters {
                seed: 99,
                dt: 1.0 / 60.0,
                ticks_requested: 100,
                ticks_simulated: 12,
            },
        );
        assert!(halted.is_ok());
        assert_ne!(base, halted.ok());
    }

    #[test]
    fn physics_document_translation_defaults_absent_fields() {
        let config_for = |document: Option<Value>| {
            let documents = document
                .as_ref()
                .map(|document| vec![("world.physics.json", document)])
                .unwrap_or_default();
            world_config_from_physics_documents(0.01, 7, &documents)
        };
        for document in [
            None,
            Some(json!({})),
            Some(json!({"world": {}})),
            Some(json!({"tick": {}})),
            Some(json!({"world": {}, "tick": {}})),
            Some(json!({"world": {"id": "world"}, "tick": {"rate_hz": 60}})),
        ] {
            let config = config_for(document);
            assert!(config.is_ok());
            if let Ok(config) = config {
                assert_eq!(config.gravity, Vec3::ZERO);
                assert_eq!(config.substeps, 1);
                assert_eq!(config.dt, 0.01);
                assert_eq!(config.seed, 7);
            }
        }

        let only_gravity = config_for(Some(json!({"world": {"gravity": [1.0, -2.0, 3.0]}})));
        assert!(only_gravity.is_ok_and(|config| {
            config.gravity == Vec3::new(1.0, -2.0, 3.0) && config.substeps == 1
        }));
        let only_substeps = config_for(Some(json!({"tick": {"substeps": 4}})));
        assert!(
            only_substeps.is_ok_and(|config| config.gravity == Vec3::ZERO && config.substeps == 4)
        );
    }

    #[test]
    fn invalid_world_config_precedes_body_and_rotation_errors() {
        // O schema IR normalmente barra substeps=0 antes daqui; esta é a
        // fronteira do construtor MCP, onde a ordem histórica v1 exige
        // PHYSICS_INVALID_WORLD antes de quaternion/corpo inválido.
        let invalid_quaternion_scene = json!({"entities":[
            {"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,1.0]},
             "components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,
                            "shape":{"kind":"sphere","radius":0.5}}]}
        ]});
        let physics_document = json!({
            "world": {"gravity": [0.0, -9.81, 0.0]},
            "tick": {"substeps": 0}
        });
        let translated = world_config_from_physics_documents(
            1.0 / 60.0,
            99,
            &[("world.physics.json", &physics_document)],
        );
        assert!(translated.is_ok());
        let Some(translated) = translated.ok() else {
            return;
        };
        assert_eq!(translated.substeps, 0);

        for config in [
            translated,
            WorldConfig::new(0.0, 99),
            WorldConfig::new(1.0 / 60.0, 99).with_gravity(Vec3::new(f64::NAN, 0.0, 0.0)),
            WorldConfig::new(1.0 / 60.0, 99).with_substeps(65),
        ] {
            let error = build_mcp_world(
                &invalid_quaternion_scene,
                "scenes/main.scene.json",
                "main_hall",
                &config,
            )
            .err();
            assert_eq!(
                error.as_ref().map(|error| error.code.as_ref()),
                Some("PHYSICS_INVALID_WORLD")
            );
        }

        let empty_scene = json!({"entities": []});
        let error = build_mcp_world(
            &empty_scene,
            "scenes/main.scene.json",
            "main_hall",
            &translated,
        )
        .err();
        assert_eq!(
            error.as_ref().map(|error| error.code.as_ref()),
            Some("PHYSICS_INVALID_WORLD")
        );
        assert_eq!(
            error.as_ref().map(|error| error.message.as_ref()),
            Some("substeps inválido (0): deve estar em 1..=64")
        );
    }

    #[test]
    fn body_metadata_errors_precede_transform_errors_per_entity() {
        // B1 do PR #77: precedência histórica por entidade — tipo
        // cinemático e massa inválida vencem posição/quaternion
        // inválidos da mesma entidade.
        let config = WorldConfig::new(1.0 / 60.0, 99);
        let cases = [
            (
                // Cinemático + posição inválida.
                json!({"entities":[
                    {"id":"hero","transform":{"position":[0.0,1.0],"rotation":[0.0,0.0,0.0,1.0]},
                     "components":[{"type":"rigid_body","body_type":"kinematic",
                                    "shape":{"kind":"sphere","radius":0.5}}]}
                ]}),
                "PHYSICS_UNSUPPORTED_BODY_TYPE",
            ),
            (
                // Cinemático + quaternion inválido.
                json!({"entities":[
                    {"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,1.0]},
                     "components":[{"type":"rigid_body","body_type":"kinematic",
                                    "shape":{"kind":"sphere","radius":0.5}}]}
                ]}),
                "PHYSICS_UNSUPPORTED_BODY_TYPE",
            ),
            (
                // Massa inválida + posição inválida.
                json!({"entities":[
                    {"id":"hero","transform":{"position":[0.0,1.0],"rotation":[0.0,0.0,0.0,1.0]},
                     "components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":0.0,
                                    "shape":{"kind":"sphere","radius":0.5}}]}
                ]}),
                "PHYSICS_INVALID_MASS",
            ),
            (
                // Massa inválida + quaternion inválido.
                json!({"entities":[
                    {"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,1.0]},
                     "components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":-1.0,
                                    "shape":{"kind":"sphere","radius":0.5}}]}
                ]}),
                "PHYSICS_INVALID_MASS",
            ),
        ];
        for (scene, expected_code) in cases {
            let error =
                build_mcp_world(&scene, "scenes/main.scene.json", "main_hall", &config).err();
            assert_eq!(
                error.as_ref().map(|error| error.code.as_ref()),
                Some(expected_code)
            );
        }
    }

    #[test]
    fn build_world_errors_map_to_mcp_v1_codes_and_messages() {
        use engine_physics::PhysicsError;

        let cases = [
            (
                BuildWorldError::NoBodies,
                "PHYSICS_NO_BODIES",
                "Cena 'main_hall' não contém rigid_body.",
                Some("Adicione ao menos uma entidade com componente rigid_body."),
            ),
            (
                BuildWorldError::UnsupportedBodyType {
                    entity_id: "moving".to_owned(),
                },
                "PHYSICS_UNSUPPORTED_BODY_TYPE",
                "Corpo 'moving' é kinematic e não pode ser representado pelo World atual.",
                Some("Use dynamic ou static nesta fatia."),
            ),
            (
                BuildWorldError::InvalidMass {
                    entity_id: "hero".to_owned(),
                },
                "PHYSICS_INVALID_MASS",
                "Corpo 'hero' requer mass_kg positivo.",
                None,
            ),
            (
                BuildWorldError::World(PhysicsError::InvalidSubsteps { substeps: 0 }),
                "PHYSICS_INVALID_WORLD",
                "substeps inválido (0): deve estar em 1..=64",
                None,
            ),
            (
                BuildWorldError::Body {
                    entity_id: "Bad Id".to_owned(),
                    source: PhysicsError::InvalidId {
                        id: "Bad Id".to_owned(),
                    },
                },
                "PHYSICS_INVALID_BODY_ID",
                "id inválido 'Bad Id': esperado ^[a-z][a-z0-9_-]{0,63}$",
                None,
            ),
            (
                BuildWorldError::Body {
                    entity_id: "hero".to_owned(),
                    source: PhysicsError::DuplicateBody {
                        id: "hero".to_owned(),
                    },
                },
                "PHYSICS_INVALID_BODY",
                "corpo com id 'hero' já existe no mundo",
                None,
            ),
        ];
        for (error, code, message, suggestion) in cases {
            let mapped = map_build_world_error(error, "main_hall");
            assert_eq!(mapped.code.as_ref(), code);
            assert_eq!(mapped.message.as_ref(), message);
            assert_eq!(mapped.suggestion.as_deref(), suggestion);
            assert!(!mapped.retryable);
        }
    }

    #[test]
    fn canonical_rotations_collapse_negative_zero_with_be_format() {
        let mut neg: BTreeMap<String, Value> = BTreeMap::new();
        neg.insert("hero".to_owned(), json!([-0.0, 0.0, -0.0, 1.0]));
        let mut pos: BTreeMap<String, Value> = BTreeMap::new();
        pos.insert("hero".to_owned(), json!([0.0, -0.0, 0.0, 1.0]));
        let mut neg_bytes = Vec::new();
        assert!(append_canonical_rotations(&mut neg_bytes, &neg).is_ok());
        let mut pos_bytes = Vec::new();
        assert!(append_canonical_rotations(&mut pos_bytes, &pos).is_ok());
        assert_eq!(neg_bytes, pos_bytes);
        // Formato: id UTF-8 + 0x00 + 4 componentes BE canônicos.
        let mut expected = b"hero".to_vec();
        expected.push(0);
        expected.extend_from_slice(&[0u8; 24]);
        expected.extend_from_slice(&1.0f64.to_bits().to_be_bytes());
        assert_eq!(neg_bytes, expected);
    }

    #[test]
    fn canonical_rotations_reject_malformed_quaternions() {
        for rotation in [
            json!("identity"),
            json!([0.0, 0.0, 1.0]),
            json!([0.0, 0.0, 0.0, 1.0, 0.0]),
            json!([0.0, "0", 0.0, 1.0]),
            json!([0.0, null, 0.0, 1.0]),
        ] {
            let mut rotations: BTreeMap<String, Value> = BTreeMap::new();
            rotations.insert("hero".to_owned(), rotation);
            let mut bytes = Vec::new();
            let error = append_canonical_rotations(&mut bytes, &rotations).err();
            assert_eq!(
                error.as_ref().map(|value| value.code.as_ref()),
                Some("PHYSICS_INVALID_TRANSFORM")
            );
            // Nada é anexado quando a validação falha.
            assert!(bytes.is_empty());
        }
    }

    #[test]
    fn physics_step_negative_zero_rotation_contribution_is_canonical() {
        // A contribuição da rotação ao hash já é canônica: `-0.0` e `+0.0`
        // geram exatamente os mesmos bytes (bits BE via engine-core).
        let mut negative_rotation: BTreeMap<String, Value> = BTreeMap::new();
        negative_rotation.insert("hero".to_owned(), json!([-0.0, -0.0, -0.0, 1.0]));
        let mut positive_rotation: BTreeMap<String, Value> = BTreeMap::new();
        positive_rotation.insert("hero".to_owned(), json!([0.0, 0.0, 0.0, 1.0]));
        let mut negative_bytes = Vec::new();
        assert!(append_canonical_rotations(&mut negative_bytes, &negative_rotation).is_ok());
        let mut positive_bytes = Vec::new();
        assert!(append_canonical_rotations(&mut positive_bytes, &positive_rotation).is_ok());
        assert_eq!(negative_bytes, positive_bytes);

        let (dir, root, _cleanup) = test_project();
        let request = json!({"contract_version":1,"project_path":dir,"scene_id":"main_hall","seed":42,"dt":0.0166667,"ticks":4});
        let positive = dispatch_tool("physics_step", request.clone());
        // Mesma cena, rotação equivalente diferindo só no sinal do zero.
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[-0.0,-0.0,-0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
        assert!(fs::write(root.join("scenes/main.scene.json"), scene).is_ok());
        let negative = dispatch_tool("physics_step", request);
        let field_of = |result: &Result<Value, Value>, field: &str| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.get(field).cloned())
        };
        let positions_of = |result: &Result<Value, Value>| {
            field_of(result, "entities").and_then(|entities| {
                entities.as_array().map(|entities| {
                    entities
                        .iter()
                        .filter_map(|entity| entity.get("position").cloned())
                        .collect::<Vec<Value>>()
                })
            })
        };
        // A simulação é idêntica; só o texto do arquivo mudou.
        assert!(positions_of(&positive).is_some());
        assert_eq!(positions_of(&positive), positions_of(&negative));
        assert!(field_of(&positive, "state_hash").is_some());
        // O `state_hash` ainda difere: a composição histórica embute o
        // `ir_hash` (hash de bytes), que distingue `-0.0` textual de `0.0`.
        // Separar `world_state_hash` de `simulation_result_hash` é decisão
        // do ADR da fatia 3 da #68 — até lá, esta diferença é esperada e
        // não deve ser "corrigida" removendo o componente em silêncio.
        assert_ne!(
            field_of(&positive, "state_hash"),
            field_of(&negative, "state_hash")
        );
    }

    #[test]
    fn ir_hash_distinguishes_negative_zero_bytes() {
        let mut a: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        a.insert("scenes/main.scene.json".to_owned(), b"{\"x\":0.0}".to_vec());
        let mut b: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        b.insert(
            "scenes/main.scene.json".to_owned(),
            b"{\"x\":-0.0}".to_vec(),
        );
        assert_ne!(hash_project(&a), hash_project(&b));
    }

    #[test]
    fn registry_initialization_failure_is_structured() {
        let failed: Result<jsonschema::Registry<'static>, String> =
            Err("invalid embedded registry".to_owned());
        let error = registry_result(&failed).err();
        assert_eq!(
            error.as_ref().map(|value| value.code.as_ref()),
            Some("INTERNAL_SCHEMA_INVALID")
        );
    }

    #[test]
    fn schema_registry_is_initialized_once() {
        assert!(matches!(
            (registry(), registry()),
            (Ok(first), Ok(second)) if std::ptr::eq(first, second)
        ));
    }

    #[test]
    fn valid_request_fixtures_match_frozen_schemas() {
        let project: Value = serde_json::from_str(include_str!(
            "../../../schemas/mcp/v1/fixtures/valid/project-validate.request.json"
        ))
        .unwrap_or(Value::Null);
        let physics: Value = serde_json::from_str(include_str!(
            "../../../schemas/mcp/v1/fixtures/valid/physics-step.request.json"
        ))
        .unwrap_or(Value::Null);
        assert!(validate_schema(PROJECT_REQUEST, &project).is_ok());
        assert!(validate_schema(PHYSICS_REQUEST, &physics).is_ok());
    }

    #[test]
    fn invalid_physics_fixtures_fail_schema() {
        let zero: Value = serde_json::from_str(include_str!(
            "../../../schemas/mcp/v1/fixtures/invalid/physics-step.request--dt-zero.json"
        ))
        .unwrap_or(Value::Null);
        let no_seed: Value = serde_json::from_str(include_str!(
            "../../../schemas/mcp/v1/fixtures/invalid/physics-step.request--sem-seed.json"
        ))
        .unwrap_or(Value::Null);
        assert!(validate_schema(PHYSICS_REQUEST, &zero).is_err());
        assert!(validate_schema(PHYSICS_REQUEST, &no_seed).is_err());
    }

    #[test]
    fn version_and_request_errors_are_structured() {
        let result = dispatch_tool(
            "physics_step",
            json!({"contract_version":2,"project_path":"demo","scene_id":"main_hall","seed":1,"dt":0.01,"ticks":1}),
        );
        assert_eq!(
            result.err().and_then(|v| v.get("code").cloned()),
            Some(json!("IR_UNSUPPORTED_VERSION"))
        );
        let missing = dispatch_tool(
            "physics_step",
            json!({"contract_version":1,"project_path":"demo","scene_id":"main_hall","dt":0.01,"ticks":1}),
        );
        assert!(missing.is_err());
    }

    #[test]
    fn only_implemented_tools_are_discovered() {
        let tools = list_tools()["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            vec![
                "project_validate",
                "physics_step",
                "scene_get",
                "entity_list",
                "scene_patch",
                "shader_check",
                "render_capture",
                "regression_diff",
                "export_build"
            ]
        );
        // 9/9 implementadas: export_build valida versão/request como as
        // demais, sem braço *_NOT_IMPLEMENTED no despacho.
        let error = dispatch_tool("export_build", json!({}))
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(error["code"], "IR_UNSUPPORTED_VERSION");
        assert_eq!(error["retryable"], false);
    }

    struct TestProjectCleanup(std::path::PathBuf);

    impl Drop for TestProjectCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn physics_step_retry_is_idempotent_and_does_not_persist() {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-idempotency-test-{}-{nonce}", std::process::id());
        let root = std::path::Path::new(&dir);
        assert!(fs::create_dir(root).is_ok());
        let _cleanup = TestProjectCleanup(root.to_path_buf());
        let scene_dir = root.join("scenes");
        assert!(fs::create_dir(&scene_dir).is_ok());
        let manifest = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
        let physics = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60}}"#;
        assert!(fs::write(root.join("project.toml"), manifest).is_ok());
        assert!(fs::write(scene_dir.join("main.scene.json"), scene).is_ok());
        assert!(fs::write(root.join("world.physics.json"), physics).is_ok());
        let request = json!({"contract_version":1,"project_path":dir,"scene_id":"main_hall","seed":42,"dt":0.0166667,"ticks":60});
        let validation = dispatch_tool(
            "project_validate",
            json!({"contract_version":1,"project_path":dir,"strict":true}),
        );
        assert_eq!(
            validation
                .as_ref()
                .ok()
                .and_then(|value| value.get("valid")),
            Some(&Value::Bool(true))
        );
        let first = dispatch_tool("physics_step", request.clone());
        let second = dispatch_tool("physics_step", request);
        assert_eq!(
            first
                .as_ref()
                .ok()
                .and_then(|value| value.get("state_hash")),
            second
                .as_ref()
                .ok()
                .and_then(|value| value.get("state_hash"))
        );
        assert_eq!(first, second);
        assert_eq!(
            fs::read_to_string(scene_dir.join("main.scene.json"))
                .ok()
                .as_deref(),
            Some(scene)
        );
    }

    fn test_project() -> (String, std::path::PathBuf, TestProjectCleanup) {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-test-project-{}-{nonce}", std::process::id());
        let root = std::path::PathBuf::from(&dir);
        assert!(fs::create_dir(&root).is_ok());
        let cleanup = TestProjectCleanup(root.clone());
        let scene_dir = root.join("scenes");
        assert!(fs::create_dir(&scene_dir).is_ok());
        let manifest = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
        let physics = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60}}"#;
        assert!(fs::write(root.join("project.toml"), manifest).is_ok());
        assert!(fs::write(scene_dir.join("main.scene.json"), scene).is_ok());
        assert!(fs::write(root.join("world.physics.json"), physics).is_ok());
        (dir, root, cleanup)
    }

    #[test]
    fn invalid_projects_scenes_and_inputs_fail_with_structured_errors() {
        let (dir, root, _cleanup) = test_project();
        let request = json!({
            "contract_version": 1,
            "project_path": dir,
            "scene_id": "main_hall",
            "seed": 42,
            "dt": 0.0166667,
            "ticks": 4
        });

        let unsupported_input = dispatch_tool(
            "physics_step",
            json!({
                "contract_version": 1,
                "project_path": dir,
                "scene_id": "main_hall",
                "seed": 42,
                "dt": 0.0166667,
                "ticks": 4,
                "inputs": [{"tick": 0, "action": "jump"}]
            }),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(unsupported_input["code"], "PHYSICS_UNSUPPORTED_INPUT");

        let missing_scene = dispatch_tool(
            "physics_step",
            json!({
                "contract_version": 1,
                "project_path": dir,
                "scene_id": "missing_scene",
                "seed": 42,
                "dt": 0.0166667,
                "ticks": 4
            }),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(missing_scene["code"], "PHYSICS_SCENE_NOT_FOUND");

        let empty_scene =
            r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[]}"#;
        assert!(fs::write(root.join("scenes/main.scene.json"), empty_scene).is_ok());
        let no_bodies = dispatch_tool("physics_step", request.clone())
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(no_bodies["code"], "PHYSICS_NO_BODIES");
        assert!(validate_schema(MCP_ERROR, &no_bodies).is_ok());

        assert!(fs::write(root.join("project.toml"), "schema_version = 1\n").is_ok());
        let validation = dispatch_tool(
            "project_validate",
            json!({"contract_version": 1, "project_path": dir, "strict": false}),
        )
        .unwrap_or(Value::Null);
        assert_eq!(validation["valid"], false);
        assert!(!validation["diagnostics"]
            .as_array()
            .unwrap_or(&Vec::new())
            .is_empty());

        let invalid_project = dispatch_tool("physics_step", request)
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(invalid_project["code"], "IR_SCHEMA_VIOLATION");
        assert!(validate_schema(MCP_ERROR, &invalid_project).is_ok());
    }

    #[test]
    fn unsafe_and_missing_project_paths_are_rejected() {
        for path in ["/etc", "../outside-project"] {
            let error = dispatch_tool(
                "project_validate",
                json!({"contract_version": 1, "project_path": path, "strict": false}),
            )
            .err()
            .unwrap_or(Value::Null);
            assert_eq!(error["code"], "IR_INVALID_PROJECT_PATH");
            assert!(validate_schema(MCP_ERROR, &error).is_ok());
        }

        let missing = dispatch_tool(
            "project_validate",
            json!({
                "contract_version": 1,
                "project_path": ".mcp-no-such-project",
                "strict": false
            }),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(missing["code"], "IR_PROJECT_NOT_FOUND");
        assert!(validate_schema(MCP_ERROR, &missing).is_ok());
    }

    #[test]
    fn rpc_reports_parse_invalid_request_and_unknown_method() {
        let input = concat!(
            "not-json\n",
            "{}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"not/a/method\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n"
        );
        let mut output = Vec::new();
        assert!(serve_stdio(Cursor::new(input), &mut output).is_ok());
        let text = String::from_utf8(output).unwrap_or_default();
        let values: Vec<Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(values.len(), 3);
        assert_eq!(values[0]["error"]["code"], -32700);
        assert_eq!(values[1]["error"]["code"], -32600);
        assert_eq!(values[2]["error"]["code"], -32601);
    }

    #[test]
    fn project_hash_is_stable_and_content_sensitive() {
        let mut first = BTreeMap::new();
        first.insert("project.toml".to_owned(), b"version=1".to_vec());
        first.insert("scenes/main.scene.json".to_owned(), b"{}".to_vec());
        let second = first.clone();
        assert_eq!(hash_project(&first), hash_project(&second));
        first.insert(
            "scenes/main.scene.json".to_owned(),
            b"{\"changed\":true}".to_vec(),
        );
        assert_ne!(hash_project(&first), hash_project(&second));
    }

    #[test]
    fn physics_world_selection_and_body_types_fail_closed() {
        let (dir, root, _cleanup) = test_project();
        let request = json!({
            "contract_version": 1,
            "project_path": dir,
            "scene_id": "main_hall",
            "seed": 42,
            "dt": 0.0166667,
            "ticks": 4
        });
        let kinematic_scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0]},"components":[{"type":"rigid_body","body_type":"kinematic","shape":{"kind":"sphere","radius":0.5}}]}]}"#;
        assert!(fs::write(root.join("scenes/main.scene.json"), kinematic_scene).is_ok());
        let kinematic = dispatch_tool("physics_step", request.clone())
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(kinematic["code"], "PHYSICS_UNSUPPORTED_BODY_TYPE");

        let dynamic_scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
        assert!(fs::write(root.join("scenes/main.scene.json"), dynamic_scene).is_ok());
        let second_physics = r#"{"schema_version":1,"world":{"id":"other","gravity":[0.0,0.0,0.0]},"tick":{"rate_hz":60}}"#;
        assert!(fs::write(root.join("other.physics.json"), second_physics).is_ok());
        let ambiguous = dispatch_tool("physics_step", request.clone())
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(ambiguous["code"], "PHYSICS_AMBIGUOUS_WORLD");

        assert!(fs::remove_file(root.join("other.physics.json")).is_ok());
        assert!(fs::remove_file(root.join("world.physics.json")).is_ok());
        let no_physics_document = dispatch_tool("physics_step", request);
        assert!(no_physics_document.is_ok());
    }

    #[test]
    fn project_loading_parse_failures_are_structured() {
        let (dir, root, _cleanup) = test_project();
        assert!(fs::remove_file(root.join("project.toml")).is_ok());
        let missing = dispatch_tool(
            "project_validate",
            json!({"contract_version": 1, "project_path": dir, "strict": false}),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(missing["code"], "IR_PROJECT_MANIFEST_MISSING");

        assert!(fs::write(root.join("project.toml"), "[broken\n").is_ok());
        let invalid_toml = dispatch_tool(
            "project_validate",
            json!({"contract_version": 1, "project_path": dir, "strict": false}),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(invalid_toml["code"], "IR_PARSE_ERROR");

        let manifest = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
        assert!(fs::write(root.join("project.toml"), manifest).is_ok());
        assert!(fs::write(root.join("scenes/main.scene.json"), "{").is_ok());
        let invalid_json = dispatch_tool(
            "project_validate",
            json!({"contract_version": 1, "project_path": dir, "strict": false}),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(invalid_json["code"], "IR_PARSE_ERROR");
        assert!(validate_schema(MCP_ERROR, &invalid_json).is_ok());
    }

    #[test]
    fn vector3_defaults_and_errors_include_context() {
        assert!(vec3(None, [1.0, 2.0, 3.0], "scene.json", "/position").is_ok());
        let wrong_length = vec3(
            Some(&json!([1.0, 2.0])),
            [0.0, 0.0, 0.0],
            "scenes/main.scene.json",
            "/entities/0/transform/position",
        )
        .err();
        assert_eq!(
            wrong_length.as_ref().map(|error| error.code.as_ref()),
            Some("PHYSICS_INVALID_TRANSFORM")
        );
        assert_eq!(
            wrong_length
                .as_ref()
                .and_then(|error| error.file.as_deref()),
            Some("scenes/main.scene.json")
        );
        assert_eq!(
            wrong_length
                .as_ref()
                .and_then(|error| error.json_pointer.as_deref()),
            Some("/entities/0/transform/position")
        );
        let wrong_type = vec3(
            Some(&json!([1.0, "bad", 3.0])),
            [0.0, 0.0, 0.0],
            "world.physics.json",
            "/world/gravity",
        );
        assert!(wrong_type.is_err());
    }

    #[test]
    fn stdio_supports_initialize_tools_and_graceful_eof() {
        let input=concat!("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n","{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n","{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"scene_patch\",\"arguments\":{}}}\n");
        let mut output = Vec::new();
        assert!(serve_stdio(Cursor::new(input), &mut output).is_ok());
        let text = String::from_utf8(output).unwrap_or_default();
        let values: Vec<Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(values.len(), 3);
        assert_eq!(values[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(
            values[1]["result"]["tools"].as_array().map(Vec::len),
            Some(9)
        );
        assert_eq!(values[2]["result"]["isError"], true);
    }
    #[test]
    fn export_build_validates_request_against_frozen_schema() {
        // 9/9 implementadas: request incompleta de export_build é
        // violação de schema estruturada, não *_NOT_IMPLEMENTED.
        let err = dispatch_tool("export_build", json!({"contract_version": 1}))
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(err["code"], "IR_SCHEMA_VIOLATION");
        assert_eq!(err["retryable"], false);
    }

    #[test]
    fn stdio_survives_non_utf8_and_invalid_params() {
        let mut input = vec![0xff, 0xfe, b'\n'];
        input.extend_from_slice(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{}}\n",
        );
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n");
        let mut output = Vec::new();
        assert!(serve_stdio(Cursor::new(input), &mut output).is_ok());
        let text = String::from_utf8(output).unwrap_or_default();
        let lines: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["error"]["code"], -32700);
        assert_eq!(lines[1]["error"]["code"], -32602);
        assert!(lines[2]["result"]["tools"].is_array());
    }

    #[test]
    fn hardening_limits_match_the_spec() {
        assert_eq!(MAX_LINE_BYTES, 1024 * 1024);
        assert_eq!(MAX_TICKS, 100_000);
        assert_eq!(MAX_SCAN_FILES, 10_000);
        assert_eq!(MAX_SCAN_BYTES, 64 * 1024 * 1024);
        assert_eq!(DEFAULT_TIMEOUT, Duration::from_secs(30));
    }

    #[test]
    fn oversized_stdio_line_errors_without_killing_the_server() {
        let mut input = vec![b'x'; MAX_LINE_BYTES + 1];
        input.push(b'\n');
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/list\"}\n");
        let mut output = Vec::new();
        let mut log = Vec::new();
        assert!(serve_stdio_with_log(Cursor::new(input), &mut output, &mut log).is_ok());
        let text = String::from_utf8(output).unwrap_or_default();
        let lines: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["error"]["code"], -32600);
        assert_eq!(
            lines[0]["error"]["data"]["code"],
            "INTERNAL_REQUEST_TOO_LARGE"
        );
        assert_eq!(lines[0]["error"]["data"]["limit_bytes"], MAX_LINE_BYTES);
        assert_eq!(lines[1]["id"], 9);
        assert!(lines[1]["result"]["tools"].is_array());
    }

    #[test]
    fn ticks_above_the_cap_fail_before_loading_the_project() {
        let error = dispatch_tool(
            "physics_step",
            json!({"contract_version":1,"project_path":".mcp-no-such-project","scene_id":"main_hall","seed":1,"dt":0.01,"ticks":MAX_TICKS + 1}),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(error["code"], "PHYSICS_INVALID_TICKS");
        assert_eq!(error["json_pointer"], "/ticks");
        assert!(validate_schema(MCP_ERROR, &error).is_ok());
    }

    #[test]
    fn scan_file_and_byte_caps_fail_closed() {
        let (dir, root, _cleanup) = test_project();
        let deadline = Deadline::from_request(&json!({}));
        let by_files = load_project_with_limits(
            &dir,
            &deadline,
            ScanLimits {
                max_files: 2,
                max_bytes: MAX_SCAN_BYTES,
            },
        )
        .err();
        assert_eq!(
            by_files.as_ref().map(|e| e.code.as_ref()),
            Some("IR_PROJECT_TOO_LARGE")
        );
        // Arquivo não-IR também conta para o teto de arquivos do scan.
        assert!(fs::write(root.join("notes.txt"), "x").is_ok());
        let by_files_with_notes = load_project_with_limits(
            &dir,
            &deadline,
            ScanLimits {
                max_files: 3,
                max_bytes: MAX_SCAN_BYTES,
            },
        )
        .err();
        assert_eq!(
            by_files_with_notes.as_ref().map(|e| e.code.as_ref()),
            Some("IR_PROJECT_TOO_LARGE")
        );
        let by_bytes = load_project_with_limits(
            &dir,
            &deadline,
            ScanLimits {
                max_files: MAX_SCAN_FILES,
                max_bytes: 16,
            },
        )
        .err();
        assert_eq!(
            by_bytes.as_ref().map(|e| e.code.as_ref()),
            Some("IR_PROJECT_TOO_LARGE")
        );
        assert!(load_project_with_limits(&dir, &deadline, SCAN_LIMITS).is_ok());
    }

    #[test]
    fn scan_read_is_bounded_by_the_remaining_budget() {
        let (dir, root, _cleanup) = test_project();
        // Documento esparso de 4 GiB: leitura integral alocaria 4 GiB;
        // com take(orçamento restante + 1) a recusa lê só o teto.
        let big = root.join("big.scene.json");
        let file = fs::File::create(&big);
        assert!(file.is_ok());
        if let Ok(file) = file {
            assert!(file.set_len(4 * 1024 * 1024 * 1024).is_ok());
        }
        let deadline = Deadline::from_request(&json!({}));
        let error = load_project_with_limits(
            &dir,
            &deadline,
            ScanLimits {
                max_files: MAX_SCAN_FILES,
                max_bytes: 1024,
            },
        )
        .err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("IR_PROJECT_TOO_LARGE")
        );
    }

    #[test]
    fn expired_deadline_cancels_dispatch_and_simulation() {
        let (dir, _root, _cleanup) = test_project();
        let expired = Deadline::expired();
        let validate_error =
            project_validate(&json!({"contract_version":1,"project_path":dir}), &expired).err();
        assert_eq!(
            validate_error.as_ref().map(|e| e.code.as_ref()),
            Some("INTERNAL_TIMEOUT")
        );
        assert_eq!(validate_error.as_ref().map(|e| e.retryable), Some(true));
        let step_error = physics_step(
            &json!({"contract_version":1,"project_path":dir,"scene_id":"main_hall","seed":1,"dt":0.01,"ticks":10}),
            &expired,
        )
        .err();
        assert_eq!(
            step_error.as_ref().map(|e| e.code.as_ref()),
            Some("INTERNAL_TIMEOUT")
        );
        // timeout_ms explícito vira o deadline da chamada.
        let from_request = Deadline::from_request(&json!({"timeout_ms": 5}));
        assert!(from_request.end <= Clock::now() + Duration::from_millis(5));
    }

    #[test]
    fn deadline_expiring_during_simulation_cancels_before_completion() {
        let (dir, _root, _cleanup) = test_project();
        let request = |ticks: u64| json!({"contract_version":1,"project_path":dir,"scene_id":"main_hall","seed":1,"dt":0.01,"ticks":ticks});
        // Calibra quantas checagens uma simulação completa de 3 ticks faz;
        // com esse orçamento numa de 10 ticks, o deadline vence no meio
        // da simulação (prefixo idêntico), não antes dela começar.
        let (calibration, successes) = Deadline::counting(None);
        assert!(physics_step(&request(3), &calibration).is_ok());
        let complete_checks = successes.load(Ordering::Relaxed);
        assert!(complete_checks > 0);
        let (mid_simulation, mid_successes) = Deadline::counting(Some(complete_checks));
        let error = physics_step(&request(10), &mid_simulation).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("INTERNAL_TIMEOUT")
        );
        // Orçamento consumido por inteiro e mesmo assim abortou: não
        // completou os 10 ticks nem devolveu sucesso parcial.
        assert_eq!(mid_successes.load(Ordering::Relaxed), complete_checks);
        // Orçamento uma checagem menor que o total de 1 tick: vence na
        // checagem pós-tick/final, antes de retornar sucesso.
        let (one_tick, one_successes) = Deadline::counting(None);
        assert!(physics_step(&request(1), &one_tick).is_ok());
        let one_tick_checks = one_successes.load(Ordering::Relaxed);
        let (last_check, _) = Deadline::counting(Some(one_tick_checks - 1));
        let error = physics_step(&request(1), &last_check).err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("INTERNAL_TIMEOUT")
        );
    }

    #[test]
    fn physics_step_warns_about_ignored_declared_fields() {
        let (dir, root, _cleanup) = test_project();
        // O fixture declara shape; material/camada exigem declaração no
        // documento de física para o projeto continuar válido.
        let physics = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60},"materials":[{"id":"default","friction":0.6,"restitution":0.1}],"layers":[{"id":"characters","collides_with":["characters"]}]}"#;
        assert!(fs::write(root.join("world.physics.json"), physics).is_ok());
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0],"rotation":[0.0,0.0,0.0,1.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5},"physics_material":"default","collision_layer":"characters"}]}]}"#;
        assert!(fs::write(root.join("scenes/main.scene.json"), scene).is_ok());
        let response = dispatch_tool(
            "physics_step",
            json!({"contract_version":1,"project_path":dir,"scene_id":"main_hall","seed":42,"dt":0.0166667,"ticks":4}),
        )
        .unwrap_or(Value::Null);
        let diagnostics = response["diagnostics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let codes: Vec<&str> = diagnostics
            .iter()
            .filter_map(|d| d["code"].as_str())
            .collect();
        assert_eq!(
            codes,
            [
                "PHYSICS_SHAPE_AABB_APPROXIMATION",
                "PHYSICS_MATERIAL_IGNORED",
                "PHYSICS_COLLISION_LAYER_IGNORED"
            ],
            "{response}"
        );
        assert!(diagnostics
            .iter()
            .all(|d| d["severity"] == "warning" && validate_schema(MCP_ERROR, d).is_ok()));
        assert_eq!(
            diagnostics[0]["json_pointer"],
            "/entities/0/components/0/shape"
        );
    }

    #[test]
    fn tool_call_log_is_json_on_stderr_and_stdout_stays_jsonrpc() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"scene_patch\",\"arguments\":{\"contract_version\":1,\"idempotency_key\":\"segredo-nao-logar\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/list\"}\n"
        );
        let mut output = Vec::new();
        let mut log = Vec::new();
        assert!(serve_stdio_with_log(Cursor::new(input), &mut output, &mut log).is_ok());
        let stdout = String::from_utf8(output).unwrap_or_default();
        let stdout_lines: Vec<Value> = stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or(Value::Null))
            .collect();
        assert_eq!(stdout_lines.len(), 2);
        assert!(stdout_lines.iter().all(|v| v["jsonrpc"] == "2.0"));
        let stderr = String::from_utf8(log).unwrap_or_default();
        assert!(!stderr.contains("segredo-nao-logar"), "{stderr}");
        let log_lines: Vec<Value> = stderr
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or(Value::Null))
            .collect();
        assert_eq!(log_lines.len(), 1, "{stderr}");
        assert_eq!(log_lines[0]["event"], "mcp_tool_call");
        assert_eq!(log_lines[0]["tool"], "scene_patch");
        let correlation = log_lines[0]["correlation_id"].as_str().unwrap_or_default();
        assert!(correlation.starts_with("srv-"), "{correlation}");
        assert_eq!(log_lines[0]["ok"], false);
        assert!(log_lines[0]["error_code"].is_string());
        assert!(log_lines[0]["duration_ms"].is_u64());
    }

    #[test]
    fn client_rpc_id_never_reaches_the_stderr_log() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":\"segredo-id-do-cliente\",\"method\":\"tools/call\",\"params\":{\"name\":\"scene_patch\",\"arguments\":{\"contract_version\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":\"outro-segredo\",\"method\":\"tools/call\",\"params\":{\"name\":\"scene_patch\",\"arguments\":{\"contract_version\":1}}}\n"
        );
        let mut output = Vec::new();
        let mut log = Vec::new();
        assert!(serve_stdio_with_log(Cursor::new(input), &mut output, &mut log).is_ok());
        let stderr = String::from_utf8(log).unwrap_or_default();
        assert!(!stderr.contains("segredo-id-do-cliente"), "{stderr}");
        assert!(!stderr.contains("outro-segredo"), "{stderr}");
        let log_lines: Vec<Value> = stderr
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or(Value::Null))
            .collect();
        assert_eq!(log_lines.len(), 2, "{stderr}");
        let first = log_lines[0]["correlation_id"].as_str().unwrap_or_default();
        let second = log_lines[1]["correlation_id"].as_str().unwrap_or_default();
        assert!(
            first.starts_with("srv-") && second.starts_with("srv-"),
            "{stderr}"
        );
        assert_ne!(first, second);
        // O id do cliente continua ecoado na resposta JSON-RPC (stdout).
        let stdout = String::from_utf8(output).unwrap_or_default();
        assert!(stdout.contains("segredo-id-do-cliente"), "{stdout}");
    }

    fn write_scene_read_project(
        scene: &str,
        state_revision: Option<u64>,
    ) -> (String, std::path::PathBuf, TestProjectCleanup) {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-scene-read-project-{}-{nonce}", std::process::id());
        let root = std::path::PathBuf::from(&dir);
        assert!(fs::create_dir_all(root.join("scenes")).is_ok());
        let cleanup = TestProjectCleanup(root.clone());
        let manifest = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
        assert!(fs::write(root.join("project.toml"), manifest).is_ok());
        assert!(fs::write(root.join("scenes/main.scene.json"), scene).is_ok());
        if let Some(revision) = state_revision {
            assert!(fs::write(
                root.join(".engine-state.json"),
                json!({"revision": revision}).to_string(),
            )
            .is_ok());
        }
        (dir, root, cleanup)
    }

    #[test]
    fn scene_read_schemas_and_fixtures_are_frozen() {
        for (schema, fixture) in [
            (
                SCENE_GET_REQUEST,
                include_str!("../../../schemas/mcp/v1/fixtures/valid/scene-get.request.json"),
            ),
            (
                SCENE_GET_RESPONSE,
                include_str!("../../../schemas/mcp/v1/fixtures/valid/scene-get.response.json"),
            ),
            (
                ENTITY_LIST_REQUEST,
                include_str!("../../../schemas/mcp/v1/fixtures/valid/entity-list.request.json"),
            ),
            (
                ENTITY_LIST_RESPONSE,
                include_str!("../../../schemas/mcp/v1/fixtures/valid/entity-list.response.json"),
            ),
        ] {
            let value: Value = serde_json::from_str(fixture).unwrap_or(Value::Null);
            assert!(validate_schema(schema, &value).is_ok(), "{fixture}");
        }
        for (schema, fixture) in [
            (
                SCENE_GET_REQUEST,
                include_str!(
                    "../../../schemas/mcp/v1/fixtures/invalid/scene-get.request--sem-cena.json"
                ),
            ),
            (
                ENTITY_LIST_REQUEST,
                include_str!(
                    "../../../schemas/mcp/v1/fixtures/invalid/entity-list.request--campo-desconhecido.json"
                ),
            ),
            (
                SCENE_GET_RESPONSE,
                include_str!(
                    "../../../schemas/mcp/v1/fixtures/invalid/scene-get.response--entidade-sem-transform.json"
                ),
            ),
            (
                ENTITY_LIST_RESPONSE,
                include_str!(
                    "../../../schemas/mcp/v1/fixtures/invalid/entity-list.response--componente-desconhecido.json"
                ),
            ),
        ] {
            let value: Value = serde_json::from_str(fixture).unwrap_or(Value::Null);
            assert!(validate_schema(schema, &value).is_err(), "{fixture}");
        }
    }

    #[test]
    fn scene_get_and_entity_list_are_sorted_complete_and_read_only() {
        let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"environment":{"ambient_color":[0.2,0.2,0.25,1.0]},"entities":[{"id":"zeta","name":"Zeta","parent":"hero","transform":{"position":[3.0,0.0,0.0]},"components":[{"type":"light","kind":"point","color":[1.0,1.0,1.0,1.0],"intensity":2.0},{"type":"camera","projection":"perspective","near":0.1,"far":100.0}]},{"id":"hero","name":"Hero","parent":null,"components":[{"type":"script","module":"logic/hero.wasm","entry":"on_tick"},{"type":"rigid_body","body_type":"dynamic","mass_kg":2.0,"shape":{"kind":"sphere","radius":0.5}},{"type":"script","module":"logic/extra.wasm"}],"extensions":{"test:tag":"keep"}},{"id":"alpha","components":[]}],"extensions":{"engine:revision":3,"test:keep":true}}"#;
        let (dir, root, _cleanup) = write_scene_read_project(scene, Some(7));
        let request = json!({
            "contract_version": 1,
            "project_path": dir,
            "scene_id": "main_hall"
        });

        let validation = dispatch_tool(
            "project_validate",
            json!({"contract_version": 1, "project_path": dir}),
        );
        assert!(validation.is_ok(), "{validation:?}");
        let validation = validation.unwrap_or(Value::Null);

        let scene_response = dispatch_tool("scene_get", request.clone());
        assert!(scene_response.is_ok(), "{scene_response:?}");
        let scene_response = scene_response.unwrap_or(Value::Null);
        assert_eq!(scene_response["scene_id"], "main_hall");
        assert_eq!(scene_response["scene_name"], "Main Hall");
        assert_eq!(scene_response["scene_path"], "scenes/main.scene.json");
        assert_eq!(scene_response["revision"], 7);
        assert_eq!(scene_response["ir_hash"], validation["ir_hash"]);
        assert!(scene_response["scene_revision_hash"]
            .as_str()
            .is_some_and(|hash| hash.starts_with("sha256:") && hash.len() == 71));
        assert_eq!(scene_response["entity_count"], 3);
        assert_eq!(
            scene_response["environment"]["ambient_color"],
            json!([0.2, 0.2, 0.25, 1.0])
        );
        assert_eq!(scene_response["extensions"]["test:keep"], true);
        let entities = scene_response["entities"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let ids: Vec<&str> = entities
            .iter()
            .filter_map(|entity| entity["id"].as_str())
            .collect();
        assert_eq!(ids, ["alpha", "hero", "zeta"]);
        assert_eq!(
            entities[0]["transform"],
            json!({
                "position": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            })
        );
        assert_eq!(entities[1]["extensions"]["test:tag"], "keep");
        assert_eq!(entities[1]["components"].as_array().map(Vec::len), Some(3));
        assert_eq!(
            entities[2]["transform"]["rotation"],
            json!([0.0, 0.0, 0.0, 1.0])
        );
        assert_eq!(scene_response["diagnostics"], json!([]));

        let list_response = dispatch_tool("entity_list", request);
        assert!(list_response.is_ok(), "{list_response:?}");
        let list_response = list_response.unwrap_or(Value::Null);
        assert_eq!(list_response["revision"], scene_response["revision"]);
        assert_eq!(list_response["ir_hash"], scene_response["ir_hash"]);
        assert_eq!(
            list_response["scene_revision_hash"],
            scene_response["scene_revision_hash"]
        );
        assert_eq!(
            list_response["entities"],
            json!([
                {"entity_id": "alpha", "parent": null, "component_types": []},
                {
                    "entity_id": "hero",
                    "name": "Hero",
                    "parent": null,
                    "component_types": ["rigid_body", "script"]
                },
                {
                    "entity_id": "zeta",
                    "name": "Zeta",
                    "parent": "hero",
                    "component_types": ["camera", "light"]
                }
            ])
        );
        assert_eq!(
            fs::read_to_string(root.join("scenes/main.scene.json"))
                .ok()
                .as_deref(),
            Some(scene)
        );
    }

    #[test]
    fn scene_read_missing_scene_invalid_project_and_deadline_are_structured() {
        let scene =
            r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[]}"#;
        let (dir, root, _cleanup) = write_scene_read_project(scene, None);
        for tool in ["scene_get", "entity_list"] {
            let error = dispatch_tool(
                tool,
                json!({
                    "contract_version": 1,
                    "project_path": dir,
                    "scene_id": "missing_scene"
                }),
            )
            .err()
            .unwrap_or(Value::Null);
            assert_eq!(error["code"], "SCENE_NOT_FOUND", "{tool}: {error}");
            assert_eq!(error["json_pointer"], "/scene_id", "{tool}");
            assert!(validate_schema(MCP_ERROR, &error).is_ok(), "{tool}");
        }

        let invalid_scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","parent":"missing_parent","components":[]}]}"#;
        assert!(fs::write(root.join("scenes/main.scene.json"), invalid_scene).is_ok());
        let error = dispatch_tool(
            "scene_get",
            json!({
                "contract_version": 1,
                "project_path": dir,
                "scene_id": "main_hall"
            }),
        )
        .err()
        .unwrap_or(Value::Null);
        assert_eq!(error["code"], "IR_UNRESOLVED_REFERENCE", "{error}");
        assert!(validate_schema(MCP_ERROR, &error).is_ok());

        let expired = Deadline::expired();
        let request = json!({
            "contract_version": 1,
            "project_path": dir,
            "scene_id": "main_hall"
        });
        assert_eq!(
            scene_get(&request, &expired)
                .err()
                .map(|error| error.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
        assert_eq!(
            entity_list(&request, &expired)
                .err()
                .map(|error| error.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
    }

    #[test]
    fn scene_read_payload_limits_fail_without_truncation() {
        assert_eq!(MAX_SCENE_GET_ENTITIES, 1_000);
        assert_eq!(MAX_ENTITY_LIST_ENTITIES, 10_000);
        assert_eq!(MAX_SCENE_RESPONSE_BYTES, 1024 * 1024);

        let entities = (0..=MAX_SCENE_GET_ENTITIES)
            .map(|index| json!({"id": format!("e{index:04}"), "components": []}))
            .collect::<Vec<_>>();
        let scene = json!({
            "schema_version": 1,
            "scene": {"id": "main_hall", "name": "Main Hall"},
            "entities": entities
        })
        .to_string();
        let (dir, root, _cleanup) = write_scene_read_project(&scene, None);
        let request = json!({
            "contract_version": 1,
            "project_path": dir,
            "scene_id": "main_hall"
        });
        let error = dispatch_tool("scene_get", request.clone())
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(error["code"], "SCENE_RESPONSE_TOO_LARGE", "{error}");
        assert!(validate_schema(MCP_ERROR, &error).is_ok());
        let listed = dispatch_tool("entity_list", request.clone());
        assert!(listed.is_ok(), "{listed:?}");
        assert_eq!(
            listed.unwrap_or(Value::Null)["entity_count"],
            MAX_SCENE_GET_ENTITIES + 1
        );

        let entities = (0..=MAX_ENTITY_LIST_ENTITIES)
            .map(|index| json!({"id": format!("e{index:05}"), "components": []}))
            .collect::<Vec<_>>();
        let scene = json!({
            "schema_version": 1,
            "scene": {"id": "main_hall", "name": "Main Hall"},
            "entities": entities
        })
        .to_string();
        assert!(fs::write(root.join("scenes/main.scene.json"), scene).is_ok());
        let error = dispatch_tool("entity_list", request.clone())
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(error["code"], "SCENE_RESPONSE_TOO_LARGE", "{error}");

        let scene = json!({
            "schema_version": 1,
            "scene": {"id": "main_hall", "name": "Main Hall"},
            "entities": [{
                "id": "hero",
                "components": [{
                    "type": "script",
                    "module": "logic/hero.wasm",
                    "properties": {"blob": "x".repeat(MAX_SCENE_RESPONSE_BYTES)}
                }]
            }]
        })
        .to_string();
        assert!(fs::write(root.join("scenes/main.scene.json"), scene).is_ok());
        let error = dispatch_tool("scene_get", request.clone())
            .err()
            .unwrap_or(Value::Null);
        assert_eq!(error["code"], "SCENE_RESPONSE_TOO_LARGE", "{error}");
        assert!(dispatch_tool("entity_list", request).is_ok());
    }
}
