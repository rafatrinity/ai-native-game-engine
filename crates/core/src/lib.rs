//! Tipos base, matemática determinística e RNG com seed explícita.
//!
//! Módulo estrutural da fase de arquitetura e contratos.

pub mod artifact;

pub use artifact::{
    ArtifactContractError, ArtifactDependency, ArtifactIdentity, ArtifactInputFile,
    ArtifactProvenance, ArtifactToolchain, ARTIFACT_IDENTITY_VERSION,
};
