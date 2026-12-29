//! Encoder/decoder PNG mínimo, sem dependência (fatia 3 da #70).
//!
//! Encoder: PNG 8-bit RGBA (color type 6), filtro 0 (None) em toda linha,
//! zlib com blocos DEFLATE *stored* (sem compressão) de até 65.535 bytes,
//! chunks `IHDR`/`IDAT`/`IEND` com CRC32 IEEE. Determinístico byte a byte:
//! mesmo frame, mesmo PNG, em qualquer máquina — é o que permite golden
//! versionado comparado por igualdade de bytes. O preço é tamanho (frame
//! 128×96 ≈ 49 KB); compressão de verdade exigiria dependência ou um
//! deflate próprio auditado, fora do escopo do gate CPU.
//!
//! Decoder: o subconjunto exato que o encoder produz (RGBA 8-bit, filtro 0,
//! zlib stored), validando assinatura, CRC de cada chunk, Adler32 e
//! tamanhos. PNG de fora desse subconjunto reprova com erro estruturado —
//! não é um decoder PNG geral e não finge ser. O orçamento de memória é
//! derivado do IHDR: IDAT acumulado no máximo `raw_len` + overhead stored
//! e inflate produzindo no máximo `raw_len`, rejeitando antes de alocar
//! além disso.

use crate::Rgba8Frame;

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Limite da especificação PNG: largura/altura (e comprimento de chunk)
/// vão de 1 a 2^31-1. Acima disso é erro estruturado, nunca cálculo com
/// wrap — `row_bytes`/total de dimensões hostis transbordariam `usize`.
pub(crate) const MAX_PNG_DIMENSION: u32 = 0x7FFF_FFFF;

/// Tamanhos derivados das dimensões, todos com `checked_*`: bytes por
/// linha de pixels, bytes crus com filtro por scanline e bytes de pixels.
/// `None` em qualquer overflow (dimensões legais por eixo ainda podem
/// transbordar o total).
fn checked_sizes(width: u32, height: u32) -> Option<(usize, usize, usize, usize)> {
    let row_bytes = (width as usize).checked_mul(4)?;
    let scanline_bytes = row_bytes.checked_add(1)?;
    let raw_len = scanline_bytes.checked_mul(height as usize)?;
    let pixels_len = row_bytes.checked_mul(height as usize)?;
    Some((row_bytes, scanline_bytes, raw_len, pixels_len))
}

/// Falha de encode/decode PNG, sem panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PngError {
    /// Frame malformado (buffer divergente das dimensões ou dimensão zero).
    InvalidFrame,
    /// Assinatura PNG ausente.
    BadSignature,
    /// Chunk truncado, CRC divergente ou ordem/tipo inesperado.
    BadChunk,
    /// IHDR fora do subconjunto suportado (só RGBA 8-bit, sem interlace,
    /// dimensões de 1 a 2^31-1 por eixo e total representável em `usize`).
    UnsupportedFormat,
    /// Stream zlib fora do subconjunto stored ou Adler32 divergente.
    BadZlibStream,
    /// Linha com filtro diferente de 0 (fora do subconjunto).
    UnsupportedFilter,
    /// Checkpoint cooperativo pediu interrupção (deadline do chamador);
    /// nenhum PNG parcial é devolvido.
    Cancelled,
}

impl std::fmt::Display for PngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidFrame => "png: frame malformado",
            Self::BadSignature => "png: assinatura ausente",
            Self::BadChunk => "png: chunk inválido ou CRC divergente",
            Self::UnsupportedFormat => "png: formato fora do subconjunto RGBA 8-bit",
            Self::BadZlibStream => "png: stream zlib inválido ou Adler32 divergente",
            Self::UnsupportedFilter => "png: filtro de linha fora do subconjunto (só 0)",
            Self::Cancelled => "png: cancelado por checkpoint",
        };
        write!(f, "{message}")
    }
}
impl std::error::Error for PngError {}

/// CRC32 IEEE (polinômio 0xEDB88320), bit a bit: lento e óbvio, suficiente
/// para frames de gate. Incremental sobre duas fatias (tipo + dados do
/// chunk) para nunca copiar um chunk hostil só para conferir o CRC.
fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn crc32_parts(first: &[u8], second: &[u8]) -> u32 {
    !crc32_update(crc32_update(0xFFFF_FFFF, first), second)
}

/// Como [`crc32_parts`], mas o CRC da segunda fatia (dados do chunk,
/// potencialmente dezenas de MiB) roda em blocos com checkpoint entre
/// eles: chunk grande não vira unidade não-interrompível no decode.
/// Valor idêntico ao de [`crc32_parts`] sem cancelamento.
fn crc32_parts_cancellable(
    first: &[u8],
    second: &[u8],
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<u32, PngError> {
    let mut crc = crc32_update(0xFFFF_FFFF, first);
    for block in second.chunks(64 * 1024) {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        crc = crc32_update(crc, block);
    }
    Ok(!crc)
}

/// Tamanho máximo legítimo do stream IDAT para `raw_len` bytes de
/// scanlines: os próprios bytes crus mais o overhead zlib stored —
/// 2 de cabeçalho, 4 de Adler32 e 5 por bloco de até 65.535 bytes.
/// É o orçamento de memória do decoder: IDAT acumulado além disso é
/// rejeitado antes de inflar, e o inflate nunca produz mais que
/// `raw_len`. `None` em overflow.
fn max_idat_len(raw_len: usize) -> Option<usize> {
    let blocks = raw_len.div_ceil(65_535).max(1);
    blocks
        .checked_mul(5)
        .and_then(|overhead| raw_len.checked_add(overhead))
        .and_then(|len| len.checked_add(2 + 4))
}

/// Reserva espaço para `additional` bytes sem a capacidade passar de
/// `limit`: crescimento amortizado (dobra) grampeado no orçamento, em vez
/// do dobro livre do `Vec` ou de reserva exata a cada chunk pequeno.
fn reserve_within(buffer: &mut Vec<u8>, additional: usize, limit: usize) -> Result<(), PngError> {
    let needed = buffer
        .len()
        .checked_add(additional)
        .filter(|total| *total <= limit)
        .ok_or(PngError::BadZlibStream)?;
    if buffer.capacity() < needed {
        let doubled = buffer.capacity().checked_mul(2).unwrap_or(limit);
        let target = needed.max(doubled).min(limit);
        buffer
            .try_reserve_exact(target - buffer.capacity())
            .map_err(|_| PngError::BadZlibStream)?;
    }
    Ok(())
}

/// Adler32 incremental do stream zlib, em blocos.
fn adler32_update((mut a, mut b): (u32, u32), bytes: &[u8]) -> (u32, u32) {
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (a, b)
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32_parts(kind, data).to_be_bytes());
}

/// Como [`write_chunk`], mas CRC e cópia em blocos com checkpoint entre
/// eles: chunk grande (IDAT de dezenas de MiB) não vira unidade
/// não-interrompível. Bytes idênticos aos de [`write_chunk`].
fn write_chunk_cancellable(
    out: &mut Vec<u8>,
    kind: &[u8; 4],
    data: &[u8],
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<(), PngError> {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    let mut crc = crc32_update(0xFFFF_FFFF, kind);
    for block in data.chunks(64 * 1024) {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        crc = crc32_update(crc, block);
        out.extend_from_slice(block);
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
    Ok(())
}

/// Codifica o frame como PNG RGBA 8-bit determinístico (ver módulo).
///
/// # Errors
/// [`PngError::InvalidFrame`] em frame malformado ou dimensão zero.
pub fn encode_png(frame: &Rgba8Frame) -> Result<Vec<u8>, PngError> {
    encode_png_cancellable(frame, &mut || true)
}

/// Como [`encode_png`], mas consultando `checkpoint` cooperativamente em
/// blocos (scanlines, blocos stored, Adler32 e CRC/cópia dos chunks):
/// retornar `false` interrompe com [`PngError::Cancelled`], sem PNG
/// parcial. É como o chamador impõe deadline sem o núcleo ler relógio.
/// Sem cancelamento, os bytes são idênticos aos de [`encode_png`].
///
/// # Errors
/// [`PngError::InvalidFrame`] em frame malformado ou dimensão zero;
/// [`PngError::Cancelled`] se o checkpoint interromper.
pub fn encode_png_cancellable(
    frame: &Rgba8Frame,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<Vec<u8>, PngError> {
    if frame.width == 0
        || frame.height == 0
        || frame.width > MAX_PNG_DIMENSION
        || frame.height > MAX_PNG_DIMENSION
        || !frame.is_well_formed()
    {
        return Err(PngError::InvalidFrame);
    }
    // Tamanhos com checked_* antes de alocar; o IDAT único também precisa
    // caber no comprimento de chunk da especificação (2^31-1), senão o
    // campo de comprimento truncaria em silêncio.
    let (row_bytes, _scanline_bytes, raw_len, _pixels_len) =
        checked_sizes(frame.width, frame.height).ok_or(PngError::InvalidFrame)?;
    let idat_len = max_idat_len(raw_len).ok_or(PngError::InvalidFrame)?;
    if idat_len > MAX_PNG_DIMENSION as usize {
        return Err(PngError::InvalidFrame);
    }
    // Scanlines com byte de filtro 0 antes de cada linha.
    let mut raw = Vec::with_capacity(raw_len);
    for (index, row) in frame.pixels.chunks_exact(row_bytes).enumerate() {
        if index % 16 == 0 && !checkpoint() {
            return Err(PngError::Cancelled);
        }
        raw.push(0);
        raw.extend_from_slice(row);
    }
    // zlib: cabeçalho 0x78 0x01 (stored, sem dicionário), blocos stored
    // alinhados a byte (LEN/NLEN little-endian), Adler32 big-endian.
    let mut idat = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65_535).peekable();
    if chunks.peek().is_none() {
        idat.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(block) = chunks.next() {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        let last = chunks.peek().is_none();
        idat.push(u8::from(last));
        let len = block.len() as u16;
        idat.extend_from_slice(&len.to_le_bytes());
        idat.extend_from_slice(&(!len).to_le_bytes());
        idat.extend_from_slice(block);
    }
    let mut adler = (1u32, 0u32);
    for block in raw.chunks(64 * 1024) {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        adler = adler32_update(adler, block);
    }
    idat.extend_from_slice(&((adler.1 << 16) | adler.0).to_be_bytes());

    let mut png = Vec::new();
    png.extend_from_slice(&SIGNATURE);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&frame.width.to_be_bytes());
    ihdr.extend_from_slice(&frame.height.to_be_bytes());
    // bit depth 8, color type 6 (RGBA), compressão/filtro/interlace 0.
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_chunk(&mut png, b"IHDR", &ihdr);
    write_chunk_cancellable(&mut png, b"IDAT", &idat, checkpoint)?;
    write_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

/// Decodifica o subconjunto PNG que [`encode_png`] produz, validando
/// assinatura, CRCs, Adler32 e tamanhos (ver módulo).
///
/// # Errors
/// [`PngError`] nomeando a divergência; nenhum frame parcial.
pub fn decode_png(bytes: &[u8]) -> Result<Rgba8Frame, PngError> {
    decode_png_cancellable(bytes, &mut || true)
}

/// Como [`decode_png`], mas consultando `checkpoint` cooperativamente
/// em blocos (CRC de cada chunk, blocos stored do inflate, Adler32 e
/// compactação das scanlines): retornar `false` interrompe com
/// [`PngError::Cancelled`], sem frame parcial. É como o chamador impõe
/// deadline sem o núcleo ler relógio (fatia 3 da #91, espelhando
/// [`encode_png_cancellable`]). Sem cancelamento, o resultado — frame
/// ou erro, inclusive a precedência entre erros — é idêntico ao de
/// [`decode_png`].
///
/// # Errors
/// [`PngError`] nomeando a divergência; [`PngError::Cancelled`] se o
/// checkpoint interromper.
pub fn decode_png_cancellable(
    bytes: &[u8],
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<Rgba8Frame, PngError> {
    if bytes.len() < SIGNATURE.len() || bytes[..8] != SIGNATURE {
        return Err(PngError::BadSignature);
    }
    let mut pos = SIGNATURE.len();
    // Dimensões e tamanhos derivados do IHDR, incluindo o orçamento do
    // stream IDAT: conhecidos antes de acumular qualquer IDAT, para a
    // acumulação já nascer limitada por `raw_len` + overhead stored.
    let mut header: Option<(u32, u32, usize, usize, usize, usize, usize)> = None;
    let mut idat: Vec<u8> = Vec::new();
    // Estouro do orçamento não armazena mais nada, mas a rejeição só é
    // reportada depois da estrutura de chunks: erro estrutural (ex.:
    // IEND ausente) mantém a precedência histórica de BadChunk.
    let mut idat_over_budget = false;
    let mut saw_iend = false;
    while pos < bytes.len() {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        if bytes.len() - pos < 12 {
            return Err(PngError::BadChunk);
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        if len > MAX_PNG_DIMENSION {
            return Err(PngError::BadChunk);
        }
        let len = len as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len).ok_or(PngError::BadChunk)?;
        let crc_end = data_end.checked_add(4).ok_or(PngError::BadChunk)?;
        if crc_end > bytes.len() {
            return Err(PngError::BadChunk);
        }
        let data = &bytes[data_start..data_end];
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if crc32_parts_cancellable(kind, data, checkpoint)? != stored_crc {
            return Err(PngError::BadChunk);
        }
        match kind {
            b"IHDR" => {
                if header.is_some() || len != 13 {
                    return Err(PngError::BadChunk);
                }
                let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                if width == 0
                    || height == 0
                    || width > MAX_PNG_DIMENSION
                    || height > MAX_PNG_DIMENSION
                    || data[8..] != [8, 6, 0, 0, 0]
                {
                    return Err(PngError::UnsupportedFormat);
                }
                // row_bytes/total com checked_* antes de acumular IDAT:
                // dimensões legais por eixo ainda podem transbordar o
                // total em usize, e o orçamento nasce do raw_len.
                let (row_bytes, scanline_bytes, raw_len, pixels_len) =
                    checked_sizes(width, height).ok_or(PngError::UnsupportedFormat)?;
                let idat_budget = max_idat_len(raw_len).ok_or(PngError::UnsupportedFormat)?;
                header = Some((
                    width,
                    height,
                    row_bytes,
                    scanline_bytes,
                    raw_len,
                    pixels_len,
                    idat_budget,
                ));
            }
            b"IDAT" => {
                let Some((.., idat_budget)) = header else {
                    return Err(PngError::BadChunk);
                };
                // Acumulação limitada ao orçamento derivado do IHDR:
                // checked_add e rejeição antes de copiar o chunk, para
                // IDAT gigante (único ou fatiado) nunca virar alocação
                // além de raw_len + overhead stored.
                let accumulated = idat
                    .len()
                    .checked_add(len)
                    .filter(|total| *total <= idat_budget);
                match accumulated {
                    Some(total) if !idat_over_budget => {
                        reserve_within(&mut idat, len, idat_budget)?;
                        idat.extend_from_slice(data);
                        debug_assert_eq!(idat.len(), total);
                    }
                    _ => idat_over_budget = true,
                }
            }
            b"IEND" => {
                if len != 0 || crc_end != bytes.len() {
                    return Err(PngError::BadChunk);
                }
                saw_iend = true;
            }
            _ => return Err(PngError::BadChunk),
        }
        pos = crc_end;
    }
    let (width, height, row_bytes, scanline_bytes, raw_len, pixels_len, _idat_budget) =
        header.ok_or(PngError::BadChunk)?;
    if !saw_iend {
        return Err(PngError::BadChunk);
    }
    if idat_over_budget {
        return Err(PngError::BadZlibStream);
    }
    if idat.is_empty() {
        return Err(PngError::BadChunk);
    }
    let mut pixels = inflate_stored_cancellable(&idat, raw_len, checkpoint)?;
    if pixels.len() != raw_len {
        return Err(PngError::BadZlibStream);
    }
    // Compacta as scanlines no próprio buffer inflado (remove o byte de
    // filtro de cada linha), sem segunda alocação do tamanho do frame.
    for row in 0..height as usize {
        if row % 16 == 0 && !checkpoint() {
            return Err(PngError::Cancelled);
        }
        let source = row * scanline_bytes;
        if pixels[source] != 0 {
            return Err(PngError::UnsupportedFilter);
        }
        let target = row * row_bytes;
        pixels.copy_within(source + 1..source + scanline_bytes, target);
    }
    pixels.truncate(pixels_len);
    Ok(Rgba8Frame {
        width,
        height,
        pixels,
    })
}

/// Infla um stream zlib só de blocos stored, conferindo Adler32.
/// Orçamento duplo derivado de `raw_len`: o stream não passa de
/// `max_idat_len(raw_len)` e a saída nunca passa de `raw_len` — bloco
/// que estouraria a saída reprova antes de copiar/alocar os bytes.
fn inflate_stored_cancellable(
    stream: &[u8],
    raw_len: usize,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<Vec<u8>, PngError> {
    let budget = max_idat_len(raw_len).ok_or(PngError::BadZlibStream)?;
    if stream.len() < 2 + 5 + 4
        || stream.len() > budget
        || stream[0] != 0x78
        || stream[1] & 0x20 != 0
    {
        return Err(PngError::BadZlibStream);
    }
    // FCHECK: (CMF*256 + FLG) múltiplo de 31.
    if (u16::from(stream[0]) * 256 + u16::from(stream[1])) % 31 != 0 {
        return Err(PngError::BadZlibStream);
    }
    let mut pos = 2usize;
    let mut raw = Vec::new();
    loop {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        if stream.len() - pos < 5 {
            return Err(PngError::BadZlibStream);
        }
        let header = stream[pos];
        // BFINAL no bit 0, BTYPE=00 (stored) nos bits 1-2, resto zero.
        if header > 1 {
            return Err(PngError::BadZlibStream);
        }
        let len = u16::from_le_bytes([stream[pos + 1], stream[pos + 2]]) as usize;
        let nlen = u16::from_le_bytes([stream[pos + 3], stream[pos + 4]]);
        if nlen != !(len as u16) {
            return Err(PngError::BadZlibStream);
        }
        pos += 5;
        if stream.len() - pos < len {
            return Err(PngError::BadZlibStream);
        }
        // Saída limitada a raw_len: checked_add e rejeição antes de
        // copiar, capacidade grampeada no orçamento.
        reserve_within(&mut raw, len, raw_len)?;
        raw.extend_from_slice(&stream[pos..pos + len]);
        pos += len;
        if header == 1 {
            break;
        }
    }
    if stream.len() - pos != 4 {
        return Err(PngError::BadZlibStream);
    }
    let stored_adler = u32::from_be_bytes([
        stream[pos],
        stream[pos + 1],
        stream[pos + 2],
        stream[pos + 3],
    ]);
    // Adler32 em blocos com checkpoint: frame grande não vira unidade
    // não-interrompível no fim do inflate.
    let mut adler = (1u32, 0u32);
    for block in raw.chunks(64 * 1024) {
        if !checkpoint() {
            return Err(PngError::Cancelled);
        }
        adler = adler32_update(adler, block);
    }
    if ((adler.1 << 16) | adler.0) != stored_adler {
        return Err(PngError::BadZlibStream);
    }
    Ok(raw)
}
