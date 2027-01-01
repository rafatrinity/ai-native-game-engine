//! Prova ponta a ponta do export standalone (issue #13): exporta um
//! projeto com o player real, copia o resultado para um diretório
//! isolado fora do workspace, executa o binário do jogo lá (sem rede,
//! sem MCP, sem os fontes) e confere o hash final contra o núcleo do
//! player; `.pak` adulterado falha com hash divergente.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_export::{
    export_project, run_pak, ArtifactIdentity, ArtifactInputFile, ArtifactProvenance,
    ArtifactToolchain,
};

static NONCE: AtomicU64 = AtomicU64::new(0);

/// Proveniência mínima só para o fallback inalcançável do
/// `unwrap_or_else` (o `assert!(is_ok)` anterior já reprova).
fn fallback_provenance() -> ArtifactProvenance {
    let digest = format!("sha256:{}", "0".repeat(64));
    ArtifactProvenance::new(ArtifactIdentity {
        source: ArtifactInputFile {
            path: "project.toml".to_owned(),
            sha256: digest.clone(),
        },
        includes: Vec::new(),
        defines: std::collections::BTreeMap::new(),
        toolchain: ArtifactToolchain {
            name: "engine-export".to_owned(),
            version: "0.0.0".to_owned(),
            checksum: digest,
        },
        target: "standalone-player".to_owned(),
        options: std::collections::BTreeMap::new(),
        dependencies: Vec::new(),
    })
    .unwrap_or_else(|_| std::process::abort())
}

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"ground","transform":{"position":[0.0,-0.5,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}},{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}]}]}"#;
const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60,"substeps":4}}"#;

fn leb(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn name(out: &mut Vec<u8>, text: &str) {
    leb(out, u32::try_from(text.len()).unwrap_or(0));
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    leb(out, u32::try_from(body.len()).unwrap_or(0));
    out.extend_from_slice(body);
}

/// Guest WASM mínimo da ABI `engine_v1`: aplica impulso `(2.0, 0, 0)`
/// na entidade de índice 1 (hero, na ordem de inserção da cena) a cada
/// tick. Mesmo padrão de montagem em bytes dos testes do runtime.
fn guest_impulse() -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    section(
        &mut out,
        1,
        &[
            3, 0x60, 0, 1, 0x7f, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f,
        ],
    );
    let mut imports = vec![2];
    name(&mut imports, "engine_v1");
    name(&mut imports, "abi_version");
    imports.extend_from_slice(&[0x00, 0]);
    name(&mut imports, "engine_v1");
    name(&mut imports, "apply_impulse");
    imports.extend_from_slice(&[0x00, 1]);
    section(&mut out, 2, &imports);
    section(&mut out, 3, &[1, 2]);
    let mut exports = vec![1];
    name(&mut exports, "on_tick");
    exports.extend_from_slice(&[0x00, 2]);
    section(&mut out, 7, &exports);
    let mut code = vec![0x41, 1];
    for value in [2.0_f64, 0.0, 0.0] {
        code.push(0x44);
        code.extend_from_slice(&value.to_le_bytes());
    }
    code.extend_from_slice(&[0x10, 1]); // call apply_impulse
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0);
    body.extend_from_slice(&code);
    body.push(0x0b);
    section(&mut out, 10, &body);
    out
}

struct TempDir {
    root: PathBuf,
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        // CARGO_TARGET_TMPDIR, não /tmp: o tmpfs de /tmp (512 MiB) não
        // comporta duas cópias do player debug (~263 MiB cada). O
        // diretório isolado continua só com executável + game.pak,
        // sem fontes do projeto e com ambiente limpo na execução.
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "engine-export-e2e-{label}-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        assert!(fs::create_dir_all(&root).is_ok());
        Self { root }
    }
}

fn write_project(root: &std::path::Path) {
    assert!(fs::create_dir_all(root.join("scenes")).is_ok());
    assert!(fs::create_dir_all(root.join("logic")).is_ok());
    assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
    assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
    assert!(fs::write(root.join("world.physics.json"), PHYSICS).is_ok());
    assert!(fs::write(root.join("logic/hero.wasm"), guest_impulse()).is_ok());
}

fn state_hash_of(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("state_hash="))
}

#[test]
fn exported_game_runs_isolated_and_hash_matches() {
    let project = TempDir::new("project");
    write_project(&project.root);
    let player = PathBuf::from(env!("CARGO_BIN_EXE_engine-player"));
    let output = project.root.join("dist/demo");
    let report = export_project(&project.root, &player, &output);
    assert!(report.is_ok(), "{report:?}");
    let report = report.unwrap_or_else(|_| engine_export::ExportReport {
        artifact_path: PathBuf::new(),
        artifact_sha256: String::new(),
        artifact_size_bytes: 0,
        pak_path: PathBuf::new(),
        pak_sha256: String::new(),
        pak_size_bytes: 0,
        packed_files: Vec::new(),
        provenance_path: PathBuf::new(),
        provenance: fallback_provenance(),
        diagnostics: Vec::new(),
    });
    assert!(report.packed_files.contains(&"logic/hero.wasm".to_owned()));
    // Proveniência do build (#49) validável, persistida ao lado do
    // artefato e relida pelo consumidor; o player real, sem
    // manifesto próprio, entra pelo digest de conteúdo em options
    // — dependencies é reservado a hash de identidade de
    // dependência com proveniência própria.
    assert!(report.provenance.validate().is_ok());
    // Encoding v1 preservado após a extração do contrato para
    // engine-artifact (fatia 3 da #49).
    assert_eq!(report.provenance.identity_version, 1);
    assert!(report.provenance.identity.dependencies.is_empty());
    assert_eq!(
        report
            .provenance
            .identity
            .options
            .get("player_content_sha256"),
        Some(&report.artifact_sha256)
    );
    let persisted = fs::read(&report.provenance_path).unwrap_or_default();
    let reread = ArtifactProvenance::from_json(&persisted);
    assert!(reread.is_ok(), "{reread:?}");
    assert_eq!(reread.ok().as_ref(), Some(&report.provenance));

    // Diretório isolado fora do workspace: só o executável e o .pak,
    // sem fontes do projeto e sem variáveis do ambiente de build.
    let isolated = TempDir::new("isolated");
    let copied = fs::copy(&output, isolated.root.join("demo"));
    assert!(
        copied.is_ok(),
        "copy {output:?} -> {:?}: {copied:?}",
        isolated.root
    );
    assert!(fs::copy(&report.pak_path, isolated.root.join("game.pak")).is_ok());
    assert!(fs::copy(
        &report.provenance_path,
        isolated.root.join(engine_export::PROVENANCE_NAME)
    )
    .is_ok());
    let run = Command::new(isolated.root.join("demo"))
        .current_dir(&isolated.root)
        .env_clear()
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .args(["--ticks", "60"])
        .output();
    assert!(run.is_ok(), "{run:?}");
    let run = run.unwrap_or_else(|_| std::process::abort());
    assert!(
        run.status.success(),
        "player isolado falhou: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    assert!(stdout.contains("scene=main_hall"), "{stdout}");
    assert!(stdout.contains("seed=42"), "{stdout}");
    assert!(stdout.contains("script=logic/hero.wasm"), "{stdout}");

    // Hash confere com o núcleo do player sobre os mesmos bytes e o
    // script WASM empacotado realmente roda (hash difere sem script).
    let pak_bytes = fs::read(isolated.root.join("game.pak")).unwrap_or_default();
    let expected = run_pak(&pak_bytes, 60, None);
    assert!(expected.is_ok(), "{expected:?}");
    assert_eq!(
        state_hash_of(&stdout),
        expected.map(|r| r.state_hash).ok().as_deref()
    );

    // .pak adulterado: o binário recusa antes de simular.
    let mut tampered = pak_bytes;
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    assert!(fs::write(isolated.root.join("game.pak"), tampered).is_ok());
    let run = Command::new(isolated.root.join("demo"))
        .current_dir(&isolated.root)
        .env_clear()
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .output();
    assert!(run.is_ok());
    let run = run.unwrap_or_else(|_| std::process::abort());
    assert!(!run.status.success(), "pak adulterado deveria falhar");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("EXPORT_PAK_HASH_MISMATCH"),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}
