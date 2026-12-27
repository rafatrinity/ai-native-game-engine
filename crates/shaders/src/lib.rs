//! Pipeline de shaders Slang (fatia 1 da #10).
//!
//! Toolchain pinada: Slang [`SLANG_VERSION`], tarball linux-x86_64 com
//! sha256 [`SLANG_TARBALL_SHA256`]. Atualizar é mudança explícita que
//! invalida cache/golden. O binário é localizado via `SLANGC` ou PATH;
//! ausência é diagnóstico estruturado, nunca fallback silencioso.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// Versão pinada do Slang.
pub const SLANG_VERSION: &str = "2026.21";
/// SHA-256 do tarball oficial linux-x86_64 da versão pinada.
pub const SLANG_TARBALL_SHA256: &str =
    "691f9341e5bec099eec97ee30a83bcbef541cee7fe3b4de68a821d42f9506c2f";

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
    /// Slot de descriptor.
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

fn slangc() -> PathBuf {
    std::env::var_os("SLANGC").map_or_else(|| PathBuf::from("slangc"), PathBuf::from)
}

/// Compila fonte Slang para SPIR-V com reflexão.
///
/// # Errors
/// `SHADER_TOOLCHAIN_MISSING` sem slangc, `SHADER_COMPILE_FAILED` com a
/// saída do compilador, `SHADER_REFLECTION_INVALID` se o JSON não parsear.
pub fn compile(
    source: &str,
    entry: &str,
    stage: &str,
    work_dir: &Path,
) -> Result<CompiledShader, ShaderDiagnostic> {
    std::fs::create_dir_all(work_dir)
        .map_err(|e| diag("SHADER_IO", format!("criar diretório de trabalho: {e}")))?;
    let src = work_dir.join("shader.slang");
    let spv = work_dir.join("shader.spv");
    let refl = work_dir.join("reflection.json");
    std::fs::write(&src, source).map_err(|e| diag("SHADER_IO", e.to_string()))?;
    // Verificação de versão pinada antes de compilar.
    let version = Command::new(slangc())
        .arg("-version")
        .output()
        .map_err(|e| {
            diag(
                "SHADER_TOOLCHAIN_MISSING",
                format!("slangc {SLANG_VERSION} não executável: {e}"),
            )
        })?;
    let reported = String::from_utf8_lossy(&version.stdout).trim().to_owned()
        + String::from_utf8_lossy(&version.stderr).trim();
    if !reported.contains(SLANG_VERSION) {
        return Err(diag(
            "SHADER_TOOLCHAIN_VERSION",
            format!("esperado Slang {SLANG_VERSION}, encontrado: {reported}"),
        ));
    }
    let _ = std::fs::remove_file(&spv);
    let _ = std::fs::remove_file(&refl);
    let output = Command::new(slangc())
        .arg(&src)
        .args(["-target", "spirv", "-entry", entry, "-stage", stage, "-o"])
        .arg(&spv)
        .arg("-reflection-json")
        .arg(&refl)
        .output()
        .map_err(|e| {
            diag(
                "SHADER_TOOLCHAIN_MISSING",
                format!("slangc {SLANG_VERSION} não executável: {e}"),
            )
        })?;
    if !output.status.success() {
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
        spirv_hash: format!("sha256:{:x}", Sha256::digest(&spirv)),
        spirv,
        bindings,
    })
}

/// Extrai bindings do JSON de reflexão do Slang.
///
/// # Errors
/// `SHADER_REFLECTION_INVALID` para JSON ou estrutura inesperada.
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
    use super::{parse_reflection, validate_bindings, Binding};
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
}
