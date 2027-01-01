//! Caminhos de erro e variantes válidas da importação glTF (fatia 1 da
//! #12): cada mutação do documento válido deve reprovar com o código
//! estruturado esperado, e cada variante válida deve importar.

use engine_artifact::ArtifactToolchain;
use engine_assets::{AlphaMode, AssetCache, GltfImporter};
use serde_json::{json, Value};

fn importer() -> GltfImporter {
    GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "0.1.0".into(),
            checksum: format!("sha256:{}", "b".repeat(64)),
        },
        "x86_64-unknown-linux-gnu",
    )
}

fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut acc: u32 = 0;
        for (index, byte) in chunk.iter().enumerate() {
            acc |= u32::from(*byte) << (16 - 8 * index);
        }
        out.push(ALPHABET[(acc >> 18) as usize & 63] as char);
        out.push(ALPHABET[(acc >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(acc >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[acc as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn triangle_buffer() -> Vec<u8> {
    let mut buffer = Vec::new();
    for position in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for component in position {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
    }
    for _ in 0..3 {
        for component in [0.0f32, 0.0, 1.0] {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
    }
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0]] {
        for component in uv {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
    }
    for index in [0u16, 1, 2] {
        buffer.extend_from_slice(&index.to_le_bytes());
    }
    buffer
}

fn valid_document() -> Value {
    let buffer = triangle_buffer();
    json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
            "indices": 3, "material": 0
        }]}],
        "materials": [{
            "pbrMetallicRoughness": {
                "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                "baseColorTexture": {"index": 0}
            }
        }],
        "textures": [{"source": 0, "sampler": 0}],
        "images": [{"uri": "textures/hero.png"}],
        "samplers": [{}],
        "buffers": [{
            "byteLength": buffer.len(),
            "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&buffer))
        }],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 36},
            {"buffer": 0, "byteOffset": 36, "byteLength": 36},
            {"buffer": 0, "byteOffset": 72, "byteLength": 24},
            {"buffer": 0, "byteOffset": 96, "byteLength": 6}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
             "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR"}
        ]
    })
}

fn resolver(uri: &str, _limit: usize) -> Option<Vec<u8>> {
    match uri {
        "textures/hero.png" => Some(vec![
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207,
            192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ]),
        "hero.bin" => Some(triangle_buffer()),
        _ => None,
    }
}

fn import(document: &Value) -> Result<engine_assets::ImportedAsset, Vec<engine_ir::Diagnostic>> {
    let bytes = serde_json::to_vec(document).unwrap_or_default();
    importer().import("assets/hero.gltf", &bytes, &resolver)
}

fn codes(result: &Result<engine_assets::ImportedAsset, Vec<engine_ir::Diagnostic>>) -> Vec<String> {
    match result {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics.iter().map(|d| d.code.clone()).collect(),
    }
}

#[test]
fn mutated_documents_fail_with_expected_code() {
    type Mutation = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Mutation, &str)> = vec![
        (
            "sem asset.version",
            Box::new(|d| {
                d["asset"] = json!({});
            }),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "minVersion 1.0",
            Box::new(|d| d["asset"]["minVersion"] = json!("1.0")),
            "ASSET_UNSUPPORTED_VERSION",
        ),
        (
            "extensionsRequired nao-string",
            Box::new(|d| d["extensionsRequired"] = json!([42])),
            "ASSET_UNSUPPORTED_EXTENSION",
        ),
        (
            "meshes nao-array",
            Box::new(|d| d["meshes"] = json!({})),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "bufferView buffer quebrado",
            Box::new(|d| d["bufferViews"][0]["buffer"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "bufferView byteLength zero",
            Box::new(|d| d["bufferViews"][0]["byteLength"] = json!(0)),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "bufferView stride invalido",
            Box::new(|d| d["bufferViews"][0]["byteStride"] = json!(7)),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "bufferView stride grande",
            Box::new(|d| d["bufferViews"][0]["byteStride"] = json!(256)),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "accessor bufferView quebrado",
            Box::new(|d| d["accessors"][0]["bufferView"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "accessor componentType invalido",
            Box::new(|d| d["accessors"][1]["componentType"] = json!(9999)),
            "ASSET_INVALID_ACCESSOR",
        ),
        (
            "accessor type invalido",
            Box::new(|d| d["accessors"][1]["type"] = json!("VEC5")),
            "ASSET_INVALID_ACCESSOR",
        ),
        (
            "accessor count zero",
            Box::new(|d| d["accessors"][1]["count"] = json!(0)),
            "ASSET_INVALID_ACCESSOR",
        ),
        (
            "accessor count gigante",
            Box::new(|d| d["accessors"][1]["count"] = json!(99_000_000)),
            "ASSET_LIMIT_EXCEEDED",
        ),
        (
            "accessor float normalized",
            Box::new(|d| d["accessors"][1]["normalized"] = json!(true)),
            "ASSET_INVALID_ACCESSOR",
        ),
        (
            "accessor byteOffset desalinhado",
            Box::new(|d| d["accessors"][0]["byteOffset"] = json!(2)),
            "ASSET_INVALID_ACCESSOR",
        ),
        (
            "primitiva sem POSITION",
            Box::new(|d| {
                if let Some(attrs) = d["meshes"][0]["primitives"][0]["attributes"].as_object_mut() {
                    attrs.remove("POSITION");
                }
            }),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "primitiva sem attributes",
            Box::new(|d| {
                if let Some(prim) = d["meshes"][0]["primitives"][0].as_object_mut() {
                    prim.remove("attributes");
                }
            }),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "malha sem primitivas",
            Box::new(|d| d["meshes"][0]["primitives"] = json!([])),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "indices accessor quebrado",
            Box::new(|d| d["meshes"][0]["primitives"][0]["indices"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "targets accessor quebrado",
            Box::new(|d| {
                d["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION": 9}]);
            }),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "baseColorFactor curto",
            Box::new(|d| {
                d["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"] = json!([1.0, 0.0]);
            }),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "emissiveFactor fora da faixa",
            Box::new(|d| {
                d["materials"][0]["emissiveFactor"] = json!([2.0, 0.0, 0.0]);
            }),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "metallicFactor fora da faixa",
            Box::new(|d| {
                d["materials"][0]["pbrMetallicRoughness"]["metallicFactor"] = json!(-0.5);
            }),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "alphaCutoff negativo",
            Box::new(|d| d["materials"][0]["alphaCutoff"] = json!(-1.0)),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "texCoord negativo",
            Box::new(|d| {
                d["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["texCoord"] =
                    json!(-1);
            }),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "normal scale nao numerico",
            Box::new(|d| {
                d["materials"][0]["normalTexture"] = json!({"index": 0, "scale": "x"});
            }),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "occlusion strength fora da faixa",
            Box::new(|d| {
                d["materials"][0]["occlusionTexture"] = json!({"index": 0, "strength": 2.0});
            }),
            "ASSET_INVALID_MATERIAL",
        ),
        (
            "textura source quebrado",
            Box::new(|d| d["textures"][0]["source"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "textura sampler quebrado",
            Box::new(|d| d["textures"][0]["sampler"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "imagem uri e bufferView",
            Box::new(|d| {
                d["images"][0]["bufferView"] = json!(0);
                d["images"][0]["mimeType"] = json!("image/png");
            }),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "imagem sem uri nem bufferView",
            Box::new(|d| d["images"][0] = json!({})),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "imagem bufferView sem mime",
            Box::new(|d| d["images"][0] = json!({"bufferView": 0})),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "imagem bufferView quebrado",
            Box::new(|d| {
                d["images"][0] = json!({"bufferView": 9, "mimeType": "image/png"});
            }),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "scene quebrada",
            Box::new(|d| d["scene"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "no camera quebrada",
            Box::new(|d| d["nodes"][0]["camera"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "no skin quebrada",
            Box::new(|d| d["nodes"][0]["skin"] = json!(9)),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "no matrix e TRS",
            Box::new(|d| {
                d["nodes"][0]["matrix"] = json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
                d["nodes"][0]["translation"] = json!([0, 0, 0]);
            }),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "no filho quebrado",
            Box::new(|d| d["nodes"][0]["children"] = json!([9])),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "skin joints quebrados",
            Box::new(|d| {
                d["skins"] = json!([{"joints": [9], "skeleton": 9, "inverseBindMatrices": 9}]);
            }),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "animacao referencias quebradas",
            Box::new(|d| {
                d["animations"] = json!([{
                    "channels": [{"sampler": 9, "target": {"node": 9, "path": "translation"}}],
                    "samplers": [{"input": 9, "output": 9}]
                }]);
            }),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            "POSITION nao VEC3 float",
            Box::new(|d| d["accessors"][0]["type"] = json!("VEC2")),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "POSITION sem min/max",
            Box::new(|d| {
                if let Some(acc) = d["accessors"][0].as_object_mut() {
                    acc.remove("min");
                }
            }),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "POSITION min nao numerico",
            Box::new(|d| {
                d["accessors"][0]["min"] = json!(["x", 0.0, 0.0]);
            }),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "POSITION fora do min/max",
            Box::new(|d| {
                d["accessors"][0]["max"] = json!([0.5, 1.0, 0.0]);
            }),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "NORMAL contagem diferente",
            Box::new(|d| d["accessors"][1]["count"] = json!(2)),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "TEXCOORD contagem diferente",
            Box::new(|d| d["accessors"][2]["count"] = json!(2)),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "indices nao SCALAR",
            Box::new(|d| d["accessors"][3]["type"] = json!("VEC2")),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "indices float",
            Box::new(|d| d["accessors"][3]["componentType"] = json!(5126)),
            "ASSET_INVALID_GEOMETRY",
        ),
        (
            "buffer byteLength maior que resolvido",
            Box::new(|d| {
                d["buffers"][0]["byteLength"] = json!(10_000);
            }),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "buffer sem byteLength",
            Box::new(|d| {
                if let Some(buffer) = d["buffers"][0].as_object_mut() {
                    buffer.remove("byteLength");
                }
            }),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "buffer sem uri fora de GLB",
            Box::new(|d| {
                if let Some(buffer) = d["buffers"][0].as_object_mut() {
                    buffer.remove("uri");
                }
            }),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "segundo buffer sem uri",
            Box::new(|d| {
                if let Some(b) = d["buffers"].as_array_mut() {
                    b.push(json!({"byteLength": 4}));
                }
            }),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "data uri sem base64",
            Box::new(|d| {
                d["buffers"][0]["uri"] = json!("data:text/plain,ola");
            }),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "data uri base64 invalido",
            Box::new(|d| {
                d["buffers"][0]["uri"] = json!("data:application/octet-stream;base64,@@@=");
            }),
            "ASSET_INVALID_BUFFER",
        ),
        (
            "imagem data uri invalida",
            Box::new(|d| {
                d["images"][0]["uri"] = json!("data:image/png;base64,@@@=");
            }),
            "ASSET_INVALID_DOCUMENT",
        ),
        (
            "imagem externa ausente",
            Box::new(|d| {
                d["images"][0]["uri"] = json!("textures/ausente.png");
            }),
            "ASSET_MISSING_DEPENDENCY",
        ),
        (
            "imagem uri absoluta",
            Box::new(|d| {
                d["images"][0]["uri"] = json!("/etc/passwd");
            }),
            "ASSET_INVALID_URI",
        ),
        (
            "buffer uri com esquema",
            Box::new(|d| {
                d["buffers"][0]["uri"] = json!("https://exemplo.com/hero.bin");
            }),
            "ASSET_INVALID_URI",
        ),
    ];
    for (name, mutate, expected) in cases {
        let mut document = valid_document();
        mutate(&mut document);
        let result = import(&document);
        assert!(result.is_err(), "caso '{name}' deveria reprovar");
        assert!(
            codes(&result).iter().any(|code| code == expected),
            "caso '{name}': esperado {expected}, obtidos {:?}",
            codes(&result)
        );
    }
}

#[test]
fn malformed_containers_fail_with_parse_diagnostic() {
    let no_deps = |_: &str, _: usize| -> Option<Vec<u8>> { None };
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("json invalido", b"{quebrado".to_vec(), "ASSET_PARSE_ERROR"),
        ("json nao-objeto", b"[1,2,3]".to_vec(), "ASSET_PARSE_ERROR"),
        (
            "glb truncado",
            b"glTF\x02\x00".to_vec(),
            "ASSET_PARSE_ERROR",
        ),
        (
            "glb versao 1",
            {
                let mut glb = b"glTF".to_vec();
                glb.extend_from_slice(&1u32.to_le_bytes());
                glb.extend_from_slice(&12u32.to_le_bytes());
                glb
            },
            "ASSET_UNSUPPORTED_VERSION",
        ),
        (
            "glb comprimento divergente",
            {
                let mut glb = b"glTF".to_vec();
                glb.extend_from_slice(&2u32.to_le_bytes());
                glb.extend_from_slice(&999u32.to_le_bytes());
                glb
            },
            "ASSET_PARSE_ERROR",
        ),
        (
            "glb sem chunk json",
            {
                let mut glb = b"glTF".to_vec();
                glb.extend_from_slice(&2u32.to_le_bytes());
                glb.extend_from_slice(&12u32.to_le_bytes());
                glb
            },
            "ASSET_PARSE_ERROR",
        ),
        (
            "glb primeiro chunk nao-json",
            {
                let mut glb = b"glTF".to_vec();
                glb.extend_from_slice(&2u32.to_le_bytes());
                glb.extend_from_slice(&24u32.to_le_bytes());
                glb.extend_from_slice(&4u32.to_le_bytes());
                glb.extend_from_slice(b"BIN\0");
                glb.extend_from_slice(&[0, 0, 0, 0]);
                glb
            },
            "ASSET_PARSE_ERROR",
        ),
        (
            "glb chunk excede arquivo",
            {
                let mut glb = b"glTF".to_vec();
                glb.extend_from_slice(&2u32.to_le_bytes());
                glb.extend_from_slice(&20u32.to_le_bytes());
                glb.extend_from_slice(&100u32.to_le_bytes());
                glb.extend_from_slice(b"JSON");
                glb
            },
            "ASSET_PARSE_ERROR",
        ),
    ];
    for (name, bytes, expected) in cases {
        let result = importer().import("assets/hero.glb", &bytes, &no_deps);
        assert!(result.is_err(), "caso '{name}' deveria reprovar");
        assert!(
            codes(&result).iter().any(|code| code == expected),
            "caso '{name}': esperado {expected}, obtidos {:?}",
            codes(&result)
        );
    }
}

#[test]
fn valid_variants_import_with_defaults() {
    // Sem material/normal/UV/índices: defaults e sequência implícita.
    let mut document = valid_document();
    document["meshes"][0]["primitives"][0] = json!({"attributes": {"POSITION": 0}});
    if let Some(root) = document.as_object_mut() {
        root.remove("materials");
        root.remove("textures");
        root.remove("images");
        root.remove("samplers");
    }
    let result = import(&document);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    let primitive = &asset.meshes[0].primitives[0];
    assert_eq!(primitive.indices, vec![0, 1, 2]);
    assert!(primitive.normals.is_none() && primitive.tex_coords.is_none());
    assert!(asset.materials.is_empty());

    // Material vazio: todos os defaults do glTF.
    let mut document = valid_document();
    document["materials"][0] = json!({});
    let result = import(&document);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    let material = &asset.materials[0];
    assert_eq!(material.base_color_factor, [1.0, 1.0, 1.0, 1.0]);
    assert_eq!(material.metallic_factor, 1.0);
    assert_eq!(material.roughness_factor, 1.0);
    assert_eq!(material.alpha_mode, AlphaMode::Opaque);
    assert_eq!(material.alpha_cutoff, 0.5);

    // Todos os slots de textura + BLEND.
    let mut document = valid_document();
    document["materials"][0] = json!({
        "pbrMetallicRoughness": {
            "baseColorTexture": {"index": 0, "texCoord": 1},
            "metallicRoughnessTexture": {"index": 0}
        },
        "normalTexture": {"index": 0, "scale": 2.0},
        "occlusionTexture": {"index": 0, "strength": 0.5},
        "emissiveTexture": {"index": 0},
        "alphaMode": "BLEND"
    });
    let result = import(&document);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    let material = &asset.materials[0];
    assert_eq!(material.alpha_mode, AlphaMode::Blend);
    assert_eq!(material.base_color_texture.map(|t| t.tex_coord), Some(1));
    assert_eq!(material.normal_texture.and_then(|t| t.scale), Some(2.0));
    assert_eq!(
        material.occlusion_texture.and_then(|t| t.strength),
        Some(0.5)
    );
    assert!(material.metallic_roughness_texture.is_some());
    assert!(material.emissive_texture.is_some());

    // URI percent-codificada resolve pelo caminho decodificado.
    let mut document = valid_document();
    document["images"][0]["uri"] = json!("textures/hero%2Epng");
    let result = import(&document);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    assert_eq!(asset.dependencies[0].uri, "textures/hero.png");

    // Skin/animação/câmera com referências válidas importam (dados fora).
    let mut document = valid_document();
    document["cameras"] = json!([{"type": "perspective"}]);
    document["nodes"] = json!([{"mesh": 0, "camera": 0, "skin": 0}]);
    document["skins"] = json!([{"joints": [0], "skeleton": 0, "inverseBindMatrices": 3}]);
    document["animations"] = json!([{
        "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}],
        "samplers": [{"input": 3, "output": 0}]
    }]);
    let result = import(&document);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn interleaved_and_normalized_accessors_decode() {
    // Posições e UVs interleaved com stride; UV ubyte normalizado;
    // índices uint; normais i16 normalizadas.
    let mut buffer = Vec::new();
    // interleaved: posição VEC3 f32 (12) + uv VEC2 u8 (2) + padding (2) = 16
    for (position, uv) in [
        ([0.0f32, 0.0, 0.0], [0u8, 0]),
        ([1.0, 0.0, 0.0], [255, 0]),
        ([0.0, 1.0, 0.0], [0, 255]),
    ] {
        for component in position {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
        buffer.extend_from_slice(&uv);
        buffer.extend_from_slice(&[0, 0]);
    }
    let normals_offset = buffer.len();
    for _ in 0..3 {
        for component in [0i16, 0, 32767] {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
    }
    let indices_offset = buffer.len();
    for index in [0u32, 1, 2] {
        buffer.extend_from_slice(&index.to_le_bytes());
    }
    let document = json!({
        "asset": {"version": "2.0"},
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0, "TEXCOORD_0": 1, "NORMAL": 2},
            "indices": 3
        }]}],
        "buffers": [{
            "byteLength": buffer.len(),
            "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&buffer))
        }],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48, "byteStride": 16},
            {"buffer": 0, "byteOffset": normals_offset, "byteLength": 18},
            {"buffer": 0, "byteOffset": indices_offset, "byteLength": 12}
        ],
        "accessors": [
            {"bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": 3,
             "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 0, "byteOffset": 12, "componentType": 5121, "count": 3,
             "type": "VEC2", "normalized": true},
            {"bufferView": 1, "componentType": 5122, "count": 3, "type": "VEC3",
             "normalized": true},
            {"bufferView": 2, "componentType": 5125, "count": 3, "type": "SCALAR"}
        ]
    });
    let result = import(&document);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    let primitive = &asset.meshes[0].primitives[0];
    assert_eq!(primitive.positions[1], [1.0, 0.0, 0.0]);
    assert_eq!(
        primitive.tex_coords.as_deref(),
        Some(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]][..])
    );
    assert_eq!(
        primitive.normals.as_deref(),
        Some(&[[0.0, 0.0, 1.0]; 3][..])
    );
    assert_eq!(primitive.indices, vec![0, 1, 2]);
}

#[test]
fn provenance_and_identity_errors_are_structured() {
    let bytes = serde_json::to_vec(&valid_document()).unwrap_or_default();
    // Caminho da fonte inseguro reprova pela identidade #49.
    let result = importer().import("../hero.gltf", &bytes, &resolver);
    assert!(result.is_err());
    assert!(
        codes(&result).iter().any(|c| c == "ARTIFACT_INVALID_PATH"),
        "{result:?}"
    );
    // Checksum de toolchain inválido idem.
    let bad_toolchain = GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "0.1.0".into(),
            checksum: "md5:abc".into(),
        },
        "x86_64-unknown-linux-gnu",
    );
    let result = bad_toolchain.import("assets/hero.gltf", &bytes, &resolver);
    assert!(result.is_err());
    assert!(
        codes(&result)
            .iter()
            .any(|c| c == "ARTIFACT_INVALID_DIGEST"),
        "{result:?}"
    );
}

#[test]
fn cache_miss_does_not_store_failures() {
    let mut document = valid_document();
    document["meshes"][0]["primitives"][0]["material"] = json!(9);
    let bytes = serde_json::to_vec(&document).unwrap_or_default();
    let mut cache = AssetCache::new();
    let importer = importer();
    assert!(cache
        .import_cached(&importer, "assets/hero.gltf", &bytes, &resolver)
        .is_err());
    assert_eq!(cache.stats().entries, 0);
    // Corrigido, importa e entra no cache.
    let bytes = serde_json::to_vec(&valid_document()).unwrap_or_default();
    let ok = cache.import_cached(&importer, "assets/hero.gltf", &bytes, &resolver);
    assert!(ok.is_ok(), "{ok:?}");
    assert_eq!(cache.stats().entries, 1);
}

#[test]
fn duplicate_dependency_with_different_content_fails() {
    // Mesma URI como buffer (truncado em byteLength) e imagem (inteiro):
    // conteúdos usados diferentes para a mesma URI reprovam.
    let mut document = valid_document();
    document["buffers"][0] = json!({"byteLength": 4, "uri": "hero.bin"});
    document["images"][0]["uri"] = json!("hero.bin");
    let result = import(&document);
    assert!(result.is_err());
    assert!(
        codes(&result).iter().any(|c| c == "ASSET_INVALID_DOCUMENT"),
        "{result:?}"
    );
}

#[test]
fn normalized_indices_are_rejected() {
    // B1: indices normalized converteria 1 -> 1/65535 em f32 e o índice
    // truncado viraria 0 silenciosamente; a especificação proíbe.
    let mut document = valid_document();
    document["accessors"][3]["normalized"] = json!(true);
    let result = import(&document);
    assert!(result.is_err(), "{result:?}");
    assert!(
        codes(&result).iter().any(|c| c == "ASSET_INVALID_GEOMETRY"),
        "{result:?}"
    );
}

#[test]
fn normal_and_texcoord_component_types_are_validated() {
    // B2: NORMAL só float ou byte/short normalized; TEXCOORD_0 só float
    // ou ubyte/ushort normalized (glTF 2.0). Qualquer outra combinação
    // reprova em vez de decodificar valores sem sentido.
    let cases: Vec<(&str, usize, u64, bool)> = vec![
        ("NORMAL ubyte normalized", 1, 5121, true),
        ("NORMAL ushort normalized", 1, 5123, true),
        ("NORMAL byte sem normalized", 1, 5120, false),
        ("NORMAL short sem normalized", 1, 5122, false),
        ("NORMAL uint", 1, 5125, false),
        ("TEXCOORD byte normalized", 2, 5120, true),
        ("TEXCOORD short normalized", 2, 5122, true),
        ("TEXCOORD ubyte sem normalized", 2, 5121, false),
        ("TEXCOORD ushort sem normalized", 2, 5123, false),
        ("TEXCOORD uint", 2, 5125, false),
    ];
    for (name, accessor, component_type, normalized) in cases {
        let mut document = valid_document();
        document["accessors"][accessor]["componentType"] = json!(component_type);
        document["accessors"][accessor]["normalized"] = json!(normalized);
        let result = import(&document);
        assert!(result.is_err(), "{name} deveria reprovar: {result:?}");
        assert!(
            codes(&result).iter().any(|c| c == "ASSET_INVALID_GEOMETRY"),
            "{name}: {result:?}"
        );
    }
}

#[test]
fn declared_buffer_bytes_over_limit_are_not_resolved() {
    // B3: o teto de memória é incremental — buffer cujo byteLength
    // declarado já estoura o orçamento nem é resolvido (zero alocação
    // via resolver), e dependências seguintes não são resolvidas.
    use std::cell::Cell;
    let mut document = valid_document();
    document["buffers"] = json!([
        {"byteLength": engine_assets::MAX_BUFFER_BYTES_TOTAL as u64 + 1, "uri": "big.bin"},
        {"byteLength": 4, "uri": "hero.bin"}
    ]);
    let bytes = serde_json::to_vec(&document).unwrap_or_default();
    let calls = Cell::new(0usize);
    let counting = |_uri: &str, _limit: usize| {
        calls.set(calls.get() + 1);
        Some(vec![0u8; 4])
    };
    let result = importer().import("assets/hero.gltf", &bytes, &counting);
    assert!(result.is_err(), "{result:?}");
    assert!(
        codes(&result).iter().any(|c| c == "ASSET_LIMIT_EXCEEDED"),
        "{result:?}"
    );
    assert_eq!(calls.get(), 0, "resolver não pode ser chamado além do teto");
}
