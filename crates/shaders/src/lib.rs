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
//!   `SLANGC_SHA256` quando definido) e `-version` exatamente igual a
//!   [`SLANG_VERSION`] (igualdade exata após aparar a saída; versão
//!   parecida que apenas contém a pinada reprova), com timeout. Em cache hit o SHA-256 atual do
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
//!   retornando `SHADER_COMPILE_TIMEOUT`. O sinal ao grupo vai pelo
//!   utilitário `kill` em caminho absoluto (`/bin/kill`, `/usr/bin/kill` —
//!   nunca pelo PATH) e a morte do grupo é confirmada; se o utilitário
//!   faltar/falhar ou a morte não confirmar, o detalhe do diagnóstico diz
//!   isso explicitamente em vez de declarar a árvore encerrada.
//!   stdout/stderr são drenados com orçamento de bytes por stream
//!   (excedente é descartado com marcador de truncamento), então o teto
//!   limita duração e volume.
//! - `#include` restrito à raiz do diretório de compilação, transitivamente:
//!   arquivos incluídos dentro da raiz são percorridos recursivamente
//!   (visitados contra ciclo; tetos de profundidade, de arquivos e de
//!   bytes por arquivo e no agregado da travessia) e as mesmas regras
//!   valem em cada camada. Forma `<...>`, caminho absoluto, `..`, NUL,
//!   sintaxe malformada ou symlink para fora da raiz retornam
//!   `SHADER_INCLUDE_FORBIDDEN`.
//! - Reflexão: um único descriptor set. `binding.space` ausente ou `0` é
//!   aceito; `space != 0` retorna `SHADER_MULTIPLE_DESCRIPTOR_SETS`
//!   (decisão registrada em `docs/architecture/06-shaders-pipeline.md`).
//! - Deadline global (#92): o teto de `compile_with_timeout`/
//!   `compile_with_toolchain` é um orçamento único — a conferência de
//!   identidade consome do mesmo relógio monotônico e a compilação recebe
//!   só o restante recalculado, nunca um teto novo por etapa.
//! - Saídas do compilador têm tetos explícitos ([`MAX_SPIRV_BYTES`] e
//!   [`MAX_REFLECTION_BYTES`]), conferidos por tamanho antes da leitura
//!   e por leitura limitada: SPIR-V/reflexão acima do teto é diagnóstico
//!   estruturado, nunca alocação sem limite.
//! - Proveniência (issue #49, fatia 3): todo [`CompiledShader`] carrega o
//!   [`ArtifactProvenance`] validável da identidade exata que o produziu —
//!   SHA-256 dos bytes da fonte, entry/stage em `options`, target `spirv`
//!   e toolchain `slangc` na versão pinada com o checksum SHA-256 do
//!   executável verificado. A API atual não recebe defines, includes nem
//!   dependências de artefato, então `defines`/`includes`/`dependencies`
//!   são vazios por construção — e fonte com `#include`/`import` não
//!   resolvido (arquivo externo que a identidade não capturaria) falha
//!   com diagnóstico estruturado em vez de compilar sem proveniência
//!   completa. Ver [`shader_provenance`].
//! - Cache em disco (issue #10, fatia 2 parcial): [`ShaderCache`]
//!   endereça cada entrada pelo `artifact_hash` da proveniência —
//!   mudar fonte, entry, stage ou os bytes da toolchain muda a chave e
//!   invalida por construção, sem TTL. Entrada só é servida após
//!   validação integral (proveniência idêntica à pedida, hash do
//!   SPIR-V, digest da entrada, tetos); entrada corrompida ou
//!   divergente nunca vira hit — é descartada, recompilada e
//!   sobrescrita. Ver a seção "Cache" de
//!   `docs/architecture/06-shaders-pipeline.md`.
//! - Diagnósticos completos (issue #10, fatia 2 restante): falha de
//!   compilação preserva o bruto de stderr (+ stdout rotulado, nunca
//!   descartado) em `ShaderDiagnostic::message` — contrato atual do
//!   `shader_check` intacto — e expõe a visão estruturada via
//!   [`ShaderDiagnostic::compiler_diagnostics`] /
//!   [`parse_compiler_diagnostics`]: severidade, arquivo:linha:coluna e
//!   código do compilador quando declarados, continuações anexadas,
//!   linha sem formato só no bruto (nada inventado), com tetos
//!   [`MAX_COMPILER_DIAGNOSTICS`]/[`MAX_DIAGNOSTIC_RAW_BYTES`].

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;

/// Tipos do contrato de artefatos (#49, `engine-artifact` — única
/// dependência interna deste crate) que compõem
/// [`CompiledShader::provenance`], reexportados para o consumidor
/// nomear/validar o manifesto sem depender diretamente de
/// `engine-artifact` (e sem a aresta proibida para `engine-core`).
pub use engine_artifact::{
    ArtifactContractError, ArtifactDependency, ArtifactIdentity, ArtifactInputFile,
    ArtifactProvenance, ArtifactToolchain,
};

/// Versão pinada do Slang.
pub const SLANG_VERSION: &str = "2026.21";
/// SHA-256 do tarball oficial linux-x86_64 da versão pinada.
pub const SLANG_TARBALL_SHA256: &str =
    "691f9341e5bec099eec97ee30a83bcbef541cee7fe3b4de68a821d42f9506c2f";
/// URL oficial do tarball linux-x86_64 da versão pinada.
pub const SLANG_TARBALL_URL: &str = "https://github.com/shader-slang/slang/releases/download/v2026.21/slang-2026.21-linux-x86_64.tar.gz";
/// Teto de tempo de uma compilação (e da conferência de identidade).
pub const COMPILE_TIMEOUT: Duration = Duration::from_secs(30);
/// Teto de bytes do SPIR-V produzido: shader legítimo é KBs a poucos MB;
/// acima disso é diagnóstico `SHADER_SPIRV_TOO_LARGE`, sem leitura integral.
pub const MAX_SPIRV_BYTES: u64 = 16 * 1024 * 1024;
/// Teto de bytes do JSON de reflexão: acima disso é diagnóstico
/// `SHADER_REFLECTION_TOO_LARGE`, sem leitura integral nem parse.
pub const MAX_REFLECTION_BYTES: u64 = 4 * 1024 * 1024;
/// Nome do arquivo-fonte materializado no diretório de compilação; é o
/// `source.path` da proveniência (a API recebe o texto da fonte, sem
/// caminho de projeto, então o caminho honesto é o arquivo compilado).
const SHADER_SOURCE_NAME: &str = "shader.slang";
/// Target de compilação (`-target` do slangc) e `target` da proveniência.
const SHADER_TARGET: &str = "spirv";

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

/// Teto de diagnósticos estruturados extraídos de uma falha de
/// compilação; excedente é omitido e contado em
/// [`CompilerDiagnostics::omitted`], nunca silencioso.
pub const MAX_COMPILER_DIAGNOSTICS: usize = 64;
/// Teto de bytes da cópia bruta em [`CompilerDiagnostics::raw`] (a
/// `message` do [`ShaderDiagnostic`] continua sendo o bruto completo,
/// já limitado pelo orçamento de 1 MiB por stream do subprocesso).
pub const MAX_DIAGNOSTIC_RAW_BYTES: usize = 64 * 1024;

/// Severidade de um diagnóstico emitido pelo `slangc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    /// `fatal error`: compilação abortada pelo compilador.
    FatalError,
    /// `error`: a fonte foi recusada.
    Error,
    /// `warning`: emitido junto a erros (ou sozinho, sem falhar).
    Warning,
    /// `note`: contexto de um diagnóstico anterior.
    Note,
    /// `info`: informação do compilador.
    Info,
}

impl DiagnosticSeverity {
    /// Nome estável da severidade, como emitido pelo compilador.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FatalError => "fatal error",
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
            Self::Info => "info",
        }
    }
}

/// Um diagnóstico do compilador, estruturado sem inventar campo: o que a
/// saída não declarou é `None`, e a linha bruta (com continuações como
/// snippet/caret) fica em `raw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilerDiagnostic {
    /// Severidade declarada pelo compilador.
    pub severity: DiagnosticSeverity,
    /// Arquivo declarado (caminho como emitido; na compilação deste
    /// pipeline é o `shader.slang` materializado no diretório único).
    pub file: Option<String>,
    /// Linha 1-based declarada.
    pub line: Option<u32>,
    /// Coluna 1-based declarada, quando o formato a traz.
    pub column: Option<u32>,
    /// Código do compilador (`30015`, `E30015`), quando declarado.
    pub compiler_code: Option<String>,
    /// Mensagem após severidade/código, aparada.
    pub message: String,
    /// Linha(s) bruta(s) deste diagnóstico, continuações inclusive.
    pub raw: String,
}

/// Visão estruturada da saída de uma falha de compilação (#10, fatia 2):
/// diagnósticos parseados + bruto preservado com tetos explícitos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilerDiagnostics {
    /// Diagnósticos reconhecidos, na ordem emitida (teto
    /// [`MAX_COMPILER_DIAGNOSTICS`]).
    pub diagnostics: Vec<CompilerDiagnostic>,
    /// Saída bruta aparada, limitada a [`MAX_DIAGNOSTIC_RAW_BYTES`].
    /// Linha sem formato reconhecível vive só aqui — nunca vira
    /// diagnóstico com severidade/localização fabricadas.
    pub raw: String,
    /// `true` se `raw` foi cortado no teto de bytes.
    pub truncated: bool,
    /// Diagnósticos reconhecidos além do teto de contagem.
    pub omitted: usize,
}

impl ShaderDiagnostic {
    /// Visão estruturada da falha de compilação, quando este diagnóstico
    /// é `SHADER_COMPILE_FAILED`: parseia a saída bruta preservada em
    /// `message`. Outros códigos retornam `None` — estrutura de
    /// compilador não é fingida para falha que não veio dele. O contrato
    /// atual (`code` + `message`, consumido pelo `shader_check`) não
    /// muda; mapear severidade/linha para a resposta MCP é fatia própria.
    #[must_use]
    pub fn compiler_diagnostics(&self) -> Option<CompilerDiagnostics> {
        (self.code == "SHADER_COMPILE_FAILED").then(|| parse_compiler_diagnostics(&self.message))
    }
}

/// Severidades reconhecidas, da mais longa para a mais curta (`fatal
/// error` antes de `error`).
const SEVERITIES: [(&str, DiagnosticSeverity); 5] = [
    ("fatal error", DiagnosticSeverity::FatalError),
    ("error", DiagnosticSeverity::Error),
    ("warning", DiagnosticSeverity::Warning),
    ("note", DiagnosticSeverity::Note),
    ("info", DiagnosticSeverity::Info),
];

/// Linha/coluna válida: dígitos, 1-based, cabe em `u32`. Zero ou
/// overflow não é localização — é linha não reconhecida (fail-closed).
fn parse_position(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok().filter(|value| *value > 0)
}

/// Parseia `severidade [código]: mensagem` no início de `rest`.
/// Código aceito: `[E30015]` ou token solto (`30015`) seguido de `:`.
/// Sem `:` após severidade/código, ou mensagem vazia, não é cabeçalho.
fn parse_severity(rest: &str) -> Option<(DiagnosticSeverity, Option<String>, &str)> {
    // Só o prefixo da severidade é comparado (case-insensitive, sem
    // alocar): lowercasing do sufixo inteiro a cada `:` candidato
    // tornava o parser O(n²) numa linha adversarial de 64 KiB. A
    // mensagem volta como slice pelo mesmo motivo — copiar o sufixo
    // em cada tentativa rejeitada também era quadrático; quem aceita
    // o cabeçalho faz o `to_owned` uma única vez.
    let (word, severity) = SEVERITIES.iter().find(|(word, _)| {
        rest.get(..word.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(word))
    })?;
    let after = &rest[word.len()..];
    // Fronteira de palavra: `errors:` não é severidade.
    if after
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    let after = after.trim_start();
    let (compiler_code, message_part) = if let Some(bracketed) = after.strip_prefix('[') {
        // Código tem teto de 32: o `]` precisa estar nos primeiros 33
        // bytes — buscar no sufixo inteiro a cada `[` sem fechamento
        // também era O(n²).
        let window = &bracketed.as_bytes()[..bracketed.len().min(33)];
        let close = window.iter().position(|b| *b == b']')?;
        let (code, tail) = (&bracketed[..close], &bracketed[close + 1..]);
        if code.is_empty()
            || code.len() > 32
            || !code.bytes().any(|b| b.is_ascii_digit())
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
        (Some(code.to_owned()), tail.trim_start().strip_prefix(':')?)
    } else if let Some(tail) = after.strip_prefix(':') {
        (None, tail)
    } else {
        // Código solto: token curto seguido de `:` (`error 30015: ...`).
        // Teto de 32 no código: parar de varrer em 33 basta para
        // rejeitar token longo sem percorrer o resto da linha.
        let token_len = after
            .bytes()
            .take(33)
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
            .count();
        // Código do compilador tem dígito (`30015`, `E30015`); palavra
        // sem dígito é começo de mensagem, não código.
        if token_len == 0
            || token_len > 32
            || !after[..token_len].bytes().any(|b| b.is_ascii_digit())
        {
            return None;
        }
        let tail = after[token_len..].trim_start().strip_prefix(':')?;
        (Some(after[..token_len].to_owned()), tail)
    };
    let message = message_part.trim();
    if message.is_empty() {
        return None;
    }
    Some((*severity, compiler_code, message))
}

/// Arquivo declarado válido: não-vazio, sem controle, com teto — caminho
/// absurdo não vira localização estruturada.
fn valid_file(file: &str) -> Option<String> {
    let file = file.trim();
    if file.is_empty() || file.len() > 1024 || file.chars().any(char::is_control) {
        return None;
    }
    Some(file.to_owned())
}

fn header(
    severity: DiagnosticSeverity,
    file: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
    compiler_code: Option<String>,
    message: &str,
    raw: &str,
) -> CompilerDiagnostic {
    CompilerDiagnostic {
        severity,
        file,
        line,
        column,
        compiler_code,
        message: message.to_owned(),
        raw: raw.to_owned(),
    }
}

/// Cabeçalho no formato clássico do slangc:
/// `arquivo(linha[,coluna]): severidade [código]: mensagem`.
fn parse_parenthesized(line: &str) -> Option<CompilerDiagnostic> {
    let open = line.find('(')?;
    let close = line[open..].find(')')? + open;
    let rest = line[close + 1..].strip_prefix(':')?.trim_start();
    let (severity, code, message) = parse_severity(rest)?;
    let inside = &line[open + 1..close];
    let (line_no, column) = match inside.split_once([',', ':']) {
        Some((line_part, column_part)) => (
            parse_position(line_part.trim())?,
            Some(parse_position(column_part.trim())?),
        ),
        None => (parse_position(inside.trim())?, None),
    };
    Some(header(
        severity,
        Some(valid_file(&line[..open])?),
        Some(line_no),
        column,
        code,
        message,
        line,
    ))
}

/// Cabeçalho `arquivo:linha[:coluna]: severidade [código]: mensagem`
/// (clang-like) ou severidade solta sem localização. A localização é
/// lida da direita para a esquerda, então `C:\...` não confunde; número
/// inválido (zero/overflow) reprova a linha inteira, sem reinterpretar
/// coluna como linha.
fn parse_colon_or_bare(line: &str) -> Option<CompilerDiagnostic> {
    if let Some((severity, code, message)) = parse_severity(line.trim_start()) {
        return Some(header(severity, None, None, None, code, message, line));
    }
    // Procura `: severidade` e valida o prefixo como arquivo:linha[:col].
    let bytes = line.as_bytes();
    for idx in 0..bytes.len() {
        if bytes[idx] != b':' {
            continue;
        }
        let rest = line[idx + 1..].trim_start();
        let Some((severity, code, message)) = parse_severity(rest) else {
            continue;
        };
        let prefix = &line[..idx];
        let mut parts = prefix.rsplitn(3, ':');
        let last = parts.next().unwrap_or_default();
        let Some(last_no) = parse_position(last) else {
            continue;
        };
        let second = parts.next().unwrap_or_default();
        if second.bytes().all(|b| b.is_ascii_digit()) && !second.is_empty() {
            // arquivo:linha:coluna — linha inválida reprova sem fallback.
            let line_no = parse_position(second)?;
            let file = valid_file(parts.next().unwrap_or_default())?;
            return Some(header(
                severity,
                Some(file),
                Some(line_no),
                Some(last_no),
                code,
                message,
                line,
            ));
        }
        // arquivo:linha (o arquivo pode conter `:` de drive).
        let file_text = prefix[..prefix.len() - last.len() - 1].to_owned();
        let file = valid_file(&file_text)?;
        return Some(header(
            severity,
            Some(file),
            Some(last_no),
            None,
            code,
            message,
            line,
        ));
    }
    None
}

/// Extrai os diagnósticos estruturados da saída bruta do `slangc`
/// (fatia 2 restante da #10).
///
/// Formatos reconhecidos: `arquivo(linha[,coluna]): severidade
/// [código]: mensagem` (clássico do slangc), `arquivo:linha[:coluna]:
/// severidade ...` (clang-like) e severidade solta (`fatal error: ...`),
/// com código `[E30015]` ou solto (`30015`). Linha de continuação
/// (snippet, caret, indentação) anexa ao `raw` do diagnóstico anterior;
/// linha antes do primeiro cabeçalho ou sem formato reconhecível vive
/// só em [`CompilerDiagnostics::raw`] — severidade/localização nunca
/// são inventadas (fail-closed). Tetos: [`MAX_COMPILER_DIAGNOSTICS`]
/// diagnósticos (excedente contado em `omitted`) e
/// [`MAX_DIAGNOSTIC_RAW_BYTES`] de bruto (`truncated` quando cortado).
#[must_use]
pub fn parse_compiler_diagnostics(raw: &str) -> CompilerDiagnostics {
    let trimmed = raw.trim();
    let (bounded, truncated) = if trimmed.len() > MAX_DIAGNOSTIC_RAW_BYTES {
        let mut end = MAX_DIAGNOSTIC_RAW_BYTES;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        (&trimmed[..end], true)
    } else {
        (trimmed, false)
    };
    let mut diagnostics: Vec<CompilerDiagnostic> = Vec::new();
    let mut omitted = 0usize;
    let mut current_omitted = false;
    for line in bounded.lines() {
        // Aparar o fim uma vez por linha: sem isso, o `trim` da
        // mensagem em cada candidato `: severidade` revarreria um
        // rabo de espaços gigante — outro caminho O(n²).
        let line = line.trim_end();
        let parsed = parse_parenthesized(line).or_else(|| parse_colon_or_bare(line));
        match parsed {
            Some(diagnostic) => {
                if diagnostics.len() < MAX_COMPILER_DIAGNOSTICS {
                    diagnostics.push(diagnostic);
                    current_omitted = false;
                } else {
                    omitted += 1;
                    current_omitted = true;
                }
            }
            None => {
                // Continuação do diagnóstico anterior (snippet/caret);
                // preâmbulo ou continuação de omitido fica só no bruto.
                if !current_omitted {
                    if let Some(last) = diagnostics.last_mut() {
                        last.raw.push('\n');
                        last.raw.push_str(line);
                    }
                }
            }
        }
    }
    CompilerDiagnostics {
        diagnostics,
        raw: bounded.to_owned(),
        truncated,
        omitted,
    }
}

/// Binding refletido de um parâmetro do shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Nome do parâmetro.
    pub name: String,
    /// Slot de descriptor (sempre no descriptor set 0; ver módulo).
    pub slot: u64,
    /// Tipo refletido (kind do Slang, ex.: `constantBuffer`, `resource`,
    /// `samplerState`).
    pub kind: String,
    /// Forma do recurso (`type.baseShape` da reflexão, ex.: `texture2D`,
    /// `structuredBuffer`, `accelerationStructure`) quando o Slang a
    /// emite — é o que distingue textura de storage buffer dentro do kind
    /// genérico `resource`. `None` quando ausente na reflexão.
    pub base_shape: Option<String>,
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
    /// Proveniência validável (contrato #49) da identidade exata que
    /// produziu este SPIR-V: fonte, entry/stage, target `spirv` e
    /// toolchain `slangc` pinada com checksum do executável verificado.
    /// Mudar qualquer um desses inputs muda o `artifact_hash`; o
    /// consumidor valida com [`ArtifactProvenance::validate`] antes de
    /// reutilizar o artefato (hash identifica, não autentica o emissor).
    pub provenance: ArtifactProvenance,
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

/// Monta a proveniência (#49) da compilação de `source` para
/// `entry`/`stage` com a toolchain já verificada `toolchain` — a mesma
/// identidade que [`CompiledShader::provenance`] carrega, exposta para o
/// consumidor computar a chave de cache antes de compilar.
///
/// Identidade adotada (nada inventado, conforme a API atual):
///
/// | Campo | Valor |
/// |---|---|
/// | `source` | `shader.slang` (arquivo materializado) + SHA-256 dos bytes exatos de `source` |
/// | `includes` | vazio — a API não recebe arquivos incluídos; fonte com `#include`/`import` falha (abaixo) |
/// | `defines` | vazio — nenhum `-D` é passado ao slangc (`#define` no texto já está no hash da fonte) |
/// | `toolchain` | `slangc`, versão pinada [`SLANG_VERSION`] e `sha256:` + checksum do executável verificado |
/// | `target` | `spirv` (o `-target` efetivamente passado) |
/// | `options` | `entry` e `stage` exatos; defaults do compilador são os da toolchain pinada/checksummada |
/// | `dependencies` | vazio — nenhum artefato upstream com manifesto próprio participa |
///
/// # Errors
/// `SHADER_INCLUDE_FORBIDDEN` para `#include` fora da forma restrita,
/// `SHADER_INCLUDE_UNRESOLVED` para `#include "..."` relativo e
/// `SHADER_IMPORT_UNRESOLVED` para `import` de módulo: a API atual não
/// recebe esses arquivos, então eles não entrariam na identidade e a
/// proveniência ficaria incompleta — compilar assim é recusado em vez
/// de omiti-los. `SHADER_PROVENANCE_INVALID` para entry/stage vazios ou
/// identidade rejeitada pelo contrato.
pub fn shader_provenance(
    source: &str,
    entry: &str,
    stage: &str,
    toolchain: &ToolchainIdentity,
) -> Result<ArtifactProvenance, ShaderDiagnostic> {
    ensure_no_unresolved_external_files(source)?;
    if toolchain.version != SLANG_VERSION {
        return Err(diag(
            "SHADER_PROVENANCE_INVALID",
            format!(
                "toolchain não é a pinada {SLANG_VERSION} (versão conferida: {}); proveniência não declara versão não verificada",
                toolchain.version
            ),
        ));
    }
    for (field, value) in [("entry", entry), ("stage", stage)] {
        if value.trim().is_empty() {
            return Err(diag(
                "SHADER_PROVENANCE_INVALID",
                format!("{field} vazio não entra na identidade do artefato"),
            ));
        }
    }
    let identity = ArtifactIdentity {
        source: ArtifactInputFile {
            path: SHADER_SOURCE_NAME.to_owned(),
            sha256: format!("sha256:{}", sha256_hex(source.as_bytes())),
        },
        includes: Vec::new(),
        defines: BTreeMap::new(),
        toolchain: ArtifactToolchain {
            name: "slangc".to_owned(),
            version: SLANG_VERSION.to_owned(),
            checksum: format!("sha256:{}", toolchain.sha256),
        },
        target: SHADER_TARGET.to_owned(),
        options: BTreeMap::from([
            ("entry".to_owned(), entry.to_owned()),
            ("stage".to_owned(), stage.to_owned()),
        ]),
        dependencies: Vec::new(),
    };
    ArtifactProvenance::new(identity).map_err(|error| {
        diag(
            "SHADER_PROVENANCE_INVALID",
            format!("identidade do shader rejeitada pelo contrato #49: {error}"),
        )
    })
}

/// Recusa arquivo externo que a identidade não capturaria: `#include`
/// relativo (forma proibida continua `SHADER_INCLUDE_FORBIDDEN`) e
/// `import` de módulo Slang em qualquer posição. A API atual compila
/// só o texto da fonte num diretório único vazio, sem receber
/// includes/módulos — qualquer um deles seria input real fora da
/// proveniência.
///
/// Fail-closed contra escape por sintaxe (B1): a fonte é tokenizada
/// inteira — splices de linha (`\` + newline) são removidos,
/// comentários e literais viram espaço (preservando `""` como marca de
/// string) — e só então procura-se o token `import` e a diretiva
/// `#include`, que comentário antes/depois, modificador
/// (`__exported import`), `;` anterior ou quebra de linha não
/// escondem. Construções que poderiam montar a palavra sem escrevê-la
/// (colagem de tokens `##`, trigrafo `??=`, escape universal `\u`)
/// também recusam, assim como comentário/string não terminados:
/// fonte que não dá para tokenizar nunca é aceita em silêncio.
/// `import` dentro de comentário/string ou como parte de identificador
/// maior (`imported_value`) não é diretiva e não recusa.
fn ensure_no_unresolved_external_files(source: &str) -> Result<(), ShaderDiagnostic> {
    let code = strip_comments_and_literals(source)?;
    for (token, rest) in tokens(&code) {
        match token {
            "import" => {
                return Err(diag(
                    "SHADER_IMPORT_UNRESOLVED",
                    "import de módulo não resolvido: a API de compilação não recebe módulos, então ele não entraria na proveniência (#49)"
                        .to_owned(),
                ));
            }
            "#" => {
                let after = rest.trim_start();
                if let Some(include_rest) = strip_word(after, "include") {
                    let target = include_rest.trim_start();
                    if target.starts_with("\"\"") {
                        return Err(diag(
                            "SHADER_INCLUDE_UNRESOLVED",
                            "#include não resolvido: a API de compilação não recebe includes, então ele não entraria na proveniência (#49)"
                                .to_owned(),
                        ));
                    }
                    return Err(include_forbidden(
                        "#include fora da forma \"...\" restrita à raiz",
                    ));
                }
            }
            "##" => {
                return Err(diag(
                    "SHADER_IMPORT_UNRESOLVED",
                    "colagem de tokens pode montar import/#include sem escrevê-lo; recusado fail-closed (#49)"
                        .to_owned(),
                ));
            }
            "??" => {
                return Err(include_forbidden(
                    "trigrafo pode montar #include sem escrevê-lo; recusado fail-closed (#49)",
                ));
            }
            _ if token.starts_with("\\u") || token.starts_with("\\U") => {
                return Err(diag(
                    "SHADER_IMPORT_UNRESOLVED",
                    "escape universal pode montar import/#include sem escrevê-lo; recusado fail-closed (#49)"
                        .to_owned(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// `word` no início de `text` como token inteiro (o caractere seguinte
/// não é de identificador); devolve o resto.
fn strip_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(word)?;
    if rest
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(rest)
}

/// Tokens simples da fonte já limpa: identificadores, `#`, `##`, `??`,
/// escapes `\u`/`\U` e `""` (marca de string); o resto é separador.
/// Cada item traz o resto do texto após o token.
fn tokens(code: &str) -> Vec<(&str, &str)> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b'#' if bytes.get(i + 1) == Some(&b'#') => i += 2,
            b'?' if bytes.get(i + 1) == Some(&b'?') => i += 2,
            b'#' => i += 1,
            b'\\' if matches!(bytes.get(i + 1), Some(b'u' | b'U')) => i += 2,
            b'"' if bytes.get(i + 1) == Some(&b'"') => i += 2,
            b if b.is_ascii_alphabetic() || b == b'_' => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            _ => {
                i += 1;
                continue;
            }
        }
        out.push((&code[start..i], &code[i..]));
    }
    out
}

/// Remove splices de linha e substitui comentários e literais de
/// string/char por espaço (string vira `""`), preservando newlines.
/// Comentário de bloco ou string não terminados são erro
/// (`SHADER_PROVENANCE_INVALID`): fail-closed.
fn strip_comments_and_literals(source: &str) -> Result<String, ShaderDiagnostic> {
    let spliced = source.replace("\\\r\n", "").replace("\\\n", "");
    let chars: Vec<char> = spliced.chars().collect();
    let mut out = String::with_capacity(spliced.len());
    let mut i = 0;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1)) {
            ('/', Some('/')) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                out.push(' ');
            }
            ('/', Some('*')) => {
                let start = i;
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    if chars[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                if i + 1 >= chars.len() {
                    let _ = start;
                    return Err(diag(
                        "SHADER_PROVENANCE_INVALID",
                        "comentário de bloco não terminado: fonte não tokenizável, recusada fail-closed (#49)"
                            .to_owned(),
                    ));
                }
                i += 2;
                out.push(' ');
            }
            ('"', _) => {
                i += 1;
                loop {
                    match chars.get(i) {
                        None | Some('\n') => {
                            return Err(diag(
                                "SHADER_PROVENANCE_INVALID",
                                "string não terminada: fonte não tokenizável, recusada fail-closed (#49)"
                                    .to_owned(),
                            ));
                        }
                        Some('\\') => i += 2,
                        Some('"') => {
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                out.push_str("\"\"");
            }
            ('\'', _) => {
                // Literal de char curto ('a', '\n'); apóstrofo sem fecho
                // próximo é separador comum, não erro.
                let mut j = i + 1;
                if chars.get(j) == Some(&'\\') {
                    j += 2;
                } else if chars.get(j).is_some_and(|c| *c != '\n' && *c != '\'') {
                    j += 1;
                }
                if chars.get(j) == Some(&'\'') {
                    i = j + 1;
                    out.push(' ');
                } else {
                    out.push('\'');
                    i += 1;
                }
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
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
    /// Teto estourado; o detalhe diz se a árvore de processos foi
    /// encerrada e confirmada ou se essa garantia falhou (e por quê) —
    /// nunca declara encerrado o que não foi confirmado.
    Timeout(String),
}

/// Caminhos absolutos aceitos para o utilitário `kill` (nunca PATH:
/// quem controla o PATH não pode trocar o sinalizador da árvore).
const KILL_CANDIDATES: [&str; 2] = ["/bin/kill", "/usr/bin/kill"];

/// Primeiro candidato existente, na ordem de preferência. Função pura
/// (existência injetada) para o caminho de falha ser testável sem
/// depender do sistema de arquivos real.
fn pick_kill<'a>(candidates: &'a [&'a str], exists: impl Fn(&Path) -> bool) -> Option<&'a Path> {
    candidates
        .iter()
        .map(Path::new)
        .find(|candidate| exists(candidate))
}

/// Resultado de tentar encerrar a árvore de processos.
enum TreeKill {
    /// Grupo sinalizado e morte confirmada: a verificação retornou
    /// grupo inexistente (ESRCH), não apenas "algo falhou".
    Confirmed,
    /// Garantia não cumprida/confirmada; o detalhe vai no diagnóstico.
    Unconfirmed(String),
}

impl TreeKill {
    fn detail(&self) -> String {
        match self {
            Self::Confirmed => "árvore de processos encerrada e confirmada".to_owned(),
            Self::Unconfirmed(reason) => format!(
                "árvore de processos NÃO confirmada encerrada: {reason}; descendentes podem sobreviver"
            ),
        }
    }
}

/// Estado do grupo de processos segundo `kill -s 0 -- -<pgid>`.
/// Três estados, porque "a verificação falhou" não é "o grupo morreu":
/// só [`GroupProbe::Gone`] autoriza declarar a morte confirmada.
#[cfg(unix)]
enum GroupProbe {
    /// Exit 0: existe processo no grupo.
    Alive,
    /// Grupo inexistente (ESRCH): exit != 0 com "No such process" no
    /// stderr — comportamento real do `kill` do procps, verificado
    /// localmente (vivo: exit 0; inexistente: exit 1 + essa mensagem).
    Gone,
    /// Erro de execução, permissão (EPERM), uso inválido ou saída
    /// inesperada: nada foi provado sobre o grupo. Mensagem de ESRCH
    /// localizada também cai aqui — perde a confirmação, nunca a finge.
    Inconclusive(String),
}

/// Sonda o grupo `pgid` com o utilitário `kill` em `kill`.
#[cfg(unix)]
fn group_probe(kill: &Path, pgid: u32) -> GroupProbe {
    match Command::new(kill)
        .args(["-s", "0", "--", &format!("-{pgid}")])
        .output()
    {
        Ok(out) if out.status.success() => GroupProbe::Alive,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("No such process") {
                GroupProbe::Gone
            } else {
                GroupProbe::Inconclusive(format!(
                    "{} -s 0 no grupo {pgid} retornou {}: {}",
                    kill.display(),
                    out.status,
                    stderr.trim()
                ))
            }
        }
        Err(e) => GroupProbe::Inconclusive(format!(
            "não executou {} para sondar o grupo {pgid}: {e}",
            kill.display()
        )),
    }
}

/// Mata o grupo de processos do filho (Unix) e confirma a morte; nas
/// demais plataformas, ou se o utilitário faltar/falhar, encerra só o
/// processo direto e reporta a garantia como não confirmada. O workspace
/// proíbe `unsafe` e `libc` não é dependência direta, então o sinal ao
/// grupo vai pelo utilitário `kill` em caminho absoluto
/// (`kill -s KILL -- -<pgid>`; o `--` é indispensável — sem ele o `kill`
/// externo interpreta `-<pgid>` como sinal e atinge o próprio grupo).
fn kill_process_tree(child: &mut std::process::Child) -> TreeKill {
    #[cfg(unix)]
    {
        let kill = pick_kill(&KILL_CANDIDATES, |c| c.is_file());
        kill_process_tree_with(child, kill)
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        TreeKill::Unconfirmed("sem grupo de processos nesta plataforma".to_owned())
    }
}

/// Núcleo Unix de [`kill_process_tree`] com o utilitário injetável, para
/// o caminho de falha de execução ser testável. Só confirma a morte
/// quando a sonda retorna [`GroupProbe::Gone`]; sonda inconclusiva é
/// garantia não confirmada, com o motivo no diagnóstico.
#[cfg(unix)]
fn kill_process_tree_with(child: &mut std::process::Child, kill: Option<&Path>) -> TreeKill {
    let pgid = child.id();
    if pgid <= 1 {
        let _ = child.kill();
        return TreeKill::Unconfirmed(format!("pgid inválido ({pgid})"));
    }
    let Some(kill) = kill else {
        let _ = child.kill();
        return TreeKill::Unconfirmed(format!(
            "utilitário kill ausente em {}",
            KILL_CANDIDATES.join(" e ")
        ));
    };
    // Envio do SIGKILL ao grupo. Falha aqui não decide nada sozinha:
    // quem decide é a sonda (grupo pode já ter morrido — ESRCH — ou o
    // utilitário pode nem executar, o que a sonda também acusa).
    let sent = match Command::new(kill)
        .args(["-s", "KILL", "--", &format!("-{pgid}")])
        .output()
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "{} -s KILL no grupo {pgid} retornou {}: {}",
            kill.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(format!(
            "não executou {} para sinalizar o grupo {pgid}: {e}",
            kill.display()
        )),
    };
    // Confirma a morte com teto curto. Colhe o filho durante a espera:
    // o líder zumbi não colhido manteria o grupo "vivo" até o wait do
    // chamador.
    let poll = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    loop {
        match group_probe(kill, pgid) {
            GroupProbe::Gone => return TreeKill::Confirmed,
            GroupProbe::Inconclusive(reason) => {
                let _ = child.kill();
                return TreeKill::Unconfirmed(format!(
                    "verificação de morte inconclusiva: {reason}"
                ));
            }
            GroupProbe::Alive => {
                if let Err(reason) = &sent {
                    let _ = child.kill();
                    return TreeKill::Unconfirmed(format!(
                        "sinal não entregue e grupo {pgid} segue vivo: {reason}"
                    ));
                }
                let _ = child.try_wait();
                if elapsed >= Duration::from_secs(1) {
                    return TreeKill::Unconfirmed(format!(
                        "grupo {pgid} ainda vivo 1s após SIGKILL"
                    ));
                }
                std::thread::sleep(poll);
                elapsed += poll;
            }
        }
    }
}

/// Orçamento de bytes acumulados por stream (stdout/stderr) do filho:
/// o teto de tempo limita duração, este limita volume em memória.
const MAX_STREAM_BYTES: usize = 1024 * 1024;

/// Lê `reader` até o fim drenando sempre (sem deadlock de pipe), mas só
/// acumula até `cap` bytes; excedente é descartado e um marcador de
/// truncamento é anexado ao final.
fn read_capped(reader: &mut impl Read, cap: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let room = cap.saturating_sub(buf.len());
                if n > room {
                    buf.extend_from_slice(&chunk[..room]);
                    truncated = true;
                } else {
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            Err(_) => break,
        }
    }
    if truncated {
        buf.extend_from_slice(
            format!("\n[saída truncada: orçamento de {cap} bytes por stream excedido]").as_bytes(),
        );
    }
    buf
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
/// Espera planejada antes de retentar spawn após ETXTBSY: só agenda
/// espera se ela termina estritamente antes do deadline. Backoff maior
/// ou igual ao restante é `None` (erro definitivo) — dormir o restante
/// inteiro só acordaria no limite. Função pura para o teto da espera
/// *planejada* ser provado sem depender de relógio de parede
/// (sleep/escalonamento sob contenção estouram qualquer margem fixa).
/// Não é garantia absoluta de nascimento antes do deadline: preempção
/// entre a conferência e a syscall de spawn é janela que userspace não
/// fecha (ver `spawn_with_etxtbsy_retry`).
fn etxtbsy_retry_wait(backoff: Duration, remaining: Duration) -> Option<Duration> {
    if backoff < remaining {
        Some(backoff)
    } else {
        None
    }
}

/// Deadline de spawn atingido (limite exato conta como esgotado).
/// Conferido antes de cada retry e de novo logo após um retry que
/// spawnou: overshoot de `sleep`, o tempo da tentativa anterior ou
/// preempção entre a conferência e a syscall podem cruzar o limite.
/// Best-effort por construção — não existe, em userspace, forma de
/// impedir atomicamente que a syscall comece após o deadline se a
/// thread for preemptida na janela entre conferir e spawnar.
fn spawn_deadline_reached(deadline: std::time::Instant, now: std::time::Instant) -> bool {
    now >= deadline
}

/// Loop de spawn com retry só para ETXTBSY (os error 26, Unix), dentro
/// de `budget` a partir de `start`. Deadline **best-effort**, sem
/// promessa absoluta: a espera planejada termina antes do limite e o
/// limite é reconferido antes de cada retry, mas preempção entre essa
/// conferência e a syscall pode fazer um retry começar depois do
/// deadline — janela impossível de fechar em userspace. O que dá para
/// garantir é o efeito observável: retry que só conseguiu spawnar com
/// o orçamento já esgotado é descartado via `discard` (no chamador:
/// árvore morta e colhida) e o erro ETXTBSY anterior é o resultado —
/// nenhum processo de retry tardio segue rodando nem produz saída
/// aceita. Ele pode, porém, ter existido brevemente antes do descarte;
/// quem precisa de garantia absoluta de não-execução não a tem aqui.
/// A primeira tentativa não é barrada pelo deadline (orçamento zero
/// ainda tenta uma vez, como antes); o teto governa os retries.
fn spawn_with_etxtbsy_retry<T>(
    start: std::time::Instant,
    budget: Duration,
    mut attempt: impl FnMut() -> std::io::Result<T>,
    mut discard: impl FnMut(T),
) -> Result<T, RunError> {
    let deadline = start + budget;
    let mut backoff = Duration::from_millis(5);
    let mut last_etxtbsy: Option<std::io::Error> = None;
    loop {
        if spawn_deadline_reached(deadline, std::time::Instant::now()) {
            if let Some(e) = last_etxtbsy.take() {
                return Err(RunError::Spawn(e));
            }
        }
        match attempt() {
            Ok(value) => {
                // Retry que nasceu com o orçamento esgotado (preempção
                // na janela conferência→syscall): descarta e devolve o
                // ETXTBSY anterior em vez de aceitar o processo tardio.
                if spawn_deadline_reached(deadline, std::time::Instant::now()) {
                    if let Some(e) = last_etxtbsy.take() {
                        discard(value);
                        return Err(RunError::Spawn(e));
                    }
                }
                return Ok(value);
            }
            Err(e) if cfg!(unix) && e.raw_os_error() == Some(26) => {
                // Deadline monotônico: o tempo de cada tentativa conta
                // e a espera planejada nunca passa do restante.
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let Some(wait) = etxtbsy_retry_wait(backoff, remaining) else {
                    return Err(RunError::Spawn(e));
                };
                std::thread::sleep(wait);
                backoff = (backoff * 2).min(Duration::from_millis(100));
                last_etxtbsy = Some(e);
            }
            Err(e) => return Err(RunError::Spawn(e)),
        }
    }
}

fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<ProcOutput, RunError> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    // ETXTBSY (os error 26) é transitório por construção: o executável
    // está aberto para escrita em algum processo — em testes paralelos,
    // um `fork` de outra thread herda o fd de escrita do fake recém
    // criado e o `exec` falha até o filho fechar os descritores. Retry
    // curto dentro do teto da chamada, em vez de diagnóstico definitivo
    // por uma janela de milissegundos. O deadline do retry é
    // best-effort (preempção conferência→syscall não é fechável em
    // userspace); retry que spawnar já com o orçamento esgotado é
    // morto/colhido e o ETXTBSY anterior é o resultado — ver
    // `spawn_with_etxtbsy_retry` para o limite exato da garantia.
    let spawn_budget = timeout.min(Duration::from_secs(2));
    let spawn_start = std::time::Instant::now();
    let grace = Duration::from_secs(2);
    let mut child = spawn_with_etxtbsy_retry(
        spawn_start,
        spawn_budget,
        || {
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        },
        |mut late| {
            let _ = kill_process_tree(&mut late);
            wait_bounded(&mut late, grace);
        },
    )?;
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    std::thread::spawn(move || {
        let buf = out_pipe
            .as_mut()
            .map_or_else(Vec::new, |pipe| read_capped(pipe, MAX_STREAM_BYTES));
        let _ = out_tx.send(buf);
    });
    std::thread::spawn(move || {
        let buf = err_pipe
            .as_mut()
            .map_or_else(Vec::new, |pipe| read_capped(pipe, MAX_STREAM_BYTES));
        let _ = err_tx.send(buf);
    });
    // `grace` (acima): folga para colher pipes após matar a árvore /
    // após o filho sair com descendente segurando o pipe — limitada,
    // nunca join sem teto.
    let poll = Duration::from_millis(5);
    // O retry de spawn consome do mesmo teto da chamada.
    let mut elapsed = spawn_start.elapsed();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if elapsed >= timeout {
                    let tree = kill_process_tree(&mut child);
                    wait_bounded(&mut child, grace);
                    let _ = recv_bounded(&out_rx, grace);
                    let _ = recv_bounded(&err_rx, grace);
                    return Err(RunError::Timeout(tree.detail()));
                }
                std::thread::sleep(poll);
                elapsed += poll;
            }
            Err(e) => {
                let tree = kill_process_tree(&mut child);
                wait_bounded(&mut child, grace);
                let _ = recv_bounded(&out_rx, grace);
                let _ = recv_bounded(&err_rx, grace);
                return Err(RunError::Spawn(std::io::Error::new(
                    e.kind(),
                    format!("{e}; {}", tree.detail()),
                )));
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
            let tree = kill_process_tree(&mut child);
            let out = out.or_else(|| recv_bounded(&out_rx, grace));
            let err = err.or_else(|| recv_bounded(&err_rx, grace));
            match (out, err) {
                (Some(out), Some(err)) => (out, err),
                _ => return Err(RunError::Timeout(tree.detail())),
            }
        }
    };
    Ok(ProcOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}

/// Orçamento de tempo único de uma chamada de compilação: deadline
/// absoluto monotônico criado na entrada; cada etapa (conferência de
/// identidade, compilação) recebe só o restante recalculado. Sem isso,
/// verify + compile poderiam somar até 2× o teto pedido (#92).
struct Budget {
    end: std::time::Instant,
    total: Duration,
}

impl Budget {
    fn new(total: Duration) -> Self {
        Self {
            end: std::time::Instant::now() + total,
            total,
        }
    }

    fn remaining(&self) -> Duration {
        self.end
            .saturating_duration_since(std::time::Instant::now())
    }

    /// Restante para a próxima etapa, ou diagnóstico de timeout se o
    /// orçamento já acabou — etapa nenhuma nasce com teto renovado.
    fn remaining_or_timeout(&self, etapa: &str) -> Result<Duration, ShaderDiagnostic> {
        let remaining = self.remaining();
        if remaining.is_zero() {
            Err(diag(
                "SHADER_COMPILE_TIMEOUT",
                format!(
                    "orçamento global de {:?} esgotado antes de {etapa}",
                    self.total
                ),
            ))
        } else {
            Ok(remaining)
        }
    }
}

/// Diagnóstico de falha ao executar o `slangc`, separando ausência de
/// falta de permissão e de falha de execução genérica: quem opera
/// corrige cada uma de um jeito (instalar, `chmod`, investigar o SO).
fn spawn_diag(e: &std::io::Error) -> ShaderDiagnostic {
    match e.kind() {
        std::io::ErrorKind::NotFound => diag(
            "SHADER_TOOLCHAIN_MISSING",
            format!("slangc {SLANG_VERSION} não encontrado: {e}"),
        ),
        std::io::ErrorKind::PermissionDenied => diag(
            "SHADER_TOOLCHAIN_NOT_EXECUTABLE",
            format!("slangc {SLANG_VERSION} existe mas sem permissão de execução: {e}"),
        ),
        _ => diag(
            "SHADER_TOOLCHAIN_SPAWN_FAILED",
            format!("falha ao executar slangc {SLANG_VERSION}: {e}"),
        ),
    }
}

/// Confere a identidade do executável em `path`, sem cache: lê o binário,
/// calcula o SHA-256 (confrontando `expected_sha256` quando dado, antes de
/// executar qualquer coisa) e roda `-version` com `timeout`, exigindo
/// saída exatamente igual a [`SLANG_VERSION`] (após aparar espaços das
/// bordas; conter a versão pinada como substring não basta).
///
/// # Errors
/// `SHADER_TOOLCHAIN_MISSING` ausente, `SHADER_TOOLCHAIN_NOT_EXECUTABLE`
/// sem permissão, `SHADER_TOOLCHAIN_SPAWN_FAILED` em outra falha de
/// execução, `SHADER_TOOLCHAIN_CHECKSUM`
/// com hash divergente, `SHADER_TOOLCHAIN_VERSION` com versão errada,
/// `SHADER_COMPILE_TIMEOUT` se `-version` estourar o teto, `SHADER_IO`.
pub fn verify_toolchain_at(
    path: &Path,
    expected_sha256: Option<&str>,
    timeout: Duration,
) -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let resolved = resolve_path(path);
    let bytes = std::fs::read(&resolved).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => spawn_diag(&e),
        std::io::ErrorKind::PermissionDenied => diag(
            "SHADER_TOOLCHAIN_NOT_EXECUTABLE",
            format!(
                "slangc em {} sem permissão de leitura/execução: {e}",
                resolved.display()
            ),
        ),
        _ => diag("SHADER_IO", e.to_string()),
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
            RunError::Spawn(e) => spawn_diag(&e),
            RunError::Timeout(detail) => diag(
                "SHADER_COMPILE_TIMEOUT",
                format!("slangc -version excedeu {timeout:?}; {detail}"),
            ),
        },
    )?;
    let reported = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    if reported != SLANG_VERSION {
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
///
/// O mutex do cache nunca é segurado durante a verificação externa
/// (leitura/execução do binário): a consulta acontece sob lock, o lock é
/// liberado para verificar e readquirido só para inserir o resultado.
/// Chamadas concorrentes com cache frio podem verificar em duplicidade —
/// aceitável —, mas nenhuma espera sem deadline atrás da verificação de
/// outra: cada uma obedece ao próprio `timeout`.
fn verify_cached(
    path: &Path,
    expected_sha256: Option<&str>,
    timeout: Duration,
) -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let resolved = resolve_path(path);
    let expected = normalize_expected(expected_sha256);
    let current_sha256 = std::fs::read(&resolved).ok().map(|b| sha256_hex(&b));
    {
        let cache = identity_cache()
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
    }
    // Lock liberado: a verificação externa roda sem bloquear outras
    // chamadas, que consultam o cache e verificam por conta própria.
    let result = verify_toolchain_at(&resolved, expected.as_deref(), timeout);
    let content_sha256 = match &result {
        Ok(identity) => Some(identity.sha256.clone()),
        Err(_) => current_sha256,
    };
    identity_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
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
    verify_toolchain_with_timeout(COMPILE_TIMEOUT)
}

/// Como [`verify_toolchain`], com teto explícito para a conferência de
/// identidade (o `-version`); quem chama com deadline menor que
/// [`COMPILE_TIMEOUT`] não fica preso ao teto padrão só para conferir a
/// toolchain (fatia 1 da #91).
///
/// # Errors
/// Mesmos códigos de [`verify_toolchain_at`].
pub fn verify_toolchain_with_timeout(
    timeout: Duration,
) -> Result<ToolchainIdentity, ShaderDiagnostic> {
    let expected = std::env::var("SLANGC_SHA256")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    verify_cached(&resolve_slangc(), expected.as_deref(), timeout)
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
/// Teto de bytes de um único arquivo incluído lido na travessia. Fonte
/// Slang legítima é texto de KBs; 2 MiB é folga ampla sem virar vetor de
/// memória.
const MAX_INCLUDE_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Orçamento agregado de bytes lidos numa travessia transitiva inteira
/// (arquivos distintos; repetido via `visited` não relê nem recobra).
const MAX_INCLUDE_TOTAL_BYTES: u64 = 8 * 1024 * 1024;

/// Lê um arquivo incluído com orçamento: lê no máximo
/// `min(teto por arquivo, orçamento restante) + 1` bytes via
/// `Read::take`, então arquivo gigante é recusado sem ser lido inteiro.
/// Devolve o texto e os bytes cobrados do orçamento agregado.
fn read_include_bounded(
    real: &Path,
    line: &str,
    budget_remaining: u64,
) -> Result<(String, u64), ShaderDiagnostic> {
    let limit = MAX_INCLUDE_FILE_BYTES.min(budget_remaining);
    let file = std::fs::File::open(real)
        .map_err(|e| include_forbidden(&format!("#include ilegível {}: {e}", real.display())))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| include_forbidden(&format!("#include ilegível {}: {e}", real.display())))?;
    if bytes.len() as u64 > limit {
        return Err(include_forbidden(&format!(
            "#include excede orçamento de bytes (por arquivo {MAX_INCLUDE_FILE_BYTES}, agregado {MAX_INCLUDE_TOTAL_BYTES}): {}",
            line.trim()
        )));
    }
    let charged = bytes.len() as u64;
    let text = String::from_utf8(bytes)
        .map_err(|e| include_forbidden(&format!("#include ilegível {}: {e}", real.display())))?;
    Ok((text, charged))
}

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
/// canônicos) impede ciclo de travar a validação; profundidade, número
/// de arquivos e bytes (por arquivo e no agregado) têm teto
/// ([`MAX_INCLUDE_DEPTH`]/[`MAX_INCLUDE_FILES`]/
/// [`MAX_INCLUDE_FILE_BYTES`]/[`MAX_INCLUDE_TOTAL_BYTES`]).
fn validate_includes_in(
    source: &str,
    dir: &Path,
    canonical_root: &Path,
    depth: usize,
    visited: &mut BTreeSet<PathBuf>,
    budget_remaining: &mut u64,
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
            let (nested, charged) = read_include_bounded(&real, line, *budget_remaining)?;
            *budget_remaining -= charged;
            let nested_dir = real.parent().unwrap_or(canonical_root).to_path_buf();
            validate_includes_in(
                &nested,
                &nested_dir,
                canonical_root,
                depth + 1,
                visited,
                budget_remaining,
            )?;
        }
    }
    Ok(())
}

/// Valida os `#include` da fonte contra a raiz permitida,
/// transitivamente. Só a diretiva exata `include` conta.
fn validate_includes(source: &str, root: &Path) -> Result<(), ShaderDiagnostic> {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut visited = BTreeSet::new();
    let mut budget_remaining = MAX_INCLUDE_TOTAL_BYTES;
    validate_includes_in(
        source,
        &canonical_root,
        &canonical_root,
        0,
        &mut visited,
        &mut budget_remaining,
    )
}

/// Lê saída do compilador com teto explícito: tamanho conferido por
/// metadados antes de ler e leitura limitada a `cap + 1` bytes (arquivo
/// que crescer entre a conferência e a leitura continua limitado).
/// Acima do teto é diagnóstico estruturado `code`, nunca truncamento
/// silencioso nem alocação sem limite.
fn read_output_capped(
    path: &Path,
    cap: u64,
    code: &'static str,
    label: &str,
) -> Result<Vec<u8>, ShaderDiagnostic> {
    let size = std::fs::metadata(path)
        .map_err(|e| diag("SHADER_IO", format!("{label}: {e}")))?
        .len();
    if size > cap {
        return Err(diag(
            code,
            format!("{label} de {size} bytes excede o teto de {cap} bytes"),
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| diag("SHADER_IO", format!("{label}: {e}")))?;
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| diag("SHADER_IO", format!("{label}: {e}")))?;
    if bytes.len() as u64 > cap {
        return Err(diag(code, format!("{label} excede o teto de {cap} bytes")));
    }
    Ok(bytes)
}

fn compile_verified(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
    toolchain: &ToolchainIdentity,
    budget: &Budget,
) -> Result<CompiledShader, ShaderDiagnostic> {
    std::fs::create_dir_all(work_dir)
        .map_err(|e| diag("SHADER_IO", format!("criar diretório de trabalho: {e}")))?;
    let run_dir = unique_run_dir(work_dir)?;
    validate_includes(source, &run_dir.0)?;
    // Proveniência montada antes de compilar, dos inputs exatos e da
    // toolchain já verificada: include/import não resolvido ou
    // entry/stage inválidos recusam sem executar o compilador, nunca
    // produzem SPIR-V sem identidade completa (#49, fatia 3).
    let provenance = shader_provenance(source, entry, stage, toolchain)?;
    let src = run_dir.0.join(SHADER_SOURCE_NAME);
    let spv = run_dir.0.join("shader.spv");
    let refl = run_dir.0.join("reflection.json");
    std::fs::write(&src, source).map_err(|e| diag("SHADER_IO", e.to_string()))?;
    // Restante recalculado na hora de compilar: o que a conferência de
    // identidade e a preparação consumiram sai do mesmo orçamento.
    let timeout = budget.remaining_or_timeout("compilar")?;
    let output = run_with_timeout(
        Command::new(&toolchain.path)
            .arg(&src)
            .arg("-I")
            .arg(&run_dir.0)
            .args([
                "-target",
                SHADER_TARGET,
                "-entry",
                entry,
                "-stage",
                stage,
                "-o",
            ])
            .arg(&spv)
            .arg("-reflection-json")
            .arg(&refl),
        timeout,
    )
    .map_err(|e| match e {
        RunError::Spawn(e) => spawn_diag(&e),
        RunError::Timeout(detail) => diag(
            "SHADER_COMPILE_TIMEOUT",
            format!("compilação excedeu {timeout:?}; {detail}"),
        ),
    })?;
    if !output.success {
        // Bruto completo preservado (#10, fatia 2): diagnósticos vão em
        // stderr, mas stdout de uma falha nunca é descartado — sozinho
        // ele é a mensagem; junto, é anexado rotulado. Sem saída alguma,
        // a mensagem diz isso em vez de vir vazia. A visão estruturada
        // sai de `ShaderDiagnostic::compiler_diagnostics`.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let (stderr, stdout) = (stderr.trim(), stdout.trim());
        let message = match (stderr.is_empty(), stdout.is_empty()) {
            (false, true) => stderr.to_owned(),
            (true, false) => stdout.to_owned(),
            (false, false) => format!("{stderr}\n[stdout do compilador]\n{stdout}"),
            (true, true) => {
                "slangc falhou sem emitir diagnóstico (stderr e stdout vazios)".to_owned()
            }
        };
        return Err(diag("SHADER_COMPILE_FAILED", message));
    }
    let spirv = read_output_capped(&spv, MAX_SPIRV_BYTES, "SHADER_SPIRV_TOO_LARGE", "SPIR-V")?;
    let reflection_bytes = read_output_capped(
        &refl,
        MAX_REFLECTION_BYTES,
        "SHADER_REFLECTION_TOO_LARGE",
        "reflexão",
    )?;
    let reflection = String::from_utf8(reflection_bytes).map_err(|e| {
        diag(
            "SHADER_REFLECTION_INVALID",
            format!("reflexão não-UTF-8: {e}"),
        )
    })?;
    let bindings = parse_reflection(&reflection)?;
    Ok(CompiledShader {
        spirv_hash: format!("sha256:{}", sha256_hex(&spirv)),
        spirv,
        bindings,
        provenance,
    })
}

/// Compila fonte Slang para SPIR-V com reflexão, usando a toolchain do
/// ambiente (`SLANGC`/PATH, identidade conferida com cache) e teto
/// [`COMPILE_TIMEOUT`].
///
/// # Errors
/// `SHADER_TOOLCHAIN_MISSING`/`SHADER_TOOLCHAIN_NOT_EXECUTABLE`/
/// `SHADER_TOOLCHAIN_SPAWN_FAILED`/`SHADER_TOOLCHAIN_VERSION`/
/// `SHADER_TOOLCHAIN_CHECKSUM` na identidade, `SHADER_INCLUDE_FORBIDDEN`,
/// `SHADER_INCLUDE_UNRESOLVED`/`SHADER_IMPORT_UNRESOLVED` para arquivo
/// externo que a proveniência não capturaria, `SHADER_PROVENANCE_INVALID`
/// para entry/stage vazios, `SHADER_COMPILE_TIMEOUT`,
/// `SHADER_COMPILE_FAILED` com a saída do
/// compilador, `SHADER_SPIRV_TOO_LARGE`/`SHADER_REFLECTION_TOO_LARGE`
/// acima dos tetos de saída, `SHADER_MULTIPLE_DESCRIPTOR_SETS`,
/// `SHADER_REFLECTION_INVALID` se o JSON não parsear, `SHADER_IO`.
pub fn compile(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
) -> Result<CompiledShader, ShaderDiagnostic> {
    compile_with_timeout(source, entry, stage, work_dir, COMPILE_TIMEOUT)
}

/// Como [`compile`], mas com teto explícito como orçamento global único:
/// conferência de identidade e compilação dividem o mesmo deadline
/// absoluto, e a compilação recebe só o restante recalculado. É a API
/// mínima que o `shader_check`
/// do MCP (composition root, fatia 1 da #91) usa para repassar o deadline
/// da chamada (`min(timeout_ms, 30 s)`) sem resolver `SLANGC`/PATH por
/// fora nem afrouxar a identidade (`SLANGC_SHA256` continua valendo).
///
/// # Errors
/// Mesmos códigos de [`compile`].
pub fn compile_with_timeout(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
    timeout: Duration,
) -> Result<CompiledShader, ShaderDiagnostic> {
    let budget = Budget::new(timeout);
    let identity =
        verify_toolchain_with_timeout(budget.remaining_or_timeout("conferir a toolchain")?)?;
    compile_verified(source, entry, stage, work_dir, &identity, &budget)
}

/// Como [`compile`], mas com executável e teto explícitos (sem ler o
/// ambiente; identidade conferida com o mesmo cache por caminho, sem
/// `SLANGC_SHA256`). O teto é orçamento global único, como em
/// [`compile_with_timeout`].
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
    let budget = Budget::new(timeout);
    let identity = verify_cached(
        slangc_path,
        None,
        budget.remaining_or_timeout("conferir a toolchain")?,
    )?;
    compile_verified(source, entry, stage, work_dir, &identity, &budget)
}

/// Versão do formato de entrada do [`ShaderCache`] em disco. Entrada
/// com outra versão nunca é servida: conta como inválida, recompila e
/// é sobrescrita no formato atual.
pub const SHADER_CACHE_FORMAT_VERSION: u32 = 1;

/// Magic no início de cada entrada do cache (identifica o formato
/// antes de qualquer parse; divergência é entrada inválida).
const CACHE_MAGIC: &[u8] = b"engine-shader-cache-v1\n";
/// Teto do cabeçalho JSON da entrada. Os bindings vêm da reflexão, já
/// limitada a [`MAX_REFLECTION_BYTES`]; o cabeçalho (proveniência +
/// bindings + hashes) cabe no mesmo teto com folga, e entrada acima
/// dele é inválida sem parse nem alocação proporcional ao declarado.
const MAX_CACHE_HEADER_BYTES: u64 = MAX_REFLECTION_BYTES;
/// Sufixo do arquivo de entrada: `<artifact_hash hex>.shader-cache`.
const CACHE_ENTRY_SUFFIX: &str = ".shader-cache";

/// Resultado de uma compilação via [`ShaderCache`].
#[derive(Debug, Clone)]
pub struct CachedShader {
    /// Shader compilado (lido da entrada validada em caso de hit).
    pub shader: CompiledShader,
    /// `true` se a identidade já estava no cache e o `slangc` não foi
    /// executado para compilar (a identidade da toolchain continua
    /// conferida: é ela que compõe a chave).
    pub cache_hit: bool,
    /// Falha ao gravar a entrada após um miss, quando houve. O shader
    /// retornado é o recém-compilado e está correto; o que falhou foi
    /// só persistir para o próximo hit. Nunca é silencioso: quem chama
    /// decide se cache que não grava é erro do seu fluxo.
    pub cache_store_error: Option<ShaderDiagnostic>,
}

/// Estatísticas do [`ShaderCache`] neste processo. Entradas em disco
/// não são contadas: o diretório pode ser compartilhado ou pré-existir,
/// e contar exigiria varredura sujeita a corrida — hits/misses/
/// inválidas são o observável honesto desta instância.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShaderCacheStats {
    /// Compilações servidas do cache, sem executar o `slangc`.
    pub hits: u64,
    /// Compilações que executaram o `slangc` (inclui as que falharam:
    /// falha nunca é cacheada, mas o miss aconteceu).
    pub misses: u64,
    /// Entradas encontradas mas recusadas na validação integral
    /// (corrompidas, divergentes, ilegíveis ou symlink): nunca
    /// servidas, sempre recompiladas e sobrescritas.
    pub invalid_entries: u64,
}

/// Cache de shaders compilados em disco, endereçado pelo
/// `artifact_hash` do contrato de artefatos (#49) — fatia 2 parcial
/// da #10.
///
/// Por que disco, e não memória: compilar é executar um subprocesso e
/// os consumidores (MCP, render) são processos distintos entre
/// chamadas; um cache em memória morreria com o processo e não
/// evitaria a recompilação que importa. O custo de um hit é ler e
/// hashear o SPIR-V (KBs típicos, teto [`MAX_SPIRV_BYTES`]), ordens de
/// grandeza abaixo de spawnar o `slangc`.
///
/// Semântica:
/// - A chave é a identidade completa: fonte, entry, stage, target e
///   toolchain (versão pinada + checksum do executável verificado).
///   Mudar qualquer componente muda o `artifact_hash` e força
///   recompilação — invalidação por construção, sem TTL; e sem
///   `slangc` presente e verificado não há hit, porque a chave inclui
///   o checksum do executável. Entradas de
///   identidades antigas ficam órfãs no diretório (nunca servidas para
///   outra chave); limpeza/evicção é do dono do diretório, fora desta
///   fatia.
/// - Fail-closed: uma entrada só vira hit após validação integral —
///   magic/versão do formato, tetos de cabeçalho e SPIR-V, proveniência
///   idêntica à pedida e validável pelo contrato, `spirv_hash`
///   conferindo com os bytes, bindings ordenados por slot e digest da
///   entrada cobrindo proveniência/SPIR-V/bindings. Qualquer
///   divergência (corrupção, escrita rasgada, entrada de outro shader,
///   symlink no lugar do arquivo) recusa a entrada, recompila e
///   sobrescreve — artefato sem proveniência conferida nunca é
///   servido. O digest detecta corrupção; ele não autentica emissor
///   (quem escreve no diretório pode forjar entrada consistente — o
///   diretório é do dono do processo, como o `work_dir`).
/// - Escrita atômica por entrada: temporário único no mesmo diretório
///   (`create_new`, nunca segue symlink plantado) + `rename` sobre o
///   destino; leitor concorrente vê a entrada velha ou a nova,
///   inteiras. Sem `fsync`: crash pode perder a entrada recém-gravada,
///   e a validação integral recusa qualquer resíduo rasgado.
/// - Falha ao gravar não invalida a compilação: o shader correto é
///   retornado com [`CachedShader::cache_store_error`] preenchido.
/// - Determinístico: mesmos inputs ⇒ mesma chave, mesmos bytes de
///   entrada (cabeçalho JSON canônico + SPIR-V), mesmo resultado.
#[derive(Debug)]
pub struct ShaderCache {
    dir: PathBuf,
    hits: u64,
    misses: u64,
    invalid_entries: u64,
}

impl ShaderCache {
    /// Cache sobre `dir` (criado preguiçosamente na primeira gravação;
    /// consultar diretório inexistente é miss). O diretório é do dono
    /// do processo: esta fatia não escolhe caminho padrão nem limpa
    /// entradas antigas.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            hits: 0,
            misses: 0,
            invalid_entries: 0,
        }
    }

    /// Diretório das entradas.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Hits, misses e entradas inválidas recusadas neste processo.
    pub fn stats(&self) -> ShaderCacheStats {
        ShaderCacheStats {
            hits: self.hits,
            misses: self.misses,
            invalid_entries: self.invalid_entries,
        }
    }

    /// Como [`compile`], reutilizando o cache quando a identidade já
    /// foi compilada.
    ///
    /// # Errors
    /// Mesmos códigos de [`compile`]. Falha de gravação do cache não é
    /// erro desta chamada: vem em [`CachedShader::cache_store_error`].
    pub fn compile_cached(
        &mut self,
        source: &str,
        entry: &str,
        stage: &str,
        work_dir: &Path,
    ) -> Result<CachedShader, ShaderDiagnostic> {
        self.compile_cached_with_timeout(source, entry, stage, work_dir, COMPILE_TIMEOUT)
    }

    /// Como [`compile_with_timeout`], reutilizando o cache. O teto é o
    /// mesmo orçamento global único: conferência de identidade,
    /// consulta ao cache e (em miss) compilação dividem o deadline; a
    /// leitura da entrada é I/O local com teto de bytes, conferida
    /// contra o orçamento antes de começar, mas não preemptível no
    /// meio — como as demais leituras de arquivo do pipeline.
    ///
    /// # Errors
    /// Mesmos códigos de [`compile_with_timeout`].
    pub fn compile_cached_with_timeout(
        &mut self,
        source: &str,
        entry: &str,
        stage: &str,
        work_dir: &Path,
        timeout: Duration,
    ) -> Result<CachedShader, ShaderDiagnostic> {
        let budget = Budget::new(timeout);
        let identity =
            verify_toolchain_with_timeout(budget.remaining_or_timeout("conferir a toolchain")?)?;
        self.compile_cached_verified(source, entry, stage, work_dir, &identity, &budget)
    }

    /// Como [`compile_with_toolchain`], reutilizando o cache.
    ///
    /// # Errors
    /// Mesmos códigos de [`compile_with_toolchain`].
    pub fn compile_cached_with_toolchain(
        &mut self,
        source: &str,
        entry: &str,
        stage: &str,
        work_dir: &Path,
        slangc_path: &Path,
        timeout: Duration,
    ) -> Result<CachedShader, ShaderDiagnostic> {
        let budget = Budget::new(timeout);
        let identity = verify_cached(
            slangc_path,
            None,
            budget.remaining_or_timeout("conferir a toolchain")?,
        )?;
        self.compile_cached_verified(source, entry, stage, work_dir, &identity, &budget)
    }

    /// Núcleo com toolchain já verificada: proveniência primeiro
    /// (include/import/entry inválidos recusam antes de consultar o
    /// cache ou compilar), hit só com entrada integralmente validada,
    /// miss compila pelo caminho normal e grava a entrada.
    fn compile_cached_verified(
        &mut self,
        source: &str,
        entry: &str,
        stage: &str,
        work_dir: &Path,
        toolchain: &ToolchainIdentity,
        budget: &Budget,
    ) -> Result<CachedShader, ShaderDiagnostic> {
        let provenance = shader_provenance(source, entry, stage, toolchain)?;
        budget.remaining_or_timeout("consultar o cache de shaders")?;
        let lookup = self.lookup(&provenance);
        if matches!(lookup, CacheLookup::Invalid) {
            self.invalid_entries += 1;
        }
        match lookup {
            CacheLookup::Hit(shader) => {
                self.hits += 1;
                Ok(CachedShader {
                    shader: *shader,
                    cache_hit: true,
                    cache_store_error: None,
                })
            }
            CacheLookup::Miss | CacheLookup::Invalid => {
                self.misses += 1;
                let shader = compile_verified(source, entry, stage, work_dir, toolchain, budget)?;
                let cache_store_error = self.store(&shader).err();
                Ok(CachedShader {
                    shader,
                    cache_hit: false,
                    cache_store_error,
                })
            }
        }
    }

    /// Caminho da entrada para `artifact_hash`, ou `None` se o hash não
    /// está no formato canônico `sha256:<64 hex minúsculo>` — o nome do
    /// arquivo deriva só de hex validado, nunca de texto livre (sem
    /// travessia de caminho pela chave).
    fn entry_path(&self, artifact_hash: &str) -> Option<PathBuf> {
        let hex = artifact_hash.strip_prefix("sha256:")?;
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        Some(self.dir.join(format!("{hex}{CACHE_ENTRY_SUFFIX}")))
    }

    /// Consulta a entrada da identidade pedida. Ausência é miss;
    /// qualquer outra falha (ilegível, symlink, diretório no lugar,
    /// acima dos tetos, validação integral reprovada) é entrada
    /// inválida — nunca hit, nunca erro fatal: recompila e sobrescreve.
    fn lookup(&self, provenance: &ArtifactProvenance) -> CacheLookup {
        let Some(path) = self.entry_path(&provenance.artifact_hash) else {
            return CacheLookup::Invalid;
        };
        // symlink_metadata não segue o link: entrada que é symlink (ou
        // diretório/FIFO/etc.) não é arquivo regular e nunca é servida,
        // mesmo apontando para bytes válidos.
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return CacheLookup::Miss,
            Err(_) => return CacheLookup::Invalid,
        };
        let cap = CACHE_MAGIC.len() as u64 + 8 + MAX_CACHE_HEADER_BYTES + MAX_SPIRV_BYTES;
        if !metadata.is_file() || metadata.len() > cap {
            return CacheLookup::Invalid;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            return CacheLookup::Invalid;
        };
        let mut bytes = Vec::new();
        if file.take(cap + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > cap {
            return CacheLookup::Invalid;
        }
        match decode_cache_entry(&bytes, provenance) {
            Some(shader) => CacheLookup::Hit(Box::new(shader)),
            None => CacheLookup::Invalid,
        }
    }

    /// Grava a entrada do shader compilado: temporário único no mesmo
    /// diretório com `create_new` (symlink plantado no nome temporário
    /// não é seguido; colisão tenta o próximo nonce) e `rename` atômico
    /// sobre o destino, substituindo inclusive entrada inválida ou
    /// symlink. Erro é `SHADER_CACHE_IO` para o chamador decidir; o
    /// temporário é removido em qualquer falha.
    fn store(&self, shader: &CompiledShader) -> Result<(), ShaderDiagnostic> {
        let bytes = encode_cache_entry(shader)?;
        let path = self
            .entry_path(&shader.provenance.artifact_hash)
            .ok_or_else(|| {
                cache_io_diag("artifact_hash fora do formato canônico; entrada não gravada")
            })?;
        std::fs::create_dir_all(&self.dir).map_err(|e| {
            cache_io_diag(format!(
                "criar diretório do cache {}: {e}",
                self.dir.display()
            ))
        })?;
        static NONCE: AtomicU64 = AtomicU64::new(0);
        let (temp_path, mut temp_file) = loop {
            let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
            let candidate = self.dir.join(format!(
                ".tmp-{}-{nonce}{CACHE_ENTRY_SUFFIX}",
                std::process::id()
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => break (candidate, file),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(cache_io_diag(format!(
                        "criar temporário do cache {}: {e}",
                        candidate.display()
                    )));
                }
            }
        };
        let written = temp_file.write_all(&bytes);
        drop(temp_file);
        let result = written
            .and_then(|()| std::fs::rename(&temp_path, &path))
            .map_err(|e| cache_io_diag(format!("gravar entrada do cache {}: {e}", path.display())));
        if result.is_err() {
            let _ = std::fs::remove_file(&temp_path);
        }
        result
    }
}

/// Desfecho de uma consulta ao cache: hit validado, ausência, ou
/// entrada presente mas recusada na validação integral.
enum CacheLookup {
    Hit(Box<CompiledShader>),
    Miss,
    Invalid,
}

fn cache_io_diag(message: impl Into<String>) -> ShaderDiagnostic {
    diag("SHADER_CACHE_IO", message)
}

/// Bindings como JSON canônico do cabeçalho/digest: chaves em ordem
/// alfabética, `base_shape` explícito (`null` quando ausente) — mesma
/// serialização na gravação e na conferência do digest.
fn bindings_to_json(bindings: &[Binding]) -> serde_json::Value {
    serde_json::Value::Array(
        bindings
            .iter()
            .map(|binding| {
                serde_json::json!({
                    "base_shape": binding.base_shape,
                    "kind": binding.kind,
                    "name": binding.name,
                    "slot": binding.slot,
                })
            })
            .collect(),
    )
}

/// Digest de integridade da entrada: cobre a identidade
/// (`artifact_hash`, que por sua vez cobre fonte/entry/stage/
/// toolchain), os bytes do SPIR-V e os bindings canônicos. Detecta
/// corrupção em qualquer parte servida; não autentica emissor.
fn cache_entry_digest(artifact_hash: &str, bindings_json: &[u8], spirv: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"engine-shader-cache-entry-v1\0");
    hasher.update(artifact_hash.as_bytes());
    hasher.update(b"\0");
    hasher.update(bindings_json);
    hasher.update(b"\0");
    hasher.update((spirv.len() as u64).to_le_bytes());
    hasher.update(spirv);
    format!("sha256:{:x}", hasher.finalize())
}

/// JSON canônico para os bytes da entrada: objetos com chaves
/// ordenadas recursivamente, independente da feature
/// `serde_json/preserve_order` que a unificação de features do
/// workspace ligar — mesmos inputs ⇒ mesmos bytes em qualquer build.
fn canonical_json(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(object) => {
            let sorted: BTreeMap<String, serde_json::Value> = object
                .into_iter()
                .map(|(key, value)| (key, canonical_json(value)))
                .collect();
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonical_json).collect())
        }
        other => other,
    }
}

/// Serializa a entrada: magic + tamanho do cabeçalho (u64 LE) +
/// cabeçalho JSON canônico (chaves alfabéticas) + SPIR-V cru. Recusa
/// gravar shader inconsistente consigo mesmo (proveniência inválida,
/// `spirv_hash` divergente dos bytes, bindings fora de ordem, SPIR-V
/// ou cabeçalho acima dos tetos): entrada que a leitura recusaria
/// nunca é escrita.
fn encode_cache_entry(shader: &CompiledShader) -> Result<Vec<u8>, ShaderDiagnostic> {
    shader.provenance.validate().map_err(|error| {
        cache_io_diag(format!("proveniência inválida não entra no cache: {error}"))
    })?;
    if shader.spirv.len() as u64 > MAX_SPIRV_BYTES {
        return Err(cache_io_diag(format!(
            "SPIR-V de {} bytes excede o teto de {MAX_SPIRV_BYTES}; entrada não gravada",
            shader.spirv.len()
        )));
    }
    if shader.spirv_hash != format!("sha256:{}", sha256_hex(&shader.spirv)) {
        return Err(cache_io_diag(
            "spirv_hash divergente dos bytes; entrada não gravada",
        ));
    }
    if shader
        .bindings
        .windows(2)
        .any(|pair| pair[0].slot > pair[1].slot)
    {
        return Err(cache_io_diag(
            "bindings fora de ordem por slot; entrada não gravada",
        ));
    }
    let bindings_json = serde_json::to_vec(&bindings_to_json(&shader.bindings))
        .map_err(|e| cache_io_diag(format!("serializar bindings do cache: {e}")))?;
    let provenance_json = serde_json::to_value(&shader.provenance)
        .map_err(|e| cache_io_diag(format!("serializar proveniência do cache: {e}")))?;
    let header = serde_json::json!({
        "bindings": bindings_to_json(&shader.bindings),
        "entry_sha256": cache_entry_digest(
            &shader.provenance.artifact_hash,
            &bindings_json,
            &shader.spirv,
        ),
        "format_version": SHADER_CACHE_FORMAT_VERSION,
        "provenance": provenance_json,
        "spirv_hash": shader.spirv_hash,
        "spirv_len": shader.spirv.len(),
    });
    let header_bytes = serde_json::to_vec(&canonical_json(header))
        .map_err(|e| cache_io_diag(format!("serializar cabeçalho do cache: {e}")))?;
    if header_bytes.len() as u64 > MAX_CACHE_HEADER_BYTES {
        return Err(cache_io_diag(format!(
            "cabeçalho do cache de {} bytes excede o teto de {MAX_CACHE_HEADER_BYTES}; entrada não gravada",
            header_bytes.len()
        )));
    }
    let mut out =
        Vec::with_capacity(CACHE_MAGIC.len() + 8 + header_bytes.len() + shader.spirv.len());
    out.extend_from_slice(CACHE_MAGIC);
    out.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&shader.spirv);
    Ok(out)
}

/// Valida integralmente uma entrada lida contra a identidade pedida.
/// `None` para qualquer divergência — formato, tetos, campos
/// desconhecidos/ausentes, proveniência diferente da pedida ou
/// inválida, `spirv_hash`/digest divergentes, bindings malformados ou
/// fora de ordem, bytes sobrando/faltando. Nunca serve parcial.
fn decode_cache_entry(bytes: &[u8], expected: &ArtifactProvenance) -> Option<CompiledShader> {
    let rest = bytes.strip_prefix(CACHE_MAGIC)?;
    let (header_len_bytes, rest) = rest.split_first_chunk::<8>()?;
    let header_len = u64::from_le_bytes(*header_len_bytes);
    if header_len > MAX_CACHE_HEADER_BYTES {
        return None;
    }
    let header_len = usize::try_from(header_len).ok()?;
    if rest.len() < header_len {
        return None;
    }
    let (header_bytes, spirv) = rest.split_at(header_len);
    if spirv.len() as u64 > MAX_SPIRV_BYTES {
        return None;
    }
    let header: serde_json::Value = serde_json::from_slice(header_bytes).ok()?;
    let object = header.as_object()?;
    let expected_keys: BTreeSet<&str> = [
        "bindings",
        "entry_sha256",
        "format_version",
        "provenance",
        "spirv_hash",
        "spirv_len",
    ]
    .into_iter()
    .collect();
    if object.keys().map(String::as_str).collect::<BTreeSet<_>>() != expected_keys {
        return None;
    }
    if object.get("format_version")?.as_u64() != Some(u64::from(SHADER_CACHE_FORMAT_VERSION)) {
        return None;
    }
    if object.get("spirv_len")?.as_u64() != Some(spirv.len() as u64) {
        return None;
    }
    let provenance_bytes = serde_json::to_vec(object.get("provenance")?).ok()?;
    let provenance = ArtifactProvenance::from_json(&provenance_bytes).ok()?;
    // Divergente da identidade pedida nunca é servida, mesmo íntegra
    // (ex.: entrada de outro shader copiada sobre este nome).
    if &provenance != expected {
        return None;
    }
    let spirv_hash = object.get("spirv_hash")?.as_str()?;
    if spirv_hash != format!("sha256:{}", sha256_hex(spirv)) {
        return None;
    }
    let bindings = parse_cached_bindings(object.get("bindings")?)?;
    let bindings_json = serde_json::to_vec(&bindings_to_json(&bindings)).ok()?;
    let entry_sha256 = object.get("entry_sha256")?.as_str()?;
    if entry_sha256 != cache_entry_digest(&provenance.artifact_hash, &bindings_json, spirv) {
        return None;
    }
    Some(CompiledShader {
        spirv: spirv.to_vec(),
        spirv_hash: spirv_hash.to_owned(),
        bindings,
        provenance,
    })
}

/// Bindings do cabeçalho, estritos: array de objetos com exatamente
/// `base_shape`/`kind`/`name`/`slot`, tipos exatos e slots em ordem
/// não-decrescente (a ordem que [`parse_reflection`] produz).
fn parse_cached_bindings(value: &serde_json::Value) -> Option<Vec<Binding>> {
    let items = value.as_array()?;
    let mut bindings = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object()?;
        let expected_keys: BTreeSet<&str> =
            ["base_shape", "kind", "name", "slot"].into_iter().collect();
        if object.keys().map(String::as_str).collect::<BTreeSet<_>>() != expected_keys {
            return None;
        }
        let base_shape = match object.get("base_shape")? {
            serde_json::Value::Null => None,
            serde_json::Value::String(shape) => Some(shape.clone()),
            _ => return None,
        };
        bindings.push(Binding {
            name: object.get("name")?.as_str()?.to_owned(),
            slot: object.get("slot")?.as_u64()?,
            kind: object.get("kind")?.as_str()?.to_owned(),
            base_shape,
        });
    }
    if bindings.windows(2).any(|pair| pair[0].slot > pair[1].slot) {
        return None;
    }
    Some(bindings)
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
        // `baseShape` presente mas não-string é reflexão inesperada, não
        // ausência: recusar em vez de fingir que a forma é desconhecida.
        let base_shape = match param.pointer("/type/baseShape") {
            None => None,
            Some(shape) => Some(
                shape
                    .as_str()
                    .ok_or_else(|| diag("SHADER_REFLECTION_INVALID", "type.baseShape não textual"))?
                    .to_owned(),
            ),
        };
        bindings.push(Binding {
            name: name.to_owned(),
            slot,
            kind,
            base_shape,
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
        compile_with_toolchain, etxtbsy_retry_wait, parse_reflection, pick_kill, read_capped,
        read_output_capped, resolve_path, run_with_timeout, sha256_hex, shader_provenance,
        spawn_deadline_reached, spawn_diag, spawn_with_etxtbsy_retry, unique_run_dir,
        validate_bindings, validate_includes, verify_cached, verify_tarball_sha256, wait_bounded,
        Binding, Budget, RunError, ToolchainIdentity, KILL_CANDIDATES, MAX_INCLUDE_FILE_BYTES,
        MAX_INCLUDE_TOTAL_BYTES, MAX_REFLECTION_BYTES, MAX_SPIRV_BYTES, SLANG_TARBALL_SHA256,
        SLANG_VERSION,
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
    fn reflection_base_shape_parsed_and_non_textual_refused() {
        // #91: kind `resource` só distingue textura de storage buffer pelo
        // `baseShape`; ele precisa atravessar a reflexão intacto.
        let json = r#"{"parameters":[
            {"name":"tex","binding":{"index":1},"type":{"kind":"resource","baseShape":"texture2D"}},
            {"name":"params","binding":{"index":0},"type":{"kind":"constantBuffer"}}]}"#;
        let bindings = parse_reflection(json);
        assert!(bindings.is_ok());
        if let Ok(bindings) = bindings {
            assert_eq!(bindings[0].base_shape, None);
            assert_eq!(bindings[1].base_shape.as_deref(), Some("texture2D"));
        }
        let invalid = r#"{"parameters":[{"name":"tex","binding":{"index":0},"type":{"kind":"resource","baseShape":2}}]}"#;
        let err = parse_reflection(invalid);
        assert!(matches!(err, Err(e) if e.code == "SHADER_REFLECTION_INVALID"));
    }

    #[test]
    fn binding_validation_names_mismatch() {
        let bindings = vec![Binding {
            name: "params".into(),
            slot: 0,
            kind: "constantBuffer".into(),
            base_shape: None,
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

    #[test]
    fn includes_byte_budget_per_file_and_aggregate() {
        let root =
            std::env::temp_dir().join(format!("engine-shaders-inc-bytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(std::fs::create_dir_all(&root).is_ok());
        // Arquivo gigante (esparso, 64 MiB) acima do teto por arquivo:
        // recusado lendo só teto+1 bytes, sem materializar o arquivo.
        let giant = root.join("giant.slang");
        let file = std::fs::File::create(&giant);
        assert!(file.is_ok());
        if let Ok(file) = file {
            assert!(file.set_len(64 * 1024 * 1024).is_ok());
        }
        let err = validate_includes("#include \"giant.slang\"\n", &root);
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"
                && e.message.contains("orçamento de bytes")),
            "gigante deveria estourar o orçamento: {err:?}"
        );
        // Agregado: arquivos individualmente válidos cuja soma estoura o
        // orçamento total são recusados na travessia.
        let chunk = format!("// {}\n", "x".repeat(1024 * 1024));
        let per_file = (MAX_INCLUDE_FILE_BYTES - 1024) as usize;
        let mut source = String::new();
        let files_needed = (MAX_INCLUDE_TOTAL_BYTES as usize / per_file) + 1;
        for i in 0..files_needed {
            let name = format!("part{i}.slang");
            let mut content = String::new();
            while content.len() < per_file {
                content.push_str(&chunk);
            }
            content.truncate(per_file);
            assert!(std::fs::write(root.join(&name), content).is_ok());
            source.push_str(&format!("#include \"{name}\"\n"));
        }
        let err = validate_includes(&source, &root);
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"
                && e.message.contains("orçamento de bytes")),
            "soma deveria estourar o orçamento agregado: {err:?}"
        );
        // Cadeia válida dentro do orçamento passa (dois arquivos de 1 MiB).
        assert!(std::fs::write(root.join("ok1.slang"), &chunk).is_ok());
        assert!(std::fs::write(
            root.join("ok0.slang"),
            format!("#include \"ok1.slang\"\n{chunk}")
        )
        .is_ok());
        assert!(validate_includes("#include \"ok0.slang\"\n", &root).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn kill_pick_prefers_absolute_candidates_and_reports_absence() {
        // Nenhum candidato existe: None (o chamador reporta a garantia
        // como não confirmada em vez de declarar a árvore morta).
        assert!(pick_kill(&KILL_CANDIDATES, |_| false).is_none());
        // Só o segundo existe: ele é escolhido.
        let picked = pick_kill(&KILL_CANDIDATES, |c| c.ends_with("usr/bin/kill"));
        assert_eq!(picked, Some(std::path::Path::new("/usr/bin/kill")));
        // Ambos existem: o primeiro vence; PATH nunca é consultado.
        let picked = pick_kill(&KILL_CANDIDATES, |_| true);
        assert_eq!(picked, Some(std::path::Path::new("/bin/kill")));
        assert!(KILL_CANDIDATES.iter().all(|c| c.starts_with('/')));
    }

    #[cfg(unix)]
    #[test]
    fn kill_exec_failure_never_confirms_tree_death() {
        use super::{group_probe, kill_process_tree_with, GroupProbe, TreeKill};
        use std::os::unix::process::CommandExt;

        // Filho em grupo próprio, vivo durante todo o teste.
        let spawned = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn();
        assert!(spawned.is_ok(), "sleep deve existir no ambiente de teste");
        if let Ok(mut child) = spawned {
            let pgid = child.id();

            // Utilitário que existe mas não executa (sem permissão +x):
            // envio e verificação falham por erro de execução.
            let dir =
                std::env::temp_dir().join(format!("engine-shaders-kill-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let fake_kill = dir.join("kill");
            assert!(std::fs::write(&fake_kill, b"nao executavel").is_ok());

            // Verificação inconclusiva — nunca "grupo inexistente".
            assert!(
                matches!(group_probe(&fake_kill, pgid), GroupProbe::Inconclusive(_)),
                "falha de execução deve ser inconclusiva"
            );
            // E a árvore não pode ser declarada morta/confirmada.
            match kill_process_tree_with(&mut child, Some(&fake_kill)) {
                TreeKill::Unconfirmed(reason) => {
                    assert!(reason.contains("inconclusiv"), "motivo: {reason}");
                }
                TreeKill::Confirmed => {
                    assert!(child.id() == 0, "confirmou morte sem executar o kill");
                }
            }

            // Com o utilitário real: vivo antes, inexistente depois de
            // morto e colhido — os outros dois estados da verificação.
            let real_kill = pick_kill(&KILL_CANDIDATES, |c| c.is_file());
            assert!(real_kill.is_some(), "kill real deve existir");
            if let Some(real_kill) = real_kill {
                assert!(matches!(group_probe(real_kill, pgid), GroupProbe::Alive));
                let _ = child.kill();
                let _ = child.wait();
                assert!(matches!(group_probe(real_kill, pgid), GroupProbe::Gone));
            } else {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn read_capped_drains_and_truncates_with_marker() {
        let data = vec![b'x'; 100_000];
        let out = read_capped(&mut &data[..], 1024);
        assert!(out.len() < 2048, "acumulou além do teto: {}", out.len());
        assert!(String::from_utf8_lossy(&out).contains("saída truncada"));
        // Dentro do orçamento: íntegro, sem marcador.
        let small = b"versao ok";
        let out = read_capped(&mut &small[..], 1024);
        assert_eq!(out, small);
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
        // Igualdade exata: conter a pinada como substring não basta.
        install(&format!("{SLANG_VERSION}0"));
        let err = verify_cached(&fake, None, Duration::from_secs(5));
        assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_VERSION"));
        // E voltar ao conteúdo bom reverifica e passa de novo.
        install(SLANG_VERSION);
        assert!(verify_cached(&fake, Some(&good_sha), Duration::from_secs(5)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_path_searches_path_and_keeps_missing() {
        let dir =
            std::env::temp_dir().join(format!("engine-shaders-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let tool = dir.join("slangc-cov-tool");
        assert!(std::fs::write(&tool, b"fake").is_ok());
        // PATH ampliado (nunca substituído): outros testes em paralelo
        // seguem achando os utilitários do sistema.
        let original = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![dir.clone()];
        paths.extend(std::env::split_paths(&original));
        if let Ok(joined) = std::env::join_paths(paths) {
            std::env::set_var("PATH", joined);
        }
        let resolved = resolve_path(std::path::Path::new("slangc-cov-tool"));
        std::env::set_var("PATH", &original);
        assert_eq!(
            resolved,
            tool.canonicalize().unwrap_or_else(|_| tool.clone())
        );
        // Nome ausente no PATH e caminho com diretório ausente voltam
        // como vieram (o diagnóstico de ausência vem depois).
        assert_eq!(
            resolve_path(std::path::Path::new("slangc-cov-ausente")),
            std::path::PathBuf::from("slangc-cov-ausente")
        );
        assert_eq!(
            resolve_path(std::path::Path::new("/nonexistent/dir/slangc")),
            std::path::PathBuf::from("/nonexistent/dir/slangc")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn kill_tree_unconfirmed_paths_never_claim_death() {
        use super::{group_probe, kill_process_tree_with, GroupProbe, TreeKill};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::CommandExt;

        let dir =
            std::env::temp_dir().join(format!("engine-shaders-killpaths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let install_kill = |name: &str, body: &str| {
            let path = dir.join(name);
            assert!(std::fs::write(&path, format!("#!/bin/sh\n{body}")).is_ok());
            assert!(
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).is_ok()
            );
            path
        };
        let spawn_sleep = || {
            std::process::Command::new("sleep")
                .arg("30")
                .process_group(0)
                .spawn()
        };

        // Sem utilitário kill: só o direto morre e o detalhe declara a
        // garantia não confirmada.
        let spawned = spawn_sleep();
        assert!(spawned.is_ok());
        if let Ok(mut child) = spawned {
            match kill_process_tree_with(&mut child, None) {
                TreeKill::Unconfirmed(reason) => {
                    assert!(reason.contains("kill ausente"), "motivo: {reason}");
                }
                TreeKill::Confirmed => {
                    assert!(child.id() == 0, "confirmou sem utilitário kill");
                }
            }
            let detail = TreeKill::Unconfirmed("motivo x".to_owned()).detail();
            assert!(detail.contains("NÃO confirmada"), "detalhe: {detail}");
            assert!(detail.contains("podem sobreviver"), "detalhe: {detail}");
            let _ = child.wait();
        }

        // Kill que recusa sinalizar mas sonda grupo vivo: sinal não
        // entregue com grupo vivo é não confirmado, com o motivo.
        let refusing = install_kill(
            "kill-recusa",
            "if [ \"$2\" = \"0\" ]; then exit 0; fi\necho 'Operation not permitted' >&2\nexit 1\n",
        );
        let spawned = spawn_sleep();
        assert!(spawned.is_ok());
        if let Ok(mut child) = spawned {
            match kill_process_tree_with(&mut child, Some(&refusing)) {
                TreeKill::Unconfirmed(reason) => {
                    assert!(reason.contains("sinal não entregue"), "motivo: {reason}");
                    assert!(
                        reason.contains("Operation not permitted"),
                        "motivo: {reason}"
                    );
                }
                TreeKill::Confirmed => {
                    assert!(child.id() == 0, "confirmou com sinal recusado");
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }

        // Kill que falha com mensagem que não é ESRCH: sonda
        // inconclusiva nomeando status e stderr, nunca "grupo morto".
        let broken = install_kill("kill-quebrado", "echo 'erro qualquer' >&2\nexit 1\n");
        match group_probe(&broken, 999_999) {
            GroupProbe::Inconclusive(reason) => {
                assert!(reason.contains("erro qualquer"), "motivo: {reason}");
            }
            GroupProbe::Alive | GroupProbe::Gone => {
                assert!(
                    broken.as_os_str().is_empty(),
                    "sonda deveria ser inconclusiva"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_capped_stops_on_reader_error() {
        struct ErrReader;
        impl std::io::Read for ErrReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "pipe quebrado",
                ))
            }
        }
        // Erro de leitura encerra a drenagem com o que já foi acumulado
        // (nada), sem travar nem inventar conteúdo.
        assert!(read_capped(&mut ErrReader, 1024).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn wait_bounded_gives_up_on_irreducible_child() {
        let spawned = std::process::Command::new("sleep").arg("30").spawn();
        assert!(spawned.is_ok());
        if let Ok(mut child) = spawned {
            wait_bounded(&mut child, Duration::from_millis(30));
            // Estourou o orçamento sem bloquear: filho segue vivo.
            assert!(matches!(child.try_wait(), Ok(None)));
            let _ = child.kill();
            wait_bounded(&mut child, Duration::from_secs(5));
            assert!(matches!(child.try_wait(), Ok(Some(_))));
        }
    }

    #[test]
    fn run_with_timeout_spawn_error_is_structured() {
        let result = run_with_timeout(
            &mut std::process::Command::new("/nonexistent/slangc-cov"),
            Duration::from_secs(5),
        );
        assert!(matches!(result, Err(RunError::Spawn(_))));
    }

    /// Teto da espera *planejada* ETXTBSY provado sem relógio de
    /// parede: só agenda espera que termina antes do deadline — backoff
    /// maior ou igual ao restante encerra o retry em vez de dormir até
    /// o limite (sem isso, orçamento de 120 ms dormiria 5+10+20+40+45
    /// e tentaria spawnar exatamente no limite). Isto não prova
    /// nascimento antes do deadline sob preempção — essa janela é
    /// best-effort e o efeito tardio é coberto em
    /// `etxtbsy_retry_spawned_after_deadline_is_discarded`. Asserção de
    /// parede com margem fixa seria flaky sob contenção do runner.
    #[test]
    fn etxtbsy_retry_wait_never_exceeds_remaining_budget() {
        let ms = Duration::from_millis;
        assert_eq!(etxtbsy_retry_wait(ms(5), ms(120)), Some(ms(5)));
        assert_eq!(etxtbsy_retry_wait(ms(44), ms(45)), Some(ms(44)));
        assert_eq!(etxtbsy_retry_wait(ms(45), ms(45)), None);
        assert_eq!(etxtbsy_retry_wait(ms(80), ms(45)), None);
        assert_eq!(etxtbsy_retry_wait(ms(100), ms(1)), None);
        assert_eq!(etxtbsy_retry_wait(ms(5), Duration::ZERO), None);
        // Sequência completa do orçamento de 120 ms: a última espera
        // planejada termina estritamente antes do deadline.
        let mut remaining = ms(120);
        let mut backoff = ms(5);
        let mut total = Duration::ZERO;
        while let Some(wait) = etxtbsy_retry_wait(backoff, remaining) {
            total += wait;
            remaining -= wait;
            backoff = (backoff * 2).min(ms(100));
        }
        assert_eq!(total, ms(75));
        assert!(total < ms(120));
    }

    /// Overshoot de `sleep`/escalonamento pode acordar depois do
    /// deadline mesmo com espera planejada dentro do orçamento: a
    /// guarda antes de cada retry barra no limite exato quando a
    /// thread roda a tempo de conferir (best-effort sob preempção).
    #[test]
    fn spawn_deadline_reached_at_exact_limit() {
        let start = std::time::Instant::now();
        let deadline = start + Duration::from_millis(120);
        assert!(!spawn_deadline_reached(
            deadline,
            start + Duration::from_millis(119)
        ));
        assert!(spawn_deadline_reached(
            deadline,
            start + Duration::from_millis(120)
        ));
        assert!(spawn_deadline_reached(
            deadline,
            start + Duration::from_millis(121)
        ));
    }

    /// Simulação da janela que a revisão apontou: a conferência
    /// pré-spawn passa, mas a tentativa só retorna sucesso depois do
    /// deadline (preempção conferência→syscall). Não dá para impedir
    /// a syscall tardia em userspace; o contrato é descartar o retry
    /// tardio e devolver o ETXTBSY anterior. A tentativa injetada
    /// dorme além do orçamento antes de "spawnar", o que reproduz
    /// deterministicamente o retorno pós-deadline. Isto prova só a
    /// recusa e a invocação do descarte — que o descarte mata/colhe
    /// um processo real é provado em
    /// `etxtbsy_late_real_process_is_killed_and_reaped`.
    #[cfg(unix)]
    #[test]
    fn etxtbsy_retry_spawned_after_deadline_is_discarded() {
        let mut attempts = 0;
        let mut discarded = 0;
        let result = spawn_with_etxtbsy_retry(
            std::time::Instant::now(),
            Duration::from_millis(120),
            || {
                attempts += 1;
                if attempts == 1 {
                    Err(std::io::Error::from_raw_os_error(26))
                } else {
                    // "Preemptida" até depois do deadline, então spawna.
                    std::thread::sleep(Duration::from_millis(200));
                    Ok(attempts)
                }
            },
            |_| discarded += 1,
        );
        assert!(
            matches!(&result, Err(RunError::Spawn(e)) if e.raw_os_error() == Some(26)),
            "retry tardio devia ser recusado com o ETXTBSY anterior"
        );
        assert_eq!(discarded, 1, "retry tardio devia ser descartado/morto");
        // Dentro do orçamento, o mesmo retry é aceito sem descarte.
        let mut attempts = 0;
        let mut discarded = 0;
        let result = spawn_with_etxtbsy_retry(
            std::time::Instant::now(),
            Duration::from_secs(5),
            || {
                attempts += 1;
                if attempts == 1 {
                    Err(std::io::Error::from_raw_os_error(26))
                } else {
                    Ok(attempts)
                }
            },
            |_| discarded += 1,
        );
        assert!(matches!(result, Ok(2)), "retry a tempo devia suceder");
        assert_eq!(discarded, 0);
    }

    /// Processo real tardio (Unix): a segunda tentativa só spawna
    /// depois do deadline e o filho comprovadamente executou
    /// (marcador `started` + heartbeat de um descendente em segundo
    /// plano) antes de o loop devolver o controle — ou seja, o
    /// descarte recebe um processo vivo, não um inteiro simulado. O
    /// descarte é o mesmo do chamador de produção
    /// (`kill_process_tree` + `wait_bounded`): a árvore inteira
    /// morre (grupo inexistente na sonda, heartbeat parado,
    /// marcador `finished` nunca aparece) e o líder é colhido
    /// (`try_wait` com status), com o ETXTBSY anterior como
    /// resultado. Efeitos anteriores ao descarte podem ter ocorrido
    /// — é o limite best-effort documentado, não garantia de
    /// não-execução.
    #[cfg(unix)]
    #[test]
    fn etxtbsy_late_real_process_is_killed_and_reaped() {
        use super::{group_probe, kill_process_tree, GroupProbe, TreeKill};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::CommandExt;

        let dir = std::env::temp_dir().join(format!(
            "engine-shaders-etxtbsy-late-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let script = dir.join("late-fake");
        let started = dir.join("started");
        let heartbeat = dir.join("heartbeat");
        let finished = dir.join("finished");
        // Líder marca execução, deixa descendente escrevendo
        // heartbeat no mesmo grupo e dorme muito além do teste:
        // matar só o líder não basta para o heartbeat parar.
        let body = "#!/bin/sh\n\
                    echo started > \"$1\"\n\
                    ( while :; do echo tick >> \"$2\"; sleep 0.05; done ) &\n\
                    sleep 30\n\
                    echo finished > \"$3\"\n";
        assert!(std::fs::write(&script, body).is_ok());
        assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());

        let mut attempts = 0;
        let mut discarded = 0;
        let mut late_pid = 0;
        let mut tree_confirmed = false;
        let mut reaped = false;
        let result = spawn_with_etxtbsy_retry(
            std::time::Instant::now(),
            Duration::from_millis(120),
            || {
                attempts += 1;
                if attempts == 1 {
                    return Err(std::io::Error::from_raw_os_error(26));
                }
                // "Preemptida" até depois do deadline, então spawna
                // de verdade, em grupo próprio como em produção.
                std::thread::sleep(Duration::from_millis(200));
                let mut child = std::process::Command::new(&script)
                    .arg(&started)
                    .arg(&heartbeat)
                    .arg(&finished)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .process_group(0)
                    .spawn()?;
                // Só devolve com execução comprovada: sem isto o
                // descarte poderia matar o filho antes de ele rodar
                // e o teste não provaria nada sobre processo vivo.
                let wait_start = std::time::Instant::now();
                loop {
                    let beating = std::fs::metadata(&heartbeat)
                        .map(|m| m.len() > 0)
                        .unwrap_or(false);
                    if started.is_file() && beating {
                        break;
                    }
                    if wait_start.elapsed() >= Duration::from_secs(5) {
                        let _ = kill_process_tree(&mut child);
                        wait_bounded(&mut child, Duration::from_secs(2));
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "processo tardio não marcou execução",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(child)
            },
            |mut late| {
                discarded += 1;
                late_pid = late.id();
                tree_confirmed = matches!(kill_process_tree(&mut late), TreeKill::Confirmed);
                wait_bounded(&mut late, Duration::from_secs(2));
                reaped = matches!(late.try_wait(), Ok(Some(_)));
            },
        );

        assert!(
            matches!(&result, Err(RunError::Spawn(e)) if e.raw_os_error() == Some(26)),
            "retry tardio real devia ser recusado com o ETXTBSY anterior"
        );
        assert_eq!(attempts, 2);
        assert_eq!(discarded, 1, "processo tardio devia ser descartado");
        assert!(started.is_file(), "processo tardio devia ter executado");
        assert!(
            tree_confirmed,
            "kill_process_tree devia confirmar a morte do grupo"
        );
        assert!(reaped, "wait_bounded devia colher o líder tardio");
        let real_kill = pick_kill(&KILL_CANDIDATES, |c| c.is_file());
        assert!(real_kill.is_some(), "kill real deve existir");
        if let Some(real_kill) = real_kill {
            assert!(
                matches!(group_probe(real_kill, late_pid), GroupProbe::Gone),
                "grupo do processo tardio devia estar inexistente"
            );
        }
        // Descendente morto junto: heartbeat não cresce mais e o
        // marcador de conclusão nunca aparece.
        let beats_before = std::fs::metadata(&heartbeat).map(|m| m.len()).unwrap_or(0);
        assert!(beats_before > 0, "heartbeat devia ter batido");
        std::thread::sleep(Duration::from_millis(250));
        let beats_after = std::fs::metadata(&heartbeat).map(|m| m.len()).unwrap_or(0);
        assert_eq!(
            beats_after, beats_before,
            "descendente do processo tardio seguiu escrevendo após o descarte"
        );
        assert!(
            !finished.exists(),
            "processo tardio não devia ter concluído"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ETXTBSY (#116): executável aberto para escrita falha o `exec`
    /// com os error 26 só enquanto o fd de escrita viver — em testes
    /// paralelos um `fork` de outra thread herda esse fd do fake
    /// recém-criado. O spawn deve retentar por janela curta em vez de
    /// diagnóstico definitivo; ETXTBSY persistente segue erro.
    #[cfg(unix)]
    #[test]
    fn run_with_timeout_retries_transient_etxtbsy() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("engine-shaders-etxtbsy-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let script = dir.join("slangc-fake");
        assert!(std::fs::write(&script, "#!/bin/sh\necho ok\n").is_ok());
        assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
        // Segura o executável aberto para escrita: exec agora é ETXTBSY.
        let writer = std::fs::OpenOptions::new().write(true).open(&script);
        assert!(writer.is_ok());
        if let Ok(writer) = writer {
            let closer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                drop(writer);
            });
            let result = run_with_timeout(
                &mut std::process::Command::new(&script),
                Duration::from_secs(5),
            );
            assert!(closer.join().is_ok());
            assert!(
                matches!(&result, Ok(out) if out.success),
                "ETXTBSY transitório devia retentar e suceder"
            );
        }
        // Persistente além do orçamento de retry: erro estruturado,
        // sem espera infinita.
        let writer = std::fs::OpenOptions::new().write(true).open(&script);
        assert!(writer.is_ok());
        let persistent_start = std::time::Instant::now();
        let result = run_with_timeout(
            &mut std::process::Command::new(&script),
            Duration::from_millis(120),
        );
        let persistent_elapsed = persistent_start.elapsed();
        assert!(
            matches!(&result, Err(RunError::Spawn(e)) if e.raw_os_error() == Some(26)),
            "ETXTBSY persistente devia seguir Spawn(26)"
        );
        // Parede só como sanidade anti-loop-infinito, com margem larga:
        // o teto da espera planejada é provado deterministicamente em
        // `etxtbsy_retry_wait_never_exceeds_remaining_budget` — margem
        // fixa sobre 120 ms flakaria com overshoot de escalonamento.
        assert!(
            persistent_elapsed < Duration::from_secs(2),
            "retry não encerrou: {persistent_elapsed:?}"
        );
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_run_dir_error_is_structured() {
        let file =
            std::env::temp_dir().join(format!("engine-shaders-rundir-file-{}", std::process::id()));
        assert!(std::fs::write(&file, b"x").is_ok());
        // work_dir é arquivo: create_dir do filho falha com SHADER_IO.
        let err = unique_run_dir(&file);
        assert!(matches!(err, Err(e) if e.code == "SHADER_IO"));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn includes_depth_ceiling_utf8_and_missing_root() {
        let root =
            std::env::temp_dir().join(format!("engine-shaders-inc-depth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(std::fs::create_dir_all(&root).is_ok());
        // Cadeia mais profunda que o teto: recusada na travessia, sem
        // recursão infinita.
        for i in 0..40 {
            let content = if i == 39 {
                "// folha".to_owned()
            } else {
                format!("#include \"f{}.slang\"\n", i + 1)
            };
            assert!(std::fs::write(root.join(format!("f{i}.slang")), content).is_ok());
        }
        let err = validate_includes("#include \"f0.slang\"\n", &root);
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"
                && e.message.contains("teto de travessia")),
            "cadeia profunda deveria estourar o teto: {err:?}"
        );
        // Arquivo incluído com UTF-8 inválido: ilegível, recusado.
        assert!(std::fs::write(root.join("bin.slang"), [0xff, 0xfe, 0xfd]).is_ok());
        let err = validate_includes("#include \"bin.slang\"\n", &root);
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"
                && e.message.contains("ilegível")),
            "UTF-8 inválido deveria ser ilegível: {err:?}"
        );
        // Include inexistente não é proibido aqui: quem diagnostica é o
        // compilador. Raiz inexistente idem (fallback sem canonicalizar).
        assert!(validate_includes("#include \"nao-existe.slang\"\n", &root).is_ok());
        assert!(validate_includes(
            "#include \"nao-existe.slang\"\n",
            std::path::Path::new("/nonexistent/raiz-cov")
        )
        .is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn includes_unreadable_file_is_forbidden() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("engine-shaders-inc-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(std::fs::create_dir_all(&root).is_ok());
        let secret = root.join("secret.slang");
        assert!(std::fs::write(&secret, "// segredo").is_ok());
        assert!(std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).is_ok());
        // Como root a permissão não barra a leitura; só assevera onde o
        // sistema de arquivos realmente nega abrir o arquivo.
        if std::fs::File::open(&secret).is_err() {
            let err = validate_includes("#include \"secret.slang\"\n", &root);
            assert!(
                matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"
                    && e.message.contains("ilegível")),
                "ilegível deveria ser recusado: {err:?}"
            );
        }
        let _ = std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn identity_cache_error_under_other_expected_reverifies() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "engine-shaders-cache-reverify-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let fake = dir.join("slangc-fake");
        assert!(std::fs::write(&fake, format!("#!/bin/sh\necho {SLANG_VERSION}\n")).is_ok());
        assert!(std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).is_ok());
        // Erro de checksum cacheado sob hash esperado errado não pode
        // envenenar chamada posterior sem hash esperado: reverifica.
        let zeros = "0".repeat(64);
        let err = verify_cached(&fake, Some(&zeros), Duration::from_secs(5));
        assert!(matches!(err, Err(e) if e.code == "SHADER_TOOLCHAIN_CHECKSUM"));
        let ok = verify_cached(&fake, None, Duration::from_secs(5));
        assert!(ok.is_ok(), "reverificação deveria passar: {ok:?}");
        // E com o hash certo sobre a identidade cacheada, serve do cache.
        let sha = ok.map(|i| i.sha256).unwrap_or_default();
        assert!(verify_cached(&fake, Some(&sha), Duration::from_secs(5)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn identity_cache_cold_concurrent_short_budget_times_out_without_waiting() {
        use std::os::unix::fs::PermissionsExt;
        // Cache frio + verificação lenta em andamento: a segunda chamada,
        // com orçamento curto, não pode esperar sem deadline atrás do
        // mutex da primeira — verifica por conta própria e estoura o
        // próprio teto.
        let dir = std::env::temp_dir().join(format!(
            "engine-shaders-cache-concurrent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let fake = dir.join("slangc-slow");
        let marker = dir.join("started");
        let body = format!(
            "#!/bin/sh\ntouch '{}'\nsleep 2\necho {SLANG_VERSION}\n",
            marker.display()
        );
        assert!(std::fs::write(&fake, body).is_ok());
        assert!(std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).is_ok());
        let slow_fake = fake.clone();
        let slow =
            std::thread::spawn(move || verify_cached(&slow_fake, None, Duration::from_secs(10)));
        // Espera a verificação lenta estar de fato em andamento.
        let wait_start = std::time::Instant::now();
        while !marker.exists() && wait_start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(marker.exists(), "verificação lenta não iniciou");
        let start = std::time::Instant::now();
        let err = verify_cached(&fake, None, Duration::from_millis(150));
        let elapsed = start.elapsed();
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"),
            "orçamento curto deveria estourar o próprio teto: {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "chamada curta esperou a verificação lenta: {elapsed:?}"
        );
        let slow_result = slow
            .join()
            .unwrap_or_else(|_| Err(crate::diag("SHADER_IO", "thread lenta panicked".to_owned())));
        assert!(slow_result.is_ok(), "verificação lenta: {slow_result:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn budget_remaining_shrinks_and_expired_refuses_next_stage() {
        let budget = Budget::new(Duration::from_millis(200));
        let first = budget.remaining();
        std::thread::sleep(Duration::from_millis(30));
        assert!(budget.remaining() < first, "restante deveria encolher");
        assert!(budget.remaining_or_timeout("compilar").is_ok());
        let expired = Budget::new(Duration::ZERO);
        let err = expired.remaining_or_timeout("compilar");
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"),
            "orçamento esgotado não renova teto: {err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn global_deadline_verify_consumption_counts_against_compile() {
        use std::os::unix::fs::PermissionsExt;
        // Fake cuja conferência (-version) e cuja compilação dormem 0,4 s
        // cada: com orçamento de 650 ms, cada etapa isolada caberia, mas a
        // soma não — o deadline global tem de estourar na compilação.
        let dir = std::env::temp_dir().join(format!(
            "engine-shaders-global-deadline-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let fake = dir.join("slangc-slow-both");
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-version\" ]; then sleep 0.4; echo {SLANG_VERSION}; exit 0; fi\n\
             sleep 0.4\n\
             out=\"\"; refl=\"\"; prev=\"\"\n\
             for a in \"$@\"; do\n\
             if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
             if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
             prev=\"$a\"; done\n\
             printf 'SPIRV-FAKE' > \"$out\"\n\
             printf '%s' '{{\"parameters\":[]}}' > \"$refl\"\n"
        );
        assert!(std::fs::write(&fake, body).is_ok());
        assert!(std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).is_ok());
        let source = "float4 main() : SV_Target { return 0; }\n";
        let work = dir.join("work");
        let err = compile_with_toolchain(
            source,
            "main",
            "fragment",
            &work,
            &fake,
            Duration::from_millis(650),
        );
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_COMPILE_TIMEOUT"),
            "verify (0,4 s) + compile (0,4 s) > orçamento (0,65 s) deveria estourar: {err:?}"
        );
        // Com orçamento folgado o mesmo fake compila: o estouro acima é do
        // orçamento global, não do fake.
        let ok = compile_with_toolchain(
            source,
            "main",
            "fragment",
            &work,
            &fake,
            Duration::from_secs(5),
        );
        assert!(ok.is_ok(), "orçamento folgado deveria compilar: {ok:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_caps_refuse_oversized_before_reading() {
        let dir =
            std::env::temp_dir().join(format!("engine-shaders-output-caps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        // Fronteira exata do helper: cap passa, cap+1 (esparso) recusa.
        let exact = dir.join("exact.bin");
        assert!(std::fs::write(&exact, [7u8; 8]).is_ok());
        assert_eq!(
            read_output_capped(&exact, 8, "SHADER_SPIRV_TOO_LARGE", "SPIR-V").map(|b| b.len()),
            Ok(8)
        );
        let over = dir.join("over.bin");
        let file = std::fs::File::create(&over);
        assert!(file.is_ok());
        if let Ok(file) = file {
            assert!(file.set_len(9).is_ok());
        }
        let err = read_output_capped(&over, 8, "SHADER_SPIRV_TOO_LARGE", "SPIR-V");
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_SPIRV_TOO_LARGE"
                && e.message.contains("teto de 8")),
            "acima do teto deveria recusar com diagnóstico: {err:?}"
        );
        // Tetos reais são explícitos e finitos.
        assert_eq!(MAX_SPIRV_BYTES, 16 * 1024 * 1024);
        assert_eq!(MAX_REFLECTION_BYTES, 4 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn oversized_spirv_and_reflection_are_structured_diagnostics() {
        use std::os::unix::fs::PermissionsExt;
        // Fake que "compila" gerando saída esparsa acima de cada teto.
        let dir = std::env::temp_dir().join(format!(
            "engine-shaders-oversized-output-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let install = |name: &str, grow: &str| {
            let fake = dir.join(name);
            let body = format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
                 out=\"\"; refl=\"\"; prev=\"\"\n\
                 for a in \"$@\"; do\n\
                 if [ \"$prev\" = \"-o\" ]; then out=\"$a\"; fi\n\
                 if [ \"$prev\" = \"-reflection-json\" ]; then refl=\"$a\"; fi\n\
                 prev=\"$a\"; done\n\
                 printf 'SPIRV-FAKE' > \"$out\"\n\
                 printf '%s' '{{\"parameters\":[]}}' > \"$refl\"\n\
                 {grow}\n"
            );
            assert!(std::fs::write(&fake, body).is_ok());
            assert!(
                std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).is_ok()
            );
            fake
        };
        let source = "float4 main() : SV_Target { return 0; }\n";
        let work = dir.join("work");
        let big_spv = install(
            "slangc-big-spv",
            &format!("dd if=/dev/zero of=\"$out\" bs=1 seek={MAX_SPIRV_BYTES} count=1 2>/dev/null"),
        );
        let err = compile_with_toolchain(
            source,
            "main",
            "fragment",
            &work,
            &big_spv,
            Duration::from_secs(10),
        );
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_SPIRV_TOO_LARGE"),
            "SPIR-V acima do teto: {err:?}"
        );
        let big_refl = install(
            "slangc-big-refl",
            &format!(
                "dd if=/dev/zero of=\"$refl\" bs=1 seek={MAX_REFLECTION_BYTES} count=1 2>/dev/null"
            ),
        );
        let err = compile_with_toolchain(
            source,
            "main",
            "fragment",
            &work,
            &big_refl,
            Duration::from_secs(10),
        );
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_REFLECTION_TOO_LARGE"),
            "reflexão acima do teto: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spawn_diag_separates_missing_permission_and_failure() {
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(spawn_diag(&missing).code, "SHADER_TOOLCHAIN_MISSING");
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(spawn_diag(&denied).code, "SHADER_TOOLCHAIN_NOT_EXECUTABLE");
        let other = std::io::Error::from(std::io::ErrorKind::InvalidData);
        assert_eq!(spawn_diag(&other).code, "SHADER_TOOLCHAIN_SPAWN_FAILED");
    }

    #[cfg(unix)]
    #[test]
    fn non_executable_toolchain_is_not_reported_as_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "engine-shaders-not-executable-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let fake = dir.join("slangc-noexec");
        assert!(std::fs::write(&fake, format!("#!/bin/sh\necho {SLANG_VERSION}\n")).is_ok());
        assert!(std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o644)).is_ok());
        let err = compile_with_toolchain(
            "float4 main() : SV_Target { return 0; }\n",
            "main",
            "fragment",
            &dir.join("work"),
            &fake,
            Duration::from_secs(5),
        );
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_TOOLCHAIN_NOT_EXECUTABLE"),
            "sem permissão de execução não é ausência: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fake_toolchain(sha256: &str) -> ToolchainIdentity {
        ToolchainIdentity {
            path: std::path::PathBuf::from("slangc-fake"),
            version: SLANG_VERSION.to_owned(),
            sha256: sha256.to_owned(),
        }
    }

    #[test]
    fn provenance_identity_is_exact_and_validates() {
        // #49 fatia 3: identidade honesta da API atual — fonte exata,
        // entry/stage, target spirv, toolchain pinada com checksum do
        // executável; defines/includes/dependencies vazios.
        let source = "float4 main() : SV_Target { return 0; }\n";
        let toolchain = fake_toolchain(&"a".repeat(64));
        let provenance = shader_provenance(source, "main", "fragment", &toolchain);
        assert!(provenance.is_ok(), "proveniência recusada: {provenance:?}");
        if let Ok(provenance) = provenance {
            assert!(provenance.validate().is_ok());
            let identity = &provenance.identity;
            assert_eq!(identity.source.path, "shader.slang");
            assert_eq!(
                identity.source.sha256,
                format!("sha256:{}", sha256_hex(source.as_bytes()))
            );
            assert!(identity.includes.is_empty());
            assert!(identity.defines.is_empty());
            assert!(identity.dependencies.is_empty());
            assert_eq!(identity.toolchain.name, "slangc");
            assert_eq!(identity.toolchain.version, SLANG_VERSION);
            assert_eq!(
                identity.toolchain.checksum,
                format!("sha256:{}", "a".repeat(64))
            );
            assert_eq!(identity.target, "spirv");
            assert_eq!(
                identity.options.get("entry").map(String::as_str),
                Some("main")
            );
            assert_eq!(
                identity.options.get("stage").map(String::as_str),
                Some("fragment")
            );
            // Adulterar o hash quebra a validação do consumidor.
            let mut tampered = provenance;
            tampered.artifact_hash = format!("sha256:{}", "b".repeat(64));
            assert!(tampered.validate().is_err());
        }
    }

    #[test]
    fn provenance_hash_changes_with_source_entry_stage_and_toolchain() {
        let source = "float4 main() : SV_Target { return 0; }\n";
        let toolchain = fake_toolchain(&"a".repeat(64));
        let baseline = shader_provenance(source, "main", "fragment", &toolchain)
            .map(|provenance| provenance.artifact_hash);
        assert!(baseline.is_ok());
        // Mesmos inputs, mesmo hash (chave de cache estável).
        assert_eq!(
            baseline,
            shader_provenance(source, "main", "fragment", &toolchain)
                .map(|provenance| provenance.artifact_hash)
        );
        for changed in [
            shader_provenance(
                "float4 main() : SV_Target { return 1; }\n",
                "main",
                "fragment",
                &toolchain,
            ),
            shader_provenance(source, "other_main", "fragment", &toolchain),
            shader_provenance(source, "main", "vertex", &toolchain),
            shader_provenance(source, "main", "fragment", &fake_toolchain(&"b".repeat(64))),
        ] {
            assert!(changed.is_ok());
            assert_ne!(
                baseline,
                changed.map(|provenance| provenance.artifact_hash),
                "mudar fonte/entry/stage/toolchain tem de mudar o artifact_hash"
            );
        }
    }

    #[test]
    fn provenance_refuses_unresolved_external_files_and_empty_entry_stage() {
        let toolchain = fake_toolchain(&"a".repeat(64));
        // Include relativo válido na forma, mas a API não o recebe:
        // compilar omitindo-o da identidade é recusado.
        let err = shader_provenance(
            "#include \"common.slang\"\nfloat4 main() : SV_Target { return 0; }\n",
            "main",
            "fragment",
            &toolchain,
        );
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_UNRESOLVED"),
            "include não resolvido: {err:?}"
        );
        // Forma proibida continua proibida, não "não resolvida".
        let err = shader_provenance("#include <common.slang>\n", "main", "fragment", &toolchain);
        assert!(matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"));
        let err = shader_provenance(
            "import helpers;\nfloat4 main() : SV_Target { return 0; }\n",
            "main",
            "fragment",
            &toolchain,
        );
        assert!(
            matches!(&err, Err(e) if e.code == "SHADER_IMPORT_UNRESOLVED"),
            "import não resolvido: {err:?}"
        );
        for (entry, stage) in [("", "fragment"), ("main", "  ")] {
            let err = shader_provenance(
                "float4 main() : SV_Target { return 0; }\n",
                entry,
                stage,
                &toolchain,
            );
            assert!(
                matches!(&err, Err(e) if e.code == "SHADER_PROVENANCE_INVALID"),
                "entry/stage vazio: {err:?}"
            );
        }
        // Toolchain fora da versão pinada não vira proveniência pinada.
        // Igualdade exata: versão que apenas contém a pinada como
        // substring (sufixo, prefixo ou espaço) também reprova.
        for version in [
            "1999.1".to_owned(),
            format!("{SLANG_VERSION}0"),
            format!("x{SLANG_VERSION}"),
            format!("{SLANG_VERSION} "),
        ] {
            let mut wrong_version = fake_toolchain(&"a".repeat(64));
            wrong_version.version = version;
            let err = shader_provenance(
                "float4 main() : SV_Target { return 0; }\n",
                "main",
                "fragment",
                &wrong_version,
            );
            assert!(
                matches!(&err, Err(e) if e.code == "SHADER_PROVENANCE_INVALID"),
                "versão {:?} deveria reprovar: {err:?}",
                wrong_version.version
            );
        }
        // Checksum de toolchain malformado é rejeitado pelo contrato.
        let err = shader_provenance(
            "float4 main() : SV_Target { return 0; }\n",
            "main",
            "fragment",
            &fake_toolchain("nao-e-hash"),
        );
        assert!(matches!(&err, Err(e) if e.code == "SHADER_PROVENANCE_INVALID"));
    }

    #[test]
    fn provenance_import_include_cannot_escape_via_comments_or_syntax() {
        let toolchain = fake_toolchain(&"a".repeat(64));
        // B1: `import`/`#include` fora do início da linha, separados por
        // comentário, splice de linha ou macro não podem escapar da
        // recusa — seriam input externo fora da proveniência.
        for source in [
            "/*c*/ import helpers;\n",
            "float4 x; import helpers;\n",
            "__exported import helpers;\n",
            "import/*c*/helpers;\n",
            "import\nhelpers;\n",
            "imp\\\nort helpers;\n",
            "#define X import\nX helpers;\n",
            "#define CAT(a,b) a##b\nCAT(imp,ort) helpers;\n",
            "\\u0069mport helpers;\n",
        ] {
            let err = shader_provenance(source, "main", "fragment", &toolchain);
            assert!(
                matches!(&err, Err(e) if e.code == "SHADER_IMPORT_UNRESOLVED"),
                "import escapou: {source:?} -> {err:?}"
            );
        }
        for source in [
            "/*c*/ #include \"common.slang\"\n",
            "#/*c*/include \"common.slang\"\n",
            "#include/*c*/\"common.slang\"\n",
            "#inc\\\nlude \"common.slang\"\n",
            "??=include \"common.slang\"\n",
        ] {
            let err = shader_provenance(source, "main", "fragment", &toolchain);
            assert!(
                matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_UNRESOLVED"
                    || e.code == "SHADER_INCLUDE_FORBIDDEN"),
                "include escapou: {source:?} -> {err:?}"
            );
        }
        // Forma proibida continua proibida mesmo com comentário no meio.
        let err = shader_provenance(
            "#/*c*/include <common.slang>\n",
            "main",
            "fragment",
            &toolchain,
        );
        assert!(matches!(&err, Err(e) if e.code == "SHADER_INCLUDE_FORBIDDEN"));
        // Não é import/include de verdade: comentário, string e
        // identificador que apenas contém a palavra não recusam.
        for source in [
            "// import helpers;\nfloat4 main() : SV_Target { return 0; }\n",
            "/* import helpers; #include \"x\" */\nfloat4 main() : SV_Target { return 0; }\n",
            "float4 main() : SV_Target { return imported_value; }\n",
        ] {
            assert!(
                shader_provenance(source, "main", "fragment", &toolchain).is_ok(),
                "falso positivo: {source:?}"
            );
        }
        // Comentário/string não terminados: fail-closed, nunca aceita
        // sem conseguir tokenizar.
        for source in ["/* import helpers;\n", "float4 x = \"import;\n"] {
            assert!(
                shader_provenance(source, "main", "fragment", &toolchain).is_err(),
                "não tokenizável aceito: {source:?}"
            );
        }
    }
    fn cached_shader_fixture() -> Option<super::CompiledShader> {
        let toolchain = fake_toolchain(&"a".repeat(64));
        let provenance = shader_provenance(
            "float4 main() : SV_Target { return 0; }\n",
            "main",
            "fragment",
            &toolchain,
        )
        .ok()?;
        let spirv = b"SPIRV-FAKE".to_vec();
        Some(super::CompiledShader {
            spirv_hash: format!("sha256:{}", sha256_hex(&spirv)),
            spirv,
            bindings: vec![
                Binding {
                    name: "params".into(),
                    slot: 0,
                    kind: "constantBuffer".into(),
                    base_shape: None,
                },
                Binding {
                    name: "tex".into(),
                    slot: 1,
                    kind: "resource".into(),
                    base_shape: Some("texture2D".into()),
                },
            ],
            provenance,
        })
    }

    #[test]
    fn cache_entry_roundtrip_and_deterministic_bytes() {
        let Some(shader) = cached_shader_fixture() else {
            return;
        };
        let encoded = super::encode_cache_entry(&shader);
        assert!(encoded.is_ok());
        if let Ok(encoded) = encoded {
            // Mesma entrada ⇒ mesmos bytes (determinismo do formato).
            assert_eq!(
                super::encode_cache_entry(&shader).ok(),
                Some(encoded.clone())
            );
            let decoded = super::decode_cache_entry(&encoded, &shader.provenance);
            assert!(decoded.is_some());
            if let Some(decoded) = decoded {
                assert_eq!(decoded.spirv, shader.spirv);
                assert_eq!(decoded.spirv_hash, shader.spirv_hash);
                assert_eq!(decoded.bindings, shader.bindings);
                assert_eq!(decoded.provenance, shader.provenance);
            }
            // Proveniência pedida divergente nunca serve a entrada,
            // mesmo íntegra.
            let other = shader_provenance(
                "float4 other() : SV_Target { return 1; }\n",
                "main",
                "fragment",
                &fake_toolchain(&"a".repeat(64)),
            );
            assert!(other.is_ok());
            if let Ok(other) = other {
                assert!(super::decode_cache_entry(&encoded, &other).is_none());
            }
        }
    }

    #[test]
    fn cache_entry_decode_rejects_malformed_headers() {
        let Some(shader) = cached_shader_fixture() else {
            return;
        };
        let encoded = super::encode_cache_entry(&shader);
        assert!(encoded.is_ok());
        let Ok(encoded) = encoded else {
            return;
        };
        // Reescreve o cabeçalho com uma mutação JSON e mesmo SPIR-V.
        let mutate_header = |mutate: &dyn Fn(&mut serde_json::Value)| -> Vec<u8> {
            let magic_len = super::CACHE_MAGIC.len();
            let header_len = u64::from_le_bytes(
                encoded[magic_len..magic_len + 8]
                    .try_into()
                    .unwrap_or([0; 8]),
            ) as usize;
            let header_start = magic_len + 8;
            let mut header: serde_json::Value =
                serde_json::from_slice(&encoded[header_start..header_start + header_len])
                    .unwrap_or(serde_json::Value::Null);
            mutate(&mut header);
            let header_bytes = serde_json::to_vec(&header).unwrap_or_default();
            let mut out = Vec::new();
            out.extend_from_slice(super::CACHE_MAGIC);
            out.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
            out.extend_from_slice(&header_bytes);
            out.extend_from_slice(&encoded[header_start + header_len..]);
            out
        };
        let mutations: Vec<&dyn Fn(&mut serde_json::Value)> = vec![
            // Campo desconhecido / ausente: formato estrito.
            &|h| {
                h["extra"] = serde_json::json!(1);
            },
            &|h| {
                if let Some(object) = h.as_object_mut() {
                    object.remove("spirv_hash");
                }
            },
            // Tipos errados e valores divergentes.
            &|h| h["format_version"] = serde_json::json!("1"),
            &|h| h["spirv_len"] = serde_json::json!(999),
            &|h| h["spirv_hash"] = serde_json::json!(format!("sha256:{}", "0".repeat(64))),
            &|h| h["entry_sha256"] = serde_json::json!(format!("sha256:{}", "0".repeat(64))),
            // Bindings malformados: campo extra, slot textual,
            // base_shape numérico, fora de ordem por slot.
            &|h| h["bindings"][0]["extra"] = serde_json::json!(1),
            &|h| h["bindings"][0]["slot"] = serde_json::json!("0"),
            &|h| h["bindings"][0]["base_shape"] = serde_json::json!(2),
            &|h| {
                if let Some(bindings) = h["bindings"].as_array_mut() {
                    bindings.reverse();
                }
            },
            &|h| h["bindings"] = serde_json::json!({}),
        ];
        for mutate in mutations {
            let bytes = mutate_header(mutate);
            assert!(
                super::decode_cache_entry(&bytes, &shader.provenance).is_none(),
                "cabeçalho adulterado aceito"
            );
        }
        // Sem magic / truncado no tamanho do cabeçalho.
        assert!(super::decode_cache_entry(b"", &shader.provenance).is_none());
        assert!(super::decode_cache_entry(super::CACHE_MAGIC, &shader.provenance).is_none());
    }

    #[test]
    fn cache_encode_refuses_inconsistent_shader() {
        let Some(shader) = cached_shader_fixture() else {
            return;
        };

        let mut wrong_hash = shader.clone();
        wrong_hash.spirv_hash = format!("sha256:{}", "0".repeat(64));
        assert!(matches!(
            super::encode_cache_entry(&wrong_hash),
            Err(e) if e.code == "SHADER_CACHE_IO"
        ));

        let mut unsorted = shader.clone();
        unsorted.bindings.reverse();
        assert!(matches!(
            super::encode_cache_entry(&unsorted),
            Err(e) if e.code == "SHADER_CACHE_IO"
        ));

        let mut tampered_provenance = shader.clone();
        tampered_provenance.provenance.artifact_hash = format!("sha256:{}", "0".repeat(64));
        assert!(matches!(
            super::encode_cache_entry(&tampered_provenance),
            Err(e) if e.code == "SHADER_CACHE_IO"
        ));

        let mut oversized = shader.clone();
        oversized.spirv = vec![0; (MAX_SPIRV_BYTES + 1) as usize];
        oversized.spirv_hash = format!("sha256:{}", sha256_hex(&oversized.spirv));
        assert!(matches!(
            super::encode_cache_entry(&oversized),
            Err(e) if e.code == "SHADER_CACHE_IO"
        ));
    }

    #[test]
    fn cache_entry_path_only_accepts_canonical_hash() {
        let cache = super::ShaderCache::new("cache-dir");
        let valid = format!("sha256:{}", "a".repeat(64));
        let path = cache.entry_path(&valid);
        assert!(path.is_some());
        if let Some(path) = path {
            assert_eq!(
                path.file_name().map(|n| n.to_string_lossy().into_owned()),
                Some(format!("{}.shader-cache", "a".repeat(64)))
            );
        }
        for invalid in [
            format!("sha256:{}", "A".repeat(64)),
            format!("sha256:{}", "a".repeat(63)),
            format!("sha256:{}", "g".repeat(64)),
            "sha256:../../etc/passwd".to_owned(),
            "a".repeat(64),
            String::new(),
        ] {
            assert!(
                cache.entry_path(&invalid).is_none(),
                "chave aceita: {invalid}"
            );
        }
    }
}
