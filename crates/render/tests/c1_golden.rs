//! Golden frame do C1 (fatia 3 da #70): caixa repousando no chão estático.
//!
//! Cena: os mesmos corpos do repouso provado na fatia 2 — chão estático
//! centrado em y=-0.5 com meia-extensões [5, 0.5, 5] (topo em y=0) e caixa
//! dinâmica 1×1×1 repousando em y=0.5. `engine-render` não depende de
//! `engine-physics` (fronteira de arquitetura), então o snapshot abaixo é o
//! equivalente documentado do estado final da simulação, não uma simulação
//! nova. Vista 128×96, 32 px/m, centro do mundo [0, 0.5], nível de CI CPU.
//!
//! O golden (`tests/golden/c1_caixa_no_chao.png`) NUNCA é atualizado por
//! teste: mudança exige o procedimento revisado de
//! `docs/architecture/07-visual-gate.md`.

use engine_render::{
    decode_png, encode_png, evaluate_windowed, parse_baseline_v2, rasterize_ortho, OrthoView,
    SnapshotBody, SnapshotBodyKind,
};

const GOLDEN_PNG: &[u8] = include_bytes!("golden/c1_caixa_no_chao.png");
const BASELINE_V2: &str = include_str!("golden/cpu_smoke_baseline_v2.txt");

fn view() -> OrthoView {
    OrthoView {
        width: 128,
        height: 96,
        pixels_per_meter: 32.0,
        center: [0.0, 0.5],
    }
}

fn ground() -> SnapshotBody {
    SnapshotBody {
        position: [0.0, -0.5, 0.0],
        half_extents: [5.0, 0.5, 5.0],
        kind: SnapshotBodyKind::Static,
    }
}

fn resting_crate() -> SnapshotBody {
    SnapshotBody {
        position: [0.0, 0.5, 0.0],
        half_extents: [0.5, 0.5, 0.5],
        kind: SnapshotBodyKind::Dynamic,
    }
}

#[test]
fn c1_golden_frame_matches_gate_and_bytes() -> Result<(), Box<dyn std::error::Error>> {
    let frame = rasterize_ortho(&[ground(), resting_crate()], view())?;
    let golden_frame = decode_png(GOLDEN_PNG)?;
    assert_eq!(golden_frame.width, 128);
    assert_eq!(golden_frame.height, 96);

    // Gate da fatia 1 contra o golden decodificado, baseline v2 versionado.
    let thresholds = parse_baseline_v2(BASELINE_V2)?;
    let evidence = evaluate_windowed(&frame, &golden_frame, thresholds)?;
    assert_eq!(evidence.ssim, 1.0);
    assert_eq!(evidence.worst_block_ssim, 1.0);

    // E igualdade byte a byte do PNG: determinismo do encoder + raster.
    let encoded = encode_png(&frame)?;
    assert_eq!(encoded, GOLDEN_PNG);
    Ok(())
}

#[test]
fn displaced_crate_and_missing_ground_fail_the_gate() -> Result<(), Box<dyn std::error::Error>> {
    let golden_frame = decode_png(GOLDEN_PNG)?;
    let thresholds = parse_baseline_v2(BASELINE_V2)?;

    let mut displaced = resting_crate();
    displaced.position[0] = 1.0;
    let frame = rasterize_ortho(&[ground(), displaced], view())?;
    let failure = evaluate_windowed(&frame, &golden_frame, thresholds);
    assert!(
        matches!(failure, Err(ref f) if f.metric == "ssim" || f.metric == "ssim_worst_block"),
        "caixa deslocada devia reprovar: {failure:?}"
    );

    let frame = rasterize_ortho(&[resting_crate()], view())?;
    let failure = evaluate_windowed(&frame, &golden_frame, thresholds);
    assert!(
        matches!(failure, Err(ref f) if f.metric == "ssim" || f.metric == "ssim_worst_block"),
        "sem chão devia reprovar: {failure:?}"
    );
    Ok(())
}

#[test]
fn png_round_trip_and_corruption_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let frame = rasterize_ortho(&[ground(), resting_crate()], view())?;
    let encoded = encode_png(&frame)?;
    // Determinístico: codificar de novo dá os mesmos bytes.
    assert_eq!(encode_png(&frame)?, encoded);
    assert_eq!(decode_png(&encoded)?, frame);

    // Byte adulterado no IDAT: CRC reprova, sem frame parcial.
    let mut corrupted = encoded.clone();
    let middle = corrupted.len() / 2;
    corrupted[middle] ^= 0xFF;
    assert!(decode_png(&corrupted).is_err());
    // Assinatura e truncamento também.
    assert!(decode_png(&encoded[..encoded.len() - 1]).is_err());
    assert!(decode_png(b"nao e png").is_err());
    Ok(())
}

#[test]
fn raster_rejects_invalid_view_and_body() {
    let mut bad_view = view();
    bad_view.pixels_per_meter = 0.0;
    assert!(rasterize_ortho(&[ground()], bad_view).is_err());
    bad_view = view();
    bad_view.width = 0;
    assert!(rasterize_ortho(&[ground()], bad_view).is_err());

    let mut bad_body = resting_crate();
    bad_body.position[1] = f64::NAN;
    assert!(rasterize_ortho(&[bad_body], view()).is_err());
    bad_body = resting_crate();
    bad_body.half_extents[0] = -0.5;
    assert!(rasterize_ortho(&[bad_body], view()).is_err());
}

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

fn png_with(ihdr: &[u8], idat: &[u8]) -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(&chunk(b"IHDR", ihdr));
    png.extend_from_slice(&chunk(b"IDAT", idat));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

#[test]
fn png_and_raster_error_paths_are_structured() -> Result<(), Box<dyn std::error::Error>> {
    use engine_render::{PngError, RasterError, Rgba8Frame};

    // Encode de frame malformado/dimensão zero.
    let bad = Rgba8Frame {
        width: 0,
        height: 1,
        pixels: Vec::new(),
    };
    assert_eq!(encode_png(&bad), Err(PngError::InvalidFrame));
    let bad = Rgba8Frame {
        width: 2,
        height: 2,
        pixels: vec![0; 4],
    };
    assert_eq!(encode_png(&bad), Err(PngError::InvalidFrame));

    let frame = rasterize_ortho(&[ground()], view())?;
    let encoded = encode_png(&frame)?;
    let ihdr: Vec<u8> = encoded[16..29].to_vec();
    let idat: Vec<u8> = encoded[41..encoded.len() - 12].to_vec();

    // IHDR fora do subconjunto (color type 2) com CRC válido.
    let mut rgb_ihdr = ihdr.clone();
    rgb_ihdr[9] = 2;
    assert_eq!(
        decode_png(&png_with(&rgb_ihdr, &idat)),
        Err(PngError::UnsupportedFormat)
    );
    // Chunk desconhecido com CRC válido.
    let mut unknown = vec![137, 80, 78, 71, 13, 10, 26, 10];
    unknown.extend_from_slice(&chunk(b"IHDR", &ihdr));
    unknown.extend_from_slice(&chunk(b"tEXt", b"oi"));
    unknown.extend_from_slice(&chunk(b"IDAT", &idat));
    unknown.extend_from_slice(&chunk(b"IEND", &[]));
    assert_eq!(decode_png(&unknown), Err(PngError::BadChunk));
    // IDAT que não é zlib stored (Adler/cabeçalho inválidos), CRC do chunk ok.
    assert_eq!(
        decode_png(&png_with(
            &ihdr,
            &[0x78, 0x01, 1, 0, 0, 0xFF, 0xFF, 0, 0, 0, 0]
        )),
        Err(PngError::BadZlibStream)
    );
    // Sem IEND.
    let mut no_iend = vec![137, 80, 78, 71, 13, 10, 26, 10];
    no_iend.extend_from_slice(&chunk(b"IHDR", &ihdr));
    no_iend.extend_from_slice(&chunk(b"IDAT", &idat));
    assert_eq!(decode_png(&no_iend), Err(PngError::BadChunk));

    // Raster: overflow de dimensões, centro não-finito, ordem de pintura.
    let mut huge = view();
    huge.width = u32::MAX;
    huge.height = u32::MAX;
    assert!(matches!(
        rasterize_ortho(&[ground()], huge),
        Err(RasterError::InvalidDimensions { .. })
    ));
    let mut nan_center = view();
    nan_center.center = [f64::NAN, 0.0];
    assert_eq!(
        rasterize_ortho(&[ground()], nan_center),
        Err(RasterError::InvalidView)
    );
    // Último corpo pinta por cima: caixa sobre o chão, não o inverso.
    let mut sunk = resting_crate();
    sunk.position[1] = 0.25;
    let over = rasterize_ortho(&[ground(), sunk], view())?;
    let under = rasterize_ortho(&[sunk, ground()], view())?;
    assert_ne!(over.pixels, under.pixels);

    // Display dos erros nomeia o problema.
    assert!(PngError::BadSignature.to_string().contains("assinatura"));
    assert!(RasterError::InvalidView.to_string().contains("vista"));
    Ok(())
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn stored_zlib(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01, 1];
    let len = raw.len() as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(raw);
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

#[test]
fn png_decoder_rejects_out_of_subset_streams() -> Result<(), Box<dyn std::error::Error>> {
    use engine_render::PngError;

    // IHDR 1×1 RGBA válido; scanline com filtro 1 (fora do subconjunto).
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let filtered = stored_zlib(&[1, 10, 20, 30, 255]);
    assert_eq!(
        decode_png(&png_with(&ihdr, &filtered)),
        Err(PngError::UnsupportedFilter)
    );
    // Scanline de tamanho errado para o IHDR.
    let short = stored_zlib(&[0, 10, 20]);
    assert_eq!(
        decode_png(&png_with(&ihdr, &short)),
        Err(PngError::BadZlibStream)
    );
    // Adler32 adulterado.
    let mut bad_adler = stored_zlib(&[0, 10, 20, 30, 255]);
    let last = bad_adler.len() - 1;
    bad_adler[last] ^= 0xFF;
    assert_eq!(
        decode_png(&png_with(&ihdr, &bad_adler)),
        Err(PngError::BadZlibStream)
    );
    // Bloco não-stored (BTYPE != 00) e NLEN divergente.
    let mut compressed = stored_zlib(&[0, 10, 20, 30, 255]);
    compressed[2] = 0b011;
    assert_eq!(
        decode_png(&png_with(&ihdr, &compressed)),
        Err(PngError::BadZlibStream)
    );
    let mut bad_nlen = stored_zlib(&[0, 10, 20, 30, 255]);
    bad_nlen[5] ^= 0xFF;
    assert_eq!(
        decode_png(&png_with(&ihdr, &bad_nlen)),
        Err(PngError::BadZlibStream)
    );
    // Cabeçalho zlib com FCHECK inválido.
    let mut bad_header = stored_zlib(&[0, 10, 20, 30, 255]);
    bad_header[1] = 0x02;
    assert_eq!(
        decode_png(&png_with(&ihdr, &bad_header)),
        Err(PngError::BadZlibStream)
    );

    // IDAT antes do IHDR, IHDR duplicado e chunk truncado.
    let idat = stored_zlib(&[0, 10, 20, 30, 255]);
    let mut early_idat = vec![137, 80, 78, 71, 13, 10, 26, 10];
    early_idat.extend_from_slice(&chunk(b"IDAT", &idat));
    early_idat.extend_from_slice(&chunk(b"IHDR", &ihdr));
    early_idat.extend_from_slice(&chunk(b"IEND", &[]));
    assert_eq!(decode_png(&early_idat), Err(PngError::BadChunk));
    let mut dup_ihdr = vec![137, 80, 78, 71, 13, 10, 26, 10];
    dup_ihdr.extend_from_slice(&chunk(b"IHDR", &ihdr));
    dup_ihdr.extend_from_slice(&chunk(b"IHDR", &ihdr));
    dup_ihdr.extend_from_slice(&chunk(b"IDAT", &idat));
    dup_ihdr.extend_from_slice(&chunk(b"IEND", &[]));
    assert_eq!(decode_png(&dup_ihdr), Err(PngError::BadChunk));
    let valid = png_with(&ihdr, &idat);
    assert_eq!(
        decode_png(&valid[..valid.len() - 5]),
        Err(PngError::BadChunk)
    );
    // Lixo depois do IEND.
    let mut trailing = valid.clone();
    trailing.push(0);
    assert_eq!(decode_png(&trailing), Err(PngError::BadChunk));

    // Display de todas as variantes.
    for error in [
        PngError::InvalidFrame,
        PngError::BadChunk,
        PngError::UnsupportedFormat,
        PngError::BadZlibStream,
        PngError::UnsupportedFilter,
    ] {
        assert!(error.to_string().starts_with("png:"));
    }
    Ok(())
}
