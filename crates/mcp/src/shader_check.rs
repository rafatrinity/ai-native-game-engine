//! `shader_check` (Fase 1, fatia 1 da #91): compila um shader Slang do
//! projeto para SPIR-V via `engine-shaders` e devolve bindings/hashes no
//! contrato MCP v1, sem ampliar o schema congelado.
//!
//! Convenções documentadas (decisões do mediador na #91): entry point
//! `main`, stage `fragment` (único suportado hoje); `defines` não-vazios são
//! diagnóstico `SHADER_DEFINES_UNSUPPORTED`, nunca ignorados em silêncio;
//! `dxil`/`msl` são `SHADER_TARGET_UNSUPPORTED` por target (`spirv` compila;
//! só targets não suportados não compila; `spirv` + não suportado compila
//! mas `valid: false`). Falha de compilação com diagnósticos estruturados
//! do compilador (fatia 2 restante da #10) expande para um diagnóstico MCP
//! por item — severidade/linha mapeadas, `file` sempre o `shader_path` do
//! projeto, bruto em `details` — sem mudar o schema v1; sem formato
//! reconhecível (ou outro código), um único diagnóstico com a mensagem
//! bruta, como antes. Problema de projeto/caminho é erro de ferramenta
//! estruturado; problema de conteúdo/toolchain/target/defines é diagnóstico
//! na resposta com `valid: false` — inclusive toolchain ausente
//! (`SHADER_TOOLCHAIN_MISSING`), sem crash e sem fingir sucesso.
//!
//! Segurança: o projeto carrega pelo mesmo caminho das demais leituras
//! (scan com tetos, deadline, diagnóstico de erro do projeto antes de
//! qualquer compilação); `shader_path` é relativo, sem `..`, e nenhum
//! componente do caminho pode ser symlink — o arquivo resolvido tem de
//! ficar dentro da raiz do projeto. O fonte tem teto de
//! [`MAX_SHADER_SOURCE_BYTES`] lido de forma limitada. A compilação roda
//! num `work_dir` temporário único fora do projeto (leitura não muta o
//! projeto), removido ao final, com deadline
//! `min(timeout_ms, 30 s, restante da chamada)` repassado a
//! `engine_shaders::compile_with_timeout`, que resolve `SLANGC`/PATH e
//! confere a identidade da toolchain pinada sob o mesmo orçamento.
//!
//! Modelo de ameaça: servidor local single-writer, sem lock entre
//! processos; mutação concorrente do workspace durante a chamada
//! (trocar arquivo/symlink entre validação e leitura — janela TOCTOU)
//! está fora do modelo, como nas demais leituras e no `scene_patch`
//! (contrato em `docs/architecture/03-mcp-contract.md`).

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use engine_shaders::{Binding, CompiledShader, DiagnosticSeverity, ShaderDiagnostic};
use serde_json::{json, Value};

use super::{load_project, Deadline, ToolError, DEFAULT_TIMEOUT};

/// Teto de bytes do fonte `.slang` (alinhado ao teto por arquivo de
/// `#include` do pipeline): fonte legítima é texto de KBs; acima disso é
/// diagnóstico, sem leitura integral.
const MAX_SHADER_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
/// Entry point da convenção v1 (o schema não tem campo para outro).
const ENTRY_POINT: &str = "main";
/// Stage da convenção v1 (único suportado hoje).
const STAGE: &str = "fragment";

/// Compilador injetável: produção usa a toolchain do ambiente; teste
/// injeta fake/ausência sem mutar o ambiente do processo.
type Compiler<'a> = &'a dyn Fn(&str, &Path, Duration) -> Result<CompiledShader, ShaderDiagnostic>;

fn production_compiler(
    source: &str,
    work_dir: &Path,
    timeout: Duration,
) -> Result<CompiledShader, ShaderDiagnostic> {
    engine_shaders::compile_with_timeout(source, ENTRY_POINT, STAGE, work_dir, timeout)
}

/// Diagnóstico no formato de `error.schema.json`, para a lista
/// `diagnostics` da resposta.
fn diagnostic(
    code: &str,
    file: &str,
    json_pointer: Option<&str>,
    message: String,
    suggestion: &str,
    retryable: bool,
    details: Option<Value>,
) -> Value {
    let mut value = json!({
        "code": code,
        "severity": "error",
        "file": file,
        "line": Value::Null,
        "json_pointer": json_pointer,
        "message": message,
        "suggestion": suggestion,
        "retryable": retryable,
    });
    if let Some(details) = details {
        value["details"] = details;
    }
    value
}

/// Severidade do compilador no enum do schema v1 (`error|warning|info`):
/// `fatal error`/`error` → `error`, `warning` → `warning`,
/// `note`/`info` → `info`.
fn schema_severity(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::FatalError | DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Note | DiagnosticSeverity::Info => "info",
    }
}

/// Expande `SHADER_COMPILE_FAILED` com diagnósticos estruturados
/// não-vazios (#10, fatia 2 restante) para a lista `diagnostics` da
/// resposta, sem mudar o schema congelado: `code` continua
/// `SHADER_COMPILE_FAILED` em todos (namespace estável), `file` é o
/// `shader_path` do projeto — nunca o caminho temporário que o
/// compilador declarou — e `line` só quando declarada (localização
/// nunca inventada). `details` carrega `column`/`compiler_code` quando
/// declarados e o `raw` do item; o primeiro item também carrega
/// `raw_output`/`truncated`/`omitted` da visão estruturada, para o
/// bruto não se perder (tetos de 64 itens / 64 KiB já aplicados pelo
/// parser). Retorna `None` para outro código ou falha sem formato
/// reconhecível — quem chama mantém o diagnóstico único atual.
fn compile_failed_diagnostics(d: &ShaderDiagnostic, shader_path: &str) -> Option<Vec<Value>> {
    let structured = d.compiler_diagnostics()?;
    if structured.diagnostics.is_empty() {
        return None;
    }
    Some(
        structured
            .diagnostics
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let mut details = serde_json::Map::new();
                if let Some(column) = item.column {
                    details.insert("column".to_owned(), json!(column));
                }
                if let Some(compiler_code) = &item.compiler_code {
                    details.insert("compiler_code".to_owned(), json!(compiler_code));
                }
                details.insert("raw".to_owned(), json!(item.raw));
                if index == 0 {
                    details.insert("raw_output".to_owned(), json!(structured.raw));
                    details.insert("truncated".to_owned(), json!(structured.truncated));
                    details.insert("omitted".to_owned(), json!(structured.omitted));
                }
                json!({
                    "code": "SHADER_COMPILE_FAILED",
                    "severity": schema_severity(item.severity),
                    "file": shader_path,
                    "line": item.line,
                    "json_pointer": Value::Null,
                    "message": item.message,
                    "suggestion": "Corrija o shader conforme o diagnóstico do compilador e repita a chamada.",
                    "retryable": false,
                    "details": Value::Object(details),
                })
            })
            .collect(),
    )
}

fn response(
    valid: bool,
    bindings: Vec<Value>,
    spirv_hash: Option<&str>,
    diagnostics: Vec<Value>,
) -> Value {
    let mut value = json!({
        "valid": valid,
        "bindings": bindings,
        "diagnostics": diagnostics,
    });
    if let Some(hash) = spirv_hash {
        value["compiled_hashes"] = json!({ "spirv": hash });
    }
    value
}

/// Mapeia o kind refletido do Slang para o enum do schema de resposta.
/// `resource` só se distingue pela forma (`baseShape`): textura, storage
/// buffer e acceleration structure são kinds diferentes do enum. Forma ou
/// kind fora do mapa conhecido retorna `None` — quem chama diagnostica,
/// nunca inventa kind.
fn schema_kind(binding: &Binding) -> Option<&'static str> {
    match binding.kind.as_str() {
        "constantBuffer" => Some("uniform_buffer"),
        "samplerState" => Some("sampler"),
        "shaderStorageBuffer" => Some("storage_buffer"),
        "resource" => match binding.base_shape.as_deref() {
            Some(
                "texture1D" | "texture2D" | "texture3D" | "textureCube" | "texture1DArray"
                | "texture2DArray" | "textureCubeArray" | "textureBuffer",
            ) => Some("texture"),
            Some("structuredBuffer" | "byteAddressBuffer") => Some("storage_buffer"),
            Some("accelerationStructure") => Some("acceleration_structure"),
            _ => None,
        },
        _ => None,
    }
}

fn path_unsafe(shader_path: &str, detail: &str) -> ToolError {
    ToolError::new(
        "SHADER_PATH_UNSAFE",
        format!("shader_path inseguro ({detail}): {shader_path}"),
        Some("Use um caminho relativo .slang dentro do projeto, sem '..' e sem symlink."),
    )
    .file(shader_path.to_owned())
    .pointer("/shader_path")
}

/// Resolve `shader_path` dentro da raiz do projeto recusando traversal e
/// symlink em qualquer componente (mesma postura da escrita do
/// `scene_patch`): o caminho final canonicalizado tem de ficar contido.
fn resolve_shader_path(root: &Path, shader_path: &str) -> Result<PathBuf, ToolError> {
    let relative = Path::new(shader_path);
    if shader_path.is_empty()
        || !shader_path.ends_with(".slang")
        || shader_path.contains('\\')
        || relative.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(path_unsafe(shader_path, "relativo .slang sem '..'"));
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            continue; // CurDir não muda o caminho.
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(path_unsafe(shader_path, "componente symlink"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ToolError::new(
                    "SHADER_NOT_FOUND",
                    format!("Shader não encontrado no projeto: {shader_path}"),
                    Some("Verifique shader_path em relação à raiz do projeto."),
                )
                .file(shader_path.to_owned())
                .pointer("/shader_path"));
            }
            Err(e) => return Err(super::io_error(e)),
        }
    }
    let canonical = current.canonicalize().map_err(super::io_error)?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return Err(path_unsafe(shader_path, "resolve para fora do projeto"));
    }
    Ok(canonical)
}

/// `work_dir` temporário único fora do projeto; removido ao sair de escopo
/// (a compilação cria o seu subdiretório único dentro dele).
struct TempWorkDir(PathBuf);

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_work_dir() -> Result<TempWorkDir, ToolError> {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    loop {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "engine-mcp-shader-check-{}-{nonce}",
            std::process::id()
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(TempWorkDir(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(super::io_error(e)),
        }
    }
}

/// Deadline da compilação: `min(timeout_ms da request, teto interno de
/// 30 s, restante do deadline da chamada)`.
fn compile_timeout(request: &Value, deadline: &Deadline) -> Duration {
    let requested = request
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis);
    requested.min(DEFAULT_TIMEOUT).min(deadline.remaining())
}

pub(super) fn shader_check(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    shader_check_with(request, deadline, &production_compiler)
}

fn shader_check_with(
    request: &Value,
    deadline: &Deadline,
    compiler: Compiler<'_>,
) -> Result<Value, ToolError> {
    deadline.check()?;
    let project_path = request
        .get("project_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_INVALID_PROJECT_PATH", "project_path ausente.", None))?;
    let shader_path = request
        .get("shader_path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolError::new("SHADER_PATH_UNSAFE", "shader_path ausente.", None)
                .pointer("/shader_path")
        })?;
    // Projeto inválido é erro de ferramenta, pelo mesmo caminho das outras
    // leituras: carrega/valida e devolve o primeiro diagnóstico de erro.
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
    let shader_file = resolve_shader_path(&loaded.root, shader_path)?;

    let mut diagnostics: Vec<Value> = Vec::new();
    // Defines: o pipeline não os repassa ao slangc hoje; aceitar e ignorar
    // compilaria um shader diferente do pedido. Diagnóstico, sem compilar.
    let defines_non_empty = request
        .get("defines")
        .and_then(Value::as_object)
        .is_some_and(|defines| !defines.is_empty());
    if defines_non_empty {
        diagnostics.push(diagnostic(
            "SHADER_DEFINES_UNSUPPORTED",
            shader_path,
            Some("/defines"),
            "defines não são suportados nesta fatia; nada foi compilado.".to_owned(),
            "Remova defines ou embuta as constantes no fonte .slang.",
            false,
            None,
        ));
        return Ok(response(false, Vec::new(), None, diagnostics));
    }

    let targets: Vec<&str> = request
        .get("targets")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut wants_spirv = false;
    for target in &targets {
        if *target == "spirv" {
            wants_spirv = true;
        } else {
            diagnostics.push(diagnostic(
                "SHADER_TARGET_UNSUPPORTED",
                shader_path,
                Some("/targets"),
                format!("Target '{target}' não é suportado nesta fatia; só 'spirv' compila."),
                "Peça apenas 'spirv' até dxil/msl entrarem em fatia própria.",
                false,
                Some(json!({ "target": target })),
            ));
        }
    }
    if !wants_spirv {
        return Ok(response(false, Vec::new(), None, diagnostics));
    }

    // Leitura limitada de verdade: no máximo o teto + 1 byte entra em
    // memória, então fonte gigante é recusado sem leitura integral.
    let file = fs::File::open(&shader_file).map_err(super::io_error)?;
    let mut bytes = Vec::new();
    file.take(MAX_SHADER_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(super::io_error)?;
    if bytes.len() as u64 > MAX_SHADER_SOURCE_BYTES {
        diagnostics.push(diagnostic(
            "SHADER_SOURCE_TOO_LARGE",
            shader_path,
            Some("/shader_path"),
            format!("Fonte excede o teto de {MAX_SHADER_SOURCE_BYTES} bytes; nada foi compilado."),
            "Reduza o fonte ou divida o shader.",
            false,
            None,
        ));
        return Ok(response(false, Vec::new(), None, diagnostics));
    }
    let source = match String::from_utf8(bytes) {
        Ok(source) => source,
        Err(e) => {
            diagnostics.push(diagnostic(
                "SHADER_SOURCE_INVALID",
                shader_path,
                Some("/shader_path"),
                format!("Fonte não é UTF-8 válido: {e}"),
                "Salve o shader em UTF-8.",
                false,
                None,
            ));
            return Ok(response(false, Vec::new(), None, diagnostics));
        }
    };

    deadline.check()?;
    let work_dir = temp_work_dir()?;
    let compiled = match compiler(&source, &work_dir.0, compile_timeout(request, deadline)) {
        Ok(compiled) => compiled,
        Err(d) => {
            // Só SHADER_COMPILE_FAILED com estrutura reconhecível
            // expande; demais códigos e falha sem formato mantêm o
            // diagnóstico único com a mensagem bruta, exato como antes.
            match compile_failed_diagnostics(&d, shader_path) {
                Some(expanded) => diagnostics.extend(expanded),
                None => diagnostics.push(diagnostic(
                    d.code,
                    shader_path,
                    None,
                    if d.message.trim().is_empty() {
                        format!("Compilação falhou ({}) sem detalhe do compilador.", d.code)
                    } else {
                        d.message
                    },
                    "Corrija o shader/toolchain conforme o diagnóstico e repita a chamada.",
                    d.code == "SHADER_COMPILE_TIMEOUT",
                    None,
                )),
            }
            return Ok(response(false, Vec::new(), None, diagnostics));
        }
    };

    let mut bindings = Vec::new();
    for binding in &compiled.bindings {
        // Nome vazio violaria o schema de resposta (minLength 1): é
        // reflexão inesperada, diagnosticada e omitida como kind fora do
        // mapa, nunca resposta inválida nem nome inventado.
        if binding.name.is_empty() {
            diagnostics.push(diagnostic(
                "SHADER_REFLECTION_INVALID",
                shader_path,
                None,
                "Binding refletido sem nome; binding omitido.".to_owned(),
                "Reporte como bug do pipeline de reflexão.",
                false,
                None,
            ));
            continue;
        }
        match schema_kind(binding) {
            Some(kind) => bindings.push(json!({
                "name": binding.name,
                "kind": kind,
                "set": 0,
                "binding": binding.slot,
            })),
            None => diagnostics.push(diagnostic(
                "SHADER_BINDING_KIND_UNSUPPORTED",
                shader_path,
                None,
                format!(
                    "Binding '{}' com kind refletido '{}'{} fora do mapa do contrato v1; binding omitido.",
                    binding.name,
                    binding.kind,
                    binding
                        .base_shape
                        .as_deref()
                        .map_or_else(String::new, |shape| format!(" (baseShape '{shape}')")),
                ),
                "Use recurso mapeável (uniform/storage buffer, textura, sampler, acceleration structure) ou amplie o mapa com prova.",
                false,
                Some(json!({
                    "binding": binding.name,
                    "kind": binding.kind,
                    "base_shape": binding.base_shape,
                })),
            )),
        }
    }
    let valid = diagnostics.is_empty();
    Ok(response(
        valid,
        bindings,
        Some(&compiled.spirv_hash),
        diagnostics,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static NONCE: AtomicUsize = AtomicUsize::new(0);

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
            let dir = format!(".mcp-shader-test-{}-{nonce}", std::process::id());
            let root = PathBuf::from(&dir);
            assert!(fs::create_dir_all(root.join("scenes")).is_ok());
            assert!(fs::create_dir_all(root.join("shaders")).is_ok());
            let manifest = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
            let scene = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[]}"#;
            assert!(fs::write(root.join("project.toml"), manifest).is_ok());
            assert!(fs::write(root.join("scenes/main.scene.json"), scene).is_ok());
            assert!(fs::write(
                root.join("shaders/hero.slang"),
                "struct Params { float4 color; }\nConstantBuffer<Params> params;\n[shader(\"fragment\")]\nfloat4 main() : SV_Target { return params.color; }\n"
            )
            .is_ok());
            Self { dir, root }
        }

        fn request(&self, extra: Value) -> Value {
            let mut request = json!({
                "contract_version": 1,
                "project_path": self.dir,
                "shader_path": "shaders/hero.slang",
                "targets": ["spirv"],
            });
            if let (Some(base), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
                for (key, value) in extra {
                    base.insert(key.clone(), value.clone());
                }
            }
            request
        }
    }

    fn compiled(bindings: Vec<Binding>) -> CompiledShader {
        // Proveniência válida pelo mesmo construtor do pipeline (#49,
        // fatia 3); o fallback é inalcançável para estes inputs fixos.
        let provenance = engine_shaders::shader_provenance(
            "float4 main() : SV_Target { return 0; }",
            ENTRY_POINT,
            STAGE,
            &engine_shaders::ToolchainIdentity {
                path: PathBuf::from("slangc-fake"),
                version: engine_shaders::SLANG_VERSION.to_owned(),
                sha256: "a".repeat(64),
            },
        )
        .unwrap_or_else(|_| std::process::abort());
        CompiledShader {
            spirv: vec![0x03, 0x02, 0x23, 0x07],
            spirv_hash: format!("sha256:{}", "a".repeat(64)),
            bindings,
            provenance,
        }
    }

    fn binding(name: &str, slot: u64, kind: &str, base_shape: Option<&str>) -> Binding {
        Binding {
            name: name.to_owned(),
            slot,
            kind: kind.to_owned(),
            base_shape: base_shape.map(str::to_owned),
        }
    }

    fn codes(response: &Value) -> Vec<&str> {
        response["diagnostics"]
            .as_array()
            .map(|items| items.iter().filter_map(|d| d["code"].as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn compiled_fake_carries_valid_provenance() {
        // Fatia 3 da #49: CompiledShader sempre carrega proveniência
        // validável; o fake dos testes usa o construtor real.
        let fake = compiled(Vec::new());
        assert!(fake.provenance.validate().is_ok());
        assert_eq!(fake.provenance.identity.target, "spirv");
    }

    #[test]
    fn valid_shader_maps_every_schema_kind() {
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| {
            Ok(compiled(vec![
                binding("params", 0, "constantBuffer", None),
                binding("tex", 1, "resource", Some("texture2D")),
                binding("samp", 2, "samplerState", None),
                binding("data", 3, "resource", Some("structuredBuffer")),
                binding("accel", 4, "resource", Some("accelerationStructure")),
            ]))
        };
        let result = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        );
        assert!(result.is_ok());
        let value = result.unwrap_or(Value::Null);
        assert_eq!(value["valid"], true);
        assert_eq!(value["diagnostics"], json!([]));
        assert_eq!(
            value["compiled_hashes"]["spirv"],
            format!("sha256:{}", "a".repeat(64))
        );
        let kinds: Vec<&str> = value["bindings"]
            .as_array()
            .map(|items| items.iter().filter_map(|b| b["kind"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(
            kinds,
            [
                "uniform_buffer",
                "texture",
                "sampler",
                "storage_buffer",
                "acceleration_structure"
            ]
        );
        assert!(value["bindings"]
            .as_array()
            .is_some_and(|items| items.iter().all(|b| b["set"] == 0)));
    }

    #[test]
    fn unknown_kind_is_diagnostic_not_invented() {
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| {
            Ok(compiled(vec![
                binding("params", 0, "constantBuffer", None),
                binding("weird", 1, "resource", Some("feedbackTexture")),
                binding("block", 2, "parameterBlock", None),
                binding("", 3, "constantBuffer", None),
            ]))
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(
            codes(&value),
            [
                "SHADER_BINDING_KIND_UNSUPPORTED",
                "SHADER_BINDING_KIND_UNSUPPORTED",
                "SHADER_REFLECTION_INVALID"
            ]
        );
        // Só o binding mapeável entra; o hash real continua presente.
        assert_eq!(value["bindings"].as_array().map(Vec::len), Some(1));
        assert!(value["compiled_hashes"]["spirv"].is_string());
    }

    #[test]
    fn defines_and_unsupported_targets_never_compile_silently() {
        let fixture = Fixture::new();
        let calls = AtomicUsize::new(0);
        let compiler = |_: &str, _: &Path, _: Duration| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(compiled(Vec::new()))
        };
        let deadline = Deadline::from_request(&json!({}));

        let value = shader_check_with(
            &fixture.request(json!({ "defines": { "QUALITY": 2 } })),
            &deadline,
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(codes(&value), ["SHADER_DEFINES_UNSUPPORTED"]);
        assert_eq!(calls.load(Ordering::Relaxed), 0, "defines não compila");

        // defines vazio é aceito e compila.
        let value = shader_check_with(
            &fixture.request(json!({ "defines": {} })),
            &deadline,
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], true);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Só targets não suportados: um diagnóstico por target, sem compilar.
        let value = shader_check_with(
            &fixture.request(json!({ "targets": ["dxil", "msl"] })),
            &deadline,
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(
            codes(&value),
            ["SHADER_TARGET_UNSUPPORTED", "SHADER_TARGET_UNSUPPORTED"]
        );
        assert_eq!(value["diagnostics"][0]["details"]["target"], "dxil");
        assert_eq!(calls.load(Ordering::Relaxed), 1, "sem spirv não compila");

        // spirv + não suportado: compila, hash presente, valid false.
        let value = shader_check_with(
            &fixture.request(json!({ "targets": ["spirv", "dxil"] })),
            &deadline,
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(codes(&value), ["SHADER_TARGET_UNSUPPORTED"]);
        assert!(value["compiled_hashes"]["spirv"].is_string());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn compile_failed_expands_structured_diagnostics() {
        // Fatia 2 restante da #10: SHADER_COMPILE_FAILED com saída
        // reconhecível expande para um diagnóstico MCP por item do
        // compilador, sem mudar o schema v1 nem o code estável.
        let fixture = Fixture::new();
        let raw = "/tmp/run-xyz/shader.slang(3,9): error 30015: undefined identifier 'foo'.\n\
                   /tmp/run-xyz/shader.slang(5): warning 30081: unused variable 'bar'.\n\
                   shader.slang:12:7: error[E30015]: type mismatch\n\
                   fatal error: compilation aborted\n";
        let compiler = |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_COMPILE_FAILED",
                message: raw.to_owned(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert!(value.get("compiled_hashes").is_none());
        let diagnostics = value["diagnostics"].as_array().cloned().unwrap_or_default();
        assert_eq!(diagnostics.len(), 4);
        assert!(diagnostics
            .iter()
            .all(|d| d["code"] == "SHADER_COMPILE_FAILED"));
        let severities: Vec<&str> = diagnostics
            .iter()
            .filter_map(|d| d["severity"].as_str())
            .collect();
        assert_eq!(severities, ["error", "warning", "error", "error"]);
        // file é sempre o shader_path do projeto, nunca o caminho
        // temporário que o compilador declarou.
        assert!(diagnostics
            .iter()
            .all(|d| d["file"] == "shaders/hero.slang"));
        let lines: Vec<Value> = diagnostics.iter().map(|d| d["line"].clone()).collect();
        assert_eq!(lines, [json!(3), json!(5), json!(12), Value::Null]);
        assert!(diagnostics.iter().all(|d| d["json_pointer"].is_null()));
        assert!(diagnostics
            .iter()
            .all(|d| d["suggestion"].as_str().is_some_and(|s| !s.is_empty())));
        assert!(diagnostics.iter().all(|d| d["retryable"] == false));
        assert_eq!(diagnostics[0]["message"], "undefined identifier 'foo'.");
        assert_eq!(diagnostics[0]["details"]["column"], 9);
        assert_eq!(diagnostics[0]["details"]["compiler_code"], "30015");
        assert!(diagnostics[0]["details"]["raw"]
            .as_str()
            .is_some_and(|raw| raw.contains("error 30015")));
        // O bruto da visão estruturada não se perde: vai no primeiro
        // item, com os tetos do parser declarados.
        assert_eq!(diagnostics[0]["details"]["raw_output"], raw.trim_end());
        assert_eq!(diagnostics[0]["details"]["truncated"], false);
        assert_eq!(diagnostics[0]["details"]["omitted"], 0);
        assert!(diagnostics[1..]
            .iter()
            .all(|d| d["details"].get("raw_output").is_none()));
        // Campo não declarado pelo compilador não é inventado.
        assert!(diagnostics[1]["details"].get("column").is_none());
        assert_eq!(diagnostics[1]["details"]["compiler_code"], "30081");
        assert_eq!(diagnostics[2]["details"]["column"], 7);
        assert_eq!(diagnostics[2]["details"]["compiler_code"], "E30015");
        assert_eq!(diagnostics[3]["message"], "compilation aborted");
        assert!(diagnostics[3]["details"].get("column").is_none());
        assert!(diagnostics[3]["details"].get("compiler_code").is_none());
    }

    #[test]
    fn note_and_info_map_to_info_severity() {
        // O enum do schema v1 só tem error|warning|info: note/info do
        // compilador viram info, sem localização inventada.
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_COMPILE_FAILED",
                message: "shader.slang:12: note: declared here\n\
                          info: contexto do compilador\n\
                          shader.slang(1): error: boom\n"
                    .to_owned(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        let diagnostics = value["diagnostics"].as_array().cloned().unwrap_or_default();
        assert_eq!(diagnostics.len(), 3);
        let severities: Vec<&str> = diagnostics
            .iter()
            .filter_map(|d| d["severity"].as_str())
            .collect();
        assert_eq!(severities, ["info", "info", "error"]);
        let lines: Vec<Value> = diagnostics.iter().map(|d| d["line"].clone()).collect();
        assert_eq!(lines, [json!(12), Value::Null, json!(1)]);
    }

    #[test]
    fn compile_failed_caps_propagate_truncated_and_omitted() {
        // Os tetos do parser (64 diagnósticos / 64 KiB de bruto) valem
        // na resposta: excedente é contado em omitted e o corte do
        // bruto é declarado em truncated, nunca silencioso.
        let fixture = Fixture::new();
        let mut many = String::new();
        for i in 1..=70 {
            many.push_str(&format!("shader.slang({i}): error: erro {i}\n"));
        }
        let compiler = move |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_COMPILE_FAILED",
                message: many.clone(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        let diagnostics = value["diagnostics"].as_array().cloned().unwrap_or_default();
        assert_eq!(diagnostics.len(), 64);
        assert_eq!(diagnostics[0]["details"]["omitted"], 6);
        assert_eq!(diagnostics[0]["details"]["truncated"], false);

        // Cabeçalho dentro do teto + continuação gigante: o bruto
        // estruturado corta em 64 KiB e declara truncated.
        let huge = format!("shader.slang(1): error: boom\n{}\n", "x".repeat(70 * 1024));
        let compiler = move |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_COMPILE_FAILED",
                message: huge.clone(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        let diagnostics = value["diagnostics"].as_array().cloned().unwrap_or_default();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["details"]["truncated"], true);
        assert!(diagnostics[0]["details"]["raw_output"]
            .as_str()
            .is_some_and(|raw| raw.len() <= 64 * 1024));
    }

    #[test]
    fn compile_failed_without_recognized_format_keeps_single_raw_diagnostic() {
        // Sem formato reconhecível, o comportamento atual é exato: um
        // diagnóstico, line null, mensagem bruta preservada, sem details.
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_COMPILE_FAILED",
                message: "algo estranho aconteceu\nsegunda linha sem formato".to_owned(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        let diagnostics = value["diagnostics"].as_array().cloned().unwrap_or_default();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["code"], "SHADER_COMPILE_FAILED");
        assert_eq!(diagnostics[0]["severity"], "error");
        assert_eq!(diagnostics[0]["file"], "shaders/hero.slang");
        assert!(diagnostics[0]["line"].is_null());
        assert_eq!(
            diagnostics[0]["message"],
            "algo estranho aconteceu\nsegunda linha sem formato"
        );
        assert!(diagnostics[0].get("details").is_none());
        assert_eq!(diagnostics[0]["retryable"], false);
    }

    #[test]
    fn other_codes_with_compiler_like_message_are_not_expanded() {
        // Só SHADER_COMPILE_FAILED expande: outro código mantém um
        // diagnóstico com a mensagem bruta, mesmo se ela parecer saída
        // de compilador (estrutura não é fingida para outra falha).
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_COMPILE_TIMEOUT",
                message: "shader.slang(3): error 30015: undefined identifier 'foo'.".to_owned(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        let diagnostics = value["diagnostics"].as_array().cloned().unwrap_or_default();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["code"], "SHADER_COMPILE_TIMEOUT");
        assert_eq!(diagnostics[0]["severity"], "error");
        assert!(diagnostics[0]["line"].is_null());
        assert_eq!(
            diagnostics[0]["message"],
            "shader.slang(3): error 30015: undefined identifier 'foo'."
        );
        assert!(diagnostics[0].get("details").is_none());
        assert_eq!(diagnostics[0]["retryable"], true);
    }

    #[test]
    fn toolchain_missing_is_diagnostic_not_crash() {
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| {
            Err(ShaderDiagnostic {
                code: "SHADER_TOOLCHAIN_MISSING",
                message: "slangc não executável".to_owned(),
            })
        };
        let value = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(codes(&value), ["SHADER_TOOLCHAIN_MISSING"]);
        assert_eq!(value["bindings"], json!([]));
        assert!(value.get("compiled_hashes").is_none());
    }

    #[test]
    fn traversal_symlink_and_missing_paths_are_tool_errors() {
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| Ok(compiled(Vec::new()));
        let deadline = Deadline::from_request(&json!({}));

        for shader_path in [
            "../secret.slang",
            "shaders/../../secret.slang",
            "/etc/passwd.slang",
        ] {
            let error = shader_check_with(
                &fixture.request(json!({ "shader_path": shader_path })),
                &deadline,
                &compiler,
            )
            .err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("SHADER_PATH_UNSAFE"),
                "{shader_path}"
            );
        }

        let error = shader_check_with(
            &fixture.request(json!({ "shader_path": "shaders/missing.slang" })),
            &deadline,
            &compiler,
        )
        .err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("SHADER_NOT_FOUND".to_owned())
        );

        // Symlink dentro do projeto apontando para fora é recusado.
        #[cfg(unix)]
        {
            let outside = std::env::temp_dir().join(format!(
                "engine-mcp-shader-outside-{}.slang",
                std::process::id()
            ));
            assert!(fs::write(&outside, "// segredo").is_ok());
            let link = fixture.root.join("shaders/link.slang");
            assert!(std::os::unix::fs::symlink(&outside, &link).is_ok());
            let error = shader_check_with(
                &fixture.request(json!({ "shader_path": "shaders/link.slang" })),
                &deadline,
                &compiler,
            )
            .err();
            assert_eq!(
                error.map(|e| e.code.to_string()),
                Some("SHADER_PATH_UNSAFE".to_owned())
            );
            let _ = fs::remove_file(&outside);
        }
    }

    #[test]
    fn oversized_and_non_utf8_sources_are_diagnostics() {
        let fixture = Fixture::new();
        let compiler = |_: &str, _: &Path, _: Duration| Ok(compiled(Vec::new()));
        let deadline = Deadline::from_request(&json!({}));

        let big = fixture.root.join("shaders/big.slang");
        let file = fs::File::create(&big);
        assert!(file.is_ok());
        if let Ok(file) = file {
            assert!(file.set_len(MAX_SHADER_SOURCE_BYTES + 1).is_ok());
        }
        let value = shader_check_with(
            &fixture.request(json!({ "shader_path": "shaders/big.slang" })),
            &deadline,
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(codes(&value), ["SHADER_SOURCE_TOO_LARGE"]);

        assert!(fs::write(fixture.root.join("shaders/bad.slang"), [0xff, 0xfe]).is_ok());
        let value = shader_check_with(
            &fixture.request(json!({ "shader_path": "shaders/bad.slang" })),
            &deadline,
            &compiler,
        )
        .unwrap_or(Value::Null);
        assert_eq!(value["valid"], false);
        assert_eq!(codes(&value), ["SHADER_SOURCE_INVALID"]);
    }

    #[test]
    fn compile_deadline_is_min_of_request_cap_and_remaining() {
        let deadline = Deadline::from_request(&json!({ "timeout_ms": 3_600_000 }));
        assert_eq!(
            compile_timeout(&json!({ "timeout_ms": 3_600_000 }), &deadline),
            Duration::from_secs(30),
            "teto interno de 30 s vence timeout_ms maior"
        );
        assert_eq!(
            compile_timeout(&json!({ "timeout_ms": 250 }), &deadline),
            Duration::from_millis(250)
        );
        assert_eq!(
            compile_timeout(&json!({}), &deadline),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn invalid_project_is_tool_error_before_compiling() {
        let fixture = Fixture::new();
        assert!(fs::write(fixture.root.join("project.toml"), "schema_version = 1\n").is_ok());
        let calls = AtomicUsize::new(0);
        let compiler = |_: &str, _: &Path, _: Duration| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(compiled(Vec::new()))
        };
        let error = shader_check_with(
            &fixture.request(json!({})),
            &Deadline::from_request(&json!({})),
            &compiler,
        )
        .err();
        assert!(
            error.is_some(),
            "projeto inválido deveria ser erro de ferramenta"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }
}
