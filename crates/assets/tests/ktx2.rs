//! Fatia 2 da #12: contêiner KTX2, distinção armazenamento ×
//! supercompressão × suporte do dispositivo e integração glTF.

use engine_assets::ktx2::{
    DeviceTextureSupport, Ktx2Storage, Ktx2Texture, Supercompression, TranscodeTarget,
    VK_FORMAT_BC7_SRGB, VK_FORMAT_BGRA8_SRGB, VK_FORMAT_BGRA8_UNORM, VK_FORMAT_RGBA8_SRGB,
    VK_FORMAT_RGBA8_UNORM,
};
use engine_assets::TextureImage;

/// `expect`/`unwrap` são negados pelos lints do workspace, inclusive
/// em testes: estes helpers falham a asserção com o erro no relatório.
trait Must<T, E> {
    fn must(self) -> T;
    fn must_err(self) -> E;
}

impl<T, E: std::fmt::Debug> Must<T, E> for Result<T, E> {
    fn must(self) -> T {
        match self {
            Ok(value) => value,
            Err(error) => {
                unreachable!("esperado Ok, veio Err: {error:?}")
            }
        }
    }
    fn must_err(self) -> E {
        match self {
            Ok(_) => {
                unreachable!("esperado Err, veio Ok")
            }
            Err(error) => error,
        }
    }
}

/// Constrói um KTX2 mínimo válido: 8×8, 1 nível, DFD básico.
fn build_ktx2(vk_format: u32, scheme: u32, dfd_model: u8, srgb: bool, level: &[u8]) -> Vec<u8> {
    build_ktx2_full(vk_format, scheme, dfd_model, srgb, level, scheme == 1)
}

fn build_ktx2_full(
    vk_format: u32,
    scheme: u32,
    dfd_model: u8,
    srgb: bool,
    level: &[u8],
    with_sgd: bool,
) -> Vec<u8> {
    let uncompressed = match scheme {
        0 => level.len() as u64,
        1 => 0,
        _ => 64,
    };
    build_ktx2_dims(Ktx2Dims {
        vk_format,
        scheme,
        dfd_model,
        srgb,
        dims: (8, 8, 0, 0, 1),
        level,
        uncompressed,
        with_sgd,
    })
}

/// Parâmetros de `build_ktx2_dims` (fatia 29 da #189).
struct Ktx2Dims<'a> {
    vk_format: u32,
    scheme: u32,
    dfd_model: u8,
    srgb: bool,
    /// (largura, altura, profundidade, layers, faces).
    dims: (u32, u32, u32, u32, u32),
    level: &'a [u8],
    uncompressed: u64,
    with_sgd: bool,
}

/// Como `build_ktx2_full`, com dimensões e `uncompressedByteLength`
/// explícitos (cubemap/array/3D/1D/supercomprimido/teto).
fn build_ktx2_dims(spec: Ktx2Dims<'_>) -> Vec<u8> {
    let Ktx2Dims {
        vk_format,
        scheme,
        dfd_model,
        srgb,
        dims,
        level,
        uncompressed,
        with_sgd,
    } = spec;
    let header = 80usize;
    let index = 24usize;
    let dfd_len = 60usize;
    let dfd_offset = header + index;
    let sgd: &[u8] = if with_sgd { &[7u8; 32] } else { &[] };
    // SGD começa em múltiplo de 8 (align(8) da especificação):
    // padding entre o fim do DFD e os dados globais.
    let sgd_offset = if with_sgd {
        (dfd_offset + dfd_len).next_multiple_of(8)
    } else {
        dfd_offset + dfd_len
    };
    let level_offset = sgd_offset + sgd.len();
    let mut out = vec![0u8; level_offset + level.len()];
    out[..12].copy_from_slice(&engine_assets::ktx2::KTX2_IDENTIFIER);
    let put32 =
        |out: &mut [u8], at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let put64 =
        |out: &mut [u8], at: usize, v: u64| out[at..at + 8].copy_from_slice(&v.to_le_bytes());
    put32(&mut out, 12, vk_format);
    put32(&mut out, 16, 1); // typeSize
    put32(&mut out, 20, dims.0); // width
    put32(&mut out, 24, dims.1); // height
    put32(&mut out, 28, dims.2); // depth
    put32(&mut out, 32, dims.3); // layers
    put32(&mut out, 36, dims.4); // faces
    put32(&mut out, 40, 1); // levels
    put32(&mut out, 44, scheme);
    put32(&mut out, 48, dfd_offset as u32);
    put32(&mut out, 52, dfd_len as u32);
    if with_sgd {
        put64(&mut out, 64, sgd_offset as u64);
        put64(&mut out, 72, sgd.len() as u64);
        out[sgd_offset..sgd_offset + sgd.len()].copy_from_slice(sgd);
    }
    put64(&mut out, 80, level_offset as u64);
    put64(&mut out, 88, level.len() as u64);
    put64(&mut out, 96, uncompressed);
    // DFD: total, vendor/descriptor, version/blockSize, modelo/primaries/transfer.
    put32(&mut out, dfd_offset, dfd_len as u32);
    out[dfd_offset + 8] = 2; // versionNumber
    out[dfd_offset + 10] = 56; // descriptorBlockSize
    out[dfd_offset + 12] = dfd_model;
    out[dfd_offset + 13] = 1; // primaries BT709
    out[dfd_offset + 14] = if srgb { 2 } else { 1 };
    out[level_offset..].copy_from_slice(level);
    out
}

#[test]
fn etc1s_basislz_parse_e_plano_por_suporte() {
    let bytes = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    assert_eq!(texture.storage, Ktx2Storage::BasisEtc1s);
    assert_eq!(texture.supercompression, Supercompression::BasisLz);
    assert!(texture.srgb);
    assert_eq!(texture.levels.len(), 1);

    // Desktop com BC7: transcodifica para BC7 sRGB.
    let plan = texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                bc7: true,
                ..Default::default()
            },
        )
        .must();
    assert_eq!(plan.target, TranscodeTarget::Bc7);
    assert!(plan.requires_transcode && plan.requires_supercompression_decode);
    assert_eq!(plan.target_vk_format(), VK_FORMAT_BC7_SRGB);

    // Mobile sem BC7, com ASTC: BC7 não é presumido.
    let plan = texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                astc_4x4: true,
                ..Default::default()
            },
        )
        .must();
    assert_eq!(plan.target, TranscodeTarget::Astc4x4);

    // Sem nenhum formato e sem opt-in: reprova, sem fallback silencioso.
    let errors = texture
        .plan("tex.ktx2", DeviceTextureSupport::default())
        .must_err();
    assert_eq!(errors[0].code, "ASSET_KTX2_DEVICE_UNSUPPORTED");

    // Fallback RGBA8 só com opt-in explícito.
    let plan = texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                allow_rgba8_fallback: true,
                ..Default::default()
            },
        )
        .must();
    assert_eq!(plan.target, TranscodeTarget::Rgba8);
    assert_eq!(plan.target_vk_format(), VK_FORMAT_RGBA8_SRGB);
}

#[test]
fn uastc_zstandard_e_bc7_armazenado() {
    let bytes = build_ktx2(0, 2, 166, false, &[9u8; 40]);
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    assert_eq!(texture.storage, Ktx2Storage::BasisUastc);
    assert_eq!(texture.supercompression, Supercompression::Zstandard);
    let plan = texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                etc2_rgba: true,
                ..Default::default()
            },
        )
        .must();
    assert_eq!(plan.target, TranscodeTarget::Etc2Rgba);
    assert!(!plan.srgb);

    // BC7 já armazenado (8×8 = 2×2 blocos × 16 B = 64 B): sobe direto
    // com suporte; sem BC7 no dispositivo reprova sem fallback opt-in.
    let bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    assert_eq!(texture.storage, Ktx2Storage::Vulkan(146));
    let plan = texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                bc7: true,
                ..Default::default()
            },
        )
        .must();
    assert_eq!(plan.target, TranscodeTarget::DirectVulkan(146));
    assert!(!plan.requires_transcode);
    assert!(texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                astc_4x4: true,
                ..Default::default()
            }
        )
        .is_err());
}

#[test]
fn mesmo_conteudo_mesmo_hash() {
    let a = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    let b = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    assert_eq!(
        Ktx2Texture::parse("a.ktx2", &a).must().content_hash,
        Ktx2Texture::parse("outro/b.ktx2", &b).must().content_hash
    );
}

#[test]
fn invalidos_reprovam_com_diagnostico() {
    // Identificador errado.
    let mut bytes = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    bytes[1] = b'X';
    let errors = Ktx2Texture::parse("t.ktx2", &bytes).must_err();
    assert_eq!(errors[0].code, "ASSET_KTX2_INVALID_IDENTIFIER");

    // ETC1S sem BasisLZ.
    let bytes = build_ktx2_full(0, 0, 163, true, &[3u8; 64], false);
    let errors = Ktx2Texture::parse("t.ktx2", &bytes).must_err();
    assert!(errors
        .iter()
        .any(|e| e.code == "ASSET_KTX2_SCHEME_MISMATCH"));

    // BasisLZ sem dados globais.
    let bytes = build_ktx2_full(0, 1, 163, true, &[3u8; 64], false);
    let errors = Ktx2Texture::parse("t.ktx2", &bytes).must_err();
    assert!(errors
        .iter()
        .any(|e| e.code == "ASSET_KTX2_INVALID_GLOBAL_DATA"));

    // BC7 com tamanho de nível errado para 8×8 (esperado 64).
    let bytes = build_ktx2(146, 0, 0, true, &[5u8; 32]);
    let errors = Ktx2Texture::parse("t.ktx2", &bytes).must_err();
    assert!(errors.iter().any(|e| e.code == "ASSET_KTX2_INVALID_LEVEL"));

    // Nível truncado (arquivo cortado).
    let mut bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    bytes.truncate(bytes.len() - 10);
    assert!(Ktx2Texture::parse("t.ktx2", &bytes).is_err());

    // Supercompressão reservada.
    let bytes = build_ktx2(146, 9, 0, true, &[5u8; 64]);
    let errors = Ktx2Texture::parse("t.ktx2", &bytes).must_err();
    assert!(errors
        .iter()
        .any(|e| e.code == "ASSET_KTX2_UNSUPPORTED_SUPERCOMPRESSION"));
}

#[test]
fn gltf_com_imagem_ktx2_valida_e_expoe_textura() {
    use engine_artifact::ArtifactToolchain;
    use engine_assets::GltfImporter;
    let ktx2 = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    let document = serde_json::json!({
        "asset": {"version": "2.0"},
        "images": [{"uri": "tex.ktx2", "mimeType": "image/ktx2"}],
        "textures": [{"source": 0}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0},
            "material": 0
        }]}],
        "accessors": [{
            "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
        }],
        "bufferViews": [{"buffer": 0, "byteLength": 36}],
        "buffers": [{"byteLength": 36, "uri": "geo.bin"}]
    });
    let importer = GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "test".into(),
            checksum: format!("sha256:{}", "0".repeat(64)),
        },
        "test",
    );
    let geo = vec![0u8; 36];
    let resolver = |uri: &str, _limit: usize| match uri {
        "tex.ktx2" => Some(ktx2.clone()),
        "geo.bin" => Some(geo.clone()),
        _ => None,
    };
    let asset = importer
        .import("scene.gltf", document.to_string().as_bytes(), &resolver)
        .must();
    assert_eq!(asset.ktx2_textures.len(), 1);
    assert_eq!(asset.ktx2_textures[0].storage, Ktx2Storage::BasisEtc1s);

    // KTX2 corrompido reprova a importação com pointer da imagem.
    let resolver = |uri: &str, _limit: usize| match uri {
        "tex.ktx2" => Some(vec![1u8; 128]),
        "geo.bin" => Some(geo.clone()),
        _ => None,
    };
    let errors = importer
        .import("scene.gltf", document.to_string().as_bytes(), &resolver)
        .must_err();
    assert!(errors.iter().any(
        |e| e.code.starts_with("ASSET_KTX2") && e.json_pointer.as_deref() == Some("/images/0")
    ));
}

#[test]
fn vk_format_desconhecido_reprova_no_plano_fail_closed() {
    // Formato fora da tabela de suporte conhecida: nunca sobe direto
    // por presunção, nem com todo suporte + fallback RGBA8 opt-in.
    let bytes = build_ktx2(9999, 0, 0, true, &[5u8; 64]);
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    let errors = texture
        .plan(
            "tex.ktx2",
            DeviceTextureSupport {
                bc7: true,
                astc_4x4: true,
                etc2_rgba: true,
                bgra8: true,
                allow_rgba8_fallback: true,
            },
        )
        .must_err();
    assert_eq!(errors[0].code, "ASSET_KTX2_DEVICE_UNSUPPORTED");
}

#[test]
fn gltf_imagem_ktx2_em_bufferview_valida_e_expoe() {
    use engine_artifact::ArtifactToolchain;
    use engine_assets::GltfImporter;
    let ktx2 = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    let mut buffer = ktx2.clone();
    buffer.extend_from_slice(&[0u8; 36]);
    let document = serde_json::json!({
        "asset": {"version": "2.0"},
        "images": [{"bufferView": 0, "mimeType": "image/ktx2"}],
        "textures": [{"source": 0}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
        "accessors": [{
            "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
        }],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": ktx2.len()},
            {"buffer": 0, "byteOffset": ktx2.len(), "byteLength": 36}
        ],
        "buffers": [{"byteLength": buffer.len(), "uri": "all.bin"}]
    });
    let importer = GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "test".into(),
            checksum: format!("sha256:{}", "0".repeat(64)),
        },
        "test",
    );
    let resolver = |uri: &str, _limit: usize| (uri == "all.bin").then(|| buffer.clone());
    let asset = importer
        .import("scene.gltf", document.to_string().as_bytes(), &resolver)
        .must();
    assert_eq!(asset.ktx2_textures.len(), 1);
    assert_eq!(asset.ktx2_textures[0].storage, Ktx2Storage::BasisEtc1s);

    // KTX2 corrompido dentro do bufferView reprova com pointer da imagem.
    let mut corrupt = vec![1u8; ktx2.len()];
    corrupt.extend_from_slice(&[0u8; 36]);
    let resolver = |uri: &str, _limit: usize| (uri == "all.bin").then(|| corrupt.clone());
    let errors = importer
        .import("scene.gltf", document.to_string().as_bytes(), &resolver)
        .must_err();
    assert!(errors.iter().any(
        |e| e.code.starts_with("ASSET_KTX2") && e.json_pointer.as_deref() == Some("/images/0")
    ));

    // bufferView fora do buffer resolvido: fail-closed, sem panic.
    let mut broken = document.clone();
    broken["bufferViews"][0]["byteLength"] = serde_json::json!(buffer.len() + 1);
    let resolver = |uri: &str, _limit: usize| (uri == "all.bin").then(|| buffer.clone());
    let errors = importer
        .import("scene.gltf", broken.to_string().as_bytes(), &resolver)
        .must_err();
    assert!(errors
        .iter()
        .any(|e| e.code == "ASSET_KTX2_INVALID_BUFFER_VIEW"));
}

fn put32(bytes: &mut [u8], at: usize, v: u32) {
    bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(bytes: &mut [u8], at: usize, v: u64) {
    bytes[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
fn codes(bytes: &[u8]) -> Vec<String> {
    Ktx2Texture::parse("t.ktx2", bytes)
        .must_err()
        .into_iter()
        .map(|e| e.code)
        .collect()
}

#[test]
fn ramos_de_erro_do_parser_e_alvos_do_plano() {
    let bc7 = || build_ktx2(146, 0, 0, true, &[5u8; 64]);
    // Truncado antes do header+índice.
    assert!(codes(&bc7()[..50]).contains(&"ASSET_KTX2_TRUNCATED".to_string()));
    let mut cases: Vec<(Vec<u8>, &str)> = Vec::new();
    let mut b = bc7();
    put32(&mut b, 20, 0);
    cases.push((b, "ASSET_KTX2_INVALID_DIMENSIONS")); // width 0
    let mut b = bc7();
    put32(&mut b, 36, 3);
    cases.push((b, "ASSET_KTX2_INVALID_DIMENSIONS")); // faces 3
    let mut b = bc7();
    put32(&mut b, 36, 6);
    put32(&mut b, 24, 4);
    cases.push((b, "ASSET_KTX2_INVALID_DIMENSIONS")); // cubemap w!=h
    let mut b = bc7();
    put32(&mut b, 40, 99);
    cases.push((b, "ASSET_KTX2_INVALID_DIMENSIONS")); // levels > máximo
    let mut b = bc7();
    put32(&mut b, 40, 0);
    cases.push((b, "ASSET_KTX2_INVALID_DIMENSIONS")); // levelCount 0 block
    let mut b = bc7();
    put32(&mut b, 52, 10);
    cases.push((b, "ASSET_KTX2_INVALID_DFD")); // DFD curto
    let mut b = bc7();
    put32(&mut b, 104, 999);
    cases.push((b, "ASSET_KTX2_INVALID_DFD")); // DFD total incoerente
    let mut b = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    put32(&mut b, 16, 2);
    cases.push((b, "ASSET_KTX2_INVALID_HEADER")); // typeSize != 1 em Basis
    let b = build_ktx2(0, 1, 0, true, &[3u8; 64]);
    cases.push((b, "ASSET_KTX2_INVALID_DFD")); // vkFormat 0 sem modelo Basis
    let b = build_ktx2(0, 3, 166, false, &[9u8; 40]);
    cases.push((b, "ASSET_KTX2_SCHEME_MISMATCH")); // UASTC com ZLIB
    let b = build_ktx2_full(146, 1, 0, true, &[5u8; 64], true);
    cases.push((b, "ASSET_KTX2_SCHEME_MISMATCH")); // BasisLZ com VkFormat
    let b = build_ktx2_full(146, 0, 0, true, &[5u8; 64], true);
    cases.push((b, "ASSET_KTX2_INVALID_GLOBAL_DATA")); // SGD fora de BasisLZ
    let mut b = bc7();
    put32(&mut b, 56, 10);
    cases.push((b, "ASSET_KTX2_INVALID_METADATA")); // KVD incoerente
    let mut b = bc7();
    put32(&mut b, 40, 10);
    cases.push((b, "ASSET_KTX2_TRUNCATED")); // índice além do arquivo
    let mut b = bc7();
    put64(&mut b, 88, 0);
    cases.push((b, "ASSET_KTX2_INVALID_LEVEL")); // nível vazio
    let mut b = bc7();
    put64(&mut b, 96, 1);
    cases.push((b, "ASSET_KTX2_INVALID_LEVEL")); // tamanhos divergentes
    let mut b = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    put64(&mut b, 96, 1);
    cases.push((b, "ASSET_KTX2_INVALID_LEVEL")); // BasisLZ uncompressed != 0
    let mut b = build_ktx2(0, 2, 166, false, &[9u8; 40]);
    put64(&mut b, 96, 0);
    cases.push((b, "ASSET_KTX2_INVALID_LEVEL")); // supercomprimido sem original
    let mut b = bc7();
    put64(&mut b, 80, 104);
    cases.push((b, "ASSET_KTX2_OVERLAPPING_RANGES")); // nível sobre o DFD
    for (bytes, code) in cases {
        assert!(
            codes(&bytes).contains(&code.to_string()),
            "esperado {code}, veio {:?}",
            codes(&bytes)
        );
    }

    // Formatos conhecidos e dimensões especiais válidos.
    for (format, level) in [(137u32, 64usize), (131, 32), (37, 256), (44, 256)] {
        let bytes = build_ktx2(format, 0, 0, false, &vec![1u8; level]);
        Ktx2Texture::parse("t.ktx2", &bytes).must();
    }
    // 1D válido só sem compressão de bloco: RGBA8 8×0 = 32 B.
    // (BC7 1D era aceito aqui antes; a especificação proíbe
    // pixelHeight = 0 em block-compressed — ver teste de dimensões.)
    let mut b = build_ktx2(37, 0, 0, false, &[5u8; 32]);
    put32(&mut b, 24, 0); // 1D
    Ktx2Texture::parse("t.ktx2", &b).must();
    let mut b = build_ktx2(146, 0, 0, true, &[5u8; 128]);
    put32(&mut b, 28, 2); // depth 2
    Ktx2Texture::parse("t.ktx2", &b).must();
    // ZLIB sobre VkFormat concreto é válido.
    let b = build_ktx2(146, 3, 0, true, &[5u8; 40]);
    let texture = Ktx2Texture::parse("t.ktx2", &b).must();
    assert_eq!(texture.supercompression, Supercompression::Zlib);
    // KVD válido ao fim do arquivo.
    let mut b = bc7();
    let end = b.len() as u32;
    b.extend_from_slice(&[0u8; 8]);
    put32(&mut b, 56, end);
    put32(&mut b, 60, 8);
    Ktx2Texture::parse("t.ktx2", &b).must();

    // Alvos do plano em todas as variantes sRGB/UNORM.
    let etc1s =
        |srgb| Ktx2Texture::parse("t.ktx2", &build_ktx2(0, 1, 163, srgb, &[3u8; 64])).must();
    let support = |bc7, astc, etc2, rgba| DeviceTextureSupport {
        bc7,
        astc_4x4: astc,
        etc2_rgba: etc2,
        bgra8: false,
        allow_rgba8_fallback: rgba,
    };
    assert_eq!(
        etc1s(false)
            .plan("t", support(true, false, false, false))
            .must()
            .target_vk_format(),
        145
    );
    assert_eq!(
        etc1s(false)
            .plan("t", support(false, true, false, false))
            .must()
            .target_vk_format(),
        157
    );
    assert_eq!(
        etc1s(true)
            .plan("t", support(false, true, false, false))
            .must()
            .target_vk_format(),
        158
    );
    assert_eq!(
        etc1s(false)
            .plan("t", support(false, false, true, false))
            .must()
            .target_vk_format(),
        151
    );
    assert_eq!(
        etc1s(true)
            .plan("t", support(false, false, true, false))
            .must()
            .target_vk_format(),
        152
    );
    // IDs VkFormat: RGBA8 = 37/43; 44/50 são BGRA8 (canais trocados),
    // nunca o alvo do fallback RGBA8.
    assert_eq!(
        (
            VK_FORMAT_RGBA8_UNORM,
            VK_FORMAT_RGBA8_SRGB,
            VK_FORMAT_BGRA8_UNORM,
            VK_FORMAT_BGRA8_SRGB
        ),
        (37, 43, 44, 50)
    );
    assert_eq!(
        etc1s(false)
            .plan("t", support(false, false, false, true))
            .must()
            .target_vk_format(),
        37
    );
    assert_eq!(
        etc1s(true)
            .plan("t", support(false, false, false, true))
            .must()
            .target_vk_format(),
        43
    );
    // VkFormat armazenado direto (ASTC/ETC2/RGBA8) e fallback de BC7.
    for (format, sup) in [
        (158u32, support(false, true, false, false)),
        (152, support(false, false, true, false)),
        (43, support(false, false, false, false)),
    ] {
        let level = if format == 43 { 256 } else { 64 };
        let texture =
            Ktx2Texture::parse("t.ktx2", &build_ktx2(format, 0, 0, true, &vec![1u8; level])).must();
        let plan = texture.plan("t", sup).must();
        assert_eq!(plan.target, TranscodeTarget::DirectVulkan(format));
        assert_eq!(plan.target_vk_format(), format);
    }
    let texture = Ktx2Texture::parse("t.ktx2", &bc7()).must();
    let plan = texture.plan("t", support(false, true, false, true)).must();
    assert_eq!(plan.target, TranscodeTarget::Rgba8);
    assert!(plan.requires_transcode);

    // BGRA8 armazenado (44/50): direto só com suporte declarado;
    // sem ele, fallback RGBA8 opt-in (43) ou reprova — nunca sobe
    // como se fosse RGBA8.
    let bgra = Ktx2Texture::parse("t.ktx2", &build_ktx2(50, 0, 0, true, &vec![1u8; 256])).must();
    let plan = bgra
        .plan(
            "t",
            DeviceTextureSupport {
                bgra8: true,
                ..Default::default()
            },
        )
        .must();
    assert_eq!(plan.target, TranscodeTarget::DirectVulkan(50));
    assert_eq!(plan.target_vk_format(), VK_FORMAT_BGRA8_SRGB);
    assert!(bgra.plan("t", support(false, false, false, false)).is_err());
    let plan = bgra.plan("t", support(false, false, false, true)).must();
    assert_eq!(plan.target, TranscodeTarget::Rgba8);
    assert_eq!(plan.target_vk_format(), 43);
}

#[test]
fn transferencia_hdr_e_inconsistencia_vkformat_dfd_reprovam() {
    // DFD fica em 104 (header 80 + índice 24); transferFunction em +14.
    let with_transfer = |mut bytes: Vec<u8>, transfer: u8| {
        bytes[104 + 14] = transfer;
        bytes
    };
    // HDR nunca vira linear: PQ EOTF/OETF (10/11), HLG OETF/EOTF
    // (8/9), ITU (3) e unspecified (0) reprovam em Basis e em
    // VkFormat concreto — sem plano UNORM silencioso.
    for transfer in [0u8, 3, 8, 9, 10, 11, 18, 255] {
        let basis = with_transfer(build_ktx2(0, 1, 163, false, &[3u8; 64]), transfer);
        assert!(
            codes(&basis).contains(&"ASSET_KTX2_UNSUPPORTED_TRANSFER".to_string()),
            "Basis transfer={transfer}: {:?}",
            codes(&basis)
        );
        let bc7 = with_transfer(build_ktx2(145, 0, 0, false, &[5u8; 64]), transfer);
        assert!(
            codes(&bc7).contains(&"ASSET_KTX2_UNSUPPORTED_TRANSFER".to_string()),
            "BC7 UNORM transfer={transfer}: {:?}",
            codes(&bc7)
        );
    }
    // VkFormat _SRGB com DFD linear, e UNORM com DFD sRGB: mismatch.
    for (format, srgb, level) in [
        (146u32, false, 64usize), // BC7_SRGB × linear
        (145, true, 64),          // BC7_UNORM × sRGB
        (158, false, 64),         // ASTC_SRGB × linear
        (157, true, 64),          // ASTC_UNORM × sRGB
        (152, false, 64),         // ETC2_SRGB × linear
        (151, true, 64),          // ETC2_UNORM × sRGB
        (43, false, 256),         // RGBA8_SRGB × linear
        (37, true, 256),          // RGBA8_UNORM × sRGB
        (50, false, 256),         // BGRA8_SRGB × linear
        (44, true, 256),          // BGRA8_UNORM × sRGB
        (143, true, 64),          // BC6H float × sRGB
        (160, false, 64),         // ASTC 5×4 _SRGB × linear
    ] {
        let bytes = build_ktx2(format, 0, 0, srgb, &vec![1u8; level]);
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_TRANSFER_MISMATCH".to_string()),
            "format={format} srgb={srgb}: {:?}",
            codes(&bytes)
        );
    }
    // Pares coerentes continuam válidos (linear e sRGB).
    for (format, srgb, level) in [
        (145u32, false, 64usize),
        (146, true, 64),
        (37, false, 256),
        (43, true, 256),
        (44, false, 256),
        (50, true, 256),
        (143, false, 64),
    ] {
        Ktx2Texture::parse("t.ktx2", &build_ktx2(format, 0, 0, srgb, &vec![1u8; level])).must();
    }
}

#[test]
fn type_size_de_vkformat_concreto_e_validado() {
    // Block-compressed (BC7/ASTC/ETC2/BC1) e 8 bits (RGBA8/BGRA8)
    // exigem typeSize = 1: outro valor é header corrompido.
    for (format, srgb, level) in [
        (146u32, true, 64usize),
        (145, false, 64),
        (158, true, 64),
        (152, true, 64),
        (131, false, 32),
        (43, true, 256),
        (37, false, 256),
        (50, true, 256),
        (44, false, 256),
    ] {
        for type_size in [0u32, 2, 4, 8] {
            let mut bytes = build_ktx2(format, 0, 0, srgb, &vec![1u8; level]);
            put32(&mut bytes, 16, type_size);
            assert!(
                codes(&bytes).contains(&"ASSET_KTX2_INVALID_HEADER".to_string()),
                "format={format} typeSize={type_size}: {:?}",
                codes(&bytes)
            );
        }
        // typeSize = 1 continua válido.
        Ktx2Texture::parse("t.ktx2", &build_ktx2(format, 0, 0, srgb, &vec![1u8; level])).must();
    }
    // Valores fora de 1/2/4/8 não existem em formato nenhum.
    for type_size in [3u32, 5, 16, u32::MAX] {
        let mut bytes = build_ktx2(9999, 0, 0, true, &[5u8; 64]);
        put32(&mut bytes, 16, type_size);
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_HEADER".to_string()),
            "desconhecido typeSize={type_size}: {:?}",
            codes(&bytes)
        );
    }
    // Formato desconhecido com typeSize plausível (componente de
    // 16/32 bits) parseia; quem reprova é o plano, fail-closed.
    for type_size in [1u32, 2, 4, 8] {
        let mut bytes = build_ktx2(9999, 0, 0, true, &[5u8; 64]);
        put32(&mut bytes, 16, type_size);
        let texture = Ktx2Texture::parse("t.ktx2", &bytes).must();
        assert!(texture
            .plan(
                "t.ktx2",
                DeviceTextureSupport {
                    bc7: true,
                    astc_4x4: true,
                    etc2_rgba: true,
                    bgra8: true,
                    allow_rgba8_fallback: true,
                }
            )
            .is_err());
    }
}

#[test]
fn uncompressed_byte_length_supercomprimido_e_o_esperado() {
    // BC7 8x8 sem supercompressao = 64 B: ZLIB/Zstandard declarando
    // outro tamanho original e arquivo corrompido, nao plano valido.
    for scheme in [2u32, 3] {
        for wrong in [1u64, 63, 65, 256, u64::MAX] {
            let mut bytes = build_ktx2(146, scheme, 0, true, &[5u8; 40]);
            put64(&mut bytes, 96, wrong);
            assert!(
                codes(&bytes).contains(&"ASSET_KTX2_INVALID_LEVEL".to_string()),
                "scheme={scheme} uncompressed={wrong}: {:?}",
                codes(&bytes)
            );
        }
        let mut bytes = build_ktx2(146, scheme, 0, true, &[5u8; 40]);
        put64(&mut bytes, 96, 64);
        Ktx2Texture::parse("t.ktx2", &bytes).must();
    }
    // UASTC 8x8 = 2x2 blocos de 16 B = 64 B apos Zstandard.
    for wrong in [63u64, 65, 256] {
        let mut bytes = build_ktx2(0, 2, 166, false, &[9u8; 40]);
        put64(&mut bytes, 96, wrong);
        assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_LEVEL".to_string()));
    }
    let mut bytes = build_ktx2(0, 2, 166, false, &[9u8; 40]);
    put64(&mut bytes, 96, 64);
    Ktx2Texture::parse("t.ktx2", &bytes).must();
    // RGBA8 8x8 = 256 B: ZLIB com o esperado continua valido.
    let mut bytes = build_ktx2(43, 3, 0, true, &[5u8; 40]);
    put64(&mut bytes, 96, 256);
    Ktx2Texture::parse("t.ktx2", &bytes).must();
}

#[test]
fn sgd_com_overflow_de_offset_reprova_sem_panic() {
    // SGD adversarial: sgd_offset + sgd_length estoura u64. A faixa
    // nao pode dar panic (debug) nem wrap silencioso (release)
    // escapando da deteccao de sobreposicao; reprova fail-closed
    // com ASSET_KTX2_INVALID_GLOBAL_DATA.
    for (offset, length) in [
        (u64::MAX - 10, 32u64),
        (u64::MAX, 1),
        (u64::MAX, u64::MAX),
        (164, u64::MAX),
        (u64::MAX / 2 + 1, u64::MAX / 2 + 1),
    ] {
        let mut bytes = build_ktx2(0, 1, 163, true, &[3u8; 64]);
        put64(&mut bytes, 64, offset);
        put64(&mut bytes, 72, length);
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()),
            "BasisLZ sgd offset={offset} length={length}: {:?}",
            codes(&bytes)
        );
    }
    // SGD presente fora de BasisLZ com overflow: mesmo fail-closed.
    let mut bytes = build_ktx2_full(146, 0, 0, true, &[5u8; 64], true);
    put64(&mut bytes, 64, u64::MAX - 10);
    put64(&mut bytes, 72, 32);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()));
    // SGD valido continua parseando (sem regressao do caminho feliz).
    Ktx2Texture::parse("t.ktx2", &build_ktx2(0, 1, 163, true, &[3u8; 64])).must();
}

#[test]
fn kvd_e_demais_offsets_hostis_reprovam_sem_panic() {
    // Auditoria de todas as somas offset+comprimento: KVD/DFD são
    // campos u32 (soma cabe em u64, mas fora do arquivo reprova),
    // nível é u64 e estoura de verdade. Nenhuma faixa pode dar
    // panic (debug) nem wrap (release) escapando da sobreposição.
    let bc7 = || build_ktx2(146, 0, 0, true, &[5u8; 64]);
    // KVD no limite u32: offset+comprimento muito além do arquivo.
    for (offset, length) in [(u32::MAX, u32::MAX), (u32::MAX, 1), (164, u32::MAX)] {
        let mut bytes = bc7();
        put32(&mut bytes, 56, offset);
        put32(&mut bytes, 60, length);
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_METADATA".to_string()),
            "kvd offset={offset} length={length}: {:?}",
            codes(&bytes)
        );
    }
    // KVD dentro do arquivo mas sobre o DFD: a faixa entra na
    // detecção de sobreposição (checked_add, sem soma direta).
    let mut bytes = bc7();
    put32(&mut bytes, 56, 104); // início do DFD
    put32(&mut bytes, 60, 8);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_OVERLAPPING_RANGES".to_string()));
    // KVD válido ao fim continua parseando (sem regressão).
    let mut bytes = bc7();
    let end = bytes.len() as u32;
    bytes.extend_from_slice(&[0u8; 8]);
    put32(&mut bytes, 56, end);
    put32(&mut bytes, 60, 8);
    Ktx2Texture::parse("t.ktx2", &bytes).must();

    // DFD no limite u32 reprova INVALID_DFD sem panic.
    let mut bytes = bc7();
    put32(&mut bytes, 48, u32::MAX);
    put32(&mut bytes, 52, u32::MAX);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_DFD".to_string()));

    // Nível com offset+comprimento estourando u64 reprova
    // INVALID_LEVEL sem panic nem faixa invertida.
    for (offset, length) in [(u64::MAX - 10, 64u64), (u64::MAX, 1), (164, u64::MAX)] {
        let mut bytes = bc7();
        put64(&mut bytes, 80, offset);
        put64(&mut bytes, 88, length);
        put64(&mut bytes, 96, length);
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_LEVEL".to_string()),
            "nível offset={offset} length={length}: {:?}",
            codes(&bytes)
        );
    }

    // levelCount hostil com índice presente no arquivo: sem panic
    // de shift (>= 32) nem da conta do índice; reprova dimensões.
    let mut bytes = bc7();
    put32(&mut bytes, 40, 40);
    bytes.resize(80 + 40 * 24, 0);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()));
    let mut bytes = bc7();
    put32(&mut bytes, 40, u32::MAX);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_TRUNCATED".to_string()));
}

#[test]
fn level_count_invalido_rejeita_antes_de_alocar_niveis() {
    // levelCount acima do máximo já reprova em INVALID_DIMENSIONS;
    // o parser não pode iterar/alocar Vec de níveis+faixas (uma
    // String por nível) proporcional ao valor hostil antes de
    // rejeitar. Prova observável: nenhum diagnóstico por nível é
    // emitido para as entradas zeradas do índice presente.
    let mut bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    put32(&mut bytes, 40, 40);
    bytes.resize(80 + 40 * 24, 0);
    let found = codes(&bytes);
    assert!(found.contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()));
    assert!(
        !found.contains(&"ASSET_KTX2_INVALID_LEVEL".to_string()),
        "níveis não deveriam ser processados: {found:?}"
    );
    // Hostil sem índice no arquivo mantém TRUNCATED, sem alocar.
    let mut bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    put32(&mut bytes, 40, u32::MAX);
    let found = codes(&bytes);
    assert!(found.contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()));
    assert!(found.contains(&"ASSET_KTX2_TRUNCATED".to_string()));
}

#[test]
fn sgd_offset_e_length_validados_em_conjunto() {
    // Par offset/length incoerente reprova em qualquer esquema:
    // um zero e o outro não é header corrompido, mesmo fora de
    // BasisLZ (onde SGD deve ser 0/0) e em esquema desconhecido.
    // Fora de BasisLZ: offset presente com length 0.
    let mut bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    put64(&mut bytes, 64, 164);
    put64(&mut bytes, 72, 0);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()));
    // BasisLZ: length presente com offset 0.
    let mut bytes = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    put64(&mut bytes, 64, 0);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()));
    // BasisLZ: offset presente com length 0.
    let mut bytes = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    put64(&mut bytes, 72, 0);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()));
    // Esquema desconhecido: par incoerente também reprova SGD.
    let mut bytes = build_ktx2(146, 9, 0, true, &[5u8; 64]);
    put64(&mut bytes, 64, 164);
    put64(&mut bytes, 72, 0);
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()));
    // Pares coerentes seguem válidos (sem regressão).
    Ktx2Texture::parse("t.ktx2", &build_ktx2(146, 0, 0, true, &[5u8; 64])).must();
    Ktx2Texture::parse("t.ktx2", &build_ktx2(0, 1, 163, true, &[3u8; 64])).must();
}

#[test]
fn dimensoes_pixel_height_zero_e_combinacoes_invalidas_reprovam() {
    // Especificação KTX2: pixelHeight = 0 (1D) é proibido em formato
    // block-compressed, incluindo Basis ETC1S/UASTC (vkFormat = 0).
    // O tamanho do nível aqui é o que o cálculo antigo aceitava
    // (h tratado como 1): a reprovação tem de vir das dimensões,
    // não de divergência de tamanho.
    for (format, scheme, model, srgb, level) in [
        (146u32, 0u32, 0u8, true, 32usize), // BC7 8x0: 2 blocos x 1
        (145, 0, 0, false, 32),             // BC7 UNORM
        (131, 0, 0, false, 16),             // BC1: 2 blocos de 8 B
        (158, 0, 0, true, 32),              // ASTC 4x4
        (152, 0, 0, true, 32),              // ETC2 RGBA
        (0, 1, 163, true, 64),              // ETC1S/BasisLZ
        (0, 2, 166, false, 32),             // UASTC 8x0: 2 blocos de 16 B
    ] {
        let mut bytes = build_ktx2(format, scheme, model, srgb, &vec![1u8; level]);
        put32(&mut bytes, 24, 0); // pixelHeight = 0
        if scheme == 2 {
            put64(&mut bytes, 96, level as u64);
        }
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()),
            "format={format} scheme={scheme} pixelHeight=0: {:?}",
            codes(&bytes)
        );
    }
    // 1D sem compressão de bloco continua válido (RGBA8 8x0 = 32 B),
    // inclusive 1D array (layerCount > 0 multiplica o nível).
    let mut bytes = build_ktx2(37, 0, 0, false, &[1u8; 32]);
    put32(&mut bytes, 24, 0);
    let texture = Ktx2Texture::parse("t.ktx2", &bytes).must();
    assert_eq!(texture.height, 0);
    let mut bytes = build_ktx2(37, 0, 0, false, &[1u8; 64]);
    put32(&mut bytes, 24, 0);
    put32(&mut bytes, 32, 2); // layerCount
    Ktx2Texture::parse("t.ktx2", &bytes).must();

    // Tabela de tipos da especificação: altura 0 com profundidade
    // > 0 não é 1D nem 3D — combinação inválida em qualquer formato.
    let mut bytes = build_ktx2(37, 0, 0, false, &[1u8; 64]);
    put32(&mut bytes, 24, 0);
    put32(&mut bytes, 28, 2); // pixelDepth
    assert!(codes(&bytes).contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()));

    // pixelDepth > 0 é proibido em formato depth/stencil
    // (VkFormat 124..=130: D16..D32_SFLOAT_S8_UINT).
    for format in [124u32, 125, 126, 127, 128, 129, 130] {
        let mut bytes = build_ktx2(format, 0, 0, false, &[1u8; 64]);
        put32(&mut bytes, 28, 2);
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()),
            "depth/stencil format={format} pixelDepth=2: {:?}",
            codes(&bytes)
        );
    }

    // levelCount = 0 (gerar mips) também é proibido em Basis
    // block-compressed, não só em VkFormat concreto.
    for (scheme, model, level) in [(1u32, 163u8, 64usize), (2, 166, 40)] {
        let mut bytes = build_ktx2(0, scheme, model, true, &vec![1u8; level]);
        put32(&mut bytes, 40, 0); // levelCount
        assert!(
            codes(&bytes).contains(&"ASSET_KTX2_INVALID_DIMENSIONS".to_string()),
            "Basis scheme={scheme} levelCount=0: {:?}",
            codes(&bytes)
        );
    }

    // Combinações válidas da tabela seguem parseando: 3D, cubemap,
    // cubemap array e 2D array (tamanho = base x layers x faces).
    let mut bytes = build_ktx2(146, 0, 0, true, &[1u8; 128]);
    put32(&mut bytes, 28, 2); // 3D 8x8x2 BC7
    Ktx2Texture::parse("t.ktx2", &bytes).must();
    let mut bytes = build_ktx2(146, 0, 0, true, &vec![1u8; 64 * 6]);
    put32(&mut bytes, 36, 6); // cubemap
    Ktx2Texture::parse("t.ktx2", &bytes).must();
    let mut bytes = build_ktx2(146, 0, 0, true, &vec![1u8; 64 * 6 * 2]);
    put32(&mut bytes, 36, 6);
    put32(&mut bytes, 32, 2); // cubemap array
    Ktx2Texture::parse("t.ktx2", &bytes).must();
    let mut bytes = build_ktx2(146, 0, 0, true, &[1u8; 128]);
    put32(&mut bytes, 32, 2); // 2D array
    Ktx2Texture::parse("t.ktx2", &bytes).must();
}

#[test]
fn offsets_desalinhados_reprovam_dfd_kvd_nivel_4_sgd_8() {
    // Alinhamentos da especificação KTX2: DFD, KVD e dados de nível
    // em múltiplo de 4; SGD em múltiplo de 8. Cada caso desloca a
    // seção intacta (padding inserido), então a reprovação vem só
    // do alinhamento, não de conteúdo/faixa.
    let insert = |bytes: &[u8], at: usize, pad: usize| -> Vec<u8> {
        let mut out = bytes[..at].to_vec();
        out.extend(std::iter::repeat_n(0u8, pad));
        out.extend_from_slice(&bytes[at..]);
        out
    };

    // DFD em 105 (104 + 1): nível também desloca, mas o código do
    // DFD só pode vir do alinhamento — conteúdo do DFD intacto.
    let base = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    let mut bytes = insert(&base, 104, 1);
    put32(&mut bytes, 48, 105); // dfdByteOffset
    put64(&mut bytes, 80, 165); // nível deslocado junto
    assert!(
        codes(&bytes).contains(&"ASSET_KTX2_INVALID_DFD".to_string()),
        "DFD desalinhado: {:?}",
        codes(&bytes)
    );

    // KVD presente em 165 (desalinhado de 4), par coerente e dentro
    // do arquivo: só o alinhamento reprova o metadado.
    let mut bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    put32(&mut bytes, 56, 165); // kvdByteOffset
    put32(&mut bytes, 60, 4); // kvdByteLength
    assert!(
        codes(&bytes).contains(&"ASSET_KTX2_INVALID_METADATA".to_string()),
        "KVD desalinhado: {:?}",
        codes(&bytes)
    );
    // KVD alinhado (164, sobre o nível) não reprova metadado — a
    // sobreposição é outro diagnóstico.
    let mut bytes = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    put32(&mut bytes, 56, 164);
    put32(&mut bytes, 60, 4);
    assert!(!codes(&bytes).contains(&"ASSET_KTX2_INVALID_METADATA".to_string()));

    // SGD em 172 (168 alinhado + 4): múltiplo de 4, não de 8.
    let base = build_ktx2(0, 1, 163, true, &[3u8; 64]);
    let mut bytes = insert(&base, 168, 4);
    put64(&mut bytes, 64, 172); // sgdByteOffset
    put64(&mut bytes, 80, 204); // nível deslocado junto (alinhado)
    assert!(
        codes(&bytes).contains(&"ASSET_KTX2_INVALID_GLOBAL_DATA".to_string()),
        "SGD desalinhado de 8: {:?}",
        codes(&bytes)
    );

    // Nível em 165 (164 + 1), conteúdo intacto.
    let base = build_ktx2(146, 0, 0, true, &[5u8; 64]);
    let mut bytes = insert(&base, 164, 1);
    put64(&mut bytes, 80, 165);
    assert!(
        codes(&bytes).contains(&"ASSET_KTX2_INVALID_LEVEL".to_string()),
        "nível desalinhado: {:?}",
        codes(&bytes)
    );

    // Fixtures alinhados seguem válidos (SGD do builder em 168).
    Ktx2Texture::parse("t.ktx2", &build_ktx2(146, 0, 0, true, &[5u8; 64])).must();
    Ktx2Texture::parse("t.ktx2", &build_ktx2(0, 1, 163, true, &[3u8; 64])).must();
}

/// Importa um glTF mínimo com as imagens/texturas dadas (fatia 29).
fn import_images(
    images: serde_json::Value,
    extra_buffers: serde_json::Value,
    resolver: &dyn Fn(&str, usize) -> Option<Vec<u8>>,
) -> Result<engine_assets::ImportedAsset, Vec<engine_ir::Diagnostic>> {
    use engine_artifact::ArtifactToolchain;
    use engine_assets::GltfImporter;
    let count = images.as_array().map_or(0, Vec::len);
    let textures: Vec<serde_json::Value> = (0..count)
        .map(|source| serde_json::json!({"source": source}))
        .collect();
    let mut buffers = vec![serde_json::json!({"byteLength": 36, "uri": "geo.bin"})];
    if let Some(extra) = extra_buffers.as_array() {
        buffers.extend(extra.iter().cloned());
    }
    let document = serde_json::json!({
        "asset": {"version": "2.0"},
        "images": images,
        "textures": textures,
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
        "accessors": [{
            "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
        }],
        "bufferViews": [{"buffer": 0, "byteLength": 36}],
        "buffers": buffers
    });
    let importer = GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "test".into(),
            checksum: format!("sha256:{}", "0".repeat(64)),
        },
        "test",
    );
    importer.import("scene.gltf", document.to_string().as_bytes(), resolver)
}

fn base64_encode(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut acc = 0u32;
        for (i, b) in chunk.iter().enumerate() {
            acc |= u32::from(*b) << (16 - 8 * i);
        }
        out.push(A[(acc >> 18) as usize & 63] as char);
        out.push(A[(acc >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            A[(acc >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            A[acc as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[test]
fn decode_rgba8_unitario_rgba_bgra_e_nao_decodificaveis() {
    // Fatia 29 da #189: RGBA8 sRGB preserva os bytes; BGRA8 troca R/B.
    let level: Vec<u8> = (0..256u32).map(|i| i as u8).collect();
    let bytes = build_ktx2(VK_FORMAT_RGBA8_SRGB, 0, 0, true, &level);
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    assert!(texture.is_rgba8_decodable());
    let decoded = texture.decode_rgba8(&bytes).must_option();
    assert_eq!((decoded.width, decoded.height), (8, 8));
    assert_eq!(decoded.pixels, level, "sRGB preservado byte a byte");

    let bytes = build_ktx2(VK_FORMAT_BGRA8_UNORM, 0, 0, false, &level);
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    let decoded = texture.decode_rgba8(&bytes).must_option();
    let mut expected = level.clone();
    for pixel in expected.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    assert_eq!(decoded.pixels, expected, "BGRA vira RGBA");

    // Bytes adulterados/truncados: hash diverge, None sem panic.
    let mut tampered = bytes.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    assert!(texture.decode_rgba8(&tampered).is_none());
    assert!(texture.decode_rgba8(&bytes[..100]).is_none());
    assert!(texture.decode_rgba8(&[]).is_none());

    // Não-decodificáveis: Basis, BC7, desconhecido, supercomprimido,
    // cubemap, array, 3D e 1D retornam None (plano/Unsupported).
    let cases: Vec<Vec<u8>> = vec![
        build_ktx2(0, 1, 163, true, &[3u8; 64]),
        build_ktx2(0, 2, 166, false, &[9u8; 40]),
        build_ktx2(VK_FORMAT_BC7_SRGB, 0, 0, true, &[5u8; 64]),
        build_ktx2(9999, 0, 0, true, &[5u8; 64]),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 2,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 0, 0, 1),
            level: &[5u8; 16],
            uncompressed: 256,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 0, 0, 6),
            level: &vec![5u8; 1536],
            uncompressed: 1536,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 0, 1, 1),
            level: &vec![5u8; 256],
            uncompressed: 256,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 2, 0, 1),
            level: &vec![5u8; 512],
            uncompressed: 512,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 0, 0, 0, 1),
            level: &[5u8; 32],
            uncompressed: 32,
            with_sgd: false,
        }),
    ];
    for bytes in cases {
        let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
        assert!(!texture.is_rgba8_decodable(), "{texture:?}");
        assert!(texture.decode_rgba8(&bytes).is_none());
    }
    // layerCount = 0 é a forma KTX2 não-array; layerCount = 1 é array.
    let bytes = build_ktx2_dims(Ktx2Dims {
        vk_format: VK_FORMAT_RGBA8_UNORM,
        scheme: 0,
        dfd_model: 0,
        srgb: false,
        dims: (8, 8, 0, 0, 1),
        level: &level,
        uncompressed: 256,
        with_sgd: false,
    });
    let texture = Ktx2Texture::parse("tex.ktx2", &bytes).must();
    assert!(texture.is_rgba8_decodable());
    assert_eq!(texture.decode_rgba8(&bytes).must_option().pixels, level);
}

trait MustOption<T> {
    fn must_option(self) -> T;
}

impl<T> MustOption<T> for Option<T> {
    fn must_option(self) -> T {
        match self {
            Some(value) => value,
            None => unreachable!("esperado Some, veio None"),
        }
    }
}

#[test]
fn gltf_ktx2_rgba8_bgra8_decodifica_uri_data_e_bufferview() {
    // Fatia 29 da #189: os três caminhos de imagem decodificam, e o
    // contêiner continua exposto em ktx2_textures (plano intacto).
    let level: Vec<u8> = (0..256u32).map(|i| (i * 7 % 256) as u8).collect();
    let rgba_srgb = build_ktx2(VK_FORMAT_RGBA8_SRGB, 0, 0, true, &level);
    let bgra = build_ktx2(VK_FORMAT_BGRA8_SRGB, 0, 0, true, &level);
    let rgba_linear = build_ktx2(VK_FORMAT_RGBA8_UNORM, 0, 0, false, &level);
    let mut embedded = rgba_linear.clone();
    embedded.extend_from_slice(&[0u8; 36]);
    // URI externa + data URI; bufferView abaixo, com documento próprio.
    let images = serde_json::json!([
        {"uri": "rgba.ktx2", "mimeType": "image/ktx2"},
        {"uri": format!("data:image/ktx2;base64,{}", base64_encode(&bgra)), "mimeType": "image/ktx2"}
    ]);
    let geo = vec![0u8; 36];
    let resolver = |uri: &str, _limit: usize| match uri {
        "rgba.ktx2" => Some(rgba_srgb.clone()),
        "geo.bin" => Some(geo.clone()),
        _ => None,
    };
    let asset = import_images(images, serde_json::json!([]), &resolver).must();
    assert_eq!(asset.ktx2_textures.len(), 2);
    match &asset.textures[0].image {
        TextureImage::Decoded(image) => {
            assert_eq!((image.width, image.height), (8, 8));
            assert_eq!(image.pixels, level, "RGBA8 sRGB preservado");
        }
        other => unreachable!("esperado Decoded, veio {other:?}"),
    }
    let mut expected_bgra = level.clone();
    for pixel in expected_bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    match &asset.textures[1].image {
        TextureImage::Decoded(image) => assert_eq!(image.pixels, expected_bgra),
        other => unreachable!("esperado Decoded, veio {other:?}"),
    }

    // bufferView (embutida): documento com a imagem no buffer 1.
    let document = serde_json::json!({
        "asset": {"version": "2.0"},
        "images": [{"bufferView": 1, "mimeType": "image/ktx2"}],
        "textures": [{"source": 0}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
        "accessors": [{
            "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
        }],
        "bufferViews": [
            {"buffer": 0, "byteLength": 36},
            {"buffer": 1, "byteLength": rgba_linear.len()}
        ],
        "buffers": [
            {"byteLength": 36, "uri": "geo.bin"},
            {"byteLength": embedded.len(), "uri": "all.bin"}
        ]
    });
    use engine_artifact::ArtifactToolchain;
    use engine_assets::GltfImporter;
    let importer = GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "test".into(),
            checksum: format!("sha256:{}", "0".repeat(64)),
        },
        "test",
    );
    let resolver = |uri: &str, _limit: usize| match uri {
        "geo.bin" => Some(vec![0u8; 36]),
        "all.bin" => Some(embedded.clone()),
        _ => None,
    };
    let asset = importer
        .import("scene.gltf", document.to_string().as_bytes(), &resolver)
        .must();
    assert_eq!(asset.ktx2_textures.len(), 1);
    match &asset.textures[0].image {
        TextureImage::Decoded(image) => assert_eq!(image.pixels, level),
        other => unreachable!("esperado Decoded, veio {other:?}"),
    }
}

#[test]
fn gltf_ktx2_nao_decodificavel_segue_unsupported_explicito() {
    // Fatia 29 da #189: Basis/comprimido/desconhecido/supercomprimido/
    // cubemap/array/3D/1D não decodificam nem reprovam — Unsupported
    // image/ktx2 explícito, contêiner exposto para o plano.
    let cases: Vec<Vec<u8>> = vec![
        build_ktx2(0, 1, 163, true, &[3u8; 64]),
        build_ktx2(0, 2, 166, false, &[9u8; 40]),
        build_ktx2(VK_FORMAT_BC7_SRGB, 0, 0, true, &[5u8; 64]),
        build_ktx2(9999, 0, 0, true, &[5u8; 64]),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 3,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 0, 0, 1),
            level: &[5u8; 16],
            uncompressed: 256,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 0, 0, 6),
            level: &vec![5u8; 1536],
            uncompressed: 1536,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 0, 1, 1),
            level: &vec![5u8; 256],
            uncompressed: 256,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 8, 2, 0, 1),
            level: &vec![5u8; 512],
            uncompressed: 512,
            with_sgd: false,
        }),
        build_ktx2_dims(Ktx2Dims {
            vk_format: VK_FORMAT_RGBA8_SRGB,
            scheme: 0,
            dfd_model: 0,
            srgb: true,
            dims: (8, 0, 0, 0, 1),
            level: &[5u8; 32],
            uncompressed: 32,
            with_sgd: false,
        }),
    ];
    for bytes in cases {
        let geo = vec![0u8; 36];
        let resolver = |uri: &str, _limit: usize| match uri {
            "tex.ktx2" => Some(bytes.clone()),
            "geo.bin" => Some(geo.clone()),
            _ => None,
        };
        let asset = import_images(
            serde_json::json!([{"uri": "tex.ktx2", "mimeType": "image/ktx2"}]),
            serde_json::json!([]),
            &resolver,
        )
        .must();
        assert_eq!(asset.ktx2_textures.len(), 1);
        assert_eq!(
            asset.textures[0].image,
            TextureImage::Unsupported {
                format: "image/ktx2".into()
            }
        );
    }
}

#[test]
fn gltf_ktx2_rgba8_acima_do_teto_reprova_fail_closed() {
    // Fatia 29 da #189: decodificável acima de MAX_IMAGE_PIXELS
    // reprova ASSET_INVALID_IMAGE no pointer, nunca Unsupported.
    // 16_777_217 x 1 = teto + 1 pixel (nível de ~64 MiB presente).
    let width = engine_assets::MAX_IMAGE_PIXELS as u32 + 1;
    let level = vec![7u8; width as usize * 4];
    let bytes = build_ktx2_dims(Ktx2Dims {
        vk_format: VK_FORMAT_RGBA8_SRGB,
        scheme: 0,
        dfd_model: 0,
        srgb: true,
        dims: (width, 1, 0, 0, 1),
        level: &level,
        uncompressed: level.len() as u64,
        with_sgd: false,
    });
    drop(level);
    let cell = std::cell::RefCell::new(Some(bytes));
    let resolver = |uri: &str, _limit: usize| match uri {
        "big.ktx2" => cell.borrow_mut().take(),
        "geo.bin" => Some(vec![0u8; 36]),
        _ => None,
    };
    let errors = import_images(
        serde_json::json!([{"uri": "big.ktx2", "mimeType": "image/ktx2"}]),
        serde_json::json!([]),
        &resolver,
    )
    .must_err();
    assert!(
        errors.iter().any(|e| e.code == "ASSET_INVALID_IMAGE"
            && e.message.contains("teto de pixels")
            && e.json_pointer.as_deref() == Some("/images/0")),
        "{errors:?}"
    );
}
