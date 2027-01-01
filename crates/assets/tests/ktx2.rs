//! Fatia 2 da #12: contêiner KTX2, distinção armazenamento ×
//! supercompressão × suporte do dispositivo e integração glTF.

use engine_assets::ktx2::{
    DeviceTextureSupport, Ktx2Storage, Ktx2Texture, Supercompression, TranscodeTarget,
    VK_FORMAT_BC7_SRGB, VK_FORMAT_RGBA8_SRGB,
};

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
    let header = 80usize;
    let index = 24usize;
    let dfd_len = 60usize;
    let dfd_offset = header + index;
    let sgd: &[u8] = if with_sgd { &[7u8; 32] } else { &[] };
    let sgd_offset = dfd_offset + dfd_len;
    let level_offset = sgd_offset + sgd.len();
    let mut out = vec![0u8; level_offset + level.len()];
    out[..12].copy_from_slice(&engine_assets::ktx2::KTX2_IDENTIFIER);
    let put32 =
        |out: &mut [u8], at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let put64 =
        |out: &mut [u8], at: usize, v: u64| out[at..at + 8].copy_from_slice(&v.to_le_bytes());
    put32(&mut out, 12, vk_format);
    put32(&mut out, 16, 1); // typeSize
    put32(&mut out, 20, 8); // width
    put32(&mut out, 24, 8); // height
    put32(&mut out, 36, 1); // faces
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
    let uncompressed = match scheme {
        0 => level.len() as u64,
        1 => 0,
        _ => 256,
    };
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
