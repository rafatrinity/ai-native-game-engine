//! KTX2 (fatia 2 da issue #12): validação do contêiner e plano de
//! transcodificação.
//!
//! Três coisas distintas, nunca confundidas:
//! 1. **Formato de armazenamento** ([`Ktx2Storage`]): o que está no
//!    arquivo — Basis ETC1S/UASTC (`vkFormat = 0`, modelo no DFD) ou um
//!    `VkFormat` concreto (ex.: BC7 já transcodificado no build).
//! 2. **Supercompressão** ([`Supercompression`]): BasisLZ/Zstandard/ZLIB
//!    sobre os dados dos níveis; é camada de transporte, não formato de
//!    textura.
//! 3. **Suporte real do dispositivo** ([`DeviceTextureSupport`]): BC7
//!    não é universal (ausente em boa parte do mobile), ASTC/ETC2 idem.
//!    [`Ktx2Texture::plan`] escolhe o alvo a partir do suporte declarado
//!    pelo chamador e reprova com diagnóstico quando nenhum alvo serve —
//!    nunca assume BC7 nem cai em fallback silencioso.
//!
//! Escopo honesto: este módulo valida o contêiner (header, índice de
//! níveis, DFD, faixas e tamanhos esperados dos formatos conhecidos),
//! decide o plano e — fatia 29 da #189 — decodifica o subconjunto
//! Basis-free concreto RGBA8/BGRA8 2D sem supercompressão para RGBA8
//! ([`Ktx2Texture::decode_rgba8`]). A transcodificação Basis em si
//! (ETC1S/UASTC → BC7/ASTC/ETC2/RGBA8) continua exigindo o
//! decodificador Basis Universal, que não é dependência deste crate;
//! para Basis/comprimido/supercomprimido o plano é o contrato que o
//! consumidor (render/runtime) executa com o decodificador da
//! plataforma, e o importador expõe `Unsupported` explícito.

use engine_ir::pak::sha256_prefixed;
use engine_ir::{Diagnostic, Severity};
use serde::{Deserialize, Serialize};

/// Identificador KTX2 (12 bytes).
pub const KTX2_IDENTIFIER: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];
/// `VK_FORMAT_BC7_UNORM_BLOCK`.
pub const VK_FORMAT_BC7_UNORM: u32 = 145;
/// `VK_FORMAT_BC7_SRGB_BLOCK`.
pub const VK_FORMAT_BC7_SRGB: u32 = 146;
/// `VK_FORMAT_ASTC_4X4_UNORM_BLOCK`.
pub const VK_FORMAT_ASTC_4X4_UNORM: u32 = 157;
/// `VK_FORMAT_ASTC_4X4_SRGB_BLOCK`.
pub const VK_FORMAT_ASTC_4X4_SRGB: u32 = 158;
/// `VK_FORMAT_ETC2_R8G8B8A8_UNORM_BLOCK`.
pub const VK_FORMAT_ETC2_RGBA_UNORM: u32 = 151;
/// `VK_FORMAT_ETC2_R8G8B8A8_SRGB_BLOCK`.
pub const VK_FORMAT_ETC2_RGBA_SRGB: u32 = 152;
/// `VK_FORMAT_R8G8B8A8_UNORM`.
pub const VK_FORMAT_RGBA8_UNORM: u32 = 37;
/// `VK_FORMAT_R8G8B8A8_SRGB`.
pub const VK_FORMAT_RGBA8_SRGB: u32 = 43;
/// `VK_FORMAT_B8G8R8A8_UNORM` (canais trocados vs RGBA8: nunca é o
/// alvo RGBA8 do fallback).
pub const VK_FORMAT_BGRA8_UNORM: u32 = 44;
/// `VK_FORMAT_B8G8R8A8_SRGB`.
pub const VK_FORMAT_BGRA8_SRGB: u32 = 50;

const HEADER_LEN: usize = 80;
const LEVEL_INDEX_ENTRY: usize = 24;
const DFD_MODEL_ETC1S: u8 = 163;
const DFD_MODEL_UASTC: u8 = 166;
const DFD_TRANSFER_LINEAR: u8 = 1;
const DFD_TRANSFER_SRGB: u8 = 2;

/// Formato de armazenamento declarado no arquivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "vk_format")]
pub enum Ktx2Storage {
    /// Basis Universal ETC1S (`vkFormat = 0`, supercompressão BasisLZ).
    BasisEtc1s,
    /// Basis Universal UASTC (`vkFormat = 0`, sem supercompressão ou Zstandard).
    BasisUastc,
    /// `VkFormat` concreto já no arquivo (ex.: BC7 transcodificado no build).
    Vulkan(u32),
}

/// Supercompressão aplicada aos dados dos níveis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Supercompression {
    /// Nenhuma.
    None,
    /// BasisLZ (só ETC1S; exige dados globais).
    BasisLz,
    /// Zstandard.
    Zstandard,
    /// ZLIB.
    Zlib,
}

/// Um nível de mip no índice do contêiner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ktx2Level {
    /// Offset absoluto dos dados do nível.
    pub byte_offset: u64,
    /// Bytes armazenados (após supercompressão, se houver).
    pub byte_length: u64,
    /// Bytes sem supercompressão (`0` em BasisLZ, por especificação).
    pub uncompressed_byte_length: u64,
}

/// Textura KTX2 validada, endereçada pelo hash do conteúdo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ktx2Texture {
    /// `sha256:<hex>` dos bytes do arquivo: mesmo conteúdo ⇒ mesmo hash.
    pub content_hash: String,
    /// Formato de armazenamento.
    pub storage: Ktx2Storage,
    /// Supercompressão dos níveis.
    pub supercompression: Supercompression,
    /// Largura do nível base.
    pub width: u32,
    /// Altura do nível base (`0` = textura 1D).
    pub height: u32,
    /// Profundidade (`0` = 2D).
    pub depth: u32,
    /// Camadas de array (`0` = não-array).
    pub layers: u32,
    /// Faces (`1` ou `6` para cubemap).
    pub faces: u32,
    /// `levelCount` declarado (`0` = só base, gerar mips no consumidor).
    pub declared_level_count: u32,
    /// Níveis presentes no arquivo (índice validado).
    pub levels: Vec<Ktx2Level>,
    /// Transferência sRGB declarada no DFD.
    pub srgb: bool,
}

/// Nível base decodificado para RGBA8 (fatia 29 da #189): bytes
/// sRGB/linear preservados como armazenados — quem converte por slot
/// é o renderer, como em PNG/JPEG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ktx2DecodedRgba8 {
    /// Largura em pixels.
    pub width: u32,
    /// Altura em pixels.
    pub height: u32,
    /// Pixels RGBA8, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// Suporte real de formatos comprimidos do dispositivo alvo, declarado
/// pelo chamador a partir da consulta à API gráfica — nunca presumido.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTextureSupport {
    /// BC7 (desktop; ausente em boa parte do mobile).
    pub bc7: bool,
    /// ASTC 4×4.
    pub astc_4x4: bool,
    /// ETC2 RGBA.
    pub etc2_rgba: bool,
    /// BGRA8 armazenado sobe direto (suporte declarado, nunca presumido).
    #[serde(default)]
    pub bgra8: bool,
    /// Aceita decodificar para RGBA8 sem compressão quando nenhum
    /// formato comprimido serve (custo de memória explícito, opt-in).
    pub allow_rgba8_fallback: bool,
}

/// Alvo de transcodificação/upload escolhido pelo plano.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "vk_format")]
pub enum TranscodeTarget {
    /// BC7.
    Bc7,
    /// ASTC 4×4.
    Astc4x4,
    /// ETC2 RGBA.
    Etc2Rgba,
    /// RGBA8 sem compressão (fallback explícito).
    Rgba8,
    /// `VkFormat` do arquivo sobe direto, sem transcodificação.
    DirectVulkan(u32),
}

/// Plano determinístico para levar a textura ao dispositivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscodePlan {
    /// Armazenamento de origem.
    pub storage: Ktx2Storage,
    /// Alvo escolhido.
    pub target: TranscodeTarget,
    /// Variante sRGB do alvo (preserva a transferência do DFD).
    pub srgb: bool,
    /// Exige transcodificação Basis (ETC1S/UASTC → alvo).
    pub requires_transcode: bool,
    /// Exige desfazer supercompressão antes do upload/transcodificação.
    pub requires_supercompression_decode: bool,
}

impl TranscodePlan {
    /// `VkFormat` final de upload correspondente ao alvo.
    pub fn target_vk_format(&self) -> u32 {
        match (self.target, self.srgb) {
            (TranscodeTarget::Bc7, false) => VK_FORMAT_BC7_UNORM,
            (TranscodeTarget::Bc7, true) => VK_FORMAT_BC7_SRGB,
            (TranscodeTarget::Astc4x4, false) => VK_FORMAT_ASTC_4X4_UNORM,
            (TranscodeTarget::Astc4x4, true) => VK_FORMAT_ASTC_4X4_SRGB,
            (TranscodeTarget::Etc2Rgba, false) => VK_FORMAT_ETC2_RGBA_UNORM,
            (TranscodeTarget::Etc2Rgba, true) => VK_FORMAT_ETC2_RGBA_SRGB,
            (TranscodeTarget::Rgba8, false) => VK_FORMAT_RGBA8_UNORM,
            (TranscodeTarget::Rgba8, true) => VK_FORMAT_RGBA8_SRGB,
            (TranscodeTarget::DirectVulkan(format), _) => format,
        }
    }
}

fn diag(code: &str, file: &str, message: String, suggestion: &str) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: Severity::Error,
        file: Some(file.to_string()),
        line: None,
        json_pointer: None,
        message,
        suggestion: Some(suggestion.to_string()),
        retryable: false,
    }
}

// Sem `offset + N`: chamadores garantem os bytes (header/índice/DFD
// já conferidos), e fatiar a partir do offset não soma nada que um
// offset hostil possa estourar.
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[offset..][..4]);
    u32::from_le_bytes(raw)
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[offset..][..8]);
    u64::from_le_bytes(raw)
}

/// Bloco (largura, altura, bytes) dos formatos conhecidos para conferir
/// o tamanho esperado de cada nível sem supercompressão (byteLength
/// ou uncompressedByteLength sob Zstandard/ZLIB). Formato fora
/// da tabela não é inventado: o tamanho não é conferido.
fn known_block(format: u32) -> Option<(u32, u32, u64)> {
    match format {
        // BC3/BC5/BC6H/BC7, ASTC 4×4 e ETC2 RGBA: bloco 4×4 de 16 bytes.
        137
        | 138
        | 141
        | 142
        | 143
        | 144
        | VK_FORMAT_BC7_UNORM
        | VK_FORMAT_BC7_SRGB
        | VK_FORMAT_ASTC_4X4_UNORM
        | VK_FORMAT_ASTC_4X4_SRGB
        | VK_FORMAT_ETC2_RGBA_UNORM
        | VK_FORMAT_ETC2_RGBA_SRGB => Some((4, 4, 16)),
        // BC1/BC4/ETC2 RGB: bloco 4×4 de 8 bytes.
        131 | 132 | 133 | 134 | 139 | 140 | 147 | 148 => Some((4, 4, 8)),
        // RGBA8/BGRA8: sem bloco, 4 bytes por texel.
        VK_FORMAT_RGBA8_UNORM
        | VK_FORMAT_RGBA8_SRGB
        | VK_FORMAT_BGRA8_UNORM
        | VK_FORMAT_BGRA8_SRGB => Some((1, 1, 4)),
        _ => None,
    }
}

fn is_block_compressed(format: u32) -> bool {
    // Faixas BC/ETC2/ASTC do VkFormat.
    (131..=186).contains(&format)
}

/// `typeSize` que o `VkFormat` concreto conhecido impõe (KTX2: tamanho
/// do tipo de dado para conversão de endian). Block-compressed e
/// componentes de 8 bits (RGBA8/BGRA8) são sempre 1. Formato fora da
/// tabela: `None` — a coerência não é inventada, só o conjunto de
/// valores possíveis (1/2/4/8) é conferido, e o plano já reprova
/// formato desconhecido fail-closed.
fn expected_type_size(format: u32) -> Option<u32> {
    if is_block_compressed(format)
        || matches!(
            format,
            VK_FORMAT_RGBA8_UNORM
                | VK_FORMAT_RGBA8_SRGB
                | VK_FORMAT_BGRA8_UNORM
                | VK_FORMAT_BGRA8_SRGB
        )
    {
        Some(1)
    } else {
        None
    }
}

/// Transferência que o `VkFormat` conhecido impõe: `Some(true)` =
/// variante `_SRGB`, `Some(false)` = UNORM/SNORM/float (linear),
/// `None` = formato fora da tabela (consistência não verificável aqui;
/// o plano já reprova formato desconhecido fail-closed).
fn format_expects_srgb(format: u32) -> Option<bool> {
    match format {
        // BC1/BC3/BC7/ETC2/ASTC/RGBA8 nas variantes _SRGB.
        132
        | 134
        | 138
        | VK_FORMAT_BC7_SRGB
        | 148
        | 150
        | VK_FORMAT_ETC2_RGBA_SRGB
        | VK_FORMAT_ASTC_4X4_SRGB
        | VK_FORMAT_RGBA8_SRGB
        | VK_FORMAT_BGRA8_SRGB => Some(true),
        // ASTC demais tamanhos: UNORM ímpar, _SRGB par (157..=186).
        159..=186 => Some(format % 2 == 0),
        // UNORM/SNORM/float conhecidos (incl. BC6H HDR): linear.
        131
        | 133
        | 137
        | 139
        | 140
        | 141
        | 142
        | 143
        | 144
        | VK_FORMAT_BC7_UNORM
        | 147
        | 149
        | VK_FORMAT_ETC2_RGBA_UNORM
        | 153
        | 154
        | 155
        | 156
        | VK_FORMAT_ASTC_4X4_UNORM
        | VK_FORMAT_RGBA8_UNORM
        | VK_FORMAT_BGRA8_UNORM => Some(false),
        _ => None,
    }
}

impl Ktx2Texture {
    /// Valida um contêiner KTX2 em memória. `source_path` só rotula os
    /// diagnósticos. Qualquer inconsistência reprova com a lista
    /// completa de diagnósticos estruturados; nada é reparado em silêncio.
    pub fn parse(source_path: &str, bytes: &[u8]) -> Result<Self, Vec<Diagnostic>> {
        let mut out: Vec<Diagnostic> = Vec::new();
        let mut push = |code: &str, message: String, suggestion: &str| {
            out.push(diag(code, source_path, message, suggestion));
        };
        if bytes.len() < HEADER_LEN + LEVEL_INDEX_ENTRY {
            push(
                "ASSET_KTX2_TRUNCATED",
                format!("KTX2 com {} bytes, menor que header + índice", bytes.len()),
                "Forneça o arquivo KTX2 completo.",
            );
            return Err(out);
        }
        if bytes[..12] != KTX2_IDENTIFIER {
            push(
                "ASSET_KTX2_INVALID_IDENTIFIER",
                "identificador KTX2 ausente".into(),
                "Converta a textura para KTX2 (ex.: toktx) antes de importar.",
            );
            return Err(out);
        }
        let vk_format = u32_at(bytes, 12);
        let type_size = u32_at(bytes, 16);
        let width = u32_at(bytes, 20);
        let height = u32_at(bytes, 24);
        let depth = u32_at(bytes, 28);
        let layers = u32_at(bytes, 32);
        let faces = u32_at(bytes, 36);
        let declared_level_count = u32_at(bytes, 40);
        let scheme_raw = u32_at(bytes, 44);
        let dfd_offset = u32_at(bytes, 48) as u64;
        let dfd_length = u32_at(bytes, 52) as u64;
        let kvd_offset = u32_at(bytes, 56) as u64;
        let kvd_length = u32_at(bytes, 60) as u64;
        let sgd_offset = u64_at(bytes, 64);
        let sgd_length = u64_at(bytes, 72);

        if width == 0 {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                "pixelWidth = 0".into(),
                "Exporte a textura com largura positiva.",
            );
        }
        // Auditoria de dimensões (tabela de tipos da especificação
        // KTX2): pixelHeight = 0 é textura 1D e é proibido em
        // formato block-compressed, incluindo Basis ETC1S/UASTC
        // (vkFormat = 0 neste parser só é Basis). Sem a trava, o
        // cálculo de tamanho tratava h como 1 e aceitava um "1D"
        // de blocos 4×4 que nenhum consumidor consegue subir.
        if height == 0 && (vk_format == 0 || is_block_compressed(vk_format)) {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                "pixelHeight = 0 é proibido em formato block-compressed \
                 (incluindo Basis ETC1S/UASTC)"
                    .into(),
                "Exporte a textura block-compressed como 2D (altura positiva).",
            );
        }
        if height == 0 && depth != 0 {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                "pixelHeight = 0 com pixelDepth > 0 não é 1D nem 3D".into(),
                "Use altura positiva para 3D ou profundidade 0 para 1D.",
            );
        }
        // pixelDepth deve ser 0 em formato depth/stencil
        // (VkFormat 124..=130: D16_UNORM..D32_SFLOAT_S8_UINT).
        if depth != 0 && (124..=130).contains(&vk_format) {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                format!("pixelDepth = {depth} em formato depth/stencil (VkFormat {vk_format})"),
                "Exporte depth/stencil como 2D (profundidade 0).",
            );
        }
        if faces != 1 && faces != 6 {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                format!("faceCount = {faces}, esperado 1 ou 6"),
                "Use 1 (2D/array) ou 6 (cubemap).",
            );
        }
        if faces == 6 && (width != height || depth != 0) {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                "cubemap exige largura = altura e profundidade 0".into(),
                "Corrija as dimensões das faces do cubemap.",
            );
        }
        let max_levels = 32 - width.max(height).max(depth).max(1).leading_zeros();
        // Rejeitar antes de alocar: levelCount acima do máximo já
        // reprova aqui e o índice de níveis não é iterado depois —
        // nada de Vec de níveis/faixas (uma String por nível)
        // proporcional ao valor hostil declarado.
        let level_count_valid = declared_level_count <= max_levels;
        if !level_count_valid {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                format!(
                    "levelCount = {declared_level_count} excede o máximo {max_levels} \
                     para {width}×{height}×{depth}"
                ),
                "Regere os mips a partir do nível base.",
            );
        }
        if declared_level_count == 0 && (vk_format == 0 || is_block_compressed(vk_format)) {
            push(
                "ASSET_KTX2_INVALID_DIMENSIONS",
                "levelCount = 0 (gerar mips) é proibido em formato block-compressed".into(),
                "Inclua a pirâmide de mips no arquivo.",
            );
        }
        let supercompression = match scheme_raw {
            0 => Some(Supercompression::None),
            1 => Some(Supercompression::BasisLz),
            2 => Some(Supercompression::Zstandard),
            3 => Some(Supercompression::Zlib),
            other => {
                push(
                    "ASSET_KTX2_UNSUPPORTED_SUPERCOMPRESSION",
                    format!("supercompressionScheme = {other} desconhecido/reservado"),
                    "Use None, BasisLZ, Zstandard ou ZLIB.",
                );
                None
            }
        };

        // DFD: obrigatório, dentro do arquivo, total coerente.
        let file_len = bytes.len() as u64;
        let mut dfd_model: Option<u8> = None;
        let mut dfd_transfer: Option<u8> = None;
        let mut srgb = false;
        // checked_add em toda soma offset+comprimento (DFD/KVD/SGD/
        // nível): overflow reprova fail-closed, nunca panic (debug)
        // nem wrap (release) escapando da faixa. DFD/KVD são campos
        // u32 e a soma cabe em u64 hoje; o checked mantém a
        // invariante se o layout mudar.
        let dfd_end = dfd_offset.checked_add(dfd_length);
        // Alinhamentos da especificação: DFD/KVD e dados de nível em
        // múltiplo de 4, SGD em múltiplo de 8 (align(8) antes dos
        // dados globais). Offset desalinhado é arquivo corrompido —
        // consumidor que mapeia as seções como u32/u64 leria lixo.
        if dfd_length < 28
            || dfd_end.is_none_or(|end| end > file_len)
            || dfd_offset < HEADER_LEN as u64
            || dfd_offset % 4 != 0
        {
            push(
                "ASSET_KTX2_INVALID_DFD",
                format!(
                    "DFD fora do arquivo, curto demais ou desalinhado de 4 (offset {dfd_offset}, {dfd_length} bytes)"
                ),
                "Regere o KTX2 com a ferramenta oficial (toktx).",
            );
        } else {
            let dfd = &bytes[dfd_offset as usize..dfd_end.unwrap_or(0) as usize];
            let dfd_total = u32_at(dfd, 0) as u64;
            let block_size = u32::from_le_bytes([dfd[10], dfd[11], 0, 0]) as u64;
            if dfd_total != dfd_length
                || block_size < 24
                || block_size % 4 != 0
                || 4 + block_size > dfd_length
            {
                push(
                    "ASSET_KTX2_INVALID_DFD",
                    format!(
                        "DFD incoerente (total {dfd_total}, comprimento {dfd_length}, bloco {block_size})"
                    ),
                    "Regere o KTX2 com a ferramenta oficial (toktx).",
                );
            } else {
                dfd_model = Some(dfd[12]);
                dfd_transfer = Some(dfd[14]);
                srgb = dfd[14] == DFD_TRANSFER_SRGB;
            }
        }

        // Transferência do DFD: só linear (1) e sRGB (2) têm alvo no
        // plano. HDR (PQ/HLG) e demais curvas NÃO viram linear em
        // silêncio — reprovam até existir alvo que as preserve.
        if let Some(transfer) = dfd_transfer {
            if transfer != DFD_TRANSFER_LINEAR && transfer != DFD_TRANSFER_SRGB {
                push(
                    "ASSET_KTX2_UNSUPPORTED_TRANSFER",
                    format!(
                        "transferFunction do DFD = {transfer} sem alvo que a preserve                          (só linear=1 e sRGB=2)"
                    ),
                    "Converta para linear/sRGB no build ou aguarde suporte HDR no plano.",
                );
            } else if vk_format != 0 {
                // VkFormat × DFD: variante _SRGB exige transferência
                // sRGB; UNORM/SNORM/float exige linear.
                if let Some(expects_srgb) = format_expects_srgb(vk_format) {
                    if expects_srgb != srgb {
                        push(
                            "ASSET_KTX2_TRANSFER_MISMATCH",
                            format!(
                                "VkFormat {vk_format} {} mas o DFD declara transferência {}",
                                if expects_srgb { "_SRGB" } else { "linear" },
                                if srgb { "sRGB" } else { "linear" }
                            ),
                            "Regere o KTX2 com DFD coerente com o VkFormat.",
                        );
                    }
                }
            }
        }

        // Armazenamento × supercompressão × dados globais.
        let storage = if vk_format == 0 {
            if type_size != 1 {
                push(
                    "ASSET_KTX2_INVALID_HEADER",
                    format!("vkFormat = 0 (Basis) exige typeSize = 1, veio {type_size}"),
                    "Regere o KTX2 com a ferramenta oficial (toktx).",
                );
            }
            match dfd_model {
                Some(DFD_MODEL_ETC1S) => {
                    if supercompression != Some(Supercompression::BasisLz) {
                        push(
                            "ASSET_KTX2_SCHEME_MISMATCH",
                            "ETC1S exige supercompressão BasisLZ".into(),
                            "Encode ETC1S com BasisLZ ou troque para UASTC.",
                        );
                    }
                    Some(Ktx2Storage::BasisEtc1s)
                }
                Some(DFD_MODEL_UASTC) => {
                    if !matches!(
                        supercompression,
                        Some(Supercompression::None | Supercompression::Zstandard)
                    ) {
                        push(
                            "ASSET_KTX2_SCHEME_MISMATCH",
                            "UASTC aceita só sem supercompressão ou Zstandard".into(),
                            "Encode UASTC sem supercompressão ou com Zstandard.",
                        );
                    }
                    Some(Ktx2Storage::BasisUastc)
                }
                _ => {
                    push(
                        "ASSET_KTX2_INVALID_DFD",
                        "vkFormat = 0 sem modelo Basis (ETC1S/UASTC) no DFD".into(),
                        "Encode como Basis ETC1S/UASTC ou declare o VkFormat.",
                    );
                    None
                }
            }
        } else {
            // typeSize em VkFormat concreto: só 1/2/4/8 existem (tipo
            // de 8/16/32/64 bits); formato conhecido impõe o seu —
            // block-compressed/RGBA8/BGRA8 com typeSize != 1 é header
            // corrompido e faria conversão de endian sobre blocos.
            if !matches!(type_size, 1 | 2 | 4 | 8) {
                push(
                    "ASSET_KTX2_INVALID_HEADER",
                    format!("typeSize = {type_size} inválido (esperado 1, 2, 4 ou 8)"),
                    "Regere o KTX2 com a ferramenta oficial (toktx).",
                );
            } else if let Some(expected) = expected_type_size(vk_format) {
                if type_size != expected {
                    push(
                        "ASSET_KTX2_INVALID_HEADER",
                        format!(
                            "VkFormat {vk_format} exige typeSize = {expected}, veio {type_size}"
                        ),
                        "Regere o KTX2 com a ferramenta oficial (toktx).",
                    );
                }
            }
            if supercompression == Some(Supercompression::BasisLz) {
                push(
                    "ASSET_KTX2_SCHEME_MISMATCH",
                    "BasisLZ só existe com vkFormat = 0 (ETC1S)".into(),
                    "Use Zstandard/ZLIB para supercomprimir VkFormat concreto.",
                );
            }
            Some(Ktx2Storage::Vulkan(vk_format))
        };
        // SGD: offset e length validados em conjunto, em qualquer
        // esquema. BasisLZ exige o par presente e dentro do arquivo;
        // fora dele o par tem de ser 0/0 (offset órfão com length 0
        // também é header corrompido, não ausência de SGD); esquema
        // desconhecido não dispensa a coerência do par nem a faixa.
        let sgd_end = sgd_offset.checked_add(sgd_length);
        let sgd_invalid = match supercompression {
            Some(Supercompression::BasisLz) => {
                sgd_offset == 0 || sgd_length == 0 || sgd_end.is_none_or(|end| end > file_len)
            }
            Some(_) => sgd_offset != 0 || sgd_length != 0,
            None => {
                (sgd_offset == 0) != (sgd_length == 0)
                    || (sgd_length > 0 && sgd_end.is_none_or(|end| end > file_len))
            }
        };
        if sgd_invalid || (sgd_length > 0 && sgd_offset % 8 != 0) {
            push(
                "ASSET_KTX2_INVALID_GLOBAL_DATA",
                format!(
                    "SGD incoerente para o esquema ou desalinhado de 8 (offset {sgd_offset}, {sgd_length} bytes)"
                ),
                "Regere o KTX2 com a ferramenta oficial (toktx).",
            );
        }
        let kvd_end = kvd_offset.checked_add(kvd_length);
        if (kvd_length == 0) != (kvd_offset == 0)
            || kvd_end.is_none_or(|end| end > file_len)
            || (kvd_length > 0 && kvd_offset % 4 != 0)
        {
            push(
                "ASSET_KTX2_INVALID_METADATA",
                "KVD com offset/comprimento incoerentes, fora do arquivo ou desalinhado de 4"
                    .into(),
                "Regere o KTX2 com a ferramenta oficial (toktx).",
            );
        }

        // Índice de níveis e faixas.
        let present_levels = declared_level_count.max(1) as usize;
        // checked: levelCount hostil não estoura a conta do índice
        // (em 32 bits, 24 * u32::MAX nem cabe em usize).
        let index_end = present_levels
            .checked_mul(LEVEL_INDEX_ENTRY)
            .and_then(|index| HEADER_LEN.checked_add(index));
        let mut levels: Vec<Ktx2Level> = Vec::new();
        if !level_count_valid {
            // Já reprovado em INVALID_DIMENSIONS: só registra o
            // truncamento quando nem o índice cabe, sem iterar nem
            // alocar por nível.
            if index_end.is_none_or(|end| end > bytes.len()) {
                push(
                    "ASSET_KTX2_TRUNCATED",
                    "índice de níveis além do fim do arquivo".into(),
                    "Forneça o arquivo KTX2 completo.",
                );
            }
        } else if index_end.is_none_or(|end| end > bytes.len()) {
            push(
                "ASSET_KTX2_TRUNCATED",
                "índice de níveis além do fim do arquivo".into(),
                "Forneça o arquivo KTX2 completo.",
            );
        } else {
            let mut ranges: Vec<(u64, u64, String)> =
                vec![(0, index_end.unwrap_or(0) as u64, "header+índice".into())];
            // Faixa só entra com fim representável; overflow já foi
            // diagnosticado (INVALID_DFD/METADATA/GLOBAL_DATA/LEVEL)
            // e o parse reprova de qualquer forma.
            if let Some(dfd_end) = dfd_end {
                ranges.push((dfd_offset, dfd_end, "DFD".into()));
            }
            if kvd_length > 0 {
                if let Some(kvd_end) = kvd_end {
                    ranges.push((kvd_offset, kvd_end, "KVD".into()));
                }
            }
            if sgd_length > 0 {
                // checked_add: offset+comprimento hostis estouram
                // u64 — panic em debug, wrap em release escapando da
                // sobreposição. Overflow já foi diagnosticado acima
                // (INVALID_GLOBAL_DATA) e o parse reprova; a faixa só
                // entra quando o fim é representável.
                if let Some(sgd_end) = sgd_end {
                    ranges.push((sgd_offset, sgd_end, "SGD".into()));
                }
            }
            for level in 0..present_levels {
                let at = HEADER_LEN + level * LEVEL_INDEX_ENTRY;
                let entry = Ktx2Level {
                    byte_offset: u64_at(bytes, at),
                    byte_length: u64_at(bytes, at + 8),
                    uncompressed_byte_length: u64_at(bytes, at + 16),
                };
                let end = entry.byte_offset.checked_add(entry.byte_length);
                if entry.byte_length == 0
                    || end.is_none_or(|end| end > file_len)
                    || entry.byte_offset % 4 != 0
                {
                    push(
                        "ASSET_KTX2_INVALID_LEVEL",
                        format!(
                            "nível {level} fora do arquivo ou desalinhado de 4 (offset {}, {} bytes)",
                            entry.byte_offset, entry.byte_length
                        ),
                        "Forneça o arquivo KTX2 completo e íntegro.",
                    );
                }
                match supercompression {
                    Some(Supercompression::None)
                        if entry.uncompressed_byte_length != entry.byte_length =>
                    {
                        push(
                            "ASSET_KTX2_INVALID_LEVEL",
                            format!("nível {level} sem supercompressão com tamanhos divergentes"),
                            "Regere o KTX2 com a ferramenta oficial (toktx).",
                        );
                    }
                    Some(Supercompression::BasisLz) if entry.uncompressed_byte_length != 0 => {
                        push(
                            "ASSET_KTX2_INVALID_LEVEL",
                            format!("nível {level} BasisLZ com uncompressedByteLength != 0"),
                            "Regere o KTX2 com a ferramenta oficial (toktx).",
                        );
                    }
                    Some(Supercompression::Zstandard | Supercompression::Zlib)
                        if entry.uncompressed_byte_length == 0 =>
                    {
                        push(
                            "ASSET_KTX2_INVALID_LEVEL",
                            format!("nível {level} supercomprimido sem tamanho original"),
                            "Regere o KTX2 com a ferramenta oficial (toktx).",
                        );
                    }
                    _ => {}
                }
                // Tamanho esperado dos formatos conhecidos: sem
                // supercompressão confere byteLength; com Zstandard/ZLIB
                // confere uncompressedByteLength (o tamanho após desfazer
                // a supercompressão). Divergência é arquivo corrompido —
                // declarar outro tamanho original faria o decode
                // alocar/ler fora do nível real. BasisLZ é isento
                // (uncompressedByteLength = 0 por especificação) e
                // formato fora da tabela não é inventado.
                let block = match storage {
                    Some(Ktx2Storage::BasisUastc) => Some((4, 4, 16)),
                    Some(Ktx2Storage::Vulkan(format)) => known_block(format),
                    _ => None,
                };
                let declared = match supercompression {
                    Some(Supercompression::None) => Some(entry.byte_length),
                    Some(Supercompression::Zstandard | Supercompression::Zlib) => {
                        Some(entry.uncompressed_byte_length)
                    }
                    _ => None,
                };
                if let (Some((bw, bh, block_bytes)), Some(declared)) = (block, declared) {
                    // checked_shr: levelCount hostil (>= 32) com
                    // índice presente no arquivo não pode dar panic
                    // de shift; já reprovou em INVALID_DIMENSIONS e
                    // o tamanho esperado só soma diagnóstico.
                    let shift = u32::try_from(level).unwrap_or(u32::MAX);
                    let w = width.checked_shr(shift).unwrap_or(0).max(1);
                    let h = if height == 0 {
                        1
                    } else {
                        height.checked_shr(shift).unwrap_or(0).max(1)
                    };
                    let d = if depth == 0 {
                        1
                    } else {
                        depth.checked_shr(shift).unwrap_or(0).max(1)
                    };
                    let expected = u64::from(w.div_ceil(bw))
                        .checked_mul(u64::from(h.div_ceil(bh)))
                        .and_then(|v| v.checked_mul(u64::from(d)))
                        .and_then(|v| v.checked_mul(block_bytes))
                        .and_then(|v| v.checked_mul(u64::from(layers.max(1))))
                        .and_then(|v| v.checked_mul(u64::from(faces)));
                    if expected != Some(declared) {
                        push(
                            "ASSET_KTX2_INVALID_LEVEL",
                            format!(
                                "nível {level} com {declared} bytes sem supercompressão, \
                                 esperado {expected:?} para as dimensões/formato"
                            ),
                            "Regere o KTX2; o nível não corresponde às dimensões.",
                        );
                    }
                }
                if let Some(end) = end {
                    ranges.push((entry.byte_offset, end, format!("nível {level}")));
                }
                levels.push(entry);
            }
            ranges.sort();
            for pair in ranges.windows(2) {
                if pair[1].0 < pair[0].1 {
                    push(
                        "ASSET_KTX2_OVERLAPPING_RANGES",
                        format!("faixas sobrepostas: {} e {}", pair[0].2, pair[1].2),
                        "Regere o KTX2; offsets internos estão corrompidos.",
                    );
                }
            }
        }

        if out.is_empty() {
            // Sem diagnósticos, armazenamento e esquema foram definidos;
            // o `match` mantém isso sem panic nem fallback inventado.
            let (Some(storage), Some(supercompression)) = (storage, supercompression) else {
                return Err(vec![diag(
                    "ASSET_KTX2_INVALID_HEADER",
                    source_path,
                    "armazenamento ou supercompressão indefinidos".into(),
                    "Regere o KTX2 com a ferramenta oficial (toktx).",
                )]);
            };
            Ok(Self {
                content_hash: sha256_prefixed(bytes),
                storage,
                supercompression,
                width,
                height,
                depth,
                layers,
                faces,
                declared_level_count,
                levels,
                srgb,
            })
        } else {
            out.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.message.cmp(&b.message)));
            Err(out)
        }
    }

    /// Subconjunto Basis-free decodificável sem decodificador externo
    /// (fatia 29 da #189): `VkFormat` concreto RGBA8/BGRA8
    /// (37/43/44/50), sem supercompressão, 2D (`height > 0`,
    /// `depth = 0`, `faces = 1`, `layers = 0`, não-array). Arrays
    /// (`layers > 0`), Basis ETC1S/UASTC, formato comprimido/
    /// desconhecido, supercompressão Zstd/Zlib/BasisLZ e cubemap/3D/1D
    /// não são decodificáveis
    /// aqui — seguem plano/`Unsupported` explícito no importador.
    pub fn is_rgba8_decodable(&self) -> bool {
        matches!(
            self.storage,
            Ktx2Storage::Vulkan(
                VK_FORMAT_RGBA8_UNORM
                    | VK_FORMAT_RGBA8_SRGB
                    | VK_FORMAT_BGRA8_UNORM
                    | VK_FORMAT_BGRA8_SRGB
            )
        ) && self.supercompression == Supercompression::None
            && self.width > 0
            && self.height > 0
            && self.depth == 0
            && self.faces == 1
            && self.layers == 0
            && !self.levels.is_empty()
    }

    /// Decodifica o nível base para RGBA8 (BGRA troca os canais R/B;
    /// bytes sRGB/linear preservados). `None` fail-closed, sem panic,
    /// para não-decodificável ([`Self::is_rgba8_decodable`]), bytes
    /// que não são os do contêiner validado (hash divergente) ou
    /// nível com tamanho/faixa incoerentes — toda conta de
    /// tamanho/offset é `checked` e a alocação é exatamente o nível
    /// presente nos bytes. Tetos de pixels são do chamador: o
    /// importador cobra `MAX_IMAGE_PIXELS`/budget antes de chamar.
    pub fn decode_rgba8(&self, bytes: &[u8]) -> Option<Ktx2DecodedRgba8> {
        if !self.is_rgba8_decodable() || sha256_prefixed(bytes) != self.content_hash {
            return None;
        }
        let level = self.levels.first()?;
        let expected = u64::from(self.width)
            .checked_mul(u64::from(self.height))?
            .checked_mul(4)?;
        if level.byte_length != expected || level.uncompressed_byte_length != expected {
            return None;
        }
        let start = usize::try_from(level.byte_offset).ok()?;
        let end = start.checked_add(usize::try_from(expected).ok()?)?;
        let mut pixels = bytes.get(start..end)?.to_vec();
        if matches!(
            self.storage,
            Ktx2Storage::Vulkan(VK_FORMAT_BGRA8_UNORM | VK_FORMAT_BGRA8_SRGB)
        ) {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        Some(Ktx2DecodedRgba8 {
            width: self.width,
            height: self.height,
            pixels,
        })
    }

    /// Escolhe o alvo a partir do suporte real do dispositivo.
    ///
    /// Basis transcodifica para o melhor formato suportado
    /// (BC7 → ASTC 4×4 → ETC2 RGBA → RGBA8 opt-in). `VkFormat` concreto
    /// sobe direto se o dispositivo o suporta; BC7 armazenado num
    /// dispositivo sem BC7 reprova (ou decodifica para RGBA8, se o
    /// chamador optou pelo fallback) — nunca finge suporte.
    pub fn plan(
        &self,
        source_path: &str,
        support: DeviceTextureSupport,
    ) -> Result<TranscodePlan, Vec<Diagnostic>> {
        let decode = self.supercompression != Supercompression::None;
        let base = |target, requires_transcode| TranscodePlan {
            storage: self.storage,
            target,
            srgb: self.srgb,
            requires_transcode,
            requires_supercompression_decode: decode,
        };
        let unsupported = |what: &str| {
            vec![diag(
                "ASSET_KTX2_DEVICE_UNSUPPORTED",
                source_path,
                format!(
                    "{what} sem alvo suportado (bc7={}, astc={}, etc2={}, bgra8={}, rgba8_fallback={})",
                    support.bc7, support.astc_4x4, support.etc2_rgba, support.bgra8,
                    support.allow_rgba8_fallback
                ),
                "Transcodifique no build para um formato do dispositivo ou autorize o fallback RGBA8.",
            )]
        };
        match self.storage {
            Ktx2Storage::BasisEtc1s | Ktx2Storage::BasisUastc => {
                if support.bc7 {
                    Ok(base(TranscodeTarget::Bc7, true))
                } else if support.astc_4x4 {
                    Ok(base(TranscodeTarget::Astc4x4, true))
                } else if support.etc2_rgba {
                    Ok(base(TranscodeTarget::Etc2Rgba, true))
                } else if support.allow_rgba8_fallback {
                    Ok(base(TranscodeTarget::Rgba8, true))
                } else {
                    Err(unsupported("textura Basis"))
                }
            }
            Ktx2Storage::Vulkan(format) => {
                let supported = match format {
                    VK_FORMAT_BC7_UNORM | VK_FORMAT_BC7_SRGB => support.bc7,
                    VK_FORMAT_ASTC_4X4_UNORM | VK_FORMAT_ASTC_4X4_SRGB => support.astc_4x4,
                    VK_FORMAT_ETC2_RGBA_UNORM | VK_FORMAT_ETC2_RGBA_SRGB => support.etc2_rgba,
                    VK_FORMAT_RGBA8_UNORM | VK_FORMAT_RGBA8_SRGB => true,
                    VK_FORMAT_BGRA8_UNORM | VK_FORMAT_BGRA8_SRGB => support.bgra8,
                    // Formato fora da tabela de suporte conhecida:
                    // fail-closed. Sem saber o que o formato é, não
                    // presumimos suporte do dispositivo nem capacidade
                    // de decodificar para RGBA8.
                    _ => {
                        return Err(unsupported(&format!("VkFormat {format} desconhecido")));
                    }
                };
                if supported {
                    Ok(base(TranscodeTarget::DirectVulkan(format), false))
                } else if support.allow_rgba8_fallback {
                    // Decodificar BC7/ASTC/ETC2 para RGBA8 é trabalho do
                    // decodificador da plataforma, sinalizado como
                    // transcodificação para não passar silencioso.
                    Ok(base(TranscodeTarget::Rgba8, true))
                } else {
                    Err(unsupported(&format!("VkFormat {format} armazenado")))
                }
            }
        }
    }
}
