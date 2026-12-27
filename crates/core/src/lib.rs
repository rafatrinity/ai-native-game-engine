//! Tipos base, matemática determinística e RNG com seed explícita.
//!
//! Módulo estrutural da fase de arquitetura e contratos.

pub mod artifact;
pub mod canonical;

pub use artifact::{
    ArtifactContractError, ArtifactDependency, ArtifactIdentity, ArtifactInputFile,
    ArtifactProvenance, ArtifactToolchain, ARTIFACT_IDENTITY_VERSION,
};
pub use canonical::{
    canonical_f64, canonical_f64_be_bytes, canonical_f64_bits, write_canonical_f64_be,
    CANONICAL_NAN_BITS,
};
