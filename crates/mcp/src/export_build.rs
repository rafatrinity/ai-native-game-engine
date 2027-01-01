//! `export_build`: empacota o projeto em `game.pak` + binário do jogo.
//!
//! Fatia linux-x64: os demais targets do contrato v1
//! (`windows-x64`, `macos-arm64`, `steamdeck`) devolvem diagnóstico
//! estruturado `EXPORT_TARGET_UNSUPPORTED`, nunca um artefato falso.
//! O pacote é o `.pak` v1 determinístico de `engine_ir::pak`
//! (manifesto path/size/sha256 + payload): `project.toml`,
//! `*.scene.json`, `*.physics.json`, `*.material.json` e os `.wasm`
//! referenciados pelas cenas. Asset referenciado ausente falha antes
//! de qualquer escrita. O executável do jogo é a cópia do player
//! standalone (`engine-player`), localizado por `ENGINE_PLAYER_BIN`
//! ou como irmão do executável atual; ausente é
//! `EXPORT_PLAYER_NOT_FOUND`. `output_path` é o caminho do executável
//! relativo à raiz do projeto e o `game.pak` é gravado ao lado dele,
//! pela mesma escrita contida/anti-symlink do `render_capture`.
//!
//! Idempotência e deadline são os compartilhados: o registro de
//! `scene_patch::with_idempotency` (mesma chave+payload devolve a
//! resposta original sem reexportar; payload diferente é
//! `INTERNAL_IDEMPOTENCY_KEY_REUSE`) e checkpoints do `Deadline` no
//! scan, na leitura de assets e entre blocos de escrita. O perfil
//! (`release`/`debug`) não recompila nada nesta fatia: ele seleciona
//! qual build do player foi fornecida; a resposta registra isso em
//! diagnóstico `info` em vez de fingir uma compilação.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use engine_ir::pak::{is_valid_pak_path, referenced_assets, sha256_prefixed, write_pak};
use engine_ir::{DocumentKind, Severity};
use serde_json::{json, Value};

use super::render_capture::{write_artifact_pair, ArtifactDestination, ArtifactWrite};
use super::{io_error, load_project, project_root, Clock, Deadline, ToolError};

/// Nome fixo do pacote ao lado do executável do jogo.
const GAME_PAK_NAME: &str = "game.pak";
/// Nome do binário do player procurado ao lado do executável atual.
const PLAYER_BIN_NAME: &str = "engine-player";
/// Variável que aponta o player explicitamente.
const PLAYER_ENV: &str = "ENGINE_PLAYER_BIN";
/// Teto de bytes de um asset referenciado lido do disco (`.wasm`).
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
/// Teto de bytes do binário do player copiado.
const MAX_PLAYER_BYTES: u64 = 512 * 1024 * 1024;

const EXPORT_DESTINATION: ArtifactDestination<'static> = ArtifactDestination {
    code: "EXPORT_OUTPUT_PATH_UNSAFE",
    pointer: "/output_path",
    suggestion: "Use um output_path relativo dentro do projeto, sem symlink nos diretórios pais.",
    executable: true,
};
const PAK_DESTINATION: ArtifactDestination<'static> = ArtifactDestination {
    executable: false,
    ..EXPORT_DESTINATION
};

fn text<'a>(request: &'a Value, field: &str) -> Result<&'a str, ToolError> {
    request.get(field).and_then(Value::as_str).ok_or_else(|| {
        ToolError::new(
            "EXPORT_INVALID_REQUEST",
            format!("{field} ausente ou não é texto."),
            Some("Envie a request conforme export-build.request.schema.json."),
        )
        .pointer(format!("/{field}"))
    })
}

fn diagnostic_value(diagnostic: &engine_ir::Diagnostic) -> Value {
    json!({
        "code": diagnostic.code,
        "severity": match diagnostic.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        },
        "file": diagnostic.file,
        "line": diagnostic.line,
        "json_pointer": diagnostic.json_pointer,
        "message": diagnostic.message,
        "suggestion": diagnostic.suggestion,
        "retryable": diagnostic.retryable
    })
}

fn info_diagnostic(code: &str, file: Option<&str>, message: String) -> Value {
    json!({
        "code": code,
        "severity": "info",
        "file": file,
        "line": null,
        "json_pointer": null,
        "message": message,
        "suggestion": null,
        "retryable": false
    })
}

/// Lê um arquivo regular com teto de bytes (leitura limitada de
/// verdade: no máximo teto+1 entra em memória).
fn read_capped(path: &std::path::Path, cap: u64) -> Result<Vec<u8>, ToolError> {
    let file = fs::File::open(path).map_err(io_error)?;
    let mut content = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut content)
        .map_err(io_error)?;
    if content.len() as u64 > cap {
        return Err(ToolError::new(
            "EXPORT_TOO_LARGE",
            format!("Arquivo {} excede o teto de {cap} bytes.", path.display()),
            Some("Reduza o asset/player ou divida o projeto."),
        ));
    }
    Ok(content)
}

/// Asset referenciado lido contido na raiz do projeto: path inseguro,
/// symlink, não-regular ou ausente é `EXPORT_ASSET_MISSING` nomeando o
/// path — referência quebrada nunca vira omissão no pacote.
fn read_referenced_asset(root: &std::path::Path, relative: &str) -> Result<Vec<u8>, ToolError> {
    let missing = || {
        ToolError::new(
            "EXPORT_ASSET_MISSING",
            format!("Asset referenciado ausente no projeto: '{relative}'."),
            Some("Adicione o arquivo ao projeto ou corrija a referência na cena/manifesto."),
        )
        .file(relative.to_owned())
    };
    if !is_valid_pak_path(relative) {
        return Err(ToolError::new(
            "EXPORT_PAK_INVALID_PATH",
            format!("Asset referenciado com path inválido para o .pak: '{relative}'."),
            Some("Use path relativo sem '..' e só com letras, dígitos, '.', '_', '-' e '/'."),
        )
        .file(relative.to_owned()));
    }
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|_| missing())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(missing());
    }
    let canonical = path.canonicalize().map_err(|_| missing())?;
    if !canonical.starts_with(root) {
        return Err(missing());
    }
    read_capped(&canonical, MAX_ASSET_BYTES)
}

/// Localiza o player: `ENGINE_PLAYER_BIN` quando definida (e então ela
/// precisa existir — erro nomeia a variável), senão `engine-player`
/// irmão do executável atual. Ausente é erro estruturado acionável,
/// nunca um executável substituto.
fn locate_player() -> Result<PathBuf, ToolError> {
    if let Some(value) = std::env::var_os(PLAYER_ENV) {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Ok(path);
        }
        return Err(ToolError::new(
            "EXPORT_PLAYER_NOT_FOUND",
            format!(
                "{PLAYER_ENV} aponta para um player inexistente: {}.",
                path.display()
            ),
            Some("Corrija ENGINE_PLAYER_BIN ou remova a variável para usar o engine-player irmão do servidor."),
        ));
    }
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(PLAYER_BIN_NAME)));
    match sibling {
        Some(path) if path.is_file() => Ok(path),
        _ => Err(ToolError::new(
            "EXPORT_PLAYER_NOT_FOUND",
            "Binário do player (engine-player) não encontrado ao lado do servidor MCP.",
            Some("Compile o player (cargo build -p engine-export --bin engine-player) ao lado do servidor ou defina ENGINE_PLAYER_BIN."),
        )),
    }
}

pub(super) fn export_build(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let key = text(request, "idempotency_key")?;
    super::scene_patch::with_idempotency(key, request, deadline, || execute(request, deadline))
}

fn execute(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    let started = Clock::now();
    deadline.check()?;
    let target = text(request, "target")?;
    if target != "linux-x64" || !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err(ToolError::new(
            "EXPORT_TARGET_UNSUPPORTED",
            format!(
                "Target '{target}' não suportado nesta fatia; só linux-x64 exporta o player standalone."
            ),
            Some("Use target linux-x64; os demais targets entram em fatia futura com player próprio."),
        )
        .pointer("/target"));
    }
    let profile = text(request, "profile")?;
    let project_path = text(request, "project_path")?;
    let output_path = text(request, "output_path")?;
    if !is_valid_pak_path(output_path) {
        return Err(ToolError::new(
            "EXPORT_OUTPUT_PATH_UNSAFE",
            format!("output_path inválido: '{output_path}' (relativo ao projeto, sem '..')."),
            Some("Use um caminho como dist/<jogo> dentro do projeto."),
        )
        .pointer("/output_path"));
    }
    // REV-001: executável e pacote são arquivos distintos; se
    // `output_path` é o próprio `game.pak` ao lado (raiz ou subdir),
    // a escrita do executável sobrescreveria o pacote retornando
    // sucesso. `is_valid_pak_path` já garante a forma normalizada
    // (sem '.', '..' nem separadores repetidos), então a igualdade
    // textual é a igualdade dos caminhos normalizados. Recusado
    // aqui, antes de carregar o projeto e de qualquer escrita.
    let pak_relative = match output_path.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{GAME_PAK_NAME}"),
        None => GAME_PAK_NAME.to_owned(),
    };
    if output_path == pak_relative {
        return Err(ToolError::new(
            "EXPORT_OUTPUT_PATH_UNSAFE",
            format!(
                "output_path '{output_path}' colide com o {GAME_PAK_NAME} gravado ao lado do executável."
            ),
            Some("Use um nome de executável diferente de game.pak, como dist/<jogo>."),
        )
        .pointer("/output_path"));
    }
    // Mesmo lock inter-processo do `scene_patch`: o export lê um
    // retrato consistente e nunca concorre com uma escrita em curso.
    let _project_lock =
        super::scene_patch::acquire_project_lock(&project_root(project_path)?, deadline)?;
    let loaded = load_project(project_path, deadline)?;
    deadline.check()?;

    // Coleta: documentos empacotáveis já varridos + assets
    // referenciados (cenas/chunks/materiais/scripts/meshes). Referência
    // ausente falha aqui, antes da validação genérica e de escrever.
    let mut files: BTreeMap<String, Vec<u8>> = loaded
        .raw
        .iter()
        .filter(|(path, _)| {
            path.as_str() == "project.toml"
                || matches!(
                    DocumentKind::from_path(path),
                    Some(DocumentKind::Scene | DocumentKind::Material | DocumentKind::Physics)
                )
        })
        .map(|(path, content)| (path.clone(), content.clone()))
        .collect();
    for referenced in referenced_assets(&loaded.project) {
        deadline.check()?;
        if let std::collections::btree_map::Entry::Vacant(entry) = files.entry(referenced) {
            let content = read_referenced_asset(&loaded.root, entry.key())?;
            entry.insert(content);
        }
    }
    // Fatia 1 da #127: dependências declaradas dos glTF empacotados
    // (.bin/imagens) entram relativas ao mesh, como no export
    // standalone; ausente/escapando é falha antes de escrever.
    let meshes: Vec<String> = files
        .keys()
        .filter(|path| path.ends_with(".gltf") || path.ends_with(".glb"))
        .cloned()
        .collect();
    for mesh in meshes {
        deadline.check()?;
        let bytes = files.get(&mesh).cloned().unwrap_or_default();
        let dependencies =
            engine_assets::declared_dependency_paths(&mesh, &bytes).map_err(|diagnostics| {
                let first = diagnostics.into_iter().next();
                match first {
                    Some(d) => ToolError::new(&d.code, &d.message, d.suggestion.as_deref()),
                    None => ToolError::new(
                        "ASSET_DEPENDENCY_INVALID",
                        "Dependência de glTF inválida.",
                        None,
                    ),
                }
            })?;
        for dependency in dependencies {
            deadline.check()?;
            if let std::collections::btree_map::Entry::Vacant(entry) = files.entry(dependency) {
                let content = read_referenced_asset(&loaded.root, entry.key())?;
                entry.insert(content);
            }
        }
    }
    // A saída nunca sobrescreve documento/asset do próprio projeto
    // (output_path = "project.toml" destruiria o manifesto).
    if files.contains_key(output_path) || files.contains_key(&pak_relative) {
        return Err(ToolError::new(
            "EXPORT_OUTPUT_PATH_UNSAFE",
            format!("output_path '{output_path}' colide com arquivo do projeto empacotado."),
            Some("Use um caminho de saída fora dos documentos/assets, como dist/<jogo>."),
        )
        .pointer("/output_path"));
    }
    // Mais de um documento de física não tem seleção de mundo (mesma
    // regra do physics_step e do player): falha no export, não no jogo.
    let physics_documents = files
        .keys()
        .filter(|path| DocumentKind::from_path(path) == Some(DocumentKind::Physics))
        .count();
    if physics_documents > 1 {
        return Err(ToolError::new(
            "EXPORT_AMBIGUOUS_WORLD",
            "O projeto contém mais de um documento de física; não há seleção de mundo definida.",
            Some("Mantenha um único documento .physics.json nesta fatia."),
        ));
    }
    if let Some(diagnostic) = loaded
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
    {
        let mut error = ToolError::new(
            &diagnostic.code,
            &diagnostic.message,
            diagnostic.suggestion.as_deref(),
        );
        error.file = diagnostic.file.clone().map(String::into_boxed_str);
        error.line = diagnostic.line;
        error.json_pointer = diagnostic.json_pointer.clone().map(String::into_boxed_str);
        return Err(error);
    }
    deadline.check()?;
    let packed_files: Vec<String> = files.keys().cloned().collect();
    let entries: Vec<(String, Vec<u8>)> = files.into_iter().collect();
    let pak_bytes = write_pak(&entries).map_err(|error| {
        ToolError::new(
            error.code(),
            error.message(),
            Some("Reduza o projeto ou corrija os paths referenciados."),
        )
    })?;

    let player_path = locate_player()?;
    deadline.check()?;
    let player_bytes = read_capped(&player_path, MAX_PLAYER_BYTES)?;
    if player_bytes.is_empty() {
        return Err(ToolError::new(
            "EXPORT_PLAYER_NOT_FOUND",
            format!("Binário do player vazio: {}.", player_path.display()),
            Some("Recompile o player ou corrija ENGINE_PLAYER_BIN."),
        ));
    }

    // Par transacional (REV-004/REV-005): destinos validados e
    // temporários + backups dos dois preparados antes de
    // publicar, identidade (dev+ino) dos originais revalidada
    // antes de cada rename; pacote primeiro, executável por
    // último, e falha na segunda publicação (ou deadline entre
    // elas, ou destino substituído concorrentemente) restaura a
    // versão anterior dos dois preservando o arquivo
    // concorrente — nunca um arquivo novo ao lado do velho.
    write_artifact_pair(
        &loaded.root,
        &ArtifactWrite {
            relative: &pak_relative,
            bytes: &pak_bytes,
            destination: &PAK_DESTINATION,
        },
        &ArtifactWrite {
            relative: output_path,
            bytes: &player_bytes,
            destination: &EXPORT_DESTINATION,
        },
        deadline,
    )?;
    deadline.check()?;

    let mut diagnostics: Vec<Value> = loaded
        .diagnostics
        .iter()
        .filter(|d| d.severity != Severity::Error)
        .map(diagnostic_value)
        .collect();
    diagnostics.push(info_diagnostic(
        "EXPORT_PAK_WRITTEN",
        Some(&pak_relative),
        format!(
            "game.pak determinístico com {} arquivo(s) ({}), {} bytes, {}.",
            packed_files.len(),
            packed_files.join(", "),
            pak_bytes.len(),
            sha256_prefixed(&pak_bytes)
        ),
    ));
    diagnostics.push(info_diagnostic(
        "EXPORT_PROFILE_PREBUILT_PLAYER",
        None,
        format!(
            "Perfil '{profile}' não recompila nesta fatia: o executável é a cópia do player fornecido ({}).",
            player_path.display()
        ),
    ));
    Ok(json!({
        "artifact": {
            "path": output_path,
            "sha256": sha256_prefixed(&player_bytes),
            "size_bytes": player_bytes.len()
        },
        "build_ms": started.elapsed().as_secs_f64() * 1000.0,
        "diagnostics": diagnostics
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    static NONCE: AtomicU64 = AtomicU64::new(0);
    /// Serializa a manipulação de `ENGINE_PLAYER_BIN` entre os testes
    /// deste módulo (o processo de teste é compartilhado).
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;
    const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60}}"#;

    struct Fixture {
        dir: String,
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
            let dir = format!(".mcp-export-test-{}-{nonce}", std::process::id());
            let root = PathBuf::from(&dir);
            assert!(fs::create_dir_all(root.join("scenes")).is_ok());
            assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
            assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
            assert!(fs::write(root.join("world.physics.json"), PHYSICS).is_ok());
            Self { dir, root }
        }

        fn request(&self, key: &str, target: &str, output: &str) -> Value {
            json!({
                "contract_version": 1,
                "project_path": self.dir,
                "target": target,
                "profile": "debug",
                "output_path": output,
                "idempotency_key": key,
            })
        }

        fn fake_player(&self) -> PathBuf {
            let player = self.root.join("fake-player");
            assert!(fs::write(&player, b"FAKE-PLAYER").is_ok());
            player.canonicalize().unwrap_or(player)
        }
    }

    fn with_player_env<T>(value: Option<&std::path::Path>, run: impl FnOnce() -> T) -> T {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match value {
            Some(path) => std::env::set_var(PLAYER_ENV, path),
            None => std::env::remove_var(PLAYER_ENV),
        }
        let result = run();
        std::env::remove_var(PLAYER_ENV);
        result
    }

    #[test]
    fn export_success_writes_pak_and_player_copy() {
        let fixture = Fixture::new();
        let player = fixture.fake_player();
        let deadline = Deadline::from_request(&json!({}));
        let response = with_player_env(Some(&player), || {
            export_build(
                &fixture.request("unit-export-0001", "linux-x64", "dist/demo"),
                &deadline,
            )
        });
        assert!(response.is_ok(), "{response:?}");
        let response = response.unwrap_or(Value::Null);
        assert_eq!(response["artifact"]["path"], "dist/demo");
        assert_eq!(response["artifact"]["size_bytes"], 11);
        assert_eq!(
            fs::read(fixture.root.join("dist/demo")).unwrap_or_default(),
            b"FAKE-PLAYER"
        );
        let pak = fs::read(fixture.root.join("dist/game.pak")).unwrap_or_default();
        let read = engine_ir::pak::read_pak(&pak);
        assert!(read.is_ok(), "{read:?}");
        let paths: Vec<&str> = read
            .as_ref()
            .map(|p| p.entries().iter().map(|e| e.path.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(
            paths,
            [
                "project.toml",
                "scenes/main.scene.json",
                "world.physics.json"
            ]
        );
    }

    #[test]
    fn export_packs_mesh_and_declared_gltf_dependency() {
        // Fatia 1 da #127: mesh_renderer + dependência externa do
        // glTF entram no .pak do export_build, como no standalone.
        let fixture = Fixture::new();
        let scene = SCENE.replace(
            r#"{"type":"rigid_body""#,
            r#"{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"},{"type":"rigid_body""#,
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        for dir in ["assets", "materials"] {
            assert!(fs::create_dir_all(fixture.root.join(dir)).is_ok());
        }
        assert!(fs::write(
            fixture.root.join("materials/hero.material.json"),
            r#"{"schema_version":1,"material":{"id":"hero","name":"Hero"},"shading_model":"pbr_metallic_roughness","base_color":[1.0,0.0,0.0,1.0],"metallic":0.0,"roughness":0.9}"#
        )
        .is_ok());
        assert!(fs::write(
            fixture.root.join("assets/hero.gltf"),
            br#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":4,"uri":"hero.bin"}]}"#
        )
        .is_ok());
        assert!(fs::write(fixture.root.join("assets/hero.bin"), [1, 2, 3, 4]).is_ok());
        let player = fixture.fake_player();
        let deadline = Deadline::from_request(&json!({}));
        let response = with_player_env(Some(&player), || {
            export_build(
                &fixture.request("unit-export-1271", "linux-x64", "dist/demo"),
                &deadline,
            )
        });
        assert!(response.is_ok(), "{response:?}");
        let pak = fs::read(fixture.root.join("dist/game.pak")).unwrap_or_default();
        let read = engine_ir::pak::read_pak(&pak);
        assert!(read.is_ok(), "{read:?}");
        let paths: Vec<&str> = read
            .as_ref()
            .map(|p| p.entries().iter().map(|e| e.path.as_str()).collect())
            .unwrap_or_default();
        assert!(paths.contains(&"assets/hero.gltf"), "{paths:?}");
        assert!(paths.contains(&"assets/hero.bin"), "{paths:?}");
    }

    #[test]
    fn export_never_truncates_preexisting_temp_files() {
        // REV-003 (lado MCP): arquivo preexistente no caminho
        // previsível do temporário do executável e do game.pak nunca
        // é truncado; a escrita cria temp exclusivo (create_new) e
        // tenta outro nome em colisão, preservando os originais byte
        // a byte e concluindo o export.
        let fixture = Fixture::new();
        let player = fixture.fake_player();
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(&dist).is_ok());
        let pid = std::process::id();
        let pak_temp = dist.join(format!(".game.pak.tmp-{pid}"));
        let exe_temp = dist.join(format!(".demo.tmp-{pid}"));
        assert!(fs::write(&pak_temp, b"ORIGINAL-PAK-TEMP").is_ok());
        assert!(fs::write(&exe_temp, b"ORIGINAL-EXE-TEMP").is_ok());
        // REV-004: idem para o backup previsível do par (hard link
        // colide e tenta outro nome, sem substituir o plantado).
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let pak_bak = dist.join(format!(".game.pak.bak-{pid}"));
        let exe_bak = dist.join(format!(".demo.bak-{pid}"));
        assert!(fs::write(&pak_bak, b"ORIGINAL-PAK-BAK").is_ok());
        assert!(fs::write(&exe_bak, b"ORIGINAL-EXE-BAK").is_ok());
        let deadline = Deadline::from_request(&json!({}));
        let response = with_player_env(Some(&player), || {
            export_build(
                &fixture.request("unit-export-3001", "linux-x64", "dist/demo"),
                &deadline,
            )
        });
        assert!(response.is_ok(), "{response:?}");
        assert_eq!(
            fs::read(&pak_temp).unwrap_or_default(),
            b"ORIGINAL-PAK-TEMP",
            "temp do pak preservado byte a byte"
        );
        assert_eq!(
            fs::read(&exe_temp).unwrap_or_default(),
            b"ORIGINAL-EXE-TEMP",
            "temp do executável preservado byte a byte"
        );
        assert_eq!(
            fs::read(&pak_bak).unwrap_or_default(),
            b"ORIGINAL-PAK-BAK",
            "backup plantado do pak preservado byte a byte"
        );
        assert_eq!(
            fs::read(&exe_bak).unwrap_or_default(),
            b"ORIGINAL-EXE-BAK",
            "backup plantado do executável preservado byte a byte"
        );
        assert_eq!(
            fs::read(dist.join("demo")).unwrap_or_default(),
            b"FAKE-PLAYER"
        );
        assert!(dist.join("game.pak").exists());
    }

    #[test]
    fn export_directory_destination_preserves_previous_pair() {
        // REV-004 (lado MCP): destino diretório é recusado antes de
        // publicar qualquer arquivo do par; a versão anterior do
        // outro arquivo sobrevive byte a byte.
        let fixture = Fixture::new();
        let player = fixture.fake_player();
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(dist.join("demo")).is_ok());
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        let deadline = Deadline::from_request(&json!({}));
        let error = with_player_env(Some(&player), || {
            export_build(
                &fixture.request("unit-export-4001", "linux-x64", "dist/demo"),
                &deadline,
            )
        })
        .err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("EXPORT_OUTPUT_PATH_UNSAFE")
        );
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("game.pak")).unwrap_or_default()),
            sha256_prefixed(b"OLD-PAK"),
            "game.pak anterior preservado"
        );
        assert!(dist.join("demo").is_dir(), "diretório intacto");

        let fixture = Fixture::new();
        let player = fixture.fake_player();
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(dist.join("game.pak")).is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let error = with_player_env(Some(&player), || {
            export_build(
                &fixture.request("unit-export-4002", "linux-x64", "dist/demo"),
                &deadline,
            )
        })
        .err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("EXPORT_OUTPUT_PATH_UNSAFE")
        );
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("demo")).unwrap_or_default()),
            sha256_prefixed(b"OLD-EXE"),
            "executável anterior preservado"
        );
        assert!(dist.join("game.pak").is_dir(), "diretório intacto");
    }

    #[test]
    fn forced_second_publish_failure_restores_both_originals() {
        // REV-004 (lado MCP): falha forçada no segundo rename
        // (executável) depois do primeiro (game.pak) publicado
        // restaura os dois originais byte a byte; sem originais,
        // nenhum arquivo do par fica publicado sozinho.
        use super::super::render_capture::{
            prepare_artifact, prepare_artifact_backup, publish_artifact_pair,
        };
        let fixture = Fixture::new();
        let root = fixture.root.canonicalize().unwrap_or_default();
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let deadline = Deadline::from_request(&json!({}));
        let mut pak = prepare_artifact(
            &root,
            "dist/game.pak",
            b"NEW-PAK",
            &deadline,
            &PAK_DESTINATION,
        );
        let mut exe = prepare_artifact(
            &root,
            "dist/demo",
            b"NEW-EXE",
            &deadline,
            &EXPORT_DESTINATION,
        );
        assert!(pak.is_ok() && exe.is_ok());
        if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
            assert!(prepare_artifact_backup(pak).is_ok());
            assert!(prepare_artifact_backup(exe).is_ok());
            let exe_target = root.join("dist/demo");
            let mut rename = |from: &std::path::Path, to: &std::path::Path| {
                let from_name = from
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if to == exe_target && from_name.contains(".tmp-") {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "falha forçada na segunda publicação",
                    ));
                }
                fs::rename(from, to)
            };
            assert!(publish_artifact_pair(&root, pak, exe, &deadline, &mut rename).is_err());
        }
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("game.pak")).unwrap_or_default()),
            sha256_prefixed(b"OLD-PAK"),
            "game.pak original restaurado pelo rollback"
        );
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("demo")).unwrap_or_default()),
            sha256_prefixed(b"OLD-EXE"),
            "executável original intacto"
        );
        let leftovers: Vec<String> = fs::read_dir(&dist)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.contains(".tmp-") || name.contains(".bak-"))
                    .collect()
            })
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "sem sobras: {leftovers:?}");

        // Sem versão anterior: falha na segunda publicação remove o
        // primeiro arquivo em vez de deixá-lo sozinho.
        let pak = prepare_artifact(
            &root,
            "dist2/game.pak",
            b"NEW-PAK",
            &deadline,
            &PAK_DESTINATION,
        );
        let exe = prepare_artifact(
            &root,
            "dist2/demo",
            b"NEW-EXE",
            &deadline,
            &EXPORT_DESTINATION,
        );
        assert!(pak.is_ok() && exe.is_ok());
        if let (Ok(pak), Ok(exe)) = (pak, exe) {
            let exe_target = root.join("dist2/demo");
            let mut rename = |from: &std::path::Path, to: &std::path::Path| {
                if to == exe_target {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "falha forçada na segunda publicação",
                    ));
                }
                fs::rename(from, to)
            };
            assert!(publish_artifact_pair(&root, &pak, &exe, &deadline, &mut rename).is_err());
        }
        assert!(
            !fixture.root.join("dist2/game.pak").exists(),
            "par não publicado pela metade"
        );
        assert!(!fixture.root.join("dist2/demo").exists());
    }

    #[test]
    fn pair_publication_edge_failures_preserve_originals() {
        // REV-004 (lado MCP), bordas: rollback também falho preserva
        // o backup nomeado no erro; destino que aparece durante a
        // preparação não é sobrescrito; discard não toca o original.
        use super::super::render_capture::{
            prepare_artifact, prepare_artifact_backup, publish_artifact_pair,
        };
        let fixture = Fixture::new();
        let root = fixture.root.canonicalize().unwrap_or_default();
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let deadline = Deadline::from_request(&json!({}));
        let mut pak = prepare_artifact(
            &root,
            "dist/game.pak",
            b"NEW-PAK",
            &deadline,
            &PAK_DESTINATION,
        );
        let mut exe = prepare_artifact(
            &root,
            "dist/demo",
            b"NEW-EXE",
            &deadline,
            &EXPORT_DESTINATION,
        );
        assert!(pak.is_ok() && exe.is_ok());
        if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
            assert!(prepare_artifact_backup(pak).is_ok());
            assert!(prepare_artifact_backup(exe).is_ok());
            let mut rename = |from: &std::path::Path, to: &std::path::Path| {
                let from_name = from
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if from_name.contains(".tmp-") && to.ends_with("demo")
                    || from_name.contains(".bak-")
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "falha forçada",
                    ));
                }
                fs::rename(from, to)
            };
            let error = publish_artifact_pair(&root, pak, exe, &deadline, &mut rename).err();
            assert!(
                error
                    .map(|e| e.message.to_string())
                    .is_some_and(|m| m.contains("original preservado em")),
                "erro nomeia o backup de recuperação"
            );
        }
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
        let backups: Vec<Vec<u8>> = fs::read_dir(&dist)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .contains(".game.pak.bak-")
                    })
                    .map(|entry| fs::read(entry.path()).unwrap_or_default())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(backups, [b"OLD-PAK".to_vec()], "backup preservado");

        // Destino que aparece entre preparar e publicar: recusado.
        let dist = fixture.root.join("dist2");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let mut pak = prepare_artifact(
            &root,
            "dist2/game.pak",
            b"NEW-PAK",
            &deadline,
            &PAK_DESTINATION,
        );
        let mut exe = prepare_artifact(
            &root,
            "dist2/demo",
            b"NEW-EXE",
            &deadline,
            &EXPORT_DESTINATION,
        );
        assert!(pak.is_ok() && exe.is_ok());
        assert!(fs::write(dist.join("game.pak"), b"APPEARED").is_ok());
        if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
            assert!(
                prepare_artifact_backup(pak).is_ok(),
                "sem original, sem backup"
            );
            assert!(prepare_artifact_backup(exe).is_ok());
            assert!(
                publish_artifact_pair(&root, pak, exe, &deadline, &mut |from, to| {
                    fs::rename(from, to)
                })
                .is_err()
            );
        }
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"APPEARED"
        );
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");

        // Discard de preparado com backup não toca o original.
        let mut prepared = prepare_artifact(
            &root,
            "dist2/demo",
            b"NEW-EXE",
            &deadline,
            &EXPORT_DESTINATION,
        );
        assert!(prepared.is_ok());
        if let Ok(prepared) = &mut prepared {
            assert!(prepare_artifact_backup(prepared).is_ok());
            prepared.discard();
        }
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
    }

    #[test]
    fn concurrent_destination_substitution_aborts_preserving_concurrent_file() {
        // REV-005 (lado MCP): destino substituído por outro inode
        // entre preparação e publicação — antes do primeiro rename,
        // entre os dois renames ou sobre o primeiro já publicado —
        // aborta sem sobrescrever o arquivo concorrente; o outro
        // lado volta ao original (rollback) e o original do lado
        // substituído fica no backup nomeado no erro.
        use super::super::render_capture::{
            prepare_artifact, prepare_artifact_backup, publish_artifact_pair,
        };
        let fixture = Fixture::new();
        let root = fixture.root.canonicalize().unwrap_or_default();
        let deadline = Deadline::from_request(&json!({}));
        let substitute = |target: &std::path::Path, content: &[u8]| {
            let concurrent = target.with_extension("concurrent");
            assert!(fs::write(&concurrent, content).is_ok());
            assert!(fs::rename(&concurrent, target).is_ok());
        };
        let prepare_pair = |relative_dir: &str| {
            let dist = fixture.root.join(relative_dir);
            assert!(fs::create_dir_all(&dist).is_ok());
            assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
            assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
            let mut pak = prepare_artifact(
                &root,
                &format!("{relative_dir}/game.pak"),
                b"NEW-PAK",
                &deadline,
                &PAK_DESTINATION,
            );
            let mut exe = prepare_artifact(
                &root,
                &format!("{relative_dir}/demo"),
                b"NEW-EXE",
                &deadline,
                &EXPORT_DESTINATION,
            );
            assert!(pak.is_ok() && exe.is_ok());
            if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
                assert!(prepare_artifact_backup(pak).is_ok());
                assert!(prepare_artifact_backup(exe).is_ok());
            }
            (dist, pak, exe)
        };
        let backup_contents = |dist: &std::path::Path, needle: &str| -> Vec<Vec<u8>> {
            fs::read_dir(dist)
                .map(|entries| {
                    entries
                        .filter_map(|entry| entry.ok())
                        .filter(|entry| entry.file_name().to_string_lossy().contains(needle))
                        .map(|entry| fs::read(entry.path()).unwrap_or_default())
                        .collect()
                })
                .unwrap_or_default()
        };

        // Segundo destino substituído antes da publicação.
        let (dist, pak, exe) = prepare_pair("dist");
        substitute(&dist.join("demo"), b"CONCURRENT-EXE");
        let mut message = String::new();
        if let (Ok(pak), Ok(exe)) = (&pak, &exe) {
            let error = publish_artifact_pair(&root, pak, exe, &deadline, &mut |from, to| {
                fs::rename(from, to)
            })
            .err();
            assert!(error.is_some(), "substituição deve abortar");
            message = error.map(|e| e.message.to_string()).unwrap_or_default();
        }
        assert_eq!(
            fs::read(dist.join("demo")).unwrap_or_default(),
            b"CONCURRENT-EXE",
            "arquivo concorrente preservado"
        );
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"OLD-PAK",
            "primeiro original intacto"
        );
        assert_eq!(
            backup_contents(&dist, ".demo.bak-"),
            [b"OLD-EXE".to_vec()],
            "original do lado substituído preservado no backup"
        );
        assert!(
            message.contains(".demo.bak-"),
            "erro nomeia o backup: {message}"
        );

        // Primeiro destino substituído antes da publicação.
        let (dist, pak, exe) = prepare_pair("dist2");
        substitute(&dist.join("game.pak"), b"CONCURRENT-PAK");
        if let (Ok(pak), Ok(exe)) = (&pak, &exe) {
            assert!(
                publish_artifact_pair(&root, pak, exe, &deadline, &mut |from, to| {
                    fs::rename(from, to)
                })
                .is_err(),
                "substituição do primeiro deve abortar"
            );
        }
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"CONCURRENT-PAK"
        );
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
        assert_eq!(
            backup_contents(&dist, ".game.pak.bak-"),
            [b"OLD-PAK".to_vec()]
        );

        // Segundo destino substituído entre os dois renames.
        let (dist, pak, exe) = prepare_pair("dist3");
        if let (Ok(pak), Ok(exe)) = (&pak, &exe) {
            let pak_target = root.join("dist3/game.pak");
            let exe_target = dist.join("demo");
            let mut rename = |from: &std::path::Path, to: &std::path::Path| {
                let result = fs::rename(from, to);
                if result.is_ok() && to == pak_target {
                    substitute(&exe_target, b"CONCURRENT-EXE");
                }
                result
            };
            assert!(
                publish_artifact_pair(&root, pak, exe, &deadline, &mut rename).is_err(),
                "substituição entre renames deve abortar"
            );
        }
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"OLD-PAK",
            "rollback restaura o primeiro original"
        );
        assert_eq!(
            fs::read(dist.join("demo")).unwrap_or_default(),
            b"CONCURRENT-EXE",
            "concorrente entre renames preservado"
        );
        assert_eq!(backup_contents(&dist, ".demo.bak-"), [b"OLD-EXE".to_vec()]);

        // Primeiro destino substituído depois de publicado e
        // segundo rename falho: rollback não sobrescreve o
        // concorrente; original fica no backup.
        let (dist, pak, exe) = prepare_pair("dist4");
        if let (Ok(pak), Ok(exe)) = (&pak, &exe) {
            let pak_target = root.join("dist4/game.pak");
            let exe_target = root.join("dist4/demo");
            let mut rename = |from: &std::path::Path, to: &std::path::Path| {
                let from_name = from
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if to == exe_target && from_name.contains(".tmp-") {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "falha forçada na segunda publicação",
                    ));
                }
                let result = fs::rename(from, to);
                if result.is_ok() && to == pak_target && from_name.contains(".tmp-") {
                    substitute(&pak_target, b"CONCURRENT-PAK");
                }
                result
            };
            assert!(publish_artifact_pair(&root, pak, exe, &deadline, &mut rename).is_err());
        }
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"CONCURRENT-PAK",
            "rollback não sobrescreve o concorrente"
        );
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
        assert_eq!(
            backup_contents(&dist, ".game.pak.bak-"),
            [b"OLD-PAK".to_vec()],
            "original preservado no backup quando o rollback é barrado"
        );

        // Substituição antes do backup: nenhum backup do arquivo
        // concorrente é criado e a preparação aborta.
        let dist = fixture.root.join("dist5");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let mut exe = prepare_artifact(
            &root,
            "dist5/demo",
            b"NEW-EXE",
            &deadline,
            &EXPORT_DESTINATION,
        );
        assert!(exe.is_ok());
        substitute(&dist.join("demo"), b"CONCURRENT-EXE");
        if let Ok(exe) = &mut exe {
            assert!(
                prepare_artifact_backup(exe).is_err(),
                "backup de substituto concorrente recusado"
            );
            let _ = exe.discard();
        }
        assert_eq!(
            fs::read(dist.join("demo")).unwrap_or_default(),
            b"CONCURRENT-EXE"
        );
        assert!(backup_contents(&dist, ".demo.bak-").is_empty());

        // Temporário substituído entre preparação e publicação:
        // aborta, originais intactos e o temporário concorrente
        // não é removido pela limpeza.
        let (dist, pak, exe) = prepare_pair("dist6");
        let temp = dist.join(format!(".game.pak.tmp-{}", std::process::id()));
        substitute(&temp, b"CONCURRENT-TEMP");
        if let (Ok(pak), Ok(exe)) = (&pak, &exe) {
            assert!(
                publish_artifact_pair(&root, pak, exe, &deadline, &mut |from, to| {
                    fs::rename(from, to)
                })
                .is_err(),
                "temporário substituído deve abortar"
            );
        }
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"OLD-PAK"
        );
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
        assert_eq!(
            fs::read(&temp).unwrap_or_default(),
            b"CONCURRENT-TEMP",
            "limpeza não remove arquivo concorrente no caminho do temporário"
        );

        // Backup substituído depois do primeiro rename e segundo
        // rename falho: rollback barrado sem renomear o backup
        // concorrente sobre o destino.
        let (dist, pak, exe) = prepare_pair("dist7");
        let backup = dist.join(format!(".game.pak.bak-{}", std::process::id()));
        if let (Ok(pak), Ok(exe)) = (&pak, &exe) {
            let pak_target = root.join("dist7/game.pak");
            let exe_target = root.join("dist7/demo");
            let backup_path = backup.clone();
            let mut rename = |from: &std::path::Path, to: &std::path::Path| {
                let from_name = from
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if to == exe_target && from_name.contains(".tmp-") {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "falha forçada na segunda publicação",
                    ));
                }
                let result = fs::rename(from, to);
                if result.is_ok() && to == pak_target && from_name.contains(".tmp-") {
                    substitute(&backup_path, b"CONCURRENT-BACKUP");
                }
                result
            };
            let error = publish_artifact_pair(&root, pak, exe, &deadline, &mut rename).err();
            assert!(
                error
                    .map(|e| e.message.to_string())
                    .is_some_and(|m| m.contains("backup substituído")),
                "erro nomeia o backup substituído"
            );
        }
        assert_eq!(
            fs::read(&backup).unwrap_or_default(),
            b"CONCURRENT-BACKUP",
            "backup concorrente preservado"
        );
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
    }

    #[test]
    fn export_guards_fail_structured() {
        let fixture = Fixture::new();
        let player = fixture.fake_player();
        let deadline = Deadline::from_request(&json!({}));
        let run = |request: Value| {
            with_player_env(Some(&player), || export_build(&request, &deadline))
                .err()
                .map(|e| e.code.to_string())
        };
        assert_eq!(
            run(fixture.request("unit-export-1001", "macos-arm64", "dist/demo")).as_deref(),
            Some("EXPORT_TARGET_UNSUPPORTED")
        );
        assert_eq!(
            run(fixture.request("unit-export-1002", "linux-x64", "../demo")).as_deref(),
            Some("EXPORT_OUTPUT_PATH_UNSAFE")
        );
        // Saída sobre o manifesto é recusada sem destruí-lo.
        assert_eq!(
            run(fixture.request("unit-export-1003", "linux-x64", "project.toml")).as_deref(),
            Some("EXPORT_OUTPUT_PATH_UNSAFE")
        );
        assert_eq!(
            fs::read_to_string(fixture.root.join("project.toml")).unwrap_or_default(),
            MANIFEST
        );
        // REV-001: output_path igual ao game.pak ao lado (raiz e
        // subdir) sobrescreveria o pacote com o executável retornando
        // sucesso; é recusado antes de qualquer escrita.
        for (key, output) in [
            ("unit-export-1006", "game.pak"),
            ("unit-export-1007", "dist/game.pak"),
        ] {
            assert_eq!(
                run(fixture.request(key, "linux-x64", output)).as_deref(),
                Some("EXPORT_OUTPUT_PATH_UNSAFE"),
                "{output}"
            );
        }
        assert!(!fixture.root.join("game.pak").exists());
        assert!(!fixture.root.join("dist/game.pak").exists());
        // Segundo documento de física: mundo ambíguo.
        assert!(fs::write(fixture.root.join("outro.physics.json"), PHYSICS).is_ok());
        assert_eq!(
            run(fixture.request("unit-export-1004", "linux-x64", "dist/demo")).as_deref(),
            Some("EXPORT_AMBIGUOUS_WORLD")
        );
        assert!(fs::remove_file(fixture.root.join("outro.physics.json")).is_ok());
        // Projeto inválido (entry_scene inexistente).
        let manifest = MANIFEST.replace(
            "entry_scene = \"main_hall\"",
            "entry_scene = \"nao_existe\"",
        );
        assert!(fs::write(fixture.root.join("project.toml"), manifest).is_ok());
        assert!(run(fixture.request("unit-export-1005", "linux-x64", "dist/demo")).is_some());
    }

    #[test]
    fn export_missing_player_and_asset_fail_structured() {
        let fixture = Fixture::new();
        let deadline = Deadline::from_request(&json!({}));
        // ENGINE_PLAYER_BIN apontando para o vazio.
        let missing = fixture.root.join("sem-player");
        let error = with_player_env(Some(&missing), || {
            export_build(
                &fixture.request("unit-export-2001", "linux-x64", "dist/demo"),
                &deadline,
            )
        })
        .err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("EXPORT_PLAYER_NOT_FOUND")
        );
        // Script referenciado ausente.
        let scene = SCENE.replace(
            r#"{"type":"rigid_body""#,
            r#"{"type":"script","module":"logic/hero.wasm"},{"type":"rigid_body""#,
        );
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), scene).is_ok());
        let player = fixture.fake_player();
        let error = with_player_env(Some(&player), || {
            export_build(
                &fixture.request("unit-export-2002", "linux-x64", "dist/demo"),
                &deadline,
            )
        })
        .err();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_ref()),
            Some("EXPORT_ASSET_MISSING")
        );
        assert_eq!(
            error.and_then(|e| e.file.map(|f| f.to_string())).as_deref(),
            Some("logic/hero.wasm")
        );
    }
}
