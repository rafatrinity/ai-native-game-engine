//! Núcleo do player standalone: `.pak` verificado → ticks do runtime.
//!
//! Sem rede, sem MCP e sem workspace: o player lê só o `game.pak` ao
//! lado do executável (ou o caminho dado por argumento), verifica os
//! hashes de todos os arquivos, carrega a cena de entrada do IR
//! empacotado, anexa o script WASM referenciado por ela (se houver) e
//! roda N ticks determinísticos, imprimindo o hash final do estado —
//! o mesmo `world_state_hash` que o `physics_step` do MCP devolve para
//! a mesma cena/seed/dt/ticks (gravidade e substeps vêm do documento
//! `.physics.json` empacotado, como no MCP).
//!
//! Seed e dt vêm do manifesto empacotado
//! (`determinism.default_seed`, default 0; `dt = 1/tick_rate_hz`) e a
//! seed pode ser sobrescrita por argumento. Nenhum relógio de parede
//! entra na simulação.

use std::collections::BTreeSet;

use engine_ir::pak::{read_pak, Pak, PakError};
use engine_ir::{parse_document, DocumentKind};
use engine_physics::{Vec3, WorldConfig};
use engine_runtime::{Runtime, RuntimeError};
use engine_scene::{Component, Entity, Scene};
use serde_json::Value;

/// Ticks rodados pelo player quando nenhum argumento informa outro valor.
pub const DEFAULT_TICKS: u64 = 60;
/// Teto de ticks por execução do player (mesmo teto do `physics_step`).
pub const MAX_TICKS: u64 = 100_000;

/// Resultado de uma execução do player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerReport {
    /// Cena de entrada executada (id do manifesto).
    pub scene_id: String,
    /// Seed efetiva da simulação.
    pub seed: u64,
    /// Ticks executados.
    pub ticks: u64,
    /// Hash final do estado (`Runtime::state_hash`).
    pub state_hash: String,
    /// Módulo de script anexado, quando a cena referencia um.
    pub script_module: Option<String>,
    /// Avisos do runtime (campos do IR sem efeito nesta fatia).
    pub warnings: Vec<String>,
}

/// Falha estruturada do player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerError {
    /// `.pak` inválido/adulterado/truncado (ver [`PakError`]).
    Pak(PakError),
    /// Projeto empacotado inconsistente (manifesto/cena/física/script).
    InvalidProject {
        /// Código estável `EXPORT_PLAYER_*`.
        code: &'static str,
        /// Detalhe factual.
        message: String,
    },
    /// Runtime recusou a cena/script ou falhou num tick.
    Runtime(RuntimeError),
}

impl PlayerError {
    /// Código estável para tratamento programático.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Pak(error) => error.code(),
            Self::InvalidProject { code, .. } => code,
            Self::Runtime(error) => error.code(),
        }
    }

    /// Mensagem legível da falha.
    pub fn message(&self) -> String {
        match self {
            Self::Pak(error) => error.message(),
            Self::InvalidProject { message, .. } => message.clone(),
            Self::Runtime(error) => error.message(),
        }
    }

    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::InvalidProject {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PlayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for PlayerError {}

impl From<PakError> for PlayerError {
    fn from(error: PakError) -> Self {
        Self::Pak(error)
    }
}

impl From<RuntimeError> for PlayerError {
    fn from(error: RuntimeError) -> Self {
        Self::Runtime(error)
    }
}

fn document_text<'a>(pak: &'a Pak, path: &str) -> Result<&'a str, PlayerError> {
    let bytes = pak.get(path).ok_or_else(|| {
        PlayerError::invalid(
            "EXPORT_PLAYER_ASSET_MISSING",
            format!("Arquivo '{path}' ausente no .pak."),
        )
    })?;
    std::str::from_utf8(bytes).map_err(|e| {
        PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_PROJECT",
            format!("Documento '{path}' não é UTF-8: {e}"),
        )
    })
}

fn parse_pak_document(pak: &Pak, kind: DocumentKind, path: &str) -> Result<Value, PlayerError> {
    let text = document_text(pak, path)?;
    parse_document(kind, path, text).map_err(|diagnostics| {
        PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_PROJECT",
            format!(
                "Documento '{path}' inválido: {}",
                diagnostics
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        )
    })
}

/// Configuração do mundo a partir do documento de física empacotado,
/// espelhando o `physics_step` do MCP: no máximo um `.physics.json`,
/// gravidade de `world.gravity`, substeps de `tick.substeps`.
fn world_config(pak: &Pak, dt: f64, seed: u64) -> Result<WorldConfig, PlayerError> {
    let physics: Vec<&str> = pak
        .files()
        .keys()
        .map(String::as_str)
        .filter(|path| DocumentKind::from_path(path) == Some(DocumentKind::Physics))
        .collect();
    if physics.len() > 1 {
        return Err(PlayerError::invalid(
            "EXPORT_PLAYER_AMBIGUOUS_WORLD",
            "O .pak contém mais de um documento de física; não há seleção de mundo definida.",
        ));
    }
    let mut config = WorldConfig::new(dt, seed);
    if let Some(path) = physics.first() {
        let document = parse_pak_document(pak, DocumentKind::Physics, path)?;
        if let Some(gravity) = document.pointer("/world/gravity") {
            let components: Vec<f64> = gravity
                .as_array()
                .map(|values| values.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            if components.len() != 3 || components.iter().any(|v| !v.is_finite()) {
                return Err(PlayerError::invalid(
                    "EXPORT_PLAYER_INVALID_PROJECT",
                    format!("Gravidade inválida em '{path}' (/world/gravity)."),
                ));
            }
            config = config.with_gravity(Vec3::new(components[0], components[1], components[2]));
        }
        if let Some(substeps) = document.pointer("/tick/substeps").and_then(Value::as_u64) {
            let substeps = u32::try_from(substeps).map_err(|_| {
                PlayerError::invalid(
                    "EXPORT_PLAYER_INVALID_PROJECT",
                    format!("substeps excede u32 em '{path}'."),
                )
            })?;
            config = config.with_substeps(substeps);
        }
    }
    Ok(config)
}

/// Executa o jogo empacotado: verifica o `.pak`, carrega a cena de
/// entrada, anexa o script WASM referenciado (no máximo um módulo
/// distinto por cena nesta fatia — mais de um é erro explícito, nunca
/// descarte silencioso) e roda `ticks` ticks.
pub fn run_pak(
    pak_bytes: &[u8],
    ticks: u64,
    seed_override: Option<u64>,
) -> Result<PlayerReport, PlayerError> {
    if ticks == 0 || ticks > MAX_TICKS {
        return Err(PlayerError::invalid(
            "EXPORT_PLAYER_INVALID_TICKS",
            format!("ticks deve estar entre 1 e {MAX_TICKS}."),
        ));
    }
    let pak = read_pak(pak_bytes)?;
    let manifest = parse_pak_document(&pak, DocumentKind::Project, "project.toml")?;
    let entry_scene = manifest
        .get("entry_scene")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                "Manifesto empacotado sem entry_scene.",
            )
        })?;
    let scene_path = manifest
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|scenes| {
            scenes
                .iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(entry_scene))
        })
        .and_then(|s| s.get("path").and_then(Value::as_str))
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                format!("Cena de entrada '{entry_scene}' não declarada no manifesto empacotado."),
            )
        })?
        .to_owned();
    let tick_rate_hz = manifest
        .pointer("/determinism/tick_rate_hz")
        .and_then(Value::as_u64)
        .filter(|rate| (1..=1000).contains(rate))
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                "determinism.tick_rate_hz ausente ou fora de 1..=1000 no manifesto empacotado.",
            )
        })?;
    let seed = seed_override
        .or_else(|| {
            manifest
                .pointer("/determinism/default_seed")
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let dt = 1.0 / tick_rate_hz as f64;

    let scene_document = parse_pak_document(&pak, DocumentKind::Scene, &scene_path)?;
    let raw_entities = scene_document
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                format!("Cena '{scene_path}' sem entities."),
            )
        })?;
    let mut entities = Vec::with_capacity(raw_entities.len());
    for raw in raw_entities {
        let entity: Entity = serde_json::from_value(raw.clone()).map_err(|e| {
            PlayerError::invalid(
                "EXPORT_PLAYER_INVALID_PROJECT",
                format!("Entidade inválida em '{scene_path}': {e}"),
            )
        })?;
        entities.push(entity);
    }
    // A ABI de scripts (ADR 0009) expõe só `on_tick`; entry declarada
    // diferente é erro explícito, nunca execução silenciosa do on_tick.
    for component in entities.iter().flat_map(|entity| entity.components.iter()) {
        if let Component::Script {
            entry: Some(entry), ..
        } = component
        {
            if entry != "on_tick" {
                return Err(PlayerError::invalid(
                    "EXPORT_PLAYER_UNSUPPORTED_SCRIPT_ENTRY",
                    format!("Entry de script '{entry}' não suportada; a ABI expõe só on_tick."),
                ));
            }
        }
    }
    let script_modules: BTreeSet<String> = entities
        .iter()
        .flat_map(|entity| entity.components.iter())
        .filter_map(|component| match component {
            Component::Script { module, .. } => Some(module.clone()),
            _ => None,
        })
        .collect();
    if script_modules.len() > 1 {
        return Err(PlayerError::invalid(
            "EXPORT_PLAYER_MULTIPLE_SCRIPTS",
            format!(
                "A cena de entrada referencia {} módulos de script distintos; o player anexa no máximo um nesta fatia.",
                script_modules.len()
            ),
        ));
    }

    let config = world_config(&pak, dt, seed)?;
    let mut runtime = Runtime::new_with_config(Scene::from_entities(entities), config)?;
    let script_module = script_modules.into_iter().next();
    if let Some(module) = &script_module {
        let wasm = pak.get(module).ok_or_else(|| {
            PlayerError::invalid(
                "EXPORT_PLAYER_ASSET_MISSING",
                format!("Script '{module}' referenciado pela cena ausente no .pak."),
            )
        })?;
        runtime.attach_script(wasm)?;
    }
    let warnings = runtime.warnings().to_vec();
    runtime.run(ticks)?;
    Ok(PlayerReport {
        scene_id: entry_scene.to_owned(),
        seed,
        ticks,
        state_hash: runtime.state_hash(),
        script_module,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_ir::pak::write_pak;

    const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
    const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

    fn pak_with(extra: Vec<(String, Vec<u8>)>) -> Vec<u8> {
        let mut files = vec![
            ("project.toml".to_owned(), MANIFEST.as_bytes().to_vec()),
            (
                "scenes/main.scene.json".to_owned(),
                SCENE.as_bytes().to_vec(),
            ),
            ("world.physics.json".to_owned(), PHYSICS.as_bytes().to_vec()),
        ];
        files.extend(extra);
        write_pak(&files).unwrap_or_default()
    }

    #[test]
    fn runs_entry_scene_deterministically() {
        let pak = pak_with(Vec::new());
        let first = run_pak(&pak, 60, None);
        assert!(first.is_ok(), "{first:?}");
        let second = run_pak(&pak, 60, None).unwrap_or_else(|_| PlayerReport {
            scene_id: String::new(),
            seed: 0,
            ticks: 0,
            state_hash: String::new(),
            script_module: None,
            warnings: Vec::new(),
        });
        let first = first.unwrap_or(second.clone());
        assert_eq!(first, second);
        assert_eq!(first.scene_id, "main_hall");
        assert_eq!(first.seed, 42, "seed do manifesto");
        assert!(first.state_hash.starts_with("sha256:"));
        // Seed sobrescrita muda a execução registrada, não o manifesto.
        let overridden = run_pak(&pak, 60, Some(7));
        assert_eq!(overridden.map(|r| r.seed), Ok(7));
    }

    #[test]
    fn tampered_or_missing_pieces_fail() {
        let pak = pak_with(Vec::new());
        let mut tampered = pak.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert_eq!(
            run_pak(&tampered, 60, None).err().map(|e| e.code()),
            Some("EXPORT_PAK_HASH_MISMATCH")
        );
        assert!(run_pak(&pak[..pak.len() - 3], 60, None).is_err());
        assert_eq!(
            run_pak(&pak, 0, None).err().map(|e| e.code()),
            Some("EXPORT_PLAYER_INVALID_TICKS")
        );
        // Sem project.toml o player não inventa cena.
        let no_manifest =
            write_pak(&[("scenes/main.scene.json".to_owned(), SCENE.into())]).unwrap_or_default();
        assert_eq!(
            run_pak(&no_manifest, 60, None).err().map(|e| e.code()),
            Some("EXPORT_PLAYER_ASSET_MISSING")
        );
    }

    fn pak_from(files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
        write_pak(
            &files
                .into_iter()
                .map(|(path, content)| (path.to_owned(), content))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default()
    }

    fn code_of(pak: &[u8]) -> Option<&'static str> {
        run_pak(pak, 60, None).err().map(|e| e.code())
    }

    #[test]
    fn invalid_manifest_variants_fail_structured() {
        // Manifesto ilegível (TOML quebrado).
        let pak = pak_from(vec![("project.toml", b"[[[quebrado".to_vec())]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Sem entry_scene.
        let manifest = MANIFEST.replace("entry_scene = \"main_hall\"\n", "");
        let pak = pak_from(vec![
            ("project.toml", manifest.into_bytes()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // entry_scene não declarada em scenes.
        let manifest = MANIFEST.replace(
            "entry_scene = \"main_hall\"",
            "entry_scene = \"outra_cena\"",
        );
        let pak = pak_from(vec![
            ("project.toml", manifest.into_bytes()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // tick_rate_hz fora da faixa.
        let manifest = MANIFEST.replace("tick_rate_hz = 60", "tick_rate_hz = 0");
        let pak = pak_from(vec![
            ("project.toml", manifest.into_bytes()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Cena declarada ausente no pacote.
        let pak = pak_from(vec![("project.toml", MANIFEST.into())]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_ASSET_MISSING"));
        // Documento não-UTF8.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", vec![0xff, 0xfe]),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
    }

    #[test]
    fn invalid_scene_variants_fail_structured() {
        // Cena sem entities.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            (
                "scenes/main.scene.json",
                br#"{"schema_version":1,"scene":{"id":"main_hall"}}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Entidade malformada para o modelo de cena.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            (
                "scenes/main.scene.json",
                br#"{"schema_version":1,"entities":[{"id":"hero","components":[{"type":"desconhecido"}]}]}"#
                    .to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Cena sem rigid_body: runtime recusa.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            (
                "scenes/main.scene.json",
                br#"{"schema_version":1,"entities":[{"id":"hero","components":[]}]}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("RUNTIME_NO_BODIES"));
    }

    #[test]
    fn script_reference_variants_fail_structured() {
        let scene_with = |components: &str| {
            format!(
                r#"{{"schema_version":1,"entities":[{{"id":"hero","transform":{{"position":[0.0,2.0,0.0]}},"components":[{{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{{"kind":"sphere","radius":0.5}}}},{components}]}}]}}"#
            )
        };
        // Script referenciado ausente no pacote.
        let scene = scene_with(r#"{"type":"script","module":"logic/hero.wasm"}"#);
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_ASSET_MISSING"));
        // Dois módulos distintos na cena de entrada.
        let scene = scene_with(
            r#"{"type":"script","module":"logic/a.wasm"},{"type":"script","module":"logic/b.wasm"}"#,
        );
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
            ("logic/a.wasm", vec![0, 97, 115, 109]),
            ("logic/b.wasm", vec![0, 97, 115, 109]),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_MULTIPLE_SCRIPTS"));
        // Entry diferente de on_tick.
        let scene = scene_with(r#"{"type":"script","module":"logic/a.wasm","entry":"on_start"}"#);
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
            ("logic/a.wasm", vec![0, 97, 115, 109]),
        ]);
        assert_eq!(
            code_of(&pak),
            Some("EXPORT_PLAYER_UNSUPPORTED_SCRIPT_ENTRY")
        );
        // WASM inválido anexado: runtime recusa.
        let scene = scene_with(r#"{"type":"script","module":"logic/a.wasm","entry":"on_tick"}"#);
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", scene.into_bytes()),
            ("logic/a.wasm", b"nao e wasm".to_vec()),
        ]);
        assert!(code_of(&pak).is_some_and(|c| c.starts_with("RUNTIME_")));
    }

    #[test]
    fn physics_document_variants_fail_structured() {
        // Dois documentos de física: mundo ambíguo.
        let pak = pak_with(vec![(
            "outro.physics.json".to_owned(),
            PHYSICS.as_bytes().to_vec(),
        )]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_AMBIGUOUS_WORLD"));
        // Gravidade malformada.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", SCENE.into()),
            (
                "world.physics.json",
                br#"{"schema_version":1,"world":{"gravity":[0.0,-9.81]}}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Substeps acima de u32.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", SCENE.into()),
            (
                "world.physics.json",
                br#"{"schema_version":1,"tick":{"substeps":4294967296}}"#.to_vec(),
            ),
        ]);
        assert_eq!(code_of(&pak), Some("EXPORT_PLAYER_INVALID_PROJECT"));
        // Sem documento de física: gravidade nula, roda igual.
        let pak = pak_from(vec![
            ("project.toml", MANIFEST.into()),
            ("scenes/main.scene.json", SCENE.into()),
        ]);
        assert!(run_pak(&pak, 10, None).is_ok());
        // Ticks acima do teto.
        assert_eq!(
            run_pak(&pak, MAX_TICKS + 1, None).err().map(|e| e.code()),
            Some("EXPORT_PLAYER_INVALID_TICKS")
        );
    }

    #[test]
    fn error_display_and_codes_are_stable() {
        let pak = pak_with(Vec::new());
        let mut tampered = pak;
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        let error = run_pak(&tampered, 60, None).err();
        assert!(error
            .as_ref()
            .is_some_and(|e| e.to_string().starts_with("EXPORT_PAK_HASH_MISMATCH: ")));
        assert!(error.is_some_and(|e| !e.message().is_empty()));
    }
}
