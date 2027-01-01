//! Formato `.pak` v1: contêiner determinístico do jogo exportado.
//!
//! O formato é um contrato (como os schemas do IR), por isso vive neste
//! crate, puro e zero I/O: writer e reader operam sobre bytes em memória.
//! Quem toca disco é o chamador — `engine-export` (empacotamento
//! standalone e player) e o MCP (`export_build`), que não pode depender
//! de `engine-export` pela política de fronteiras
//! (`architecture/crate-boundaries.json`: `mcp -> export` é aresta
//! proibida). `engine-export` reexporta este módulo como sua superfície
//! pública do formato.
//!
//! Layout v1 (inteiros big-endian, sem timestamps nem ordem de FS):
//!
//! ```text
//! magic        8 bytes   "ENGPAK01"
//! manifest_len u32 BE
//! manifest_sha 32 bytes  SHA-256 dos bytes do manifesto
//! manifest     JSON canônico: {"format":"engine-pak","version":1,
//!              "files":[{"path":..,"size":..,"sha256":"sha256:<hex>"},..]}
//!              com `files` ordenado por `path` (único, relativo, sem `..`)
//! payload      conteúdos concatenados na ordem do manifesto
//! ```
//!
//! O reader verifica tudo antes de devolver qualquer arquivo: magic,
//! comprimentos exatos (truncado ou bytes sobrando é erro), hash do
//! manifesto, versão, paths seguros/únicos/ordenados, tetos de
//! quantidade/tamanho e o SHA-256 de cada arquivo. Hash identifica e
//! detecta adulteração acidental ou parcial; não autentica origem
//! (assinatura é trabalho futuro, como no gate do ADR 0011).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{DocumentKind, ProjectDocuments};

/// Magic do formato `.pak` v1.
pub const PAK_MAGIC: &[u8; 8] = b"ENGPAK01";
/// Versão do formato `.pak` escrita e aceita por esta fatia.
pub const PAK_VERSION: u64 = 1;
/// Teto de arquivos por `.pak` (mesmo teto do scan de projeto do MCP).
pub const MAX_PAK_FILES: usize = 10_000;
/// Teto de bytes de um arquivo dentro do `.pak`.
pub const MAX_PAK_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Teto de bytes somados do payload do `.pak`.
pub const MAX_PAK_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// Teto de bytes do manifesto JSON.
pub const MAX_PAK_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
/// Teto de caracteres de um path dentro do `.pak`.
pub const MAX_PAK_PATH_LEN: usize = 512;

/// SHA-256 prefixado (`sha256:<hex>`, formato do IR v1) de `bytes`.
pub fn sha256_prefixed(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Entrada do manifesto do `.pak`: um arquivo empacotado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PakEntry {
    /// Caminho relativo ao projeto, sem `..` nem barra inicial.
    pub path: String,
    /// Tamanho do conteúdo em bytes.
    pub size: u64,
    /// SHA-256 do conteúdo, `sha256:<hex>`.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PakManifest {
    format: String,
    version: u64,
    files: Vec<PakEntry>,
}

/// `.pak` lido e verificado: manifesto + conteúdos por path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pak {
    entries: Vec<PakEntry>,
    files: BTreeMap<String, Vec<u8>>,
}

impl Pak {
    /// Entradas do manifesto, ordenadas por path.
    pub fn entries(&self) -> &[PakEntry] {
        &self.entries
    }

    /// Conteúdos verificados por path relativo.
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// Conteúdo de um arquivo do `.pak`, se presente.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }
}

/// Falha estruturada do formato `.pak` (writer ou reader).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PakError {
    /// Nenhum arquivo para empacotar.
    Empty,
    /// Path inválido (absoluto, `..`, segmento vazio, caractere fora do
    /// alfabeto do `relativePath` do IR, ou longo demais).
    InvalidPath {
        /// Path recusado.
        path: String,
    },
    /// Mesmo path duas vezes.
    DuplicatePath {
        /// Path duplicado.
        path: String,
    },
    /// Teto de quantidade/tamanho excedido.
    TooLarge {
        /// O que excedeu (arquivos, arquivo, total ou manifesto).
        what: String,
    },
    /// Bytes não são um `.pak` v1 íntegro (magic, truncamento, sobra,
    /// manifesto ilegível ou versão desconhecida).
    Corrupt {
        /// Detalhe factual da corrupção.
        detail: String,
    },
    /// Conteúdo diverge do SHA-256 do manifesto (adulterado).
    HashMismatch {
        /// Arquivo cujo conteúdo não confere.
        path: String,
    },
}

impl PakError {
    /// Código estável para tratamento programático.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Empty => "EXPORT_PAK_EMPTY",
            Self::InvalidPath { .. } => "EXPORT_PAK_INVALID_PATH",
            Self::DuplicatePath { .. } => "EXPORT_PAK_DUPLICATE_PATH",
            Self::TooLarge { .. } => "EXPORT_PAK_TOO_LARGE",
            Self::Corrupt { .. } => "EXPORT_PAK_CORRUPT",
            Self::HashMismatch { .. } => "EXPORT_PAK_HASH_MISMATCH",
        }
    }

    /// Mensagem legível da falha.
    pub fn message(&self) -> String {
        match self {
            Self::Empty => "Nenhum arquivo para empacotar no .pak.".to_owned(),
            Self::InvalidPath { path } => {
                format!(
                    "Path inválido para o .pak: '{path}' (relativo, sem '..', sem segmento vazio)."
                )
            }
            Self::DuplicatePath { path } => format!("Path duplicado no .pak: '{path}'."),
            Self::TooLarge { what } => format!("Limite do .pak excedido: {what}."),
            Self::Corrupt { detail } => format!(".pak corrompido ou truncado: {detail}."),
            Self::HashMismatch { path } => {
                format!("Conteúdo de '{path}' diverge do SHA-256 do manifesto do .pak.")
            }
        }
    }
}

impl std::fmt::Display for PakError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for PakError {}

/// Path seguro para o `.pak`: mesmo alfabeto do `relativePath` do IR v1,
/// sem `..`, sem segmento vazio/`.` e sem barra inicial/final — o reader
/// nunca precisa confiar no manifesto para montar caminho em disco.
pub fn is_valid_pak_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PAK_PATH_LEN
        && !path.starts_with('/')
        && !path.ends_with('/')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// Escreve um `.pak` v1 determinístico a partir de `(path, conteúdo)`.
///
/// A saída depende só do conjunto de arquivos: a entrada é ordenada por
/// path e nenhum timestamp, permissão ou ordem de filesystem entra nos
/// bytes. Paths inválidos/duplicados e tetos excedidos são erro, nunca
/// descarte silencioso.
pub fn write_pak(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, PakError> {
    if files.is_empty() {
        return Err(PakError::Empty);
    }
    if files.len() > MAX_PAK_FILES {
        return Err(PakError::TooLarge {
            what: format!("{} arquivos (teto {MAX_PAK_FILES})", files.len()),
        });
    }
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut entries = Vec::with_capacity(sorted.len());
    let mut total: u64 = 0;
    let mut previous: Option<&str> = None;
    for (path, content) in &sorted {
        if !is_valid_pak_path(path) {
            return Err(PakError::InvalidPath { path: path.clone() });
        }
        if previous == Some(path.as_str()) {
            return Err(PakError::DuplicatePath { path: path.clone() });
        }
        previous = Some(path.as_str());
        let size = content.len() as u64;
        if size > MAX_PAK_FILE_BYTES {
            return Err(PakError::TooLarge {
                what: format!("arquivo '{path}' com {size} bytes (teto {MAX_PAK_FILE_BYTES})"),
            });
        }
        total = total.saturating_add(size);
        if total > MAX_PAK_TOTAL_BYTES {
            return Err(PakError::TooLarge {
                what: format!("payload somado acima de {MAX_PAK_TOTAL_BYTES} bytes"),
            });
        }
        entries.push(PakEntry {
            path: path.clone(),
            size,
            sha256: sha256_prefixed(content),
        });
    }
    let manifest = PakManifest {
        format: "engine-pak".to_owned(),
        version: PAK_VERSION,
        files: entries,
    };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|e| PakError::Corrupt {
        detail: format!("manifesto não serializa: {e}"),
    })?;
    if manifest_bytes.len() > MAX_PAK_MANIFEST_BYTES {
        return Err(PakError::TooLarge {
            what: format!(
                "manifesto com {} bytes (teto {MAX_PAK_MANIFEST_BYTES})",
                manifest_bytes.len()
            ),
        });
    }
    let manifest_len = u32::try_from(manifest_bytes.len()).map_err(|_| PakError::TooLarge {
        what: "manifesto acima de u32".to_owned(),
    })?;
    let mut out = Vec::with_capacity(8 + 4 + 32 + manifest_bytes.len() + total as usize);
    out.extend_from_slice(PAK_MAGIC);
    out.extend_from_slice(&manifest_len.to_be_bytes());
    out.extend_from_slice(&Sha256::digest(&manifest_bytes));
    out.extend_from_slice(&manifest_bytes);
    for (_, content) in &sorted {
        out.extend_from_slice(content);
    }
    Ok(out)
}

/// Lê e verifica um `.pak` v1 inteiro. Qualquer divergência — magic,
/// truncamento, bytes sobrando, manifesto adulterado/ilegível, path
/// inseguro, teto excedido ou hash de arquivo divergente — é erro e
/// nenhum arquivo parcial é devolvido.
pub fn read_pak(bytes: &[u8]) -> Result<Pak, PakError> {
    let corrupt = |detail: &str| PakError::Corrupt {
        detail: detail.to_owned(),
    };
    let header_len = 8 + 4 + 32;
    if bytes.len() < header_len {
        return Err(corrupt("cabeçalho incompleto"));
    }
    if &bytes[..8] != PAK_MAGIC {
        return Err(corrupt("magic desconhecido (não é um .pak v1)"));
    }
    let manifest_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if manifest_len > MAX_PAK_MANIFEST_BYTES {
        return Err(PakError::TooLarge {
            what: format!("manifesto com {manifest_len} bytes (teto {MAX_PAK_MANIFEST_BYTES})"),
        });
    }
    let manifest_start = header_len;
    let manifest_end = manifest_start
        .checked_add(manifest_len)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| corrupt("manifesto truncado"))?;
    let manifest_bytes = &bytes[manifest_start..manifest_end];
    if Sha256::digest(manifest_bytes).as_slice() != &bytes[12..header_len] {
        return Err(corrupt("hash do manifesto diverge (manifesto adulterado)"));
    }
    let manifest: PakManifest =
        serde_json::from_slice(manifest_bytes).map_err(|e| PakError::Corrupt {
            detail: format!("manifesto ilegível: {e}"),
        })?;
    if manifest.format != "engine-pak" || manifest.version != PAK_VERSION {
        return Err(corrupt("formato/versão do manifesto não suportado"));
    }
    if manifest.files.is_empty() {
        return Err(PakError::Empty);
    }
    if manifest.files.len() > MAX_PAK_FILES {
        return Err(PakError::TooLarge {
            what: format!("{} arquivos (teto {MAX_PAK_FILES})", manifest.files.len()),
        });
    }
    let mut total: u64 = 0;
    let mut previous: Option<&str> = None;
    for entry in &manifest.files {
        if !is_valid_pak_path(&entry.path) {
            return Err(PakError::InvalidPath {
                path: entry.path.clone(),
            });
        }
        // Ordenado e único: manifesto fora de ordem não foi gerado pelo
        // writer v1 e é recusado em vez de reinterpretado.
        if previous.is_some_and(|prev| prev >= entry.path.as_str()) {
            return Err(corrupt("manifesto fora de ordem ou com path duplicado"));
        }
        previous = Some(entry.path.as_str());
        if entry.size > MAX_PAK_FILE_BYTES {
            return Err(PakError::TooLarge {
                what: format!(
                    "arquivo '{}' com {} bytes (teto {MAX_PAK_FILE_BYTES})",
                    entry.path, entry.size
                ),
            });
        }
        total = total.saturating_add(entry.size);
        if total > MAX_PAK_TOTAL_BYTES {
            return Err(PakError::TooLarge {
                what: format!("payload somado acima de {MAX_PAK_TOTAL_BYTES} bytes"),
            });
        }
    }
    let payload = &bytes[manifest_end..];
    if payload.len() as u64 != total {
        return Err(corrupt(if (payload.len() as u64) < total {
            "payload truncado"
        } else {
            "bytes sobrando após o payload"
        }));
    }
    let mut files = BTreeMap::new();
    let mut offset = 0_usize;
    for entry in &manifest.files {
        let size = entry.size as usize;
        let content = &payload[offset..offset + size];
        if sha256_prefixed(content) != entry.sha256 {
            return Err(PakError::HashMismatch {
                path: entry.path.clone(),
            });
        }
        files.insert(entry.path.clone(), content.to_vec());
        offset += size;
    }
    Ok(Pak {
        entries: manifest.files,
        files,
    })
}

/// Arquivos referenciados pelo projeto que o export precisa empacotar
/// além dos documentos IR varridos: cenas e chunks do manifesto,
/// materiais (`mesh_renderer.material`) e módulos de script
/// (`script.module`, `.wasm`) referenciados pelas cenas.
///
/// Fatia 1 da #127: o mesh do `mesh_renderer` (`mesh.path`) e o mesh
/// de colisão (`rigid_body.shape.mesh.path`) entram no pacote — o
/// player importa o glTF e produz frame. Dependências externas do
/// glTF (`.bin`/imagens declaradas) são resolvidas por quem empacota
/// (`engine-export`), que conhece o formato. Referência ausente no
/// disco é falha do export, nunca omissão.
pub fn referenced_assets(project: &ProjectDocuments) -> BTreeSet<String> {
    let mut referenced = BTreeSet::new();
    for scene in project
        .manifest
        .get("scenes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(path) = scene.get("path").and_then(Value::as_str) {
            referenced.insert(path.to_owned());
        }
        for chunk in scene
            .get("chunks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(path) = chunk.get("path").and_then(Value::as_str) {
                referenced.insert(path.to_owned());
            }
        }
    }
    for (path, document) in &project.documents {
        if DocumentKind::from_path(path) != Some(DocumentKind::Scene) {
            continue;
        }
        for entity in document
            .get("entities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for component in entity
                .get("components")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                match component.get("type").and_then(Value::as_str) {
                    Some("mesh_renderer") => {
                        if let Some(material) = component.get("material").and_then(Value::as_str) {
                            referenced.insert(material.to_owned());
                        }
                        if let Some(mesh) = component.pointer("/mesh/path").and_then(Value::as_str)
                        {
                            referenced.insert(mesh.to_owned());
                        }
                    }
                    Some("rigid_body") => {
                        if let Some(mesh) = component
                            .pointer("/shape/mesh/path")
                            .and_then(Value::as_str)
                        {
                            referenced.insert(mesh.to_owned());
                        }
                    }
                    Some("script") => {
                        if let Some(module) = component.get("module").and_then(Value::as_str) {
                            referenced.insert(module.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    referenced
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Vec<(String, Vec<u8>)> {
        vec![
            ("scenes/main.scene.json".to_owned(), b"{\"a\":1}".to_vec()),
            ("project.toml".to_owned(), b"schema_version = 1\n".to_vec()),
            ("logic/hero.wasm".to_owned(), vec![0, 97, 115, 109]),
        ]
    }

    #[test]
    fn roundtrip_is_deterministic_and_sorted() {
        let first = write_pak(&sample()).unwrap_or_default();
        let mut shuffled = sample();
        shuffled.reverse();
        let second = write_pak(&shuffled).unwrap_or_default();
        assert_eq!(first, second, "ordem de entrada não muda os bytes");
        assert!(first.starts_with(PAK_MAGIC));
        let pak = read_pak(&first);
        assert!(pak.is_ok(), "{pak:?}");
        let pak = pak.unwrap_or(Pak {
            entries: Vec::new(),
            files: BTreeMap::new(),
        });
        let paths: Vec<&str> = pak.entries().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            ["logic/hero.wasm", "project.toml", "scenes/main.scene.json"]
        );
        assert_eq!(pak.get("project.toml"), Some(&b"schema_version = 1\n"[..]));
        assert_eq!(pak.get("ausente"), None);
        for entry in pak.entries() {
            let content = pak.get(&entry.path).unwrap_or_default();
            assert_eq!(entry.size, content.len() as u64);
            assert_eq!(entry.sha256, sha256_prefixed(content));
        }
        // Reescrever o lido reproduz os mesmos bytes (forma canônica).
        let files: Vec<(String, Vec<u8>)> = pak.files().clone().into_iter().collect();
        assert_eq!(write_pak(&files).unwrap_or_default(), first);
    }

    #[test]
    fn tampered_payload_and_manifest_are_refused() {
        let bytes = write_pak(&sample()).unwrap_or_default();
        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert_eq!(
            read_pak(&tampered).err().map(|e| e.code()),
            Some("EXPORT_PAK_HASH_MISMATCH")
        );
        // Adulterar o manifesto quebra o hash do manifesto no cabeçalho.
        let mut manifest_tampered = bytes.clone();
        manifest_tampered[44] ^= 0x01;
        assert_eq!(
            read_pak(&manifest_tampered).err().map(|e| e.code()),
            Some("EXPORT_PAK_CORRUPT")
        );
        // Trocar o conteúdo mantendo tamanho e "corrigir" nada: idem.
        let mut swapped = bytes;
        let payload_start = swapped.len() - 4;
        swapped[payload_start] = 9;
        assert!(read_pak(&swapped).is_err());
    }

    #[test]
    fn truncated_trailing_and_foreign_bytes_are_refused() {
        let bytes = write_pak(&sample()).unwrap_or_default();
        for cut in [0, 7, 8, 20, 43, 44, bytes.len() - 1] {
            assert!(read_pak(&bytes[..cut]).is_err(), "corte em {cut}");
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(
            read_pak(&trailing).err().map(|e| e.code()),
            Some("EXPORT_PAK_CORRUPT")
        );
        assert!(read_pak(b"not a pak at all, just text......").is_err());
        assert!(read_pak(&[]).is_err());
    }

    #[test]
    fn writer_refuses_unsafe_duplicate_and_empty() {
        assert_eq!(
            write_pak(&[]).err().map(|e| e.code()),
            Some("EXPORT_PAK_EMPTY")
        );
        for bad in [
            "../fora.txt",
            "/absoluto.txt",
            "a/../b.txt",
            "a//b.txt",
            "a/./b.txt",
            "com espaco.txt",
            "barra\\invertida.txt",
            "",
            "termina/",
        ] {
            let files = vec![(bad.to_owned(), vec![1])];
            assert_eq!(
                write_pak(&files).err().map(|e| e.code()),
                Some("EXPORT_PAK_INVALID_PATH"),
                "{bad}"
            );
            assert!(!is_valid_pak_path(bad), "{bad}");
        }
        let dup = vec![("a.txt".to_owned(), vec![1]), ("a.txt".to_owned(), vec![2])];
        assert_eq!(
            write_pak(&dup).err().map(|e| e.code()),
            Some("EXPORT_PAK_DUPLICATE_PATH")
        );
        assert!(is_valid_pak_path("scenes/chunks/main_west.scene.json"));
    }

    #[test]
    fn reader_refuses_traversal_in_manifest() {
        // Manifesto artesanal com path traversal e hashes corretos: o
        // reader recusa pelo path, não pelo hash.
        let content = b"x".to_vec();
        let manifest = PakManifest {
            format: "engine-pak".to_owned(),
            version: PAK_VERSION,
            files: vec![PakEntry {
                path: "../fora.txt".to_owned(),
                size: 1,
                sha256: sha256_prefixed(&content),
            }],
        };
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap_or_default();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(PAK_MAGIC);
        bytes.extend_from_slice(&(manifest_bytes.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&Sha256::digest(&manifest_bytes));
        bytes.extend_from_slice(&manifest_bytes);
        bytes.extend_from_slice(&content);
        assert_eq!(
            read_pak(&bytes).err().map(|e| e.code()),
            Some("EXPORT_PAK_INVALID_PATH")
        );
    }

    #[test]
    fn referenced_assets_collects_scenes_materials_and_scripts() {
        let project = ProjectDocuments {
            manifest_path: "project.toml".to_owned(),
            manifest: json!({
                "entry_scene": "main_hall",
                "scenes": [{
                    "id": "main_hall",
                    "path": "scenes/main.scene.json",
                    "chunks": [{"id": "west", "path": "scenes/west.scene.json"}]
                }]
            }),
            documents: BTreeMap::from([(
                "scenes/main.scene.json".to_owned(),
                json!({"entities": [{
                    "id": "hero",
                    "components": [
                        {"type": "mesh_renderer", "mesh": {"path": "assets/hero.gltf"},
                         "material": "materials/hero.material.json"},
                        {"type": "script", "module": "logic/hero.wasm", "entry": "on_tick"},
                        {"type": "rigid_body", "body_type": "dynamic"}
                    ]
                }]}),
            )]),
        };
        let referenced = referenced_assets(&project);
        assert_eq!(
            referenced,
            BTreeSet::from([
                "assets/hero.gltf".to_owned(),
                "logic/hero.wasm".to_owned(),
                "materials/hero.material.json".to_owned(),
                "scenes/main.scene.json".to_owned(),
                "scenes/west.scene.json".to_owned(),
            ]),
            "mesh entra no pacote desde a fatia 1 da #127 (player renderiza)"
        );
    }

    #[test]
    fn referenced_assets_includes_collision_mesh() {
        // Fatia 1 da #127: mesh de colisão também entra no pacote.
        let project = ProjectDocuments {
            manifest_path: "project.toml".to_owned(),
            manifest: json!({"entry_scene": "main", "scenes": []}),
            documents: BTreeMap::from([(
                "scenes/main.scene.json".to_owned(),
                json!({"entities": [{
                    "id": "ghost",
                    "components": [
                        {"type": "rigid_body", "body_type": "kinematic",
                         "shape": {"kind": "mesh", "mesh": {"path": "assets/ghost.glb"}}}
                    ]
                }]}),
            )]),
        };
        assert!(referenced_assets(&project).contains("assets/ghost.glb"));
    }

    #[test]
    fn writer_and_reader_enforce_limits() {
        // Quantidade de arquivos acima do teto.
        let many: Vec<(String, Vec<u8>)> = (0..=MAX_PAK_FILES)
            .map(|i| (format!("f{i}.txt"), vec![1]))
            .collect();
        assert_eq!(
            write_pak(&many).err().map(|e| e.code()),
            Some("EXPORT_PAK_TOO_LARGE")
        );
        // Arquivo único acima do teto.
        let big = vec![(
            "big.bin".to_owned(),
            vec![0_u8; (MAX_PAK_FILE_BYTES + 1) as usize],
        )];
        assert_eq!(
            write_pak(&big).err().map(|e| e.code()),
            Some("EXPORT_PAK_TOO_LARGE")
        );
        // Manifesto declarado acima do teto no cabeçalho.
        let mut header = Vec::new();
        header.extend_from_slice(PAK_MAGIC);
        header.extend_from_slice(&((MAX_PAK_MANIFEST_BYTES as u32) + 1).to_be_bytes());
        header.extend_from_slice(&[0_u8; 32]);
        assert_eq!(
            read_pak(&header).err().map(|e| e.code()),
            Some("EXPORT_PAK_TOO_LARGE")
        );
        // Erro tem Display/código/mensagem estáveis.
        let error = PakError::HashMismatch {
            path: "a.txt".to_owned(),
        };
        assert!(error.to_string().starts_with("EXPORT_PAK_HASH_MISMATCH: "));
        assert!(error.message().contains("a.txt"));
    }

    #[test]
    fn reader_refuses_unsorted_or_wrong_version_manifest() {
        let craft = |manifest: PakManifest, payload: &[u8]| {
            let manifest_bytes = serde_json::to_vec(&manifest).unwrap_or_default();
            let mut bytes = Vec::new();
            bytes.extend_from_slice(PAK_MAGIC);
            bytes.extend_from_slice(&(manifest_bytes.len() as u32).to_be_bytes());
            bytes.extend_from_slice(&Sha256::digest(&manifest_bytes));
            bytes.extend_from_slice(&manifest_bytes);
            bytes.extend_from_slice(payload);
            bytes
        };
        let entry = |path: &str, content: &[u8]| PakEntry {
            path: path.to_owned(),
            size: content.len() as u64,
            sha256: sha256_prefixed(content),
        };
        // Fora de ordem.
        let bytes = craft(
            PakManifest {
                format: "engine-pak".to_owned(),
                version: PAK_VERSION,
                files: vec![entry("b.txt", b"b"), entry("a.txt", b"a")],
            },
            b"ba",
        );
        assert_eq!(
            read_pak(&bytes).err().map(|e| e.code()),
            Some("EXPORT_PAK_CORRUPT")
        );
        // Versão desconhecida.
        let bytes = craft(
            PakManifest {
                format: "engine-pak".to_owned(),
                version: 99,
                files: vec![entry("a.txt", b"a")],
            },
            b"a",
        );
        assert_eq!(
            read_pak(&bytes).err().map(|e| e.code()),
            Some("EXPORT_PAK_CORRUPT")
        );
        // Manifesto vazio.
        let bytes = craft(
            PakManifest {
                format: "engine-pak".to_owned(),
                version: PAK_VERSION,
                files: Vec::new(),
            },
            b"",
        );
        assert_eq!(
            read_pak(&bytes).err().map(|e| e.code()),
            Some("EXPORT_PAK_EMPTY")
        );
    }
}
