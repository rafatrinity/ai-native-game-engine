//! Empacotamento standalone independente da nuvem.
//!
//! Três peças:
//!
//! - [`pak`]: formato `.pak` v1 determinístico (manifesto com
//!   path/size/sha256 por arquivo + payload), writer/reader com
//!   verificação de integridade. O formato vive em `engine_ir::pak`
//!   (contrato puro, zero I/O) porque o MCP também escreve `.pak` no
//!   `export_build` e a aresta `mcp -> export` é proibida pela
//!   política de fronteiras; aqui ele é reexportado como superfície
//!   pública do export.
//! - [`build`]: empacota um projeto do disco (`project.toml`,
//!   `*.scene.json`, `*.physics.json`, `*.material.json` e `.wasm`
//!   referenciados) em `game.pak` e copia o player como binário do
//!   jogo. Asset referenciado ausente é falha, nunca omissão. O
//!   A proveniência do contrato de artefatos (issue #49, adoção
//!   por builds) é persistida ao lado do artefato em
//!   `artifact-provenance.json`, no mesmo trio transacional:
//!   identidade completa dos inputs com `artifact_hash` validável.
//! - [`player`]: núcleo do binário `engine-player` — lê o `game.pak`
//!   ao lado do executável, verifica hashes, carrega a cena de entrada
//!   e roda ticks do runtime (com script WASM empacotado), sem rede,
//!   MCP ou workspace.
//!
//! Também inclui o validador local do template de crate gerado por IA
//! ([`generated_crate`], ADR 0011): o gate que reprova `build.rs`,
//! proc-macro, dependência não vendorizada, `[patch]` e `links` antes
//! de qualquer build de código gerado — pré-requisito do worker cloud
//! do M5.

pub mod build;
pub mod generated_crate;
pub mod player;

/// Formato `.pak` v1 (ver `engine_ir::pak`).
pub use engine_ir::pak;

pub use build::{
    export_project, pack_project, ExportError, ExportReport, GAME_PAK_NAME, PROVENANCE_NAME,
};
/// Tipos do contrato de artefatos (#49, `engine-artifact`) que compõem
/// a proveniência exposta em [`ExportReport::provenance`],
/// reexportados para o consumidor nomear/validar o manifesto sem
/// depender diretamente de `engine-artifact`.
pub use engine_artifact::{
    ArtifactDependency, ArtifactIdentity, ArtifactInputFile, ArtifactProvenance, ArtifactToolchain,
};
pub use generated_crate::{
    validate_generated_crate, GeneratedCrateTemplate, TemplateError, TemplateViolation,
};
pub use player::{run_pak, PlayerError, PlayerReport};
