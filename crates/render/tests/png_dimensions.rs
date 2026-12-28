//! Dimensões PNG hostis: overflow, zero e acima do limite da especificação
//! (2^31-1 por eixo) reprovam com erro estruturado, nunca panic — em debug
//! nem em release. IHDR sempre com CRC válido e IDAT mínimo, para a
//! rejeição ser pela dimensão, não por chunk corrompido.

use engine_render::{decode_png, PngError};

/// Limite de dimensão por eixo da especificação PNG.
const MAX_PNG_DIMENSION: u32 = 0x7FFF_FFFF;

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

/// IDAT mínimo válido: zlib stored com um único byte cru.
fn minimal_idat() -> Vec<u8> {
    let raw = [0u8];
    let mut out = vec![0x78, 0x01, 1];
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(!1u16).to_le_bytes());
    out.extend_from_slice(&raw);
    out.extend_from_slice(&adler32(&raw).to_be_bytes());
    out
}

fn png_with_dimensions(width: u32, height: u32) -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &minimal_idat()));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

#[test]
fn decoder_rejects_overflow_dimensions_without_panic() {
    // row_bytes/total transbordariam usize: erro estruturado, sem panic
    // (debug) e sem wrap silencioso (release).
    assert_eq!(
        decode_png(&png_with_dimensions(u32::MAX, u32::MAX)),
        Err(PngError::UnsupportedFormat)
    );
    // Dentro do limite por eixo, o total (row_bytes+1)*height fica no
    // limite de usize (transborda em 32 bits, cabe raspando em 64): nos
    // dois casos erro estruturado antes de inflar/alocar, sem panic.
    assert!(decode_png(&png_with_dimensions(MAX_PNG_DIMENSION, MAX_PNG_DIMENSION)).is_err());
}

#[test]
fn decoder_rejects_zero_and_above_png_limit_dimensions() {
    for (width, height) in [
        (0, 1),
        (1, 0),
        (0, 0),
        (MAX_PNG_DIMENSION + 1, 1),
        (1, MAX_PNG_DIMENSION + 1),
        (u32::MAX, 1),
        (1, u32::MAX),
    ] {
        assert_eq!(
            decode_png(&png_with_dimensions(width, height)),
            Err(PngError::UnsupportedFormat),
            "{width}x{height}"
        );
    }
}

#[test]
fn decoder_accepts_limit_dimension_and_fails_on_short_idat() {
    // Fronteira inclusiva: 2^31-1 num eixo é dimensão legal; o IDAT mínimo
    // é que não cobre as scanlines, então o erro é do stream, não do IHDR.
    assert_eq!(
        decode_png(&png_with_dimensions(MAX_PNG_DIMENSION, 1)),
        Err(PngError::BadZlibStream)
    );
    assert_eq!(
        decode_png(&png_with_dimensions(1, MAX_PNG_DIMENSION)),
        Err(PngError::BadZlibStream)
    );
}
