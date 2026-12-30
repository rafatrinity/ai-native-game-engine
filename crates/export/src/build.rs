//! Empacotamento standalone do projeto: documentos IR + assets
//! referenciados → `game.pak` + cópia do player como binário do jogo.
//!
//! É o caminho sem MCP (o `export_build` do MCP faz a mesma operação a
//! partir do projeto já carregado/validado pelo servidor, reutilizando
//! o formato e a coleta de referências de `engine_ir::pak` — a aresta
//! `mcp -> export` é proibida pela política de fronteiras). Asset
//! referenciado ausente, projeto inválido e player ausente são falhas
//! estruturadas antes de qualquer escrita; o par executável+pacote
//! é publicado transacionalmente (temporários+backups preparados e
//! destinos validados antes do primeiro `rename`, rollback da
//! primeira substituição se a segunda falhar — REV-004).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use engine_ir::pak::{is_valid_pak_path, referenced_assets, sha256_prefixed, write_pak, PakError};
use engine_ir::{
    parse_document, validate_project, Diagnostic, DocumentKind, ProjectDocuments, Severity,
};

/// Nome fixo do pacote ao lado do executável do jogo.
pub const GAME_PAK_NAME: &str = "game.pak";
/// Teto de arquivos varridos no projeto (mesmo teto do MCP).
const MAX_SCAN_FILES: usize = 10_000;
/// Teto de bytes somados dos documentos IR varridos (mesmo teto do MCP).
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;

/// Resultado de um export standalone.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportReport {
    /// Caminho do executável do jogo escrito.
    pub artifact_path: PathBuf,
    /// SHA-256 do executável (`sha256:<hex>`).
    pub artifact_sha256: String,
    /// Tamanho do executável em bytes.
    pub artifact_size_bytes: u64,
    /// Caminho do `game.pak` escrito ao lado do executável.
    pub pak_path: PathBuf,
    /// SHA-256 do `game.pak` (`sha256:<hex>`).
    pub pak_sha256: String,
    /// Tamanho do `game.pak` em bytes.
    pub pak_size_bytes: u64,
    /// Arquivos empacotados, ordenados por path.
    pub packed_files: Vec<String>,
    /// Diagnósticos não-erro da validação do projeto.
    pub diagnostics: Vec<Diagnostic>,
}

/// Falha estruturada do export standalone.
#[derive(Debug, Clone, PartialEq)]
pub enum ExportError {
    /// Falha de I/O ao ler o projeto/player ou escrever a saída.
    Io {
        /// Detalhe factual.
        message: String,
    },
    /// `project.toml` ausente na raiz do projeto.
    ManifestMissing,
    /// Projeto reprovado na validação do IR (diagnósticos de erro).
    InvalidProject {
        /// Diagnósticos de erro emitidos.
        diagnostics: Vec<Diagnostic>,
    },
    /// Asset referenciado (cena/chunk/material/script) ausente no disco.
    AssetMissing {
        /// Path relativo referenciado e ausente.
        path: String,
    },
    /// Binário do player não encontrado/ilegível.
    PlayerNotFound {
        /// Caminho procurado.
        path: PathBuf,
    },
    /// Formato `.pak` recusou o conjunto (path/teto/duplicado).
    Pak(PakError),
    /// Teto de scan do projeto excedido.
    ProjectTooLarge {
        /// O que excedeu.
        what: String,
    },
    /// Saída (executável ou `game.pak` ao lado) com o mesmo caminho
    /// normalizado de outro arquivo que ela sobrescreveria: o próprio
    /// `game.pak` (REV-001) ou um arquivo empacotado do projeto —
    /// manifesto, cena ou asset referenciado (REV-002).
    OutputPathUnsafe {
        /// Caminho de saída recusado.
        path: PathBuf,
        /// Arquivo com o qual a saída colide (`game.pak` ou o path
        /// relativo do arquivo empacotado).
        collides_with: String,
    },
}

impl ExportError {
    /// Código estável para tratamento programático.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "EXPORT_IO_ERROR",
            Self::ManifestMissing => "EXPORT_MANIFEST_MISSING",
            Self::InvalidProject { .. } => "EXPORT_PROJECT_INVALID",
            Self::AssetMissing { .. } => "EXPORT_ASSET_MISSING",
            Self::PlayerNotFound { .. } => "EXPORT_PLAYER_NOT_FOUND",
            Self::Pak(error) => error.code(),
            Self::ProjectTooLarge { .. } => "EXPORT_PROJECT_TOO_LARGE",
            Self::OutputPathUnsafe { .. } => "EXPORT_OUTPUT_PATH_UNSAFE",
        }
    }

    /// Mensagem legível da falha.
    pub fn message(&self) -> String {
        match self {
            Self::Io { message } => message.clone(),
            Self::ManifestMissing => "project.toml ausente na raiz do projeto.".to_owned(),
            Self::InvalidProject { diagnostics } => format!(
                "Projeto inválido: {}",
                diagnostics
                    .iter()
                    .map(|d| format!("{}: {}", d.code, d.message))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::AssetMissing { path } => {
                format!("Asset referenciado ausente no projeto: '{path}'.")
            }
            Self::PlayerNotFound { path } => {
                format!("Binário do player não encontrado: {}.", path.display())
            }
            Self::Pak(error) => error.message(),
            Self::ProjectTooLarge { what } => format!("Scan do projeto excedeu o teto de {what}."),
            Self::OutputPathUnsafe {
                path,
                collides_with,
            } => format!(
                "Caminho de saída '{}' colide com '{collides_with}'; use um caminho de saída fora dos arquivos empacotados do projeto e um nome de executável diferente de {GAME_PAK_NAME}.",
                path.display()
            ),
        }
    }
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ExportError {}

impl From<PakError> for ExportError {
    fn from(error: PakError) -> Self {
        Self::Pak(error)
    }
}

fn io(error: impl std::fmt::Display) -> ExportError {
    ExportError::Io {
        message: error.to_string(),
    }
}

/// Documento que entra no pacote: manifesto, cenas, materiais e física.
/// Documentos de teste (`tests/cameras|scenarios`) não são do jogo.
fn is_packed_document(path: &str) -> bool {
    path == "project.toml"
        || matches!(
            DocumentKind::from_path(path),
            Some(DocumentKind::Scene | DocumentKind::Material | DocumentKind::Physics)
        )
}

fn scan(
    root: &Path,
    dir: &Path,
    raw: &mut BTreeMap<String, Vec<u8>>,
    budget: &mut (usize, u64),
) -> Result<(), ExportError> {
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            scan(root, &path, raw, budget)?;
        } else if metadata.is_file() {
            budget.0 += 1;
            if budget.0 > MAX_SCAN_FILES {
                return Err(ExportError::ProjectTooLarge {
                    what: format!("{MAX_SCAN_FILES} arquivos"),
                });
            }
            let rel = path
                .strip_prefix(root)
                .map_err(io)?
                .to_string_lossy()
                .replace('\\', "/");
            if is_packed_document(&rel) {
                let remaining = MAX_SCAN_BYTES.saturating_sub(budget.1);
                let file = fs::File::open(&path).map_err(io)?;
                let mut content = Vec::new();
                file.take(remaining.saturating_add(1))
                    .read_to_end(&mut content)
                    .map_err(io)?;
                if content.len() as u64 > remaining {
                    return Err(ExportError::ProjectTooLarge {
                        what: format!("{MAX_SCAN_BYTES} bytes somados de documentos"),
                    });
                }
                budget.1 = budget.1.saturating_add(content.len() as u64);
                raw.insert(rel, content);
            }
        }
    }
    Ok(())
}

/// Lê um asset referenciado contido na raiz do projeto. Path que escapa
/// da raiz, symlink ou arquivo ausente é `EXPORT_ASSET_MISSING` —
/// referência quebrada nunca vira omissão silenciosa no pacote.
fn read_referenced_asset(root: &Path, relative: &str) -> Result<Vec<u8>, ExportError> {
    if !engine_ir::pak::is_valid_pak_path(relative) {
        return Err(ExportError::AssetMissing {
            path: relative.to_owned(),
        });
    }
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|_| ExportError::AssetMissing {
        path: relative.to_owned(),
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ExportError::AssetMissing {
            path: relative.to_owned(),
        });
    }
    let canonical = path.canonicalize().map_err(io)?;
    if !canonical.starts_with(root) {
        return Err(ExportError::AssetMissing {
            path: relative.to_owned(),
        });
    }
    fs::read(&canonical).map_err(io)
}

/// Monta os bytes do `game.pak` de um projeto já carregado: documentos
/// empacotáveis de `raw` + assets referenciados lidos por `read_asset`
/// (que deve falhar com [`ExportError::AssetMissing`] se ausente).
/// Compartilhado entre o export standalone e testes; o MCP usa o mesmo
/// formato/referências a partir do seu projeto carregado.
pub fn pack_project(
    project: &ProjectDocuments,
    raw: &BTreeMap<String, Vec<u8>>,
    read_asset: impl Fn(&str) -> Result<Vec<u8>, ExportError>,
) -> Result<(Vec<u8>, Vec<String>), ExportError> {
    let mut files: BTreeMap<String, Vec<u8>> = raw
        .iter()
        .filter(|(path, _)| is_packed_document(path))
        .map(|(path, content)| (path.clone(), content.clone()))
        .collect();
    for referenced in referenced_assets(project) {
        if let std::collections::btree_map::Entry::Vacant(entry) = files.entry(referenced) {
            let content = read_asset(entry.key())?;
            entry.insert(content);
        }
    }
    let packed_files: Vec<String> = files.keys().cloned().collect();
    let entries: Vec<(String, Vec<u8>)> = files.into_iter().collect();
    Ok((write_pak(&entries)?, packed_files))
}

/// Cria o temporário da escrita atômica sem nunca truncar arquivo
/// preexistente (REV-003): `create_new(true)` em todas as tentativas;
/// em colisão com o nome previsível `.{nome}.tmp-{pid}` (que pode ser
/// um asset empacotado plantado nesse caminho), tenta nomes únicos
/// com contador atômico do processo até o teto de tentativas. Só o
/// arquivo criado por esta chamada é devolvido — e só ele é removido
/// em caso de falha.
fn create_temp_file(parent: &Path, file_name: &str) -> Result<(PathBuf, fs::File), ExportError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for attempt in 0..128_u64 {
        let temp = if attempt == 0 {
            parent.join(format!(".{file_name}.tmp-{pid}"))
        } else {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            parent.join(format!(".{file_name}.tmp-{pid}-{unique}"))
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io(error)),
        }
    }
    Err(ExportError::Io {
        message: format!(
            "Sem nome temporário livre para {file_name} em {} após 128 tentativas.",
            parent.display()
        ),
    })
}

/// Destino validado para publicação: ausente ou arquivo regular.
/// Diretório, symlink, FIFO/dispositivo são recusados **antes** de
/// publicar qualquer arquivo do par (REV-004) — sem isso o
/// `game.pak` novo destruía a versão anterior e só então o rename
/// do executável sobre o diretório falhava.
fn validate_destination(path: &Path) -> Result<bool, ExportError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(ExportError::Io {
                message: format!("Destino de saída não é arquivo regular: {}", path.display()),
            })
        }
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io(error)),
    }
}

/// Arquivo do par preparado para publicação transacional (REV-004):
/// temporário completo (escrito, sincronizado, permissões) no mesmo
/// diretório e, quando o destino já existia, backup por hard link
/// do original — criado sem truncar nem substituir nada
/// preexistente, como o temporário (REV-003). Publicar é só
/// `rename`; falhar na segunda publicação restaura a primeira pelo
/// backup (ou remove o arquivo criado, se não havia original).
struct PreparedOutput {
    target: PathBuf,
    temp: PathBuf,
    backup: Option<PathBuf>,
    existed: bool,
}

impl PreparedOutput {
    /// Remove temporário e backup desta chamada (sucesso ou falha
    /// antes da publicação); nunca toca o destino.
    fn discard(&self) {
        let _ = fs::remove_file(&self.temp);
        if let Some(backup) = &self.backup {
            let _ = fs::remove_file(backup);
        }
    }

    /// Desfaz a publicação deste arquivo: restaura o original pelo
    /// backup ou remove o arquivo criado. Se a restauração falhar,
    /// o backup é preservado e nomeado no erro para recuperação
    /// manual — nunca apagado em silêncio.
    fn rollback(
        &self,
        rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        match &self.backup {
            Some(backup) => rename(backup, &self.target).map_err(|error| {
                format!(
                    "rollback de {} falhou ({error}); original preservado em {}",
                    self.target.display(),
                    backup.display()
                )
            }),
            None => match fs::remove_file(&self.target) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!(
                    "rollback de {} falhou ao remover arquivo criado: {error}",
                    self.target.display()
                )),
            },
        }
    }
}

/// Valida o destino e prepara o temporário completo, sem publicar.
/// O backup do original é criado depois, em [`prepare_backup`],
/// quando os dois temporários do par já existem.
fn prepare_output(
    path: &Path,
    bytes: &[u8],
    executable: bool,
) -> Result<PreparedOutput, ExportError> {
    let parent = path.parent().ok_or_else(|| ExportError::Io {
        message: format!("Saída sem diretório pai: {}", path.display()),
    })?;
    // Pai vazio (saída relativa sem diretório) é o diretório atual;
    // create_dir_all("") falharia.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(parent).map_err(io)?;
    // Um componente do pai que é arquivo regular faz create_dir_all
    // falhar acima; o destino em si é validado aqui, antes de
    // qualquer publicação do par.
    let existed = validate_destination(path)?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| ExportError::Io {
            message: format!("Saída sem nome de arquivo: {}", path.display()),
        })?;
    let (temp, mut file) = create_temp_file(parent, &file_name)?;
    let prepared = PreparedOutput {
        target: path.to_path_buf(),
        temp: temp.clone(),
        backup: None,
        existed,
    };
    let result = (|| -> Result<(), ExportError> {
        file.write_all(bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
        drop(file);
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o755)).map_err(io)?;
        }
        #[cfg(not(unix))]
        let _ = executable;
        Ok(())
    })();
    if let Err(error) = result {
        prepared.discard();
        return Err(error);
    }
    Ok(prepared)
}

/// Cria o backup (hard link) do original, se o destino existia.
/// Hard link falha se o nome já existe, então nenhum arquivo
/// preexistente é truncado/substituído (mesma postura do REV-003);
/// em colisão tenta nome único. Sem original, não há backup: o
/// rollback remove o arquivo publicado.
fn prepare_backup(prepared: &mut PreparedOutput) -> Result<(), ExportError> {
    if !prepared.existed {
        return Ok(());
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = prepared
        .target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = prepared
        .target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_owned());
    let pid = std::process::id();
    for attempt in 0..128_u64 {
        let backup = if attempt == 0 {
            parent.join(format!(".{file_name}.bak-{pid}"))
        } else {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            parent.join(format!(".{file_name}.bak-{pid}-{unique}"))
        };
        match fs::hard_link(&prepared.target, &backup) {
            Ok(()) => {
                prepared.backup = Some(backup);
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io(error)),
        }
    }
    Err(ExportError::Io {
        message: format!(
            "Sem nome de backup livre para {file_name} em {} após 128 tentativas.",
            parent.display()
        ),
    })
}

/// Revalida o destino imediatamente antes de publicar: quem existia
/// continua arquivo regular não-symlink; quem não existia continua
/// ausente (arquivo que apareceu no meio não é sobrescrito).
fn revalidate_destination(prepared: &PreparedOutput) -> Result<(), ExportError> {
    let exists_now = validate_destination(&prepared.target)?;
    if exists_now != prepared.existed {
        return Err(ExportError::Io {
            message: format!(
                "Destino de saída mudou durante a preparação: {}",
                prepared.target.display()
            ),
        });
    }
    Ok(())
}

/// Publica o par preparado (pacote, depois executável). Qualquer
/// falha — revalidação, primeiro ou segundo `rename` — preserva os
/// dois originais: nada publicado ainda é só descartar
/// temporários/backups; segundo rename falho faz rollback do
/// primeiro pelo backup. `rename` é injetável para o teste de
/// falha forçada na segunda publicação.
fn publish_pair(
    first: &PreparedOutput,
    second: &PreparedOutput,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), ExportError> {
    let result = (|| -> Result<(), ExportError> {
        revalidate_destination(first)?;
        revalidate_destination(second)?;
        rename(&first.temp, &first.target).map_err(io)?;
        if let Err(error) = rename(&second.temp, &second.target) {
            let mut message = format!(
                "Publicação do par falhou na segunda escrita ({}): {error}",
                second.target.display()
            );
            if let Err(rollback_error) = first.rollback(rename) {
                message.push_str(&format!("; {rollback_error}"));
            }
            return Err(ExportError::Io { message });
        }
        Ok(())
    })();
    // Sucesso: backups não são mais necessários. Falha: temporários
    // e backup do segundo (não publicado) são descartados; o backup
    // do primeiro só é descartado se o rollback o consumiu — se o
    // rollback falhou, ele é a cópia de recuperação e fica.
    let _ = fs::remove_file(&first.temp);
    let _ = fs::remove_file(&second.temp);
    if let Some(backup) = &second.backup {
        let _ = fs::remove_file(backup);
    }
    if result.is_ok() {
        if let Some(backup) = &first.backup {
            let _ = fs::remove_file(backup);
        }
    } else if let Some(backup) = &first.backup {
        // Backup ainda presente = rollback não o consumiu (falha
        // antes do primeiro rename ou rollback falho). Antes do
        // primeiro rename o original está intacto no destino e o
        // backup é redundante; distinguir é impossível sem estado,
        // então só remove se o destino ainda é o original (mesmo
        // conteúdo via hard link: backup e destino são o mesmo
        // inode quando nada foi publicado).
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let same_inode = match (fs::metadata(&first.target), fs::metadata(backup)) {
                (Ok(target), Ok(backup_meta)) => target.ino() == backup_meta.ino(),
                _ => false,
            };
            if same_inode {
                let _ = fs::remove_file(backup);
            }
        }
        #[cfg(not(unix))]
        let _ = backup;
    }
    result
}

/// Escreve o par executável+`game.pak` transacionalmente (REV-004):
/// valida os dois destinos e prepara os dois temporários e backups
/// antes de publicar qualquer um; falha em qualquer etapa preserva
/// a versão anterior dos dois arquivos.
fn write_pair_atomic(
    pak_path: &Path,
    pak_bytes: &[u8],
    exe_path: &Path,
    exe_bytes: &[u8],
) -> Result<(), ExportError> {
    // Validar os dois destinos antes de preparar/publicar: destino
    // diretório de um lado não pode custar o outro lado.
    validate_destination(pak_path)?;
    validate_destination(exe_path)?;
    let mut pak = prepare_output(pak_path, pak_bytes, false)?;
    let mut exe = match prepare_output(exe_path, exe_bytes, true) {
        Ok(prepared) => prepared,
        Err(error) => {
            pak.discard();
            return Err(error);
        }
    };
    let backups = prepare_backup(&mut pak).and_then(|()| prepare_backup(&mut exe));
    if let Err(error) = backups {
        pak.discard();
        exe.discard();
        return Err(error);
    }
    publish_pair(&pak, &exe, &mut |from, to| fs::rename(from, to))
}

/// Normalização lexical de caminho (sem tocar o filesystem, que pode
/// ainda não conter a saída): descarta `.`, resolve `..` contra o
/// segmento normal anterior e preserva `..` inicial/raiz. É a forma
/// comparada na colisão executável × pacote (REV-001) — `./game.pak`,
/// `dist/../game.pak` e `game.pak` são o mesmo caminho.
fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match normalized.components().next_back() {
                Some(Component::Normal(_)) => {
                    normalized.pop();
                }
                Some(Component::RootDir) => {}
                _ => normalized.push(".."),
            },
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Formas comparáveis de um caminho de saída/empacotado para a
/// colisão REV-002: absoluto normalizado lexicalmente (relativo
/// resolvido contra o diretório atual), o mesmo com o ancestral
/// existente mais longo canonicalizado (alias por symlink no pai ou
/// no próprio arquivo pousa no mesmo destino) e — só para saída
/// relativa — a forma relativa normalizada, que também é comparada
/// aos paths relativos empacotados: `project.toml` como saída é
/// recusado mesmo sem saber se o diretório atual é a raiz do
/// projeto, porque nomear o executável como um arquivo do projeto é
/// sempre engano ou destruição.
fn comparable_forms(path: &Path) -> BTreeSet<PathBuf> {
    let mut forms = BTreeSet::new();
    if path.is_relative() {
        forms.insert(normalize_lexically(path));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let normalized = normalize_lexically(&absolute);
    forms.insert(normalized.clone());
    let mut ancestor = normalized.as_path();
    loop {
        if let Ok(canonical) = ancestor.canonicalize() {
            if let Ok(rest) = normalized.strip_prefix(ancestor) {
                forms.insert(normalize_lexically(&canonical.join(rest)));
            }
            break;
        }
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => break,
        }
    }
    forms
}

/// REV-002: nem o executável nem o `game.pak` ao lado podem ter o
/// mesmo caminho normalizado de um arquivo empacotado (manifesto,
/// cenas/materiais/física, assets referenciados) — sem isso a
/// escrita sobrescreveria o arquivo do projeto retornando sucesso,
/// como o MCP já recusava e o standalone não. Roda antes de
/// empacotar/validar e de qualquer escrita, preservando os
/// originais.
fn reject_packed_collision(
    root: &Path,
    output_exe: &Path,
    pak_path: &Path,
    packed: &BTreeSet<String>,
) -> Result<(), ExportError> {
    for candidate in [output_exe, pak_path] {
        let candidate_forms = comparable_forms(candidate);
        for packed_path in packed {
            let mut packed_forms = comparable_forms(&root.join(packed_path));
            packed_forms.insert(PathBuf::from(packed_path));
            if candidate_forms.intersection(&packed_forms).next().is_some() {
                return Err(ExportError::OutputPathUnsafe {
                    path: candidate.to_path_buf(),
                    collides_with: packed_path.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Exporta o projeto de `project_dir` para `output_exe` (executável do
/// jogo, cópia de `player_bin`) com `game.pak` ao lado.
///
/// Valida o projeto pelo IR antes de empacotar; qualquer falha
/// (manifesto/asset/player ausente, projeto inválido, teto) acontece
/// antes da primeira escrita. Executável com o mesmo caminho
/// normalizado do `game.pak` ao lado (raiz ou subdir) é
/// `EXPORT_OUTPUT_PATH_UNSAFE` antes de qualquer leitura/escrita —
/// sem isso a cópia do player sobrescreveria o pacote retornando
/// sucesso (REV-001). Executável ou `game.pak` colidindo com arquivo
/// empacotado do projeto é o mesmo erro, recusado assim que o
/// conjunto empacotado é conhecido e antes de qualquer escrita
/// (REV-002). A publicação do par é transacional: destino
/// diretório/não-regular é recusado antes de publicar e falha na
/// segunda escrita restaura a versão anterior dos dois (REV-004).
pub fn export_project(
    project_dir: &Path,
    player_bin: &Path,
    output_exe: &Path,
) -> Result<ExportReport, ExportError> {
    let pak_path = output_exe.with_file_name(GAME_PAK_NAME);
    if normalize_lexically(output_exe) == normalize_lexically(&pak_path) {
        return Err(ExportError::OutputPathUnsafe {
            path: output_exe.to_path_buf(),
            collides_with: GAME_PAK_NAME.to_owned(),
        });
    }
    let root = project_dir.canonicalize().map_err(io)?;
    let mut raw = BTreeMap::new();
    let mut budget = (0_usize, 0_u64);
    scan(&root, &root, &mut raw, &mut budget)?;
    let manifest_bytes = raw
        .get("project.toml")
        .ok_or(ExportError::ManifestMissing)?;
    let manifest_text = std::str::from_utf8(manifest_bytes).map_err(io)?;
    let manifest = parse_document(DocumentKind::Project, "project.toml", manifest_text)
        .map_err(|diagnostics| ExportError::InvalidProject { diagnostics })?;
    let mut documents = BTreeMap::new();
    for (path, bytes) in &raw {
        if path == "project.toml" {
            continue;
        }
        if let Some(kind) = DocumentKind::from_path(path) {
            let text = std::str::from_utf8(bytes).map_err(io)?;
            let parsed = parse_document(kind, path, text)
                .map_err(|diagnostics| ExportError::InvalidProject { diagnostics })?;
            documents.insert(path.clone(), parsed);
        }
    }
    let project = ProjectDocuments {
        manifest_path: "project.toml".to_owned(),
        manifest,
        documents,
    };
    // REV-002: saída sobre arquivo empacotado é recusada com o
    // conjunto completo conhecido (documentos varridos + assets
    // referenciados com path válido; referência com path inválido
    // falha no empacotamento, também antes de escrever).
    let mut packed_paths: BTreeSet<String> = raw
        .keys()
        .filter(|path| is_packed_document(path))
        .cloned()
        .collect();
    packed_paths.extend(
        referenced_assets(&project)
            .into_iter()
            .filter(|path| is_valid_pak_path(path)),
    );
    reject_packed_collision(&root, output_exe, &pak_path, &packed_paths)?;
    // Asset referenciado ausente falha com código próprio antes da
    // validação genérica (que também o apontaria, sem o path do script).
    let (pak_bytes, packed_files) =
        pack_project(&project, &raw, |path| read_referenced_asset(&root, path))?;
    let diagnostics = validate_project(&project);
    let errors: Vec<Diagnostic> = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .cloned()
        .collect();
    if !errors.is_empty() {
        return Err(ExportError::InvalidProject {
            diagnostics: errors,
        });
    }
    let player_bytes = fs::read(player_bin).map_err(|_| ExportError::PlayerNotFound {
        path: player_bin.to_path_buf(),
    })?;
    if player_bytes.is_empty() {
        return Err(ExportError::PlayerNotFound {
            path: player_bin.to_path_buf(),
        });
    }
    write_pair_atomic(&pak_path, &pak_bytes, output_exe, &player_bytes)?;
    Ok(ExportReport {
        artifact_path: output_exe.to_path_buf(),
        artifact_sha256: sha256_prefixed(&player_bytes),
        artifact_size_bytes: player_bytes.len() as u64,
        pak_path,
        pak_sha256: sha256_prefixed(&pak_bytes),
        pak_size_bytes: pak_bytes.len() as u64,
        packed_files,
        diagnostics: diagnostics
            .into_iter()
            .filter(|d| d.severity != Severity::Error)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NONCE: AtomicU64 = AtomicU64::new(0);

    const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,2.0,0.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"},{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}},{"type":"script","module":"logic/hero.wasm","entry":"on_tick"}]}]}"#;
    const MATERIAL: &str = r#"{"schema_version":1,"material":{"id":"hero","name":"Hero"},"shading_model":"pbr_metallic_roughness","base_color":[1.0,1.0,1.0,1.0],"metallic":0.0,"roughness":0.5}"#;
    const PHYSICS: &str = r#"{"schema_version":1,"world":{"id":"world","gravity":[0.0,-9.81,0.0]},"tick":{"rate_hz":60}}"#;

    struct Fixture {
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new(with_wasm: bool) -> Self {
            let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "engine-export-build-{}-{nonce}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            for dir in ["scenes", "materials", "logic"] {
                assert!(fs::create_dir_all(root.join(dir)).is_ok());
            }
            assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
            assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
            assert!(fs::write(root.join("materials/hero.material.json"), MATERIAL).is_ok());
            assert!(fs::write(root.join("world.physics.json"), PHYSICS).is_ok());
            if with_wasm {
                assert!(fs::write(root.join("logic/hero.wasm"), [0, 97, 115, 109]).is_ok());
            }
            Self { root }
        }
    }

    #[test]
    fn export_packs_referenced_assets_and_copies_player() {
        let fixture = Fixture::new(true);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let output = fixture.root.join("dist/demo");
        let report = export_project(&fixture.root, &player, &output);
        assert!(report.is_ok(), "{report:?}");
        let report = report.unwrap_or_else(|_| ExportReport {
            artifact_path: PathBuf::new(),
            artifact_sha256: String::new(),
            artifact_size_bytes: 0,
            pak_path: PathBuf::new(),
            pak_sha256: String::new(),
            pak_size_bytes: 0,
            packed_files: Vec::new(),
            diagnostics: Vec::new(),
        });
        assert_eq!(
            report.packed_files,
            [
                "logic/hero.wasm",
                "materials/hero.material.json",
                "project.toml",
                "scenes/main.scene.json",
                "world.physics.json"
            ]
        );
        assert_eq!(fs::read(&output).unwrap_or_default(), b"PLAYER-BYTES");
        let pak_bytes = fs::read(fixture.root.join("dist/game.pak")).unwrap_or_default();
        assert_eq!(report.pak_sha256, sha256_prefixed(&pak_bytes));
        assert_eq!(report.artifact_sha256, sha256_prefixed(b"PLAYER-BYTES"));
        let pak = engine_ir::pak::read_pak(&pak_bytes);
        assert!(pak.is_ok(), "{pak:?}");
        // Determinístico: exportar de novo produz o mesmo .pak.
        let again = export_project(&fixture.root, &player, &fixture.root.join("dist2/demo"));
        assert_eq!(again.map(|r| r.pak_sha256), Ok(report.pak_sha256));
    }

    #[test]
    fn output_equal_to_game_pak_is_rejected_before_writing() {
        // REV-001: executável com o mesmo caminho normalizado do
        // game.pak ao lado (raiz, subdir e variantes lexicais)
        // sobrescreveria o pacote retornando sucesso.
        let fixture = Fixture::new(true);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let outputs = [
            fixture.root.join("game.pak"),
            fixture.root.join("dist/game.pak"),
            fixture.root.join("dist/../game.pak"),
            PathBuf::from("./game.pak"),
            PathBuf::from("../game.pak"),
            PathBuf::from("/../game.pak"),
        ];
        for output in &outputs {
            let error = export_project(&fixture.root, &player, output).err();
            assert_eq!(
                error.as_ref().map(ExportError::code),
                Some("EXPORT_OUTPUT_PATH_UNSAFE"),
                "{}",
                output.display()
            );
            assert!(
                error
                    .map(|e| e.message())
                    .is_some_and(|m| m.contains(GAME_PAK_NAME)),
                "mensagem nomeia o game.pak: {}",
                output.display()
            );
        }
        assert!(!fixture.root.join("game.pak").exists(), "nada escrito");
        assert!(!fixture.root.join("dist/game.pak").exists());
        assert!(!fixture.root.join("dist").exists());
    }

    #[test]
    fn output_colliding_with_packed_files_is_rejected_before_writing() {
        // REV-002: o standalone não tinha a proteção que o MCP já
        // tinha — `output_exe` sobre manifesto/cena/asset empacotado
        // sobrescrevia o arquivo do projeto retornando sucesso, e o
        // `game.pak` ao lado podia sobrescrever um asset referenciado
        // com esse nome. Ambos são recusados antes de qualquer
        // escrita, preservando os originais.
        let fixture = Fixture::new(true);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let originals = [
            ("project.toml", MANIFEST.as_bytes().to_vec()),
            ("scenes/main.scene.json", SCENE.as_bytes().to_vec()),
            ("logic/hero.wasm", vec![0, 97, 115, 109]),
            ("materials/hero.material.json", MATERIAL.as_bytes().to_vec()),
        ];
        let outputs = [
            (fixture.root.join("project.toml"), "project.toml"),
            (fixture.root.join("dist/../project.toml"), "project.toml"),
            (PathBuf::from("project.toml"), "project.toml"),
            (
                fixture.root.join("scenes/main.scene.json"),
                "scenes/main.scene.json",
            ),
            (
                PathBuf::from("./scenes/main.scene.json"),
                "scenes/main.scene.json",
            ),
            (fixture.root.join("logic/hero.wasm"), "logic/hero.wasm"),
            (
                fixture.root.join("materials/hero.material.json"),
                "materials/hero.material.json",
            ),
        ];
        for (output, packed) in &outputs {
            let error = export_project(&fixture.root, &player, output).err();
            assert_eq!(
                error.as_ref().map(ExportError::code),
                Some("EXPORT_OUTPUT_PATH_UNSAFE"),
                "{}",
                output.display()
            );
            assert!(
                error
                    .map(|e| e.message())
                    .is_some_and(|m| m.contains(packed)),
                "mensagem nomeia o arquivo empacotado {packed}: {}",
                output.display()
            );
            for (path, bytes) in &originals {
                assert_eq!(
                    fs::read(fixture.root.join(path)).unwrap_or_default(),
                    *bytes,
                    "original preservado: {path}"
                );
            }
            assert!(!fixture.root.join("game.pak").exists(), "nada escrito");
            assert!(!fixture.root.join("scenes/game.pak").exists());
            assert!(!fixture.root.join("logic/game.pak").exists());
            assert!(!fixture.root.join("materials/game.pak").exists());
            assert!(!fixture.root.join("dist").exists());
        }
        // Alias por symlink no diretório pai também é colisão: a
        // escrita pousaria sobre a cena real.
        #[cfg(unix)]
        {
            let link = fixture.root.join("link-scenes");
            assert!(std::os::unix::fs::symlink(fixture.root.join("scenes"), &link).is_ok());
            let error = export_project(&fixture.root, &player, &link.join("main.scene.json")).err();
            assert_eq!(
                error.as_ref().map(ExportError::code),
                Some("EXPORT_OUTPUT_PATH_UNSAFE")
            );
            assert_eq!(
                fs::read(fixture.root.join("scenes/main.scene.json")).unwrap_or_default(),
                SCENE.as_bytes()
            );
            assert!(!fixture.root.join("scenes/game.pak").exists());
        }
        // O `game.pak` ao lado colidindo com asset referenciado de
        // mesmo nome: o executável em si é inocente, o pacote não.
        let fixture = Fixture::new(true);
        let scene = SCENE.replace("logic/hero.wasm", "logic/game.pak");
        assert!(fs::write(fixture.root.join("scenes/main.scene.json"), &scene).is_ok());
        assert!(fs::write(fixture.root.join("logic/game.pak"), [0, 97, 115, 109]).is_ok());
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let output = fixture.root.join("logic/demo");
        let error = export_project(&fixture.root, &player, &output).err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_OUTPUT_PATH_UNSAFE")
        );
        assert!(
            error
                .map(|e| e.message())
                .is_some_and(|m| m.contains("logic/game.pak")),
            "mensagem nomeia o asset colidido"
        );
        assert_eq!(
            fs::read(fixture.root.join("logic/game.pak")).unwrap_or_default(),
            [0, 97, 115, 109],
            "asset original preservado"
        );
        assert!(!output.exists(), "executável não escrito");
    }

    #[test]
    fn preexisting_temp_files_are_never_truncated() {
        // REV-003: o temporário previsível `.{nome}.tmp-{pid}` aberto
        // com truncamento destruía arquivo preexistente nesse caminho
        // (inclusive asset empacotado). A escrita deve criar o temp
        // com create_new e, em colisão, tentar outro nome — os
        // arquivos plantados nos caminhos previsíveis do executável e
        // do game.pak sobrevivem byte a byte e o export sucede.
        let fixture = Fixture::new(true);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(&dist).is_ok());
        let pid = std::process::id();
        let pak_temp = dist.join(format!(".game.pak.tmp-{pid}"));
        let exe_temp = dist.join(format!(".demo.tmp-{pid}"));
        assert!(fs::write(&pak_temp, b"ORIGINAL-PAK-TEMP").is_ok());
        assert!(fs::write(&exe_temp, b"ORIGINAL-EXE-TEMP").is_ok());
        // REV-004: o mesmo vale para o backup previsível do par —
        // com versão anterior dos dois arquivos, o backup por hard
        // link colide com o nome plantado e tenta outro, sem
        // substituir o arquivo plantado.
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let pak_bak = dist.join(format!(".game.pak.bak-{pid}"));
        let exe_bak = dist.join(format!(".demo.bak-{pid}"));
        assert!(fs::write(&pak_bak, b"ORIGINAL-PAK-BAK").is_ok());
        assert!(fs::write(&exe_bak, b"ORIGINAL-EXE-BAK").is_ok());
        let output = dist.join("demo");
        let report = export_project(&fixture.root, &player, &output);
        assert!(report.is_ok(), "{report:?}");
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
        assert_eq!(fs::read(&output).unwrap_or_default(), b"PLAYER-BYTES");
        assert!(dist.join("game.pak").exists());
    }

    #[test]
    fn directory_destination_preserves_previous_pair() {
        // REV-004: destino diretório (executável ou game.pak) é
        // recusado antes de publicar qualquer arquivo do par; a
        // versão anterior do outro arquivo sobrevive byte a byte.
        let fixture = Fixture::new(true);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(dist.join("demo")).is_ok());
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        let old_pak_hash = sha256_prefixed(b"OLD-PAK");
        let error = export_project(&fixture.root, &player, &dist.join("demo")).err();
        assert!(error.is_some(), "destino diretório deve falhar");
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("game.pak")).unwrap_or_default()),
            old_pak_hash,
            "game.pak anterior preservado"
        );
        assert!(dist.join("demo").is_dir(), "diretório intacto");

        let fixture = Fixture::new(true);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(dist.join("game.pak")).is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let old_exe_hash = sha256_prefixed(b"OLD-EXE");
        let error = export_project(&fixture.root, &player, &dist.join("demo")).err();
        assert!(error.is_some(), "game.pak diretório deve falhar");
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("demo")).unwrap_or_default()),
            old_exe_hash,
            "executável anterior preservado"
        );
        assert!(dist.join("game.pak").is_dir(), "diretório intacto");
    }

    #[test]
    fn forced_second_publish_failure_restores_both_originals() {
        // REV-004: falha forçada no segundo rename (executável)
        // depois do primeiro (game.pak) já publicado restaura os
        // dois originais byte a byte pelo backup; sem originais,
        // nenhum arquivo do par fica para trás.
        let fixture = Fixture::new(true);
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let old_pak_hash = sha256_prefixed(b"OLD-PAK");
        let old_exe_hash = sha256_prefixed(b"OLD-EXE");
        let mut pak = prepare_output(&dist.join("game.pak"), b"NEW-PAK", false);
        let mut exe = prepare_output(&dist.join("demo"), b"NEW-EXE", true);
        assert!(pak.is_ok() && exe.is_ok());
        if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
            assert!(prepare_backup(pak).is_ok());
            assert!(prepare_backup(exe).is_ok());
            let exe_target = dist.join("demo");
            let mut rename = |from: &Path, to: &Path| -> std::io::Result<()> {
                // Falha só na publicação do executável (temp ->
                // destino); o rollback (backup -> game.pak) passa.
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
            let result = publish_pair(pak, exe, &mut rename);
            assert!(result.is_err(), "segunda publicação forçada a falhar");
        }
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("game.pak")).unwrap_or_default()),
            old_pak_hash,
            "game.pak original restaurado pelo rollback"
        );
        assert_eq!(
            sha256_prefixed(&fs::read(dist.join("demo")).unwrap_or_default()),
            old_exe_hash,
            "executável original intacto"
        );
        // Sem sobras de temporário/backup no diretório de saída.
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

        // Sem versão anterior: a falha na segunda publicação não
        // deixa o primeiro arquivo publicado sozinho.
        let dist = fixture.root.join("dist2");
        assert!(fs::create_dir_all(&dist).is_ok());
        let pak = prepare_output(&dist.join("game.pak"), b"NEW-PAK", false);
        let exe = prepare_output(&dist.join("demo"), b"NEW-EXE", true);
        assert!(pak.is_ok() && exe.is_ok());
        if let (Ok(pak), Ok(exe)) = (pak, exe) {
            let exe_target = dist.join("demo");
            let mut rename = |from: &Path, to: &Path| -> std::io::Result<()> {
                if to == exe_target {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "falha forçada na segunda publicação",
                    ));
                }
                fs::rename(from, to)
            };
            assert!(publish_pair(&pak, &exe, &mut rename).is_err());
        }
        assert!(
            !dist.join("game.pak").exists(),
            "par não publicado pela metade"
        );
        assert!(!dist.join("demo").exists());
    }

    #[test]
    fn pair_publication_edge_failures_preserve_originals() {
        // REV-004, bordas: rollback também falho preserva o backup
        // nomeado no erro; destino que aparece durante a preparação
        // não é sobrescrito; discard/backup ausente não tocam alvo.
        let fixture = Fixture::new(true);
        let dist = fixture.root.join("dist");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("game.pak"), b"OLD-PAK").is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let mut pak = prepare_output(&dist.join("game.pak"), b"NEW-PAK", false);
        let mut exe = prepare_output(&dist.join("demo"), b"NEW-EXE", true);
        assert!(pak.is_ok() && exe.is_ok());
        if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
            assert!(prepare_backup(pak).is_ok());
            assert!(prepare_backup(exe).is_ok());
            let mut rename = |from: &Path, to: &Path| -> std::io::Result<()> {
                let from_name = from
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // Falha na segunda publicação E no rollback.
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
            let error = publish_pair(pak, exe, &mut rename).err();
            assert!(
                error
                    .map(|e| e.message())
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

        // Destino que aparece entre preparar e publicar: recusado,
        // arquivo aparecido e o outro original intactos.
        let dist = fixture.root.join("dist2");
        assert!(fs::create_dir_all(&dist).is_ok());
        assert!(fs::write(dist.join("demo"), b"OLD-EXE").is_ok());
        let mut pak = prepare_output(&dist.join("game.pak"), b"NEW-PAK", false);
        let mut exe = prepare_output(&dist.join("demo"), b"NEW-EXE", true);
        assert!(pak.is_ok() && exe.is_ok());
        assert!(fs::write(dist.join("game.pak"), b"APPEARED").is_ok());
        if let (Ok(pak), Ok(exe)) = (&mut pak, &mut exe) {
            assert!(prepare_backup(pak).is_ok(), "sem original, sem backup");
            assert!(prepare_backup(exe).is_ok());
            assert!(publish_pair(pak, exe, &mut |from, to| fs::rename(from, to)).is_err());
        }
        assert_eq!(
            fs::read(dist.join("game.pak")).unwrap_or_default(),
            b"APPEARED"
        );
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");

        // Discard de preparado com backup não toca o original;
        // destino sob arquivo regular e raiz são erros estruturados.
        let mut prepared = prepare_output(&dist.join("demo"), b"NEW-EXE", true);
        assert!(prepared.is_ok());
        if let Ok(prepared) = &mut prepared {
            assert!(prepare_backup(prepared).is_ok());
            prepared.discard();
        }
        assert_eq!(fs::read(dist.join("demo")).unwrap_or_default(), b"OLD-EXE");
        assert!(validate_destination(&dist.join("demo/sub")).is_err());
        assert!(prepare_output(Path::new("/"), b"X", false).is_err());
    }

    #[test]
    fn missing_referenced_asset_and_player_fail_before_writing() {
        let fixture = Fixture::new(false);
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER-BYTES").is_ok());
        let output = fixture.root.join("dist/demo");
        let error = export_project(&fixture.root, &player, &output).err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_ASSET_MISSING")
        );
        assert!(
            error
                .map(|e| e.message())
                .is_some_and(|m| m.contains("logic/hero.wasm")),
            "mensagem nomeia o asset ausente"
        );
        assert!(!output.exists(), "nada escrito em falha");
        assert!(!fixture.root.join("dist/game.pak").exists());

        let fixture = Fixture::new(true);
        let error = export_project(
            &fixture.root,
            &fixture.root.join("nao-existe"),
            &fixture.root.join("dist/demo"),
        )
        .err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_PLAYER_NOT_FOUND")
        );
    }

    #[test]
    fn manifest_missing_and_invalid_project_fail() {
        let fixture = Fixture::new(true);
        assert!(fs::remove_file(fixture.root.join("project.toml")).is_ok());
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER").is_ok());
        let error = export_project(&fixture.root, &player, &fixture.root.join("dist/demo")).err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_MANIFEST_MISSING")
        );

        // Projeto semanticamente inválido (entry_scene inexistente):
        // diagnósticos de erro do IR, nada escrito.
        let fixture = Fixture::new(true);
        let manifest = MANIFEST.replace(
            "entry_scene = \"main_hall\"",
            "entry_scene = \"nao_existe\"",
        );
        assert!(fs::write(fixture.root.join("project.toml"), manifest).is_ok());
        let player = fixture.root.join("fake-player");
        assert!(fs::write(&player, b"PLAYER").is_ok());
        let error = export_project(&fixture.root, &player, &fixture.root.join("dist/demo")).err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_PROJECT_INVALID")
        );
        assert!(!fixture.root.join("dist/demo").exists());
    }

    #[test]
    fn empty_player_and_missing_project_dir_fail() {
        let fixture = Fixture::new(true);
        let player = fixture.root.join("empty-player");
        assert!(fs::write(&player, b"").is_ok());
        let error = export_project(&fixture.root, &player, &fixture.root.join("dist/demo")).err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_PLAYER_NOT_FOUND")
        );
        let error = export_project(
            &fixture.root.join("nao-existe"),
            &player,
            &fixture.root.join("dist/demo"),
        )
        .err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_IO_ERROR")
        );
    }

    #[test]
    fn referenced_asset_traversal_and_symlink_are_missing() {
        let fixture = Fixture::new(true);
        let root = fixture.root.canonicalize().unwrap_or_default();
        for bad in ["../fora.wasm", "/absoluto.wasm", "logic//hero.wasm"] {
            let error = read_referenced_asset(&root, bad).err();
            assert_eq!(
                error.as_ref().map(ExportError::code),
                Some("EXPORT_ASSET_MISSING"),
                "{bad}"
            );
        }
        #[cfg(unix)]
        {
            let link = fixture.root.join("logic/link.wasm");
            assert!(
                std::os::unix::fs::symlink(fixture.root.join("logic/hero.wasm"), &link).is_ok()
            );
            let error = read_referenced_asset(&root, "logic/link.wasm").err();
            assert_eq!(
                error.as_ref().map(ExportError::code),
                Some("EXPORT_ASSET_MISSING")
            );
        }
        // Diretório no lugar do asset também é ausente.
        let error = read_referenced_asset(&root, "logic").err();
        assert_eq!(
            error.as_ref().map(ExportError::code),
            Some("EXPORT_ASSET_MISSING")
        );
    }

    #[test]
    fn error_display_and_codes_are_stable() {
        let error = ExportError::AssetMissing {
            path: "logic/hero.wasm".to_owned(),
        };
        assert!(error.to_string().starts_with("EXPORT_ASSET_MISSING: "));
        assert!(error.message().contains("logic/hero.wasm"));
        let pak_error: ExportError = PakError::Empty.into();
        assert_eq!(pak_error.code(), "EXPORT_PAK_EMPTY");
    }
}
