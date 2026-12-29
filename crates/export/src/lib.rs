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
//!   jogo. Asset referenciado ausente é falha, nunca omissão.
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

pub use build::{export_project, pack_project, ExportError, ExportReport, GAME_PAK_NAME};
pub use generated_crate::{
    validate_generated_crate, GeneratedCrateTemplate, TemplateError, TemplateViolation,
};
pub use player::{run_pak, PlayerError, PlayerReport};
