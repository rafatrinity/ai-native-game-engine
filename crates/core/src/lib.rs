//! Tipos base, matemática determinística e RNG com seed explícita.
//!
//! Módulo estrutural da fase de arquitetura e contratos.
//!
//! O contrato de identidade/proveniência de artefatos (issue #49) mora na
//! crate folha `engine-artifact` desde a fatia 3 da #49; aqui ele é
//! reexportado para compatibilidade: `engine_core::artifact::*` e os tipos
//! na raiz (`engine_core::ArtifactProvenance` etc.) são exatamente os tipos
//! de `engine_artifact`, sem cópia nem conversão.

pub mod canonical;

pub use canonical::{
    canonical_f64, canonical_f64_be_bytes, canonical_f64_bits, write_canonical_f64_be,
    CANONICAL_NAN_BITS,
};
/// Contrato de artefatos (#49), reexportado de `engine-artifact`.
pub use engine_artifact as artifact;
pub use engine_artifact::{
    ArtifactContractError, ArtifactDependency, ArtifactIdentity, ArtifactInputFile,
    ArtifactProvenance, ArtifactToolchain, ARTIFACT_IDENTITY_VERSION,
};

#[cfg(test)]
mod tests {
    #[test]
    fn artifact_reexport_is_the_same_type() {
        // Compatibilidade da extração (fatia 3 da #49): o caminho antigo
        // `engine_core::artifact::*` e os tipos na raiz são os tipos de
        // `engine_artifact`, não cópias — a atribuição abaixo só compila
        // se forem o mesmo tipo.
        let via_module: Option<crate::artifact::ArtifactProvenance> = None;
        let via_root: Option<crate::ArtifactProvenance> = via_module;
        assert!(via_root.is_none());
        assert_eq!(
            crate::ARTIFACT_IDENTITY_VERSION,
            crate::artifact::ARTIFACT_IDENTITY_VERSION
        );
    }
}
