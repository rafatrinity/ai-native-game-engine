//! Orçamento de memória do decoder PNG: o stream IDAT acumulado é limitado
//! pelo tamanho esperado das scanlines (`raw_len`) mais o overhead zlib
//! stored (2 de cabeçalho + 4 de Adler32 + 5 por bloco de até 65.535).
//! IHDR pequeno com IDAT gigante — ou muitos chunks pequenos somando além
//! do orçamento — reprova antes de inflar, mesmo com CRC/Adler válidos.

use engine_render::{decode_png, PngError, Rgba8Frame};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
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
    !crc
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = kind.to_vec();
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// Scanline crua do frame 1×1 usado nos testes: filtro 0 + RGBA.
const RAW_1X1: [u8; 5] = [0, 10, 20, 30, 255];

/// Orçamento IDAT do 1×1: raw_len 5 + 2 (zlib) + 5 (um bloco) + 4 (Adler).
const BUDGET_1X1: usize = 16;

fn ihdr_1x1() -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    ihdr
}

fn png_with_idat_chunks(chunks: &[&[u8]]) -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(&chunk(b"IHDR", &ihdr_1x1()));
    for data in chunks {
        png.extend_from_slice(&chunk(b"IDAT", data));
    }
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

/// Stream zlib stored válido para `raw`, um bloco por entrada de `blocks`
/// (cada bloco `(final, dados)`), com Adler32 correto.
fn stored_zlib(blocks: &[(bool, &[u8])], raw_for_adler: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    for (last, data) in blocks {
        out.push(u8::from(*last));
        let len = data.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(data);
    }
    out.extend_from_slice(&adler32(raw_for_adler).to_be_bytes());
    out
}

#[test]
fn idat_at_exact_budget_is_accepted() {
    // Stream legítimo do encoder para 1×1 tem exatamente o orçamento:
    // 2 + 5 + 5 + 4 = 16 bytes. Fronteira inclusiva, sem folga.
    let idat = stored_zlib(&[(true, &RAW_1X1)], &RAW_1X1);
    assert_eq!(idat.len(), BUDGET_1X1);
    assert_eq!(
        decode_png(&png_with_idat_chunks(&[&idat])),
        Ok(Rgba8Frame {
            width: 1,
            height: 1,
            pixels: vec![10, 20, 30, 255],
        })
    );
    // O mesmo stream fatiado em chunks de 1 byte também cabe no orçamento.
    let slices: Vec<&[u8]> = idat.chunks(1).collect();
    assert!(decode_png(&png_with_idat_chunks(&slices)).is_ok());
}

#[test]
fn giant_stored_idat_for_tiny_ihdr_is_rejected() {
    // IHDR 1×1 (raw_len 5) com IDAT stored válido de ~1 MiB e CRC correto:
    // reprova pelo orçamento, sem inflar o stream gigante.
    let giant_raw = vec![0u8; 1024 * 1024];
    let mut blocks: Vec<(bool, &[u8])> = Vec::new();
    let mut rest = giant_raw.as_slice();
    while rest.len() > 65_535 {
        let (head, tail) = rest.split_at(65_535);
        blocks.push((false, head));
        rest = tail;
    }
    blocks.push((true, rest));
    let idat = stored_zlib(&blocks, &giant_raw);
    assert!(idat.len() > BUDGET_1X1);
    assert_eq!(
        decode_png(&png_with_idat_chunks(&[&idat])),
        Err(PngError::BadZlibStream)
    );
}

#[test]
fn many_small_idat_chunks_beyond_budget_are_rejected() {
    // Stream estruturalmente válido e com raw exato, mas inflado por blocos
    // vazios: overhead muito além do orçamento de um bloco. Fatiado em
    // chunks IDAT de 1 byte, a soma acumulada estoura o orçamento e a
    // rejeição acontece na acumulação, antes de inflar.
    let empty: &[u8] = &[];
    let mut blocks: Vec<(bool, &[u8])> = vec![(false, &RAW_1X1)];
    for _ in 0..64 {
        blocks.push((false, empty));
    }
    blocks.push((true, empty));
    let idat = stored_zlib(&blocks, &RAW_1X1);
    assert!(idat.len() > BUDGET_1X1);
    let slices: Vec<&[u8]> = idat.chunks(1).collect();
    assert_eq!(
        decode_png(&png_with_idat_chunks(&slices)),
        Err(PngError::BadZlibStream)
    );
    // E o mesmo stream num IDAT único também estoura o orçamento.
    assert_eq!(
        decode_png(&png_with_idat_chunks(&[&idat])),
        Err(PngError::BadZlibStream)
    );
}
