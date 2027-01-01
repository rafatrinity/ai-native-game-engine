//! Diagnósticos completos do slangc (fatia 2 restante da #10): a falha de
//! compilação preserva a saída bruta em `ShaderDiagnostic::message`
//! (contrato atual do `shader_check`, que consome só `code`+`message`) e
//! expõe a visão estruturada — severidade, localização
//! arquivo:linha:coluna e código do compilador quando presentes — sem
//! inventar campo que a saída não declarou (fail-closed) e com tetos.
use engine_shaders::{
    compile_with_toolchain, parse_compiler_diagnostics, DiagnosticSeverity, ShaderDiagnostic,
    MAX_COMPILER_DIAGNOSTICS, MAX_DIAGNOSTIC_RAW_BYTES, SLANG_VERSION,
};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

fn unique_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-shaders-diag-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

/// Fake com identidade válida cuja compilação emite `stderr_body` em
/// stderr, `stdout_body` em stdout e sai com falha.
fn install_failing(dir: &Path, name: &str, stderr_body: &str, stdout_body: &str) -> PathBuf {
    let script = dir.join(name);
    let body = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"-version\" ]; then echo {SLANG_VERSION}; exit 0; fi\n\
         printf '%s' '{stdout_body}'\n\
         printf '%s' '{stderr_body}' >&2\n\
         exit 1\n"
    );
    assert!(std::fs::write(&script, body).is_ok());
    assert!(std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).is_ok());
    script
}

#[test]
fn parses_slang_parenthesized_location_with_code() {
    // Formato clássico do slangc: arquivo(linha): severidade código: msg.
    let raw = "/tmp/run/shader.slang(3): error 30015: undefined identifier 'foo'.\n\
               /tmp/run/shader.slang(5): warning 30081: unused variable 'bar'.\n";
    let parsed = parse_compiler_diagnostics(raw);
    assert!(!parsed.truncated);
    assert_eq!(parsed.omitted, 0);
    assert_eq!(parsed.raw, raw.trim_end());
    assert_eq!(parsed.diagnostics.len(), 2);

    let first = &parsed.diagnostics[0];
    assert_eq!(first.severity, DiagnosticSeverity::Error);
    assert_eq!(first.file.as_deref(), Some("/tmp/run/shader.slang"));
    assert_eq!(first.line, Some(3));
    assert_eq!(first.column, None);
    assert_eq!(first.compiler_code.as_deref(), Some("30015"));
    assert_eq!(first.message, "undefined identifier 'foo'.");
    assert!(first.raw.contains("error 30015"));

    let second = &parsed.diagnostics[1];
    assert_eq!(second.severity, DiagnosticSeverity::Warning);
    assert_eq!(second.line, Some(5));
    assert_eq!(second.compiler_code.as_deref(), Some("30081"));
}

#[test]
fn parses_clang_like_location_column_and_bracket_code() {
    let raw = "shader.slang:12:7: error[E30015]: type mismatch\n\
               shader.slang:12: note: declared here\n\
               fatal error: compilation aborted\n";
    let parsed = parse_compiler_diagnostics(raw);
    assert_eq!(parsed.diagnostics.len(), 3);

    let first = &parsed.diagnostics[0];
    assert_eq!(first.severity, DiagnosticSeverity::Error);
    assert_eq!(first.file.as_deref(), Some("shader.slang"));
    assert_eq!(first.line, Some(12));
    assert_eq!(first.column, Some(7));
    assert_eq!(first.compiler_code.as_deref(), Some("E30015"));
    assert_eq!(first.message, "type mismatch");

    let note = &parsed.diagnostics[1];
    assert_eq!(note.severity, DiagnosticSeverity::Note);
    assert_eq!(note.line, Some(12));
    assert_eq!(note.column, None);
    assert_eq!(note.compiler_code, None);

    // Sem localização declarada: nenhum campo é inventado.
    let fatal = &parsed.diagnostics[2];
    assert_eq!(fatal.severity, DiagnosticSeverity::FatalError);
    assert_eq!(fatal.file, None);
    assert_eq!(fatal.line, None);
    assert_eq!(fatal.column, None);
    assert_eq!(fatal.message, "compilation aborted");
}

#[test]
fn continuation_lines_attach_to_previous_diagnostic() {
    // Snippet/caret após o cabeçalho pertencem ao diagnóstico anterior;
    // linha solta antes do primeiro cabeçalho só vive no bruto.
    let raw = "preâmbulo do compilador\n\
               shader.slang(2,9): error: expected ';'\n\
               \x20\x20float4 x = y\n\
               \x20\x20        ^\n";
    let parsed = parse_compiler_diagnostics(raw);
    assert_eq!(parsed.diagnostics.len(), 1);
    let diag = &parsed.diagnostics[0];
    assert_eq!(diag.line, Some(2));
    assert_eq!(diag.column, Some(9));
    assert!(diag.raw.contains("float4 x = y"));
    assert!(diag.raw.contains('^'));
    assert!(parsed.raw.contains("preâmbulo do compilador"));
}

#[test]
fn unrecognized_output_is_preserved_raw_without_invented_fields() {
    // Fail-closed: saída sem cabeçalho reconhecível não vira diagnóstico
    // com severidade/localização fabricadas; o bruto é a fonte da verdade.
    let raw = "algo estranho aconteceu\nsegunda linha sem formato\n";
    let parsed = parse_compiler_diagnostics(raw);
    assert!(parsed.diagnostics.is_empty());
    assert_eq!(parsed.raw, raw.trim_end());
    assert!(!parsed.truncated);

    // Linha/coluna zero ou estourando u32 não é localização válida.
    let bogus = "shader.slang(0): error: linha zero\n\
                 shader.slang:99999999999999999999:1: error: overflow\n";
    let parsed = parse_compiler_diagnostics(bogus);
    assert!(
        parsed.diagnostics.is_empty(),
        "localização inválida não pode ser aceita: {:?}",
        parsed.diagnostics
    );
    assert!(parsed.raw.contains("linha zero"));

    // Palavra sem dígito após a severidade é mensagem, não código; e
    // severidade sem `:`/mensagem não é cabeçalho.
    let parsed = parse_compiler_diagnostics(
        "error undefined identifier: foo\nerrors: plural não é severidade\nerror:\ninfo: contexto\n",
    );
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.diagnostics[0].severity, DiagnosticSeverity::Info);
    assert_eq!(parsed.diagnostics[0].severity.as_str(), "info");
    assert_eq!(DiagnosticSeverity::FatalError.as_str(), "fatal error");
    assert_eq!(DiagnosticSeverity::Warning.as_str(), "warning");
    assert_eq!(DiagnosticSeverity::Note.as_str(), "note");
    assert_eq!(DiagnosticSeverity::Error.as_str(), "error");
}

#[test]
fn caps_bound_count_and_raw_with_explicit_truncation() {
    // Contagem: acima do teto, excedente é omitido e contado, nunca
    // silencioso.
    let mut many = String::new();
    for i in 1..=(MAX_COMPILER_DIAGNOSTICS + 5) {
        many.push_str(&format!("shader.slang({i}): error: erro {i}\n"));
    }
    let parsed = parse_compiler_diagnostics(&many);
    assert_eq!(parsed.diagnostics.len(), MAX_COMPILER_DIAGNOSTICS);
    assert_eq!(parsed.omitted, 5);

    // Bruto: entrada gigante é cortada no teto (fronteira de char) com
    // marcador explícito de truncamento.
    let huge = "x".repeat(MAX_DIAGNOSTIC_RAW_BYTES + 4096);
    let parsed = parse_compiler_diagnostics(&huge);
    assert!(parsed.truncated);
    assert!(parsed.raw.len() <= MAX_DIAGNOSTIC_RAW_BYTES);
    assert!(parsed.diagnostics.is_empty());
}

#[test]
fn adversarial_64kib_line_parses_in_linear_time() {
    // B1: cada `:` candidato disparava lowercasing/cópia do sufixo
    // inteiro em `parse_severity` — linha de 64 KiB cheia de
    // candidatos era O(n²) (~2 GiB copiados). Linear termina em
    // microssegundos; o teto folgado só reprova regressão quadrática.
    let cases = [
        // Só candidatos `:` sem severidade.
        "x:".repeat(MAX_DIAGNOSTIC_RAW_BYTES / 2),
        // Severidade válida repetida com localização inválida: cada
        // tentativa rejeitada copiava a mensagem (sufixo) inteira.
        "x: error: ".repeat(MAX_DIAGNOSTIC_RAW_BYTES / 11),
        // `[` sem fechamento repetido: busca do `]` no sufixo inteiro.
        "x: error[ ".repeat(MAX_DIAGNOSTIC_RAW_BYTES / 10),
    ];
    for raw in cases {
        assert!(raw.len() <= MAX_DIAGNOSTIC_RAW_BYTES);
        let start = std::time::Instant::now();
        let parsed = parse_compiler_diagnostics(&raw);
        let elapsed = start.elapsed();
        assert!(
            parsed.diagnostics.is_empty(),
            "linha adversarial não é diagnóstico: {:?}",
            parsed.diagnostics.first()
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "parser regrediu para quadrático: {elapsed:?} em {} bytes",
            raw.len()
        );
    }

    // E o caminho válido continua reconhecido na mesma escala:
    // cabeçalho real no fim de uma linha longa de candidatos.
    let mut raw = "x:".repeat(100);
    raw.push_str(" shader.slang:9: error: no fim\n");
    let parsed = parse_compiler_diagnostics(&raw);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.diagnostics[0].line, Some(9));
    assert_eq!(parsed.diagnostics[0].message, "no fim");
}

#[test]
fn compile_failure_exposes_structured_diagnostics_and_keeps_raw() {
    let dir = unique_dir("compile-fail");
    let work = unique_dir("compile-fail-work");
    let fake = install_failing(
        &dir,
        "slangc-diag",
        "shader.slang(4): error 30015: undefined identifier foo.\nshader.slang(4): note: in entry point main\n",
        "",
    );
    let err = compile_with_toolchain(
        "float4 main() : SV_Target { return foo; }\n",
        "main",
        "fragment",
        &work,
        &fake,
        Duration::from_secs(10),
    );
    let Err(diag) = err else {
        assert!(err.is_ok(), "compilação deveria falhar: {err:?}");
        return;
    };
    // Contrato atual intacto: code + message com o bruto do compilador
    // (é o que o shader_check consome hoje).
    assert_eq!(diag.code, "SHADER_COMPILE_FAILED");
    assert!(diag.message.contains("error 30015"));
    assert!(diag.message.contains("note: in entry point main"));

    let structured = diag.compiler_diagnostics();
    assert!(structured.is_some());
    if let Some(structured) = structured {
        assert_eq!(structured.diagnostics.len(), 2);
        assert_eq!(
            structured.diagnostics[0].severity,
            DiagnosticSeverity::Error
        );
        assert_eq!(structured.diagnostics[0].line, Some(4));
        assert_eq!(
            structured.diagnostics[0].compiler_code.as_deref(),
            Some("30015")
        );
        assert_eq!(structured.diagnostics[1].severity, DiagnosticSeverity::Note);
        assert_eq!(structured.raw, diag.message);
    }

    // Diagnóstico que não é falha de compilação não finge estrutura.
    let other = ShaderDiagnostic {
        code: "SHADER_IO",
        message: "shader.slang(1): error: não é do compilador".to_owned(),
    };
    assert!(other.compiler_diagnostics().is_none());
}

#[test]
fn compile_failure_preserves_stdout_when_stderr_is_empty_or_present() {
    let dir = unique_dir("compile-stdout");
    let work = unique_dir("compile-stdout-work");

    // Só stdout: é a única saída do compilador, não pode ser descartada.
    let only_stdout = install_failing(
        &dir,
        "slangc-stdout",
        "",
        "shader.slang:2:3: error: no stdout\n",
    );
    let err = compile_with_toolchain(
        "float4 main() : SV_Target { return 0; }\n",
        "main",
        "fragment",
        &work,
        &only_stdout,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_COMPILE_FAILED"
            && e.message.contains("error: no stdout")),
        "stdout deveria ser preservado: {err:?}"
    );
    if let Err(e) = &err {
        let structured = e.compiler_diagnostics();
        assert!(structured
            .is_some_and(|s| s.diagnostics.len() == 1 && s.diagnostics[0].column == Some(3)));
    }

    // Ambos: stderr primeiro (diagnósticos), stdout anexado rotulado —
    // nada some.
    let both = install_failing(
        &dir,
        "slangc-both",
        "shader.slang(1): error: no stderr\n",
        "aviso solto no stdout\n",
    );
    let err = compile_with_toolchain(
        "float4 main() : SV_Target { return 0; }\n",
        "main",
        "fragment",
        &work,
        &both,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_COMPILE_FAILED"
            && e.message.contains("error: no stderr")
            && e.message.contains("aviso solto no stdout")),
        "stderr+stdout deveriam ser preservados: {err:?}"
    );

    // Sem saída alguma: mensagem explícita, estrutura vazia honesta.
    let silent = install_failing(&dir, "slangc-silent", "", "");
    let err = compile_with_toolchain(
        "float4 main() : SV_Target { return 0; }\n",
        "main",
        "fragment",
        &work,
        &silent,
        Duration::from_secs(10),
    );
    assert!(
        matches!(&err, Err(e) if e.code == "SHADER_COMPILE_FAILED"
            && e.message.contains("sem emitir diagnóstico")
            && e.compiler_diagnostics().is_some_and(|s| s.diagnostics.is_empty())),
        "falha silenciosa deveria ser explícita: {err:?}"
    );
}
