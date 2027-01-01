//! Deterministic artifact identity and provenance contracts.
//!
//! This crate defines the cache key independently of any cache implementation.
//! Canonical hashing uses SHA-256 over a versioned JSON representation.
//!
//! Crate folha (issue #49, fatia 3): extraído de `engine-core` sem mudar o
//! encoding nem o hash v1, para produtores que não podem depender do core
//! (ex.: `engine-shaders`, cuja aresta para `engine-core` é proibida pela
//! política de fronteiras) consumirem o mesmo contrato. `engine-core`
//! reexporta estes tipos para compatibilidade (`engine_core::artifact::*`
//! e os tipos na raiz continuam válidos e são os mesmos tipos).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Version of the canonical artifact identity encoding.
pub const ARTIFACT_IDENTITY_VERSION: u32 = 1;
const IDENTITY_DOMAIN: &str = "engine-artifact-identity-v1";

/// A source file or include participating in an artifact identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactInputFile {
    /// Stable, project-relative path using forward slashes.
    pub path: String,
    /// SHA-256 digest of the exact file bytes (sha256:<64 lowercase hex>).
    pub sha256: String,
}

/// A named dependency whose own artifact identity is part of this artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactDependency {
    /// Stable dependency identifier.
    pub name: String,
    /// Identity hash of the dependency.
    pub artifact_hash: String,
}

/// Complete set of inputs that determine a generated artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactIdentity {
    /// Source file and its content digest.
    pub source: ArtifactInputFile,
    /// Included files. Order is ignored; paths must be unique.
    pub includes: Vec<ArtifactInputFile>,
    /// Compiler/preprocessor definitions. Map ordering is canonical.
    pub defines: BTreeMap<String, String>,
    /// Toolchain identity, including an immutable distribution checksum.
    pub toolchain: ArtifactToolchain,
    /// Compilation/runtime target triple or equivalent stable target identifier.
    pub target: String,
    /// All artifact-affecting options, keyed by stable option name.
    pub options: BTreeMap<String, String>,
    /// Relevant upstream artifact dependencies. Order is ignored.
    pub dependencies: Vec<ArtifactDependency>,
}

/// Immutable toolchain identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactToolchain {
    /// Toolchain name (for example, shaderc).
    pub name: String,
    /// Exact toolchain version.
    pub version: String,
    /// SHA-256 checksum of the toolchain distribution or executable.
    pub checksum: String,
}

/// Serializable provenance record emitted with a generated artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactProvenance {
    /// Encoding version for forward compatibility.
    pub identity_version: u32,
    /// Full input identity needed to audit and recompute the cache key.
    pub identity: ArtifactIdentity,
    /// Canonical identity hash (sha256:<64 lowercase hex>).
    pub artifact_hash: String,
}

/// Structured contract validation error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactContractError {
    /// Stable machine-readable error code.
    pub code: String,
    /// Field path that failed validation.
    pub field: String,
    /// Human-readable explanation.
    pub message: String,
}

impl std::fmt::Display for ArtifactContractError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} at {}: {}",
            self.code, self.field, self.message
        )
    }
}

impl std::error::Error for ArtifactContractError {}

impl ArtifactIdentity {
    /// Validate required provenance fields and canonical collection constraints.
    pub fn validate(&self) -> Result<(), ArtifactContractError> {
        validate_file(&self.source, "source")?;
        validate_non_empty(&self.toolchain.name, "toolchain.name")?;
        validate_non_empty(&self.toolchain.version, "toolchain.version")?;
        validate_digest(&self.toolchain.checksum, "toolchain.checksum")?;
        validate_non_empty(&self.target, "target")?;

        let mut include_paths = std::collections::BTreeSet::new();
        for (index, include) in self.includes.iter().enumerate() {
            validate_file(include, &format!("includes[{index}]"))?;
            if !include_paths.insert(include.path.as_str()) {
                return Err(contract_error(
                    "ARTIFACT_DUPLICATE_INCLUDE",
                    format!("includes[{index}].path"),
                    "include paths must be unique",
                ));
            }
        }
        for key in self.defines.keys() {
            validate_non_empty(key, "defines.key")?;
        }
        for key in self.options.keys() {
            validate_non_empty(key, "options.key")?;
        }

        let mut dependency_names = std::collections::BTreeSet::new();
        for (index, dependency) in self.dependencies.iter().enumerate() {
            validate_non_empty(&dependency.name, &format!("dependencies[{index}].name"))?;
            validate_digest(
                &dependency.artifact_hash,
                &format!("dependencies[{index}].artifact_hash"),
            )?;
            if !dependency_names.insert(dependency.name.as_str()) {
                return Err(contract_error(
                    "ARTIFACT_DUPLICATE_DEPENDENCY",
                    format!("dependencies[{index}].name"),
                    "dependency names must be unique",
                ));
            }
        }
        Ok(())
    }

    /// Compute the canonical SHA-256 identity hash.
    ///
    /// Includes and dependencies are sorted by stable identifiers before encoding.
    pub fn hash(&self) -> Result<String, ArtifactContractError> {
        self.validate()?;
        let mut canonical = self.clone();
        canonical
            .includes
            .sort_by(|left, right| left.path.cmp(&right.path));
        canonical
            .dependencies
            .sort_by(|left, right| left.name.cmp(&right.name));

        #[derive(Serialize)]
        struct CanonicalIdentity<'a> {
            domain: &'static str,
            identity_version: u32,
            identity: &'a ArtifactIdentity,
        }

        let bytes = serde_json::to_vec(&CanonicalIdentity {
            domain: IDENTITY_DOMAIN,
            identity_version: ARTIFACT_IDENTITY_VERSION,
            identity: &canonical,
        })
        .map_err(|error| {
            contract_error(
                "ARTIFACT_CANONICALIZATION_FAILED",
                "identity",
                &error.to_string(),
            )
        })?;
        let digest = Sha256::digest(bytes);
        let mut output = String::with_capacity(71);
        output.push_str("sha256:");
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(output, "{byte:02x}");
        }
        Ok(output)
    }
}

impl ArtifactProvenance {
    /// Build a complete provenance manifest from a validated identity.
    pub fn new(identity: ArtifactIdentity) -> Result<Self, ArtifactContractError> {
        let artifact_hash = identity.hash()?;
        Ok(Self {
            identity_version: ARTIFACT_IDENTITY_VERSION,
            identity,
            artifact_hash,
        })
    }

    /// Deserialize and validate a manifest, returning a structured contract error.
    pub fn from_json(bytes: &[u8]) -> Result<Self, ArtifactContractError> {
        let manifest: Self = serde_json::from_slice(bytes).map_err(|error| {
            contract_error("ARTIFACT_INVALID_MANIFEST", "manifest", &error.to_string())
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reject incomplete, unsupported, or tampered provenance.
    pub fn validate(&self) -> Result<(), ArtifactContractError> {
        if self.identity_version != ARTIFACT_IDENTITY_VERSION {
            return Err(contract_error(
                "ARTIFACT_UNSUPPORTED_IDENTITY_VERSION",
                "identity_version",
                "unsupported artifact identity version",
            ));
        }
        let expected = self.identity.hash()?;
        if self.artifact_hash != expected {
            return Err(contract_error(
                "ARTIFACT_PROVENANCE_HASH_MISMATCH",
                "artifact_hash",
                "manifest hash does not match its canonical identity",
            ));
        }
        Ok(())
    }
}

fn validate_file(file: &ArtifactInputFile, field: &str) -> Result<(), ArtifactContractError> {
    validate_non_empty(&file.path, &format!("{field}.path"))?;
    if file.path.trim() != file.path
        || file.path.starts_with('/')
        || file.path.contains('\\')
        || file.path.contains(':')
        || file
            .path
            .split('/')
            .any(|part| part == ".." || part == "." || part.is_empty())
    {
        return Err(contract_error(
            "ARTIFACT_INVALID_PATH",
            format!("{field}.path"),
            "path must be relative, use forward slashes, and contain no empty, current, or parent segments",
        ));
    }
    validate_digest(&file.sha256, &format!("{field}.sha256"))
}

fn validate_digest(value: &str, field: &str) -> Result<(), ArtifactContractError> {
    validate_non_empty(value, field)?;
    let hex = value.strip_prefix("sha256:").ok_or_else(|| {
        contract_error(
            "ARTIFACT_INVALID_DIGEST",
            field,
            "digest must use sha256:<64 lowercase hex>",
        )
    })?;
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(contract_error(
            "ARTIFACT_INVALID_DIGEST",
            field,
            "digest must use sha256:<64 lowercase hex>",
        ));
    }
    Ok(())
}

fn validate_non_empty(value: &str, field: &str) -> Result<(), ArtifactContractError> {
    if value.trim().is_empty() {
        return Err(contract_error(
            "ARTIFACT_INCOMPLETE_PROVENANCE",
            field,
            "required provenance field is empty",
        ));
    }
    Ok(())
}

fn contract_error(code: &str, field: impl Into<String>, message: &str) -> ArtifactContractError {
    ArtifactContractError {
        code: code.to_owned(),
        field: field.into(),
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST_A: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DIGEST_B: &str =
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn identity() -> ArtifactIdentity {
        ArtifactIdentity {
            source: ArtifactInputFile {
                path: "src/main.glsl".into(),
                sha256: DIGEST_A.into(),
            },
            includes: vec![ArtifactInputFile {
                path: "include/common.glsl".into(),
                sha256: DIGEST_B.into(),
            }],
            defines: BTreeMap::from([("QUALITY".into(), "high".into())]),
            toolchain: ArtifactToolchain {
                name: "shaderc".into(),
                version: "1.2.3".into(),
                checksum: DIGEST_A.into(),
            },
            target: "spirv-vulkan1.3".into(),
            options: BTreeMap::from([("optimization".into(), "performance".into())]),
            dependencies: vec![ArtifactDependency {
                name: "base-material".into(),
                artifact_hash: DIGEST_B.into(),
            }],
        }
    }

    #[test]
    fn identity_version_and_hash_format_stay_v1_after_extraction() {
        // Fatia 3 da #49: a extração para a crate folha não muda a
        // versão do encoding nem o formato público do hash.
        assert_eq!(ARTIFACT_IDENTITY_VERSION, 1);
        let hash = identity().hash();
        assert!(hash.is_ok());
        if let Ok(hash) = hash {
            assert!(hash.starts_with("sha256:"));
            assert_eq!(hash.len(), 71);
        }
    }

    #[test]
    fn every_identity_component_changes_the_hash() -> Result<(), ArtifactContractError> {
        let original = identity();
        let baseline = original.hash()?;
        // Freeze the v1 encoding: changing field order or canonical JSON layout
        // requires an explicit identity-version change.
        assert_eq!(
            baseline,
            "sha256:a2491cab257cf4cac567e45676827328890ca7efd440e3e22d48d69d97ebd487"
        );

        let mut changed = original.clone();
        changed.source.path.push_str(".changed");
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.source.sha256 = DIGEST_B.into();
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.includes[0].path.push_str(".changed");
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.includes[0].sha256 = DIGEST_A.into();
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.defines.insert("QUALITY".into(), "low".into());
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.defines.insert("NEW_DEFINE".into(), "1".into());
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.toolchain.name.push_str("-fork");
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.toolchain.version.push_str(".1");
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.toolchain.checksum = DIGEST_B.into();
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.target.push_str("-debug");
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.options.insert("optimization".into(), "size".into());
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed
            .options
            .insert("new-option".into(), "enabled".into());
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original.clone();
        changed.dependencies[0].name.push_str("-v2");
        assert_ne!(baseline, changed.hash()?);
        let mut changed = original;
        changed.dependencies[0].artifact_hash = DIGEST_A.into();
        assert_ne!(baseline, changed.hash()?);
        Ok(())
    }

    #[test]
    fn include_and_define_order_is_irrelevant() -> Result<(), ArtifactContractError> {
        let mut left = identity();
        left.includes.push(ArtifactInputFile {
            path: "include/extra.glsl".into(),
            sha256: DIGEST_A.into(),
        });
        left.defines.insert("ALPHA".into(), "1".into());
        let mut right = left.clone();
        right.includes.reverse();
        right.defines = BTreeMap::from([
            ("QUALITY".into(), "high".into()),
            ("ALPHA".into(), "1".into()),
        ]);
        assert_eq!(left.hash()?, right.hash()?);
        Ok(())
    }

    #[test]
    fn dependency_order_is_irrelevant_and_duplicates_are_rejected(
    ) -> Result<(), ArtifactContractError> {
        let mut left = identity();
        left.dependencies.push(ArtifactDependency {
            name: "second".into(),
            artifact_hash: DIGEST_A.into(),
        });
        let mut right = left.clone();
        right.dependencies.reverse();
        assert_eq!(left.hash()?, right.hash()?);
        right.dependencies.push(right.dependencies[0].clone());
        let error = match right.hash() {
            Ok(_) => {
                return Err(contract_error(
                    "TEST_EXPECTED_ERROR",
                    "dependencies",
                    "duplicate dependency was accepted",
                ))
            }
            Err(error) => error,
        };
        assert_eq!(error.code, "ARTIFACT_DUPLICATE_DEPENDENCY");
        Ok(())
    }

    #[test]
    fn manifest_round_trip_and_incomplete_provenance_rejection() -> Result<(), ArtifactContractError>
    {
        let manifest = ArtifactProvenance::new(identity())?;
        manifest.validate()?;
        let encoded = serde_json::to_vec(&manifest).map_err(|error| {
            contract_error("TEST_SERIALIZATION", "manifest", &error.to_string())
        })?;
        let decoded = ArtifactProvenance::from_json(&encoded)?;
        let mut incomplete_json = serde_json::to_value(&decoded).map_err(|error| {
            contract_error("TEST_SERIALIZATION", "manifest", &error.to_string())
        })?;
        if let Some(toolchain) = incomplete_json
            .get_mut("identity")
            .and_then(|identity| identity.get_mut("toolchain"))
        {
            if let Some(object) = toolchain.as_object_mut() {
                object.remove("checksum");
            }
        }
        let incomplete_bytes = serde_json::to_vec(&incomplete_json).map_err(|error| {
            contract_error("TEST_SERIALIZATION", "manifest", &error.to_string())
        })?;
        let parse_error = match ArtifactProvenance::from_json(&incomplete_bytes) {
            Ok(_) => {
                return Err(contract_error(
                    "TEST_EXPECTED_ERROR",
                    "manifest",
                    "missing field was accepted",
                ))
            }
            Err(error) => error,
        };
        assert_eq!(parse_error.code, "ARTIFACT_INVALID_MANIFEST");

        let mut incomplete = identity();
        incomplete.toolchain.checksum.clear();
        let error = match ArtifactProvenance::new(incomplete) {
            Ok(_) => {
                return Err(contract_error(
                    "TEST_EXPECTED_ERROR",
                    "toolchain.checksum",
                    "missing checksum was accepted",
                ))
            }
            Err(error) => error,
        };
        assert_eq!(error.code, "ARTIFACT_INCOMPLETE_PROVENANCE");

        let mut tampered = manifest;
        tampered.artifact_hash = DIGEST_B.into();
        let error = match tampered.validate() {
            Ok(()) => {
                return Err(contract_error(
                    "TEST_EXPECTED_ERROR",
                    "artifact_hash",
                    "tampered hash was accepted",
                ))
            }
            Err(error) => error,
        };
        assert_eq!(error.code, "ARTIFACT_PROVENANCE_HASH_MISMATCH");
        Ok(())
    }

    #[test]
    fn malformed_digest_and_unsafe_paths_are_rejected() {
        let mut invalid = identity();
        invalid.source.sha256 = "sha256:ABC".into();
        assert!(
            matches!(invalid.validate(), Err(error) if error.code == "ARTIFACT_INVALID_DIGEST")
        );
        let mut invalid = identity();
        invalid.source.path = "../outside.glsl".into();
        assert!(matches!(invalid.validate(), Err(error) if error.code == "ARTIFACT_INVALID_PATH"));
        let mut invalid = identity();
        invalid.source.path = "C:/absolute.glsl".into();
        assert!(matches!(invalid.validate(), Err(error) if error.code == "ARTIFACT_INVALID_PATH"));
    }
    #[test]
    fn every_validation_branch_rejects_with_structured_code() {
        let cases: Vec<(ArtifactIdentity, &str)> = {
            let mut v: Vec<(ArtifactIdentity, &str)> = Vec::new();
            let mut i = identity();
            i.toolchain.name.clear();
            v.push((i, "ARTIFACT_INCOMPLETE_PROVENANCE"));
            let mut i = identity();
            i.toolchain.version = "  ".into();
            v.push((i, "ARTIFACT_INCOMPLETE_PROVENANCE"));
            let mut i = identity();
            i.target.clear();
            v.push((i, "ARTIFACT_INCOMPLETE_PROVENANCE"));
            let mut i = identity();
            i.defines.insert(String::new(), "1".into());
            v.push((i, "ARTIFACT_INCOMPLETE_PROVENANCE"));
            let mut i = identity();
            i.options.insert(String::new(), "1".into());
            v.push((i, "ARTIFACT_INCOMPLETE_PROVENANCE"));
            let mut i = identity();
            i.dependencies[0].name.clear();
            v.push((i, "ARTIFACT_INCOMPLETE_PROVENANCE"));
            let mut i = identity();
            i.dependencies[0].artifact_hash = "md5:abc".into();
            v.push((i, "ARTIFACT_INVALID_DIGEST"));
            let mut i = identity();
            i.includes.push(i.includes[0].clone());
            v.push((i, "ARTIFACT_DUPLICATE_INCLUDE"));
            let mut i = identity();
            i.includes[0].path = " include/x.glsl".into();
            v.push((i, "ARTIFACT_INVALID_PATH"));
            let mut i = identity();
            i.source.path = "src//main.glsl".into();
            v.push((i, "ARTIFACT_INVALID_PATH"));
            let mut i = identity();
            i.source.path = "src\\main.glsl".into();
            v.push((i, "ARTIFACT_INVALID_PATH"));
            let mut i = identity();
            i.source.sha256 = "sha256:".into();
            v.push((i, "ARTIFACT_INVALID_DIGEST"));
            v
        };
        for (invalid, code) in cases {
            assert!(
                matches!(invalid.validate(), Err(e) if e.code == code),
                "esperado {code}"
            );
        }
    }

    #[test]
    fn manifest_rejects_unknown_fields_version_and_garbage() -> Result<(), ArtifactContractError> {
        let manifest = ArtifactProvenance::new(identity())?;
        let mut json = serde_json::to_value(&manifest)
            .map_err(|e| contract_error("TEST_SERIALIZATION", "manifest", &e.to_string()))?;
        if let Some(object) = json.as_object_mut() {
            object.insert("surprise".into(), serde_json::json!(1));
        }
        let bytes = serde_json::to_vec(&json)
            .map_err(|e| contract_error("TEST_SERIALIZATION", "manifest", &e.to_string()))?;
        assert!(
            matches!(ArtifactProvenance::from_json(&bytes), Err(e) if e.code == "ARTIFACT_INVALID_MANIFEST")
        );
        assert!(
            matches!(ArtifactProvenance::from_json(b"not json"), Err(e) if e.code == "ARTIFACT_INVALID_MANIFEST")
        );
        let mut future = manifest;
        future.identity_version = 99;
        assert!(
            matches!(future.validate(), Err(e) if e.code == "ARTIFACT_UNSUPPORTED_IDENTITY_VERSION")
        );
        let error = contract_error("X_CODE", "field", "message");
        assert_eq!(format!("{error}"), "X_CODE at field: message");
        Ok(())
    }
}
