//! Fatia 2 da #135: decodificação PNG e sampler materializado.

use std::collections::BTreeMap;

use engine_artifact::ArtifactToolchain;
use engine_assets::{FilterMode, GltfImporter, TextureImage, WrapMode};
use serde_json::{json, Value};

fn importer() -> GltfImporter {
    GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "0.1.0".into(),
            checksum: format!("sha256:{}", "a".repeat(64)),
        },
        "x86_64-unknown-linux-gnu",
    )
}

fn png_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_filter(png::Filter::Adaptive);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .unwrap_or_else(|_| std::process::abort());
        writer
            .write_image_data(&[255, 0, 0, 255, 0, 255, 0, 128])
            .unwrap_or_else(|_| std::process::abort());
        writer.finish().unwrap_or_else(|_| std::process::abort());
    }
    out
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

fn document(image: Value, extra_buffer: &[u8]) -> Vec<u8> {
    let mut buffer = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            buffer.extend_from_slice(&c.to_le_bytes());
        }
    }
    let image_offset = buffer.len();
    buffer.extend_from_slice(extra_buffer);
    let doc = json!({
        "asset": {"version": "2.0"},
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0, "sampler": 0}],
        "images": [image],
        "samplers": [{"magFilter": 9728, "minFilter": 9987, "wrapS": 33071, "wrapT": 33648}],
        "buffers": [{"byteLength": buffer.len(), "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&buffer))}],
        "bufferViews": if extra_buffer.is_empty() {
            json!([{"buffer": 0, "byteOffset": 0, "byteLength": 36}])
        } else {
            json!([
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": image_offset, "byteLength": extra_buffer.len()}
            ])
        },
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0,0.0,0.0], "max": [1.0,1.0,0.0]}]
    });
    serde_json::to_vec(&doc).unwrap_or_default()
}

fn assert_decoded(asset: &engine_assets::ImportedAsset) {
    assert_eq!(asset.textures.len(), 1);
    let texture = &asset.textures[0];
    assert_eq!(texture.sampler.mag_filter, FilterMode::Nearest);
    assert_eq!(texture.sampler.min_filter, FilterMode::Linear);
    assert_eq!(texture.sampler.wrap_s, WrapMode::ClampToEdge);
    assert_eq!(texture.sampler.wrap_t, WrapMode::MirroredRepeat);
    match &texture.image {
        TextureImage::Decoded(image) => {
            assert_eq!((image.width, image.height), (2, 1));
            assert_eq!(image.pixels, vec![255, 0, 0, 255, 0, 255, 0, 128]);
        }
        other => assert!(matches!(other, TextureImage::Decoded(_)), "{other:?}"),
    }
}

#[test]
fn png_externo_data_uri_e_bufferview_decodificam() {
    let png = png_bytes();
    let files = BTreeMap::from([("tex.png".to_string(), png.clone())]);
    let resolver = |uri: &str, _limit: usize| files.get(uri).cloned();
    let asset = importer()
        .import(
            "assets/a.gltf",
            &document(json!({"uri": "tex.png", "mimeType": "image/png"}), &[]),
            &resolver,
        )
        .unwrap_or_else(|_| std::process::abort());
    assert_decoded(&asset);

    let data_uri = format!("data:image/png;base64,{}", base64_encode(&png));
    let asset = importer()
        .import(
            "assets/a.gltf",
            &document(json!({"uri": data_uri, "mimeType": "image/png"}), &[]),
            &|_uri: &str, _limit: usize| None,
        )
        .unwrap_or_else(|_| std::process::abort());
    assert_decoded(&asset);

    let asset = importer()
        .import(
            "assets/a.gltf",
            &document(json!({"bufferView": 1, "mimeType": "image/png"}), &png),
            &|_uri: &str, _limit: usize| None,
        )
        .unwrap_or_else(|_| std::process::abort());
    assert_decoded(&asset);
}

#[test]
fn png_invalido_e_sampler_invalido_reprovam() {
    // Sampler fora dos valores glTF reprova na validação.
    let mut doc: Value = serde_json::from_slice(&document(
        json!({"uri": "tex.png", "mimeType": "image/png"}),
        &[],
    ))
    .unwrap_or_default();
    doc["samplers"][0]["wrapS"] = json!(9999);
    let files = BTreeMap::from([("tex.png".to_string(), png_bytes())]);
    let resolver = |uri: &str, _limit: usize| files.get(uri).cloned();
    let err = importer()
        .import(
            "assets/a.gltf",
            &serde_json::to_vec(&doc).unwrap_or_default(),
            &resolver,
        )
        .err()
        .unwrap_or_default();
    assert!(
        err.iter().any(|d| d.code == "ASSET_INVALID_SAMPLER"),
        "{err:?}"
    );

    let files = BTreeMap::from([("tex.png".to_string(), b"nao-e-png".to_vec())]);
    let resolver = |uri: &str, _limit: usize| files.get(uri).cloned();
    let err = importer()
        .import(
            "assets/a.gltf",
            &document(json!({"uri": "tex.png", "mimeType": "image/png"}), &[]),
            &resolver,
        )
        .err()
        .unwrap_or_default();
    assert!(
        err.iter().any(|d| d.code == "ASSET_INVALID_IMAGE"),
        "{err:?}"
    );

    // JPEG: estado explícito, sem decodificar nem reprovar.
    let files = BTreeMap::from([("tex.jpg".to_string(), vec![0xff, 0xd8, 0xff])]);
    let resolver = |uri: &str, _limit: usize| files.get(uri).cloned();
    let asset = importer()
        .import(
            "assets/a.gltf",
            &document(json!({"uri": "tex.jpg", "mimeType": "image/jpeg"}), &[]),
            &resolver,
        )
        .unwrap_or_else(|_| std::process::abort());
    assert!(matches!(
        &asset.textures[0].image,
        TextureImage::Unsupported { format } if format == "image/jpeg"
    ));
}

fn png_variant(color: png::ColorType, data: &[u8], palette: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 2, 1);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        if let Some(palette) = palette {
            encoder.set_palette(palette.to_vec());
        }
        let mut writer = encoder
            .write_header()
            .unwrap_or_else(|_| std::process::abort());
        writer
            .write_image_data(data)
            .unwrap_or_else(|_| std::process::abort());
        writer.finish().unwrap_or_else(|_| std::process::abort());
    }
    out
}

#[test]
fn png_todas_variantes_normalizam_rgba8() {
    // Grayscale, grayscale-alpha, RGB e indexed são PNG válidos em
    // glTF: todos normalizam para RGBA8, nenhum reprova por canais.
    let cases: Vec<(Vec<u8>, Vec<u8>)> = vec![
        (
            png_variant(png::ColorType::Grayscale, &[64, 192], None),
            vec![64, 64, 64, 255, 192, 192, 192, 255],
        ),
        (
            png_variant(png::ColorType::GrayscaleAlpha, &[64, 128, 192, 255], None),
            vec![64, 64, 64, 128, 192, 192, 192, 255],
        ),
        (
            png_variant(png::ColorType::Rgb, &[255, 0, 0, 0, 255, 0], None),
            vec![255, 0, 0, 255, 0, 255, 0, 255],
        ),
        (
            png_variant(
                png::ColorType::Indexed,
                &[0, 1],
                Some(&[255, 0, 0, 0, 255, 0]),
            ),
            vec![255, 0, 0, 255, 0, 255, 0, 255],
        ),
    ];
    for (png, expected) in cases {
        let files = BTreeMap::from([("tex.png".to_string(), png)]);
        let resolver = |uri: &str, _limit: usize| files.get(uri).cloned();
        let asset = importer()
            .import(
                "assets/a.gltf",
                &document(json!({"uri": "tex.png", "mimeType": "image/png"}), &[]),
                &resolver,
            )
            .unwrap_or_else(|_| std::process::abort());
        match &asset.textures[0].image {
            TextureImage::Decoded(image) => assert_eq!(image.pixels, expected),
            other => assert!(matches!(other, TextureImage::Decoded(_)), "{other:?}"),
        }
    }
}

#[test]
fn tangent_importado_e_invalido_reprova() {
    let make = |w: f32| {
        let mut buffer = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for c in p {
                buffer.extend_from_slice(&c.to_le_bytes());
            }
        }
        for _ in 0..3 {
            for c in [1.0f32, 0.0, 0.0, w] {
                buffer.extend_from_slice(&c.to_le_bytes());
            }
        }
        let doc = json!({
            "asset": {"version": "2.0"},
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TANGENT": 1}}]}],
            "buffers": [{"byteLength": buffer.len(), "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&buffer))}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": 36, "byteLength": 48}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0,0.0,0.0], "max": [1.0,1.0,0.0]},
                {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC4"}
            ]
        });
        serde_json::to_vec(&doc).unwrap_or_default()
    };
    let resolver = |_: &str, _: usize| None;
    let asset = importer()
        .import("assets/a.gltf", &make(-1.0), &resolver)
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(
        asset.meshes[0].primitives[0].tangents,
        Some(vec![[1.0, 0.0, 0.0, -1.0]; 3])
    );
    // glTF 2.0: handedness é exatamente ±1 — 0 e frações reprovam.
    for w in [0.0, 0.5, -0.5] {
        let err = importer()
            .import("assets/a.gltf", &make(w), &resolver)
            .err()
            .unwrap_or_else(|| std::process::abort());
        assert!(
            err.iter().any(|d| d.code == "ASSET_INVALID_GEOMETRY"),
            "w={w}: {err:?}"
        );
    }
    // BYTE/SHORT normalized em TANGENT só são autorizados por
    // KHR_mesh_quantization, extensão não suportada (extensionsRequired
    // reprova): sem ela, TANGENT é somente FLOAT VEC4.
    for (component_type, tangent_bytes) in [
        (
            5120u64,
            [127i8, 0, 0, 127].map(|c| c.to_le_bytes()).concat(),
        ),
        (
            5122u64,
            [32767i16, 0, 0, 32767].map(|c| c.to_le_bytes()).concat(),
        ),
    ] {
        let mut buffer = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for c in p {
                buffer.extend_from_slice(&c.to_le_bytes());
            }
        }
        let tangent_len = tangent_bytes.len() * 3;
        for _ in 0..3 {
            buffer.extend_from_slice(&tangent_bytes);
        }
        let doc = json!({
            "asset": {"version": "2.0"},
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TANGENT": 1}}]}],
            "buffers": [{"byteLength": buffer.len(), "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&buffer))}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": 36, "byteLength": tangent_len}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0,0.0,0.0], "max": [1.0,1.0,0.0]},
                {"bufferView": 1, "componentType": component_type, "count": 3, "type": "VEC4", "normalized": true}
            ]
        });
        let bytes = serde_json::to_vec(&doc).unwrap_or_default();
        let err = importer()
            .import("assets/a.gltf", &bytes, &resolver)
            .err()
            .unwrap_or_else(|| std::process::abort());
        assert!(
            err.iter().any(|d| d.code == "ASSET_INVALID_GEOMETRY"),
            "componentType={component_type}: {err:?}"
        );
    }
}
