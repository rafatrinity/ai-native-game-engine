//! Pipeline de shaders Slang (fatia 1 da #10, hardening da #71 fatias 1–2).
//!
//! Toolchain pinada: Slang [`SLANG_VERSION`], tarball linux-x86_64 em
//! [`SLANG_TARBALL_URL`] com sha256 [`SLANG_TARBALL_SHA256`]. Atualizar é
//! mudança explícita que invalida cache/golden. O binário é localizado via
//! `SLANGC` ou PATH; ausência é diagnóstico estruturado, nunca fallback
//! silencioso.
//!
//! Garantias (#71):
//! - Identidade do executável conferida uma vez por caminho resolvido por
//!   processo ([`verify_toolchain`], cache): hash SHA-256 do binário
//!   (confrontado com `SLANGC_SHA256` quando definido) e `-version`
//!   contendo [`SLANG_VERSION`], com timeout. Toolchain adulterada reprova
//!   antes de qualquer compilação.
//! - Cada compilação roda em diretório único `compile-<pid>-<nonce>`
//!   dentro de `work_dir`, removido ao final; compilações concorrentes no
//!   mesmo `work_dir` não se corrompem.
//! - `compile()` tem teto de [`COMPILE_TIMEOUT`]; estouro mata o processo
//!   filho e retorna `SHADER_COMPILE_TIMEOUT`.
//! - `#include` restrito à raiz do diretório de compilação: forma
//!   `<...>`, caminho absoluto, `..`, NUL, sintaxe malformada ou symlink
//!   para fora da raiz retornam `SHADER_INCLUDE_FORBIDDEN`.
//! - Reflexão: um único descriptor set. `binding.space` ausente ou `0` é
//!   aceito; `space != 0` retorna `SHADER_MULTIPLE_DESCRIPTOR_SETS`
//!   (decisão registrada em `docs/architecture/06-shaders-pipeline.md`).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Versão pinada do Slang.
pub const SLANG_VERSION: &str = "2026.21";
/// SHA-256 do tarball oficial linux-x86_64 da versão pinada.
pub const SLANG_TARBALL_SHA256: &str =
    "691f9341e5bec099eec97ee30a83bcbef541cee7fe3b4de68a821d42f9506c2f";
/// URL oficial do tarball linux-x86_64 da versão pinada.
pub const SLANG_TARBALL_URL: &str = "https://github.com/shader-slang/slang/releases/download/v2026.21/slang-2026.21-linux-x86_64.tar.gz";
/// Teto de tempo de uma compilação (e da conferência de identidade).
pub const COMPILE_TIMEOUT: Duration = Duration::from_secs(30);

/// Diagnóstico estruturado do pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderDiagnostic {
    /// Código estável (namespace SHADER_ do contrato MCP).
    pub code: &'static str,
    /// Mensagem legível.
    pub message: String,
}

impl std::fmt::Display for ShaderDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for ShaderDiagnostic {}

fn diag(code: &'static str, message: impl Into<String>) -> ShaderDiagnostic {
    ShaderDiagnostic {
        code,
        message: message.into(),
    }
}

/// Binding refletido de um parâmetro do shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Nome do parâmetro.
    pub name: String,
    /// Slot de descriptor (sempre no descriptor set 0; ver módulo).
    pub slot: u64,
    /// Tipo refletido (kind do Slang).
    pub kind: String,
}

/// Resultado de uma compilação.
#[derive(Debug, Clone)]
pub struct CompiledShader {
    /// SPIR-V binário.
    pub spirv: Vec<u8>,
    /// Hash sha256 do SPIR-V.
    pub spirv_hash: String,
    /// Bindings refletidos, ordenados por slot.
    pub bindings: Vec<Binding>,
}

/// Identidade conferida do executável `slangc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainIdentity {
    /// Caminho resolvido do executável.
    pub path: PathBuf,
    /// Saída de `-version` (stdout+stderr, aparada).
    pub version: String,
    /// SHA-256 hex do binário.
    pub sha256: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Confere bytes de tarball contra [`SLANG_TARBALL_SHA256`].
///
/// # Errors
/// `SHADER_TOOLCHAIN_CHECKSUM` se o hash divergir do pinado.
pub fn verify_tarball_sha256(bytes: &[u8]) -> Result<String, ShaderDiagnostic> {
    let actual = sha256_hex(bytes);
    if actual == SLANG_TARBALL_SHA256 {
        Ok(actual)
    } else {
        Err(diag(
            "SHADER_TOOLCHAIN_CHECKSUM",
            format!(
                "tarball Slang {SLANG_VERSION}: esperado {SLANG_TARBALL_SHA256}, obtido {actual}"
            ),
        ))
    }
}

/// Confere o arquivo de tarball em `path` contra [`SLANG_TARBALL_SHA256`].
///
/// # Errors
/// `SHADER_IO` se não ler o arquivo; `SHADER_TOOLCHAIN_CHECKSUM` se divergir.
pub fn verify_tarball_file(path: &Path) -> Result<String, ShaderDiagnostic> {
    let bytes = std::fs::read(path).map_err(|e| diag("SHADER_IO", e.to_string()))?;
    verify_tarball_sha256(&bytes)
}

/// Resolve o `slangc`: `SLANGC` do ambiente ou `slangc` no PATH,
/// canonicalizando quando o arquivo existe.
fn resolve_slangc() -> PathBuf {
    let raw = std::env::var_os("SLANGC").map_or_else(|| PathBuf::from("slangc"), PathBuf::from);
    resolve_path(&raw)
}

fn resolve_path(raw: &Path) -> PathBuf {
    if raw.components().count() > 1 || raw.is_absolute() {
        return raw.canonicalize().unwrap_or_else(|_| raw.to_path_buf());
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(raw);
            if candidate.is_file() {
                return candidate.canonicalize().unwrap_or(candidate);
            }
        }
    }
    raw.to_path_buf()
}

struct ProcOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

enum RunError {
    Spawn(std::io::Error),
    Timeout,
}

/// Roda comando com teto de tempo: threads leitoras drenam stdout/stderr
/// (sem deadlock de pipe), poll de `try_wait` com `Duration` acumulada por
/// sleep (sem relógio de parede) e `kill` ao estourar.
fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<ProcOutput, RunError> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(RunError::Spawn)?;
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = out_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = err_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let poll = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if elapsed >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    // Não juntar as leitoras: um neto do processo morto pode
                    // segurar os pipes abertos e bloquear o retorno além do
                    // teto. As threads terminam quando os pipes fecham.
                    drop(out_thread);
                    drop(err_thread);
                    return Err(RunError::Timeout);
                }
                std::thread::sleep(poll);
                elapsed += poll;
            }
            Err(e) => return Err(RunError::Spawn(e)),
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(ProcOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}

fn missing_diag(e: &std::io::Error) -> ShaderDiagnostic {
    diag(
        "SHADER_TOOLCHAIN_MISSING",
        format!("slangc {SLANG_VERSION} não executável: {e}"),
    )
}

/// Confere a identidade do executável em `path`, sem cache: lê o binário,
/// calcula o SHA-256 (confrontando `expected_sha256` quando dado, antes de
/// executar qualquer coisa) e roda `-version` com `timeout`, exigindo
/// [`SLANG_VERSION`] na saída.
///
/// # Errors
/// `SHADER_TOOLCHAIN_MISSING` sem executável, `SHADER_TOOLCHAIN_CHECKSUM`
/// com hash divergente, `SHADER_TOOLCHAIN_VERSION` com versão errada,
/// `SHADER_COMPILE_TIMEOUT` se `-version` estourar o teto, `SHADER_IO`.
pub fn verify_toolchain_at(
    path: &Path,
    expected_sha256: Option<&str>,
    timeout: Duration,
) -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let resolved = resolve_path(path);
    let bytes = std::fs::read(&resolved).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            missing_diag(&e)
        } else {
            diag("SHADER_IO", e.to_string())
        }
    })?;
    let sha256 = sha256_hex(&bytes);
    if let Some(expected) = expected_sha256 {
        if !sha256.eq_ignore_ascii_case(expected.trim()) {
            return Err(diag(
                "SHADER_TOOLCHAIN_CHECKSUM",
                format!(
                    "slangc em {}: esperado sha256 {}, obtido {sha256}",
                    resolved.display(),
                    expected.trim()
                ),
            ));
        }
    }
    let output = run_with_timeout(Command::new(&resolved).arg("-version"), timeout).map_err(
        |e| match e {
            RunError::Spawn(e) => missing_diag(&e),
            RunError::Timeout => diag(
                "SHADER_COMPILE_TIMEOUT",
                format!("slangc -version excedeu {timeout:?}"),
            ),
        },
    )?;
    let reported = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    if !reported.contains(SLANG_VERSION) {
        return Err(diag(
            "SHADER_TOOLCHAIN_VERSION",
            format!("esperado Slang {SLANG_VERSION}, encontrado: {reported}"),
        ));
    }
    Ok(ToolchainIdentity {
        path: resolved,
        version: reported,
        sha256,
    })
}

type IdentityCache = Mutex<BTreeMap<PathBuf, Result<ToolchainIdentity, ShaderDiagnostic>>>;

fn identity_cache() -> &'static IdentityCache {
    static CACHE: OnceLock<IdentityCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Conferência com cache por caminho resolvido: a primeira verificação de
/// um caminho vale pelo processo inteiro (trocar `SLANGC` para outro
/// caminho verifica de novo; trocar o conteúdo no mesmo caminho, não).
fn verify_cached(
    path: &Path,
    expected_sha256: Option<&str>,
    timeout: Duration,
) -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let resolved = resolve_path(path);
    let mut cache = identity_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = cache.get(&resolved) {
        return cached.clone();
    }
    let result = verify_toolchain_at(&resolved, expected_sha256, timeout);
    cache.insert(resolved, result.clone());
    result
}

/// Confere a toolchain do ambiente (`SLANGC`/PATH, `SLANGC_SHA256`
/// opcional), com cache por caminho resolvido.
///
/// # Errors
/// Mesmos códigos de [`verify_toolchain_at`].
pub fn verify_toolchain() -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let expected = std::env::var("SLANGC_SHA256")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    verify_cached(&resolve_slangc(), expected.as_deref(), COMPILE_TIMEOUT)
}

/// Diretório único de uma compilação; removido ao sair de escopo.
struct RunDir(PathBuf);

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unique_run_dir(work_dir: &Path) -> Result<RunDir, ShaderDiagnostic> {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    loop {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = work_dir.join(format!("compile-{}-{nonce}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(RunDir(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(diag("SHADER_IO", e.to_string())),
        }
    }
}

fn include_forbidden(detail: &str) -> ShaderDiagnostic {
    diag("SHADER_INCLUDE_FORBIDDEN", detail.to_owned())
}

/// Valida os `#include` da fonte contra a raiz permitida. Só a diretiva
/// exata `include` conta (`include_next`, `define` etc. não são include).
fn validate_includes(source: &str, root: &Path) -> Result<(), ShaderDiagnostic> {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    for line in source.lines() {
        let Some(rest) = line.trim_start().strip_prefix('#') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(after) = rest.strip_prefix("include") else {
            continue;
        };
        // `include_next` e afins: o próximo caractere precisa separar.
        if after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let after = after.trim_start();
        let Some(quoted) = after.strip_prefix('"') else {
            return Err(include_forbidden(&format!(
                "#include fora da forma \"...\" restrita à raiz: {}",
                line.trim()
            )));
        };
        let Some(end) = quoted.find('"') else {
            return Err(include_forbidden(&format!(
                "#include malformado: {}",
                line.trim()
            )));
        };
        let target = &quoted[..end];
        if !quoted[end + 1..].trim().is_empty()
            || target.is_empty()
            || target.contains('\0')
            || target.contains('\\')
            || Path::new(target).is_absolute()
            || Path::new(target).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(include_forbidden(&format!(
                "#include proibido: {}",
                line.trim()
            )));
        }
        // Symlink (no alvo ou em ancestral existente) não pode escapar.
        let mut probe = canonical_root.join(target);
        loop {
            match probe.canonicalize() {
                Ok(real) => {
                    if !real.starts_with(&canonical_root) {
                        return Err(include_forbidden(&format!(
                            "#include escapa da raiz via symlink: {}",
                            line.trim()
                        )));
                    }
                    break;
                }
                Err(_) => {
                    if !probe.pop() || probe == canonical_root {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

fn compile_verified(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
    slangc_path: &Path,
    timeout: Duration,
) -> Result<CompiledShader, ShaderDiagnostic> {
    std::fs::create_dir_all(work_dir)
        .map_err(|e| diag("SHADER_IO", format!("criar diretório de trabalho: {e}")))?;
    let run_dir = unique_run_dir(work_dir)?;
    validate_includes(source, &run_dir.0)?;
    let src = run_dir.0.join("shader.slang");
    let spv = run_dir.0.join("shader.spv");
    let refl = run_dir.0.join("reflection.json");
    std::fs::write(&src, source).map_err(|e| diag("SHADER_IO", e.to_string()))?;
    let output = run_with_timeout(
        Command::new(slangc_path)
            .arg(&src)
            .arg("-I")
            .arg(&run_dir.0)
            .args(["-target", "spirv", "-entry", entry, "-stage", stage, "-o"])
            .arg(&spv)
            .arg("-reflection-json")
            .arg(&refl),
        timeout,
    )
    .map_err(|e| match e {
        RunError::Spawn(e) => missing_diag(&e),
        RunError::Timeout => diag(
            "SHADER_COMPILE_TIMEOUT",
            format!("compilação excedeu {timeout:?}"),
        ),
    })?;
    if !output.success {
        return Err(diag(
            "SHADER_COMPILE_FAILED",
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let spirv = std::fs::read(&spv).map_err(|e| diag("SHADER_IO", e.to_string()))?;
    let reflection =
        std::fs::read_to_string(&refl).map_err(|e| diag("SHADER_IO", e.to_string()))?;
    let bindings = parse_reflection(&reflection)?;
    Ok(CompiledShader {
        spirv_hash: format!("sha256:{}", sha256_hex(&spirv)),
        spirv,
        bindings,
    })
}

/// Compila fonte Slang para SPIR-V com reflexão, usando a toolchain do
/// ambiente (`SLANGC`/PATH, identidade conferida com cache) e teto
/// [`COMPILE_TIMEOUT`].
///
/// # Errors
/// `SHADER_TOOLCHAIN_MISSING`/`SHADER_TOOLCHAIN_VERSION`/
/// `SHADER_TOOLCHAIN_CHECKSUM` na identidade, `SHADER_INCLUDE_FORBIDDEN`,
/// `SHADER_COMPILE_TIMEOUT`, `SHADER_COMPILE_FAILED` com a saída do
/// compilador, `SHADER_MULTIPLE_DESCRIPTOR_SETS`,
/// `SHADER_REFLECTION_INVALID` se o JSON não parsear, `SHADER_IO`.
pub fn compile(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
) -> Result<CompiledShader, ShaderDiagnostic> {
    let identity = verify_toolchain()?;
    compile_verified(
        source,
        entry,
        stage,
        work_dir,
        &identity.path,
        COMPILE_TIMEOUT,
    )
}

/// Como [`compile`], mas com executável e teto explícitos (sem ler o
/// ambiente; identidade conferida com o mesmo cache por caminho, sem
/// `SLANGC_SHA256`).
///
/// # Errors
/// Mesmos códigos de [`compile`].
pub fn compile_with_toolchain(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
    slangc_path: &Path,
    timeout: Duration,
) -> Result<CompiledShader, ShaderDiagnostic> {
    let identity = verify_cached(slangc_path, None, timeout)?;
    compile_verified(source, entry, stage, work_dir, &identity.path, timeout)
}

/// Extrai bindings do JSON de reflexão do Slang.
///
/// Um único descriptor set é suportado: `binding.space` ausente ou `0`
/// passa; `space != 0` é recusado formalmente (decisão da #71).
///
/// # Errors
/// `SHADER_REFLECTION_INVALID` para JSON ou estrutura inesperada (inclui
/// `space` não numérico); `SHADER_MULTIPLE_DESCRIPTOR_SETS` para
/// `space != 0`.
pub fn parse_reflection(json: &str) -> Result<Vec<Binding>, ShaderDiagnostic> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| diag("SHADER_REFLECTION_INVALID", e.to_string()))?;
    let params = value
        .get("parameters")
        .and_then(|p| p.as_array())
        .ok_or_else(|| diag("SHADER_REFLECTION_INVALID", "sem parameters[]"))?;
    let mut bindings = Vec::new();
    for param in params {
        let name = param
            .get("name")
            .and_then(|n| n.as_str())
            .ok_or_else(|| diag("SHADER_REFLECTION_INVALID", "parâmetro sem name"))?;
        let slot = param
            .pointer("/binding/index")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| diag("SHADER_REFLECTION_INVALID", "parâmetro sem binding.index"))?;
        if let Some(space) = param.pointer("/binding/space") {
            let space = space
                .as_u64()
                .ok_or_else(|| diag("SHADER_REFLECTION_INVALID", "binding.space não numérico"))?;
            if space != 0 {
                return Err(diag(
                    "SHADER_MULTIPLE_DESCRIPTOR_SETS",
                    format!("parâmetro {name} no descriptor set {space}; só o set 0 é suportado"),
                ));
            }
        }
        let kind = param
            .pointer("/type/kind")
            .and_then(|k| k.as_str())
            .ok_or_else(|| diag("SHADER_REFLECTION_INVALID", "parâmetro sem type.kind"))?
            .to_owned();
        bindings.push(Binding {
            name: name.to_owned(),
            slot,
            kind,
        });
    }
    bindings.sort_by_key(|b| b.slot);
    Ok(bindings)
}

/// Valida bindings refletidos contra os nomes esperados pelo material do IR.
///
/// # Errors
/// `SHADER_BINDING_MISMATCH` nomeando faltantes e inesperados.
pub fn validate_bindings(
    bindings: &[Binding],
    expected: &BTreeSet<String>,
) -> Result<(), ShaderDiagnostic> {
    let actual: BTreeSet<String> = bindings.iter().map(|b| b.name.clone()).collect();
    let missing: Vec<&String> = expected.difference(&actual).collect();
    let extra: Vec<&String> = actual.difference(expected).collect();
    if missing.is_empty() && extra.is_empty() {
        Ok(())
    } else {
        Err(diag(
            "SHADER_BINDING_MISMATCH",
            format!("faltantes={missing:?} inesperados={extra:?}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_reflection, validate_bindings, validate_includes, verify_tarball_sha256, Binding,
        SLANG_TARBALL_SHA256,
    };
    use std::collections::BTreeSet;

    #[test]
    fn reflection_parses_and_sorts() {
        let json = r#"{"parameters":[
            {"name":"b","binding":{"index":2},"type":{"kind":"texture"}},
            {"name":"a","binding":{"index":0},"type":{"kind":"constantBuffer"}}]}"#;
        let bindings = parse_reflection(json);
        assert!(bindings.is_ok());
        if let Ok(bindings) = bindings {
            assert_eq!(bindings[0].name, "a");
            assert_eq!(bindings[1].slot, 2);
        }
        assert!(parse_reflection("{}").is_err());
        assert!(parse_reflection(r#"{"parameters":[{"name":"x","type":{"kind":"t"}}]}"#).is_err());
        assert!(
            parse_reflection(r#"{"parameters":[{"name":"x","binding":{"index":0}}]}"#).is_err()
        );
        assert!(parse_reflection(
            r#"{"parameters":[{"binding":{"index":0},"type":{"kind":"t"}}]}"#
        )
        .is_err());
        assert!(parse_reflection("nope").is_err());
    }

    #[test]
    fn binding_validation_names_mismatch() {
        let bindings = vec![Binding {
            name: "params".into(),
            slot: 0,
            kind: "constantBuffer".into(),
        }];
        let expected: BTreeSet<String> = ["params".into()].into_iter().collect();
        assert!(validate_bindings(&bindings, &expected).is_ok());
        let wrong: BTreeSet<String> = ["albedo".into()].into_iter().collect();
        let err = validate_bindings(&bindings, &wrong);
        assert!(err.is_err());
        if let Err(err) = err {
            assert_eq!(err.code, "SHADER_BINDING_MISMATCH");
            assert!(err.message.contains("albedo"));
        }
    }

    #[test]
    fn reflection_space_zero_ok_nonzero_refused_invalid_rejected() {
        let zero = r#"{"parameters":[{"name":"p","binding":{"index":0,"space":0},"type":{"kind":"constantBuffer"}}]}"#;
        assert!(parse_reflection(zero).is_ok());
        let two = r#"{"parameters":[{"name":"p","binding":{"index":1,"space":2},"type":{"kind":"constantBuffer"}}]}"#;
        let err = parse_reflection(two);
        assert!(matches!(err, Err(e) if e.code == "SHADER_MULTIPLE_DESCRIPTOR_SETS"));
        let invalid = r#"{"parameters":[{"name":"p","binding":{"index":0,"space":"2"},"type":{"kind":"constantBuffer"}}]}"#;
        let err = parse_reflection(invalid);
        assert!(matches!(err, Err(e) if e.code == "SHADER_REFLECTION_INVALID"));
        let negative = r#"{"parameters":[{"name":"p","binding":{"index":0,"space":-1},"type":{"kind":"constantBuffer"}}]}"#;
        let err = parse_reflection(negative);
        assert!(matches!(err, Err(e) if e.code == "SHADER_REFLECTION_INVALID"));
    }

    #[test]
    fn tarball_checksum_mismatch_is_structured() {
        let err = verify_tarball_sha256(b"tarball adulterado");
        assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_CHECKSUM"));
        assert_eq!(SLANG_TARBALL_SHA256.len(), 64);
    }

    #[test]
    fn includes_restricted_to_root() {
        let root = std::env::temp_dir().join(format!("engine-shaders-inc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(std::fs::create_dir_all(root.join("sub")).is_ok());
        assert!(std::fs::write(root.join("sub/common.slang"), "// ok").is_ok());
        // Permitidos: relativo dentro da raiz, sem include, outras diretivas.
        assert!(validate_includes("#include \"sub/common.slang\"\n", &root).is_ok());
        assert!(validate_includes("float4 main() { return 0; }\n", &root).is_ok());
        assert!(validate_includes("#define X 1\n#include_next <x>\n", &root).is_ok());
        assert!(validate_includes("// #include <x>\n", &root).is_ok());
        // Proibidos.
        for src in [
            "#include <common.slang>\n",
            "#include \"/etc/passwd\"\n",
            "#include \"../secret.slang\"\n",
            "#include \"sub/../../secret.slang\"\n",
            "#include \"\"\n",
            "#include MACRO\n",
            "#include \"unterminated\n",
            "#include \"a.slang\" extra\n",
            "# include \"..\\\\secret.slang\"\n",
        ] {
            let err = validate_includes(src, &root);
            assert!(
                matches!(err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"),
                "deveria recusar: {src:?}"
            );
        }
        // Symlink para fora da raiz.
        #[cfg(unix)]
        {
            let outside =
                std::env::temp_dir().join(format!("engine-shaders-out-{}", std::process::id()));
            assert!(std::fs::write(&outside, "// segredo").is_ok());
            let link = root.join("link.slang");
            let _ = std::fs::remove_file(&link);
            assert!(std::os::unix::fs::symlink(&outside, &link).is_ok());
            let err = validate_includes("#include \"link.slang\"\n", &root);
            assert!(matches!(err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"));
            let _ = std::fs::remove_file(&outside);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
