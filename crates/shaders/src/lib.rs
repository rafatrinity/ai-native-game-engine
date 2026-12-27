//! Pipeline de shaders Slang (fatia 1 da #10, hardening da #71 fatias 1–2).
//!
//! Toolchain pinada: Slang [`SLANG_VERSION`], tarball linux-x86_64 em
//! [`SLANG_TARBALL_URL`] com sha256 [`SLANG_TARBALL_SHA256`]. Atualizar é
//! mudança explícita que invalida cache/golden. O binário é localizado via
//! `SLANGC` ou PATH; ausência é diagnóstico estruturado, nunca fallback
//! silencioso.
//!
//! Garantias (#71):
//! - Identidade do executável conferida por caminho resolvido com cache
//!   ([`verify_toolchain`]): hash SHA-256 do binário (confrontado com
//!   `SLANGC_SHA256` quando definido) e `-version` contendo
//!   [`SLANG_VERSION`], com timeout. Em cache hit o SHA-256 atual do
//!   arquivo é recalculado e confrontado com o hash verificado e com o
//!   hash esperado; conteúdo trocado no mesmo caminho reverifica por
//!   completo e hash esperado divergente retorna
//!   `SHADER_TOOLCHAIN_CHECKSUM`. Toolchain adulterada reprova antes de
//!   qualquer compilação.
//! - Cada compilação roda em diretório único `compile-<pid>-<nonce>`
//!   dentro de `work_dir`, removido ao final; compilações concorrentes no
//!   mesmo `work_dir` não se corrompem.
//! - `compile()` tem teto de [`COMPILE_TIMEOUT`]; em Unix o filho roda em
//!   grupo de processos próprio e o estouro mata o grupo inteiro
//!   (descendentes inclusive), com espera limitada também pelos pipes,
//!   retornando `SHADER_COMPILE_TIMEOUT`.
//! - `#include` restrito à raiz do diretório de compilação, transitivamente:
//!   arquivos incluídos dentro da raiz são percorridos recursivamente
//!   (visitados contra ciclo; tetos de profundidade e de arquivos) e as
//!   mesmas regras valem em cada camada. Forma `<...>`, caminho absoluto,
//!   `..`, NUL, sintaxe malformada ou symlink para fora da raiz retornam
//!   `SHADER_INCLUDE_FORBIDDEN`.
//! - Reflexão: um único descriptor set. `binding.space` ausente ou `0` é
//!   aceito; `space != 0` retorna `SHADER_MULTIPLE_DESCRIPTOR_SETS`
//!   (decisão registrada em `docs/architecture/06-shaders-pipeline.md`).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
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

/// Mata o grupo de processos do filho (Unix) ou só o filho (demais
/// plataformas / fallback). O workspace proíbe `unsafe` e `libc` não é
/// dependência direta, então o sinal ao grupo vai pelo utilitário `kill`
/// do sistema (`kill -s KILL -- -<pgid>`; o `--` é indispensável — sem
/// ele o `kill` externo interpreta `-<pgid>` como sinal e atinge o
/// próprio grupo). Se ele faltar/falhar, `child.kill()` ao menos encerra
/// o processo direto.
fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pgid = child.id();
        let sent = pgid > 1
            && Command::new("kill")
                .args(["-s", "KILL", "--", &format!("-{pgid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
        if sent {
            return;
        }
    }
    let _ = child.kill();
}

/// Espera o filho sair com teto (poll de `try_wait` com `Duration`
/// acumulada por sleep, sem relógio de parede — relógio real é proibido
/// pelo clippy.toml); usado após matar a árvore, para nunca bloquear
/// sem limite num processo irredutível.
fn wait_bounded(child: &mut std::process::Child, budget: Duration) {
    let poll = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {
                if elapsed >= budget {
                    return;
                }
                std::thread::sleep(poll);
                elapsed += poll;
            }
        }
    }
}

/// Recebe o conteúdo de um pipe com teto; `None` se a leitora não
/// entregar a tempo (ex.: descendente segurando o pipe aberto).
fn recv_bounded(rx: &mpsc::Receiver<Vec<u8>>, budget: Duration) -> Option<Vec<u8>> {
    rx.recv_timeout(budget).ok()
}

/// Roda comando com teto de tempo: em Unix o filho nasce em grupo de
/// processos próprio (`process_group(0)`), threads leitoras drenam
/// stdout/stderr via canal (sem deadlock de pipe) e toda espera — filho e
/// pipes — tem deadline. No estouro (ou em erro de `try_wait`) a árvore
/// inteira é morta, para descendente nenhum segurar pipe nem seguir
/// rodando além do teto.
fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<ProcOutput, RunError> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(RunError::Spawn)?;
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = out_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        let _ = out_tx.send(buf);
    });
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = err_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        let _ = err_tx.send(buf);
    });
    // Folga para colher pipes após matar a árvore / após o filho sair com
    // descendente segurando o pipe: limitada, nunca join sem teto.
    let grace = Duration::from_secs(2);
    let poll = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if elapsed >= timeout {
                    kill_process_tree(&mut child);
                    wait_bounded(&mut child, grace);
                    let _ = recv_bounded(&out_rx, grace);
                    let _ = recv_bounded(&err_rx, grace);
                    return Err(RunError::Timeout);
                }
                std::thread::sleep(poll);
                elapsed += poll;
            }
            Err(e) => {
                kill_process_tree(&mut child);
                wait_bounded(&mut child, grace);
                let _ = recv_bounded(&out_rx, grace);
                let _ = recv_bounded(&err_rx, grace);
                return Err(RunError::Spawn(e));
            }
        }
    };
    // Filho saiu; os pipes fecham quando o último descendente soltar os
    // descritores. Se algo segurar além da folga, mata a árvore e tenta de
    // novo uma vez; persistindo, é timeout — nunca espera infinita.
    let stdout = recv_bounded(&out_rx, grace);
    let stderr = recv_bounded(&err_rx, grace);
    let (stdout, stderr) = match (stdout, stderr) {
        (Some(out), Some(err)) => (out, err),
        (out, err) => {
            kill_process_tree(&mut child);
            let out = out.or_else(|| recv_bounded(&out_rx, grace));
            let err = err.or_else(|| recv_bounded(&err_rx, grace));
            match (out, err) {
                (Some(out), Some(err)) => (out, err),
                _ => return Err(RunError::Timeout),
            }
        }
    };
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

/// Entrada do cache de identidade: o resultado só vale para o conteúdo
/// (SHA-256 atual do arquivo) e o hash esperado com que foi conferido.
struct CacheEntry {
    content_sha256: Option<String>,
    expected_sha256: Option<String>,
    result: Result<ToolchainIdentity, ShaderDiagnostic>,
}

type IdentityCache = Mutex<BTreeMap<PathBuf, CacheEntry>>;

fn identity_cache() -> &'static IdentityCache {
    static CACHE: OnceLock<IdentityCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn normalize_expected(expected_sha256: Option<&str>) -> Option<String> {
    expected_sha256.map(|e| e.trim().to_ascii_lowercase())
}

fn checksum_diag(path: &Path, expected: &str, actual: &str) -> ShaderDiagnostic {
    diag(
        "SHADER_TOOLCHAIN_CHECKSUM",
        format!(
            "slangc em {}: esperado sha256 {expected}, obtido {actual}",
            path.display()
        ),
    )
}

/// Conferência com cache por caminho resolvido, chaveado também pelo
/// conteúdo atual e pelo hash esperado: em hit, o SHA-256 do arquivo é
/// recalculado e confrontado com o hash verificado cacheado e com
/// `expected_sha256` quando presente. Conteúdo trocado no mesmo caminho
/// força reverificação completa; hash esperado divergente do conteúdo
/// atual retorna `SHADER_TOOLCHAIN_CHECKSUM` sem executar o binário.
fn verify_cached(
    path: &Path,
    expected_sha256: Option<&str>,
    timeout: Duration,
) -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let resolved = resolve_path(path);
    let expected = normalize_expected(expected_sha256);
    let current_sha256 = std::fs::read(&resolved).ok().map(|b| sha256_hex(&b));
    let mut cache = identity_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = cache.get(&resolved) {
        let same_content = current_sha256.is_some() && entry.content_sha256 == current_sha256;
        if same_content {
            if entry.expected_sha256 == expected {
                return entry.result.clone();
            }
            // Mesmo conteúdo, outro hash esperado: decide sem executar.
            if let (Some(want), Some(actual)) = (&expected, &current_sha256) {
                if want != actual {
                    return Err(checksum_diag(&resolved, want, actual));
                }
            }
            if let Ok(identity) = &entry.result {
                return Ok(identity.clone());
            }
            // Erro cacheado sob outro hash esperado pode não valer mais
            // (ex.: checksum); reverifica abaixo.
        }
    }
    let result = verify_toolchain_at(&resolved, expected.as_deref(), timeout);
    let content_sha256 = match &result {
        Ok(identity) => Some(identity.sha256.clone()),
        Err(_) => current_sha256,
    };
    cache.insert(
        resolved,
        CacheEntry {
            content_sha256,
            expected_sha256: expected,
            result: result.clone(),
        },
    );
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

/// Teto de profundidade da travessia transitiva de `#include`.
const MAX_INCLUDE_DEPTH: usize = 32;
/// Teto de arquivos distintos percorridos numa validação de includes.
const MAX_INCLUDE_FILES: usize = 256;

/// Extrai o alvo de uma linha `#include`, se ela for a diretiva exata
/// (`include_next`, `define` etc. não são include). `Err` para forma
/// proibida/malformada.
fn parse_include(line: &str) -> Option<Result<String, ShaderDiagnostic>> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start();
    let after = rest.strip_prefix("include")?;
    // `include_next` e afins: o próximo caractere precisa separar.
    if after
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    let after = after.trim_start();
    let Some(quoted) = after.strip_prefix('"') else {
        return Some(Err(include_forbidden(&format!(
            "#include fora da forma \"...\" restrita à raiz: {}",
            line.trim()
        ))));
    };
    let Some(end) = quoted.find('"') else {
        return Some(Err(include_forbidden(&format!(
            "#include malformado: {}",
            line.trim()
        ))));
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
        return Some(Err(include_forbidden(&format!(
            "#include proibido: {}",
            line.trim()
        ))));
    }
    Some(Ok(target.to_owned()))
}

/// Symlink (no alvo ou em ancestral existente) não pode escapar da raiz.
fn check_symlink_contained(
    candidate: &Path,
    canonical_root: &Path,
    line: &str,
) -> Result<(), ShaderDiagnostic> {
    let mut probe = candidate.to_path_buf();
    loop {
        match probe.canonicalize() {
            Ok(real) => {
                if !real.starts_with(canonical_root) {
                    return Err(include_forbidden(&format!(
                        "#include escapa da raiz via symlink: {}",
                        line.trim()
                    )));
                }
                return Ok(());
            }
            Err(_) => {
                if !probe.pop() || probe == canonical_root {
                    return Ok(());
                }
            }
        }
    }
}

/// Valida os `#include` de `source` (resolvidos a partir de `dir` e da
/// raiz, como o compilador faz com o diretório do arquivo e o `-I`) e
/// percorre recursivamente os arquivos incluídos que existirem dentro da
/// raiz, aplicando as mesmas regras em cada camada. `visited` (caminhos
/// canônicos) impede ciclo de travar a validação; profundidade e número
/// de arquivos têm teto ([`MAX_INCLUDE_DEPTH`]/[`MAX_INCLUDE_FILES`]).
fn validate_includes_in(
    source: &str,
    dir: &Path,
    canonical_root: &Path,
    depth: usize,
    visited: &mut BTreeSet<PathBuf>,
) -> Result<(), ShaderDiagnostic> {
    for line in source.lines() {
        let Some(target) = parse_include(line) else {
            continue;
        };
        let target = target?;
        let mut candidates = vec![dir.join(&target)];
        let from_root = canonical_root.join(&target);
        if from_root != candidates[0] {
            candidates.push(from_root);
        }
        for candidate in candidates {
            check_symlink_contained(&candidate, canonical_root, line)?;
            let Ok(real) = candidate.canonicalize() else {
                continue; // inexistente: o compilador diagnostica depois
            };
            if !real.is_file() || !visited.insert(real.clone()) {
                continue;
            }
            if depth >= MAX_INCLUDE_DEPTH || visited.len() > MAX_INCLUDE_FILES {
                return Err(include_forbidden(&format!(
                    "#include excede teto de travessia (profundidade {MAX_INCLUDE_DEPTH}, arquivos {MAX_INCLUDE_FILES}): {}",
                    line.trim()
                )));
            }
            let nested = std::fs::read_to_string(&real).map_err(|e| {
                include_forbidden(&format!("#include ilegível {}: {e}", real.display()))
            })?;
            let nested_dir = real.parent().unwrap_or(canonical_root).to_path_buf();
            validate_includes_in(&nested, &nested_dir, canonical_root, depth + 1, visited)?;
        }
    }
    Ok(())
}

/// Valida os `#include` da fonte contra a raiz permitida,
/// transitivamente. Só a diretiva exata `include` conta.
fn validate_includes(source: &str, root: &Path) -> Result<(), ShaderDiagnostic> {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut visited = BTreeSet::new();
    validate_includes_in(source, &canonical_root, &canonical_root, 0, &mut visited)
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
        parse_reflection, validate_bindings, validate_includes, verify_cached,
        verify_tarball_sha256, Binding, SLANG_TARBALL_SHA256, SLANG_VERSION,
    };
    use std::collections::BTreeSet;
    use std::time::Duration;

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

    #[test]
    fn includes_transitive_escape_refused_and_cycle_terminates() {
        let root =
            std::env::temp_dir().join(format!("engine-shaders-inc-trans-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(std::fs::create_dir_all(root.join("sub")).is_ok());
        // Camada interna válida incluindo escape: recusado na travessia.
        assert!(std::fs::write(
            root.join("sub/inner.slang"),
            "#include \"../secret.slang\"\n"
        )
        .is_ok());
        let err = validate_includes("#include \"sub/inner.slang\"\n", &root);
        assert!(matches!(err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"));
        // Escape absoluto na segunda camada também.
        assert!(std::fs::write(root.join("sub/inner.slang"), "#include \"/etc/passwd\"\n").is_ok());
        let err = validate_includes("#include \"sub/inner.slang\"\n", &root);
        assert!(matches!(err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"));
        // Cadeia válida de duas camadas passa.
        assert!(std::fs::write(root.join("sub/leaf.slang"), "// folha").is_ok());
        assert!(std::fs::write(root.join("sub/inner.slang"), "#include \"leaf.slang\"\n").is_ok());
        assert!(validate_includes("#include \"sub/inner.slang\"\n", &root).is_ok());
        // Ciclo a <-> b (e auto-include) não trava.
        assert!(std::fs::write(root.join("a.slang"), "#include \"b.slang\"\n").is_ok());
        assert!(std::fs::write(
            root.join("b.slang"),
            "#include \"a.slang\"\n#include \"b.slang\"\n"
        )
        .is_ok());
        assert!(validate_includes("#include \"a.slang\"\n", &root).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn identity_cache_reverifies_replaced_binary_and_expected_hash() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("engine-shaders-cache-b1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let fake = dir.join("slangc-fake");
        let install = |version: &str| {
            let body = format!("#!/bin/sh\necho {version}\n");
            assert!(std::fs::write(&fake, body).is_ok());
            assert!(
                std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).is_ok()
            );
        };
        install(SLANG_VERSION);
        let first = verify_cached(&fake, None, Duration::from_secs(5));
        assert!(first.is_ok());
        let good_sha = first.map(|i| i.sha256).unwrap_or_default();
        // Hit com hash esperado certo passa; com hash esperado diferente,
        // checksum — sem servir a identidade cacheada.
        assert!(verify_cached(&fake, Some(&good_sha), Duration::from_secs(5)).is_ok());
        let zeros = "0".repeat(64);
        let err = verify_cached(&fake, Some(&zeros), Duration::from_secs(5));
        assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_CHECKSUM"));
        // Trocar o conteúdo no mesmo caminho reverifica: versão errada
        // agora reprova em vez de servir o hit antigo.
        install("1999.1");
        let err = verify_cached(&fake, None, Duration::from_secs(5));
        assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_VERSION"));
        // E voltar ao conteúdo bom reverifica e passa de novo.
        install(SLANG_VERSION);
        assert!(verify_cached(&fake, Some(&good_sha), Duration::from_secs(5)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
