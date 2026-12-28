//! Empacotamento standalone independente da nuvem.
//!
//! Inclui o validador local do template de crate gerado por IA
//! ([`generated_crate`], ADR 0011): o gate que reprova `build.rs`,
//! proc-macro, dependência não vendorizada, `[patch]` e `links` antes
//! de qualquer build de código gerado — pré-requisito do worker cloud
//! do M5.

pub mod generated_crate;

pub use generated_crate::{
    validate_generated_crate, GeneratedCrateTemplate, TemplateError, TemplateViolation,
};
