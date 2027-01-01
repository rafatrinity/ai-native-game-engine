//! Testes de integração da fatia 1 da issue #12: importação glTF 2.0
//! simples, validação de referências com diagnóstico estruturado e cache
//! SHA-256 (mesmo conteúdo ⇒ mesmo hash/cache hit).

use std::cell::Cell;
use std::collections::BTreeMap;

use engine_artifact::ArtifactToolchain;
use engine_assets::{AlphaMode, AssetCache, GltfImporter};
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

/// Buffer binário do triângulo: posições (3×VEC3 f32), normais (3×VEC3 f32),
/// UVs (3×VEC2 f32) e índices (3×u16), nessa ordem.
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

/// Documento glTF válido com buffer em data URI e material PBR com textura
/// externa (`textures/hero.png`, resolvida pelo chamador).
fn triangle_document() -> Value {
    let buffer = triangle_buffer();
    json!({
        "asset": {"version": "2.0", "generator": "teste"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "triangulo"}],
        "meshes": [{
            "name": "tri",
            "primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
                "indices": 3,
                "material": 0
            }]
        }],
        "materials": [{
            "name": "hero",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.8, 0.2, 0.1, 1.0],
                "metallicFactor": 0.25,
                "roughnessFactor": 0.6,
                "baseColorTexture": {"index": 0}
            },
            "emissiveFactor": [0.0, 0.0, 0.0],
            "alphaMode": "MASK",
            "alphaCutoff": 0.4,
            "doubleSided": true
        }],
        "textures": [{"source": 0, "sampler": 0}],
        "images": [{"uri": "textures/hero.png", "mimeType": "image/png"}],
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

fn document_bytes(document: &Value) -> Vec<u8> {
    serde_json::to_vec(document).unwrap_or_default()
}

fn resolver_with(files: BTreeMap<String, Vec<u8>>) -> impl Fn(&str, usize) -> Option<Vec<u8>> {
    move |uri: &str, _limit: usize| files.get(uri).cloned()
}

fn hero_resolver() -> impl Fn(&str, usize) -> Option<Vec<u8>> {
    resolver_with(BTreeMap::from([(
        "textures/hero.png".to_string(),
        vec![
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207,
            192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ],
    )]))
}

#[test]
fn imports_geometry_and_pbr_material_with_provenance() {
    let bytes = document_bytes(&triangle_document());
    let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(result.is_ok(), "importação deveria passar: {result:?}");
    let Ok(asset) = result else { return };

    assert_eq!(asset.meshes.len(), 1);
    let primitive = &asset.meshes[0].primitives[0];
    assert_eq!(
        primitive.positions,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
    );
    assert_eq!(
        primitive.normals.as_deref(),
        Some(&[[0.0, 0.0, 1.0]; 3][..])
    );
    assert_eq!(
        primitive.tex_coords.as_deref(),
        Some(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]][..])
    );
    assert_eq!(primitive.indices, vec![0, 1, 2]);
    assert_eq!(primitive.material, Some(0));

    assert_eq!(asset.materials.len(), 1);
    let material = &asset.materials[0];
    assert_eq!(material.base_color_factor, [0.8, 0.2, 0.1, 1.0]);
    assert_eq!(material.metallic_factor, 0.25);
    assert_eq!(material.roughness_factor, 0.6);
    assert_eq!(material.alpha_mode, AlphaMode::Mask);
    assert_eq!(material.alpha_cutoff, 0.4);
    assert!(material.double_sided);
    assert_eq!(
        material.base_color_texture.map(|t| t.texture),
        Some(0),
        "textura referenciada e validada, sem decodificar a imagem"
    );

    // Dependência externa resolvida e endereçada; proveniência #49 válida.
    assert_eq!(asset.dependencies.len(), 1);
    assert_eq!(asset.dependencies[0].uri, "textures/hero.png");
    assert!(asset.dependencies[0].sha256.starts_with("sha256:"));
    assert!(asset.provenance.validate().is_ok());
    assert_eq!(asset.provenance.identity.source.path, "assets/hero.gltf");
    assert_eq!(asset.provenance.identity.includes.len(), 1);
    assert!(asset.content_hash.starts_with("sha256:"));
    assert_eq!(asset.content_hash.len(), 7 + 64);
}

#[test]
fn same_content_same_hash_and_cache_hit() {
    let bytes = document_bytes(&triangle_document());
    let importer = importer();
    let resolver = hero_resolver();
    let mut cache = AssetCache::new();

    let first = cache.import_cached(&importer, "assets/hero.gltf", &bytes, &resolver);
    assert!(first.is_ok(), "{first:?}");
    let Ok(first) = first else { return };
    assert!(!first.cache_hit, "primeira importação é miss");

    let second = cache.import_cached(&importer, "assets/hero.gltf", &bytes, &resolver);
    assert!(second.is_ok(), "{second:?}");
    let Ok(second) = second else { return };
    assert!(second.cache_hit, "mesmo conteúdo ⇒ cache hit");
    assert_eq!(first.asset.content_hash, second.asset.content_hash);
    assert_eq!(
        first.asset.provenance.artifact_hash,
        second.asset.provenance.artifact_hash
    );
    assert_eq!(first.asset, second.asset);
    let stats = cache.stats();
    assert_eq!((stats.hits, stats.misses, stats.entries), (1, 1, 1));

    // Mesmo conteúdo em outro caminho: content_hash igual (endereço por
    // conteúdo), artifact_hash diferente (identidade #49 inclui o caminho).
    let moved = cache.import_cached(&importer, "assets/outro/hero.gltf", &bytes, &resolver);
    assert!(moved.is_ok(), "{moved:?}");
    let Ok(moved) = moved else { return };
    assert!(!moved.cache_hit);
    assert_eq!(moved.asset.content_hash, first.asset.content_hash);
    assert_ne!(
        moved.asset.provenance.artifact_hash,
        first.asset.provenance.artifact_hash
    );

    // Dependência alterada muda o conteúdo: miss e hashes novos.
    let changed_resolver = resolver_with(BTreeMap::from([(
        "textures/hero.png".to_string(),
        vec![
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 96, 248,
            207, 240, 31, 0, 4, 1, 1, 255, 113, 235, 71, 229, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
            96, 130,
        ],
    )]));
    let changed = cache.import_cached(&importer, "assets/hero.gltf", &bytes, &changed_resolver);
    assert!(changed.is_ok(), "{changed:?}");
    let Ok(changed) = changed else { return };
    assert!(!changed.cache_hit, "dependência mudou ⇒ invalida");
    assert_ne!(changed.asset.content_hash, first.asset.content_hash);
    assert_ne!(
        changed.asset.provenance.artifact_hash,
        first.asset.provenance.artifact_hash
    );
    assert_eq!(cache.stats().entries, 3);
}

#[test]
fn external_buffer_dependency_is_resolved_and_hashed() {
    let mut document = triangle_document();
    let buffer = triangle_buffer();
    document["buffers"][0] = json!({"byteLength": buffer.len(), "uri": "hero.bin"});
    let bytes = document_bytes(&document);
    let resolver = resolver_with(BTreeMap::from([
        ("hero.bin".to_string(), buffer),
        (
            "textures/hero.png".to_string(),
            vec![
                137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0,
                1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248,
                207, 192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68,
                174, 66, 96, 130,
            ],
        ),
    ]));
    let result = importer().import("assets/hero.gltf", &bytes, &resolver);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    let uris: Vec<&str> = asset
        .dependencies
        .iter()
        .map(|dep| dep.uri.as_str())
        .collect();
    assert_eq!(uris, vec!["hero.bin", "textures/hero.png"]);
    assert_eq!(asset.meshes[0].primitives[0].indices, vec![0, 1, 2]);

    // Sem o .bin, a referência quebrada reprova com diagnóstico estruturado.
    let missing = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(missing.is_err());
    let Err(diagnostics) = missing else { return };
    assert!(
        diagnostics.iter().any(|d| {
            d.code == "ASSET_MISSING_DEPENDENCY"
                && d.json_pointer.as_deref() == Some("/buffers/0/uri")
                && d.file.as_deref() == Some("assets/hero.gltf")
                && d.suggestion.is_some()
        }),
        "{diagnostics:?}"
    );
}

#[test]
fn glb_container_imports_binary_chunk() {
    let mut document = triangle_document();
    let buffer = triangle_buffer();
    document["buffers"][0] = json!({"byteLength": buffer.len()});
    if let Some(pbr) = document["materials"][0]["pbrMetallicRoughness"].as_object_mut() {
        pbr.remove("baseColorTexture");
    }
    if let Some(root) = document.as_object_mut() {
        root.remove("textures");
        root.remove("images");
        root.remove("samplers");
    }
    let mut json_bytes = document_bytes(&document);
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = buffer;
    while bin_bytes.len() % 4 != 0 {
        bin_bytes.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
    let mut glb = Vec::new();
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&bin_bytes);

    let no_deps = |_: &str, _: usize| -> Option<Vec<u8>> { None };
    let result = importer().import("assets/hero.glb", &glb, &no_deps);
    assert!(result.is_ok(), "{result:?}");
    let Ok(asset) = result else { return };
    assert_eq!(asset.meshes[0].primitives[0].positions.len(), 3);
    assert!(asset.dependencies.is_empty());
}

#[test]
fn broken_references_fail_with_structured_diagnostics() {
    let mut document = triangle_document();
    document["meshes"][0]["primitives"][0]["material"] = json!(7);
    document["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] = json!(42);
    document["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"] = json!(3);
    document["nodes"][0]["mesh"] = json!(9);
    document["scenes"][0]["nodes"] = json!([5]);
    let bytes = document_bytes(&document);
    let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(result.is_err());
    let Err(diagnostics) = result else { return };
    let pointers: Vec<&str> = diagnostics
        .iter()
        .filter_map(|d| d.json_pointer.as_deref())
        .collect();
    for expected in [
        "/meshes/0/primitives/0/material",
        "/meshes/0/primitives/0/attributes/NORMAL",
        "/materials/0/pbrMetallicRoughness/baseColorTexture/index",
        "/nodes/0/mesh",
        "/scenes/0/nodes/0",
    ] {
        assert!(
            pointers.contains(&expected),
            "diagnóstico ausente para {expected}: {diagnostics:?}"
        );
    }
    assert!(
        diagnostics
            .iter()
            .all(|d| d.code == "ASSET_INVALID_REFERENCE" && d.suggestion.is_some()),
        "{diagnostics:?}"
    );
    // Ordenação determinística por pointer.
    let mut sorted = pointers.clone();
    sorted.sort_unstable();
    assert_eq!(pointers, sorted);
}

#[test]
fn invalid_content_is_rejected_not_silently_ignored() {
    let cases: Vec<(Value, &str)> = {
        let mut cases: Vec<(Value, &str)> = Vec::new();
        let mut doc = triangle_document();
        doc["asset"]["version"] = json!("1.0");
        cases.push((doc, "ASSET_UNSUPPORTED_VERSION"));
        let mut doc = triangle_document();
        doc["extensionsRequired"] = json!(["KHR_texture_basisu"]);
        cases.push((doc, "ASSET_UNSUPPORTED_EXTENSION"));
        let mut doc = triangle_document();
        doc["meshes"][0]["primitives"][0]["mode"] = json!(1);
        cases.push((doc, "ASSET_UNSUPPORTED_FEATURE"));
        let mut doc = triangle_document();
        doc["accessors"][0]["sparse"] = json!({"count": 1, "indices": {}, "values": {}});
        cases.push((doc, "ASSET_UNSUPPORTED_FEATURE"));
        let mut doc = triangle_document();
        doc["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"] = json!(1.5);
        cases.push((doc, "ASSET_INVALID_MATERIAL"));
        let mut doc = triangle_document();
        doc["materials"][0]["alphaMode"] = json!("TRANSPARENT");
        cases.push((doc, "ASSET_INVALID_MATERIAL"));
        let mut doc = triangle_document();
        doc["bufferViews"][0]["byteLength"] = json!(10_000);
        cases.push((doc, "ASSET_INVALID_BUFFER"));
        let mut doc = triangle_document();
        doc["nodes"] = json!([{"children": [1]}, {"children": [0]}]);
        cases.push((doc, "ASSET_INVALID_DOCUMENT"));
        let mut doc = triangle_document();
        if let Some(root) = doc.as_object_mut() {
            root.remove("meshes");
        }
        cases.push((doc, "ASSET_NO_GEOMETRY"));
        cases
    };
    for (document, code) in cases {
        let bytes = document_bytes(&document);
        let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
        assert!(result.is_err(), "esperado erro {code}");
        let Err(diagnostics) = result else { continue };
        assert!(
            diagnostics.iter().any(|d| d.code == code),
            "esperado {code}: {diagnostics:?}"
        );
    }
}

#[test]
fn geometry_out_of_range_and_bad_uri_are_rejected() {
    // Índice apontando para vértice inexistente.
    let mut document = triangle_document();
    let mut buffer = triangle_buffer();
    let last = buffer.len() - 2;
    buffer[last..].copy_from_slice(&9u16.to_le_bytes());
    document["buffers"][0]["uri"] = json!(format!(
        "data:application/octet-stream;base64,{}",
        base64_encode(&buffer)
    ));
    let bytes = document_bytes(&document);
    let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(result.is_err());
    let Err(diagnostics) = result else { return };
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "ASSET_INVALID_REFERENCE"),
        "{diagnostics:?}"
    );

    // URI com travessia de diretório nunca chega ao resolver.
    let mut document = triangle_document();
    document["images"][0]["uri"] = json!("../segredo.png");
    let bytes = document_bytes(&document);
    let calls = Cell::new(0u32);
    let counting = |_: &str, _: usize| -> Option<Vec<u8>> {
        calls.set(calls.get() + 1);
        Some(b"X".to_vec())
    };
    let result = importer().import("assets/hero.gltf", &bytes, &counting);
    assert!(result.is_err());
    let Err(diagnostics) = result else { return };
    assert!(
        diagnostics.iter().any(|d| d.code == "ASSET_INVALID_URI"),
        "{diagnostics:?}"
    );
    assert_eq!(calls.get(), 0, "URI inválida não pode ser resolvida");
}

#[test]
fn declared_external_uris_lists_dependencies() {
    let bytes = document_bytes(&triangle_document());
    let result = engine_assets::declared_external_uris(&bytes);
    assert!(result.is_ok(), "{result:?}");
    let Ok(uris) = result else { return };
    assert_eq!(
        uris.into_iter().collect::<Vec<_>>(),
        vec!["textures/hero.png".to_string()]
    );
}

#[test]
fn declared_external_uris_invalid_uri_fails_closed() {
    // URI externa inválida nunca some do conjunto em silêncio:
    // reprova com ASSET_INVALID_URI e pointer da declaração.
    for (mutate, pointer) in [
        ("../segredo.png", "/images/0/uri"),
        ("https://exemplo.com/hero.png", "/images/0/uri"),
        ("", "/images/0/uri"),
    ] {
        let mut document = triangle_document();
        document["images"][0]["uri"] = json!(mutate);
        let bytes = document_bytes(&document);
        let result = engine_assets::declared_external_uris(&bytes);
        assert!(
            result.is_err(),
            "URI {mutate:?} deveria reprovar: {result:?}"
        );
        let Err(diagnostics) = &result else { return };
        assert!(
            diagnostics.iter().any(
                |d| d.code == "ASSET_INVALID_URI" && d.json_pointer.as_deref() == Some(pointer)
            ),
            "{diagnostics:?}"
        );
    }
    // URI presente mas não-string também reprova.
    let mut document = triangle_document();
    document["images"][0]["uri"] = json!(42);
    let bytes = document_bytes(&document);
    assert!(engine_assets::declared_external_uris(&bytes).is_err());
}

#[test]
fn nodes_trs_matrix_e_cena_default_importados() {
    let mut document = triangle_document();
    document["nodes"] = json!([
        {"name": "pai", "translation": [1.0, 2.0, 3.0], "children": [1]},
        {"mesh": 0, "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0.5,0,0,1]}
    ]);
    let bytes = document_bytes(&document);
    let asset = importer()
        .import("assets/hero.gltf", &bytes, &hero_resolver())
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.scene_roots, vec![0]);
    assert_eq!(asset.nodes.len(), 2);
    assert_eq!(asset.nodes[0].transform[0][3], 1.0);
    assert_eq!(asset.nodes[1].mesh, Some(0));
    assert_eq!(asset.nodes[1].transform[0][3], 0.5);
    // Pai duplicado e transform inválido reprovam.
    for mutate in [
        json!([{"children":[2]},{"children":[2]},{"mesh":0}]),
        json!([{"mesh":0,"scale":[0.0,1.0,1.0]}]),
        json!([{"mesh":0,"rotation":[0.0,0.0,0.0,0.0]}]),
    ] {
        let mut document = triangle_document();
        document["nodes"] = mutate;
        let bytes = document_bytes(&document);
        assert!(importer()
            .import("assets/hero.gltf", &bytes, &hero_resolver())
            .is_err());
    }
}

#[test]
fn raiz_pode_ser_reutilizada_em_cenas_distintas_e_ciclo_desconectado_reprova() {
    let mut document = triangle_document();
    document["nodes"] = json!([{"mesh": 0}]);
    document["scenes"] = json!([
        {"nodes": [0]},
        {"nodes": [0]}
    ]);
    document["scene"] = json!(0);
    let bytes = document_bytes(&document);
    let imported = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(
        imported.is_ok(),
        "raiz compartilhada entre cenas é válida: {imported:?}"
    );
    let Ok(asset) = imported else { return };
    assert_eq!(asset.scene_roots, vec![0]);

    // O componente cíclico não é alcançável pela cena default, mas
    // continua sendo estruturalmente inválido no documento glTF inteiro.
    document["nodes"] = json!([
        {"mesh": 0},
        {"children": [2]},
        {"children": [1]}
    ]);
    let bytes = document_bytes(&document);
    assert!(importer()
        .import("assets/hero.gltf", &bytes, &hero_resolver())
        .is_err());
}

#[test]
fn node_com_matrix_e_trs_juntos_reprova() {
    let matrix = json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    for extra in [
        json!({"translation": [1.0, 0.0, 0.0]}),
        json!({"rotation": [0.0, 0.0, 0.0, 1.0]}),
        json!({"scale": [2.0, 1.0, 1.0]}),
    ] {
        let mut node = json!({"mesh": 0, "matrix": matrix});
        node.as_object_mut()
            .unwrap_or_else(|| std::process::abort())
            .extend(
                extra
                    .as_object()
                    .unwrap_or_else(|| std::process::abort())
                    .clone(),
            );
        let mut document = triangle_document();
        document["nodes"] = json!([node]);
        let bytes = document_bytes(&document);
        let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
        let Err(diagnostics) = result else {
            std::process::abort()
        };
        assert!(
            format!("{diagnostics:?}").contains("matrix e TRS"),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn scene_default_usa_primeira_e_scene_presente_exige_indice_valido() {
    let mut document = triangle_document();
    document["nodes"] = json!([{"mesh": 0}, {"mesh": 0}]);
    document["scenes"] = json!([
        {"nodes": [0]},
        {"nodes": [1]}
    ]);
    // Campo ausente: a primeira cena é o default glTF.
    document
        .as_object_mut()
        .unwrap_or_else(|| std::process::abort())
        .remove("scene");
    let bytes = document_bytes(&document);
    let imported = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(
        imported.is_ok(),
        "default ausente deveria selecionar scenes[0]: {imported:?}"
    );
    let Ok(asset) = imported else { return };
    assert_eq!(asset.scene_roots, vec![0]);

    // Campo presente precisa ser um índice inteiro não-negativo e dentro
    // do array; nenhum tipo inválido pode cair silenciosamente em scene 0.
    for invalid_scene in [
        json!("1"),
        json!(-1),
        json!(1.5),
        json!(2),
        json!(u64::MAX),
        Value::Null,
    ] {
        let mut invalid_document = document.clone();
        invalid_document["scene"] = invalid_scene;
        let bytes = document_bytes(&invalid_document);
        let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
        assert!(
            result.is_err(),
            "scene inválida foi aceita: {:?}",
            invalid_document["scene"]
        );
        let Err(diagnostics) = result else { return };
        assert!(
            diagnostics
                .iter()
                .any(|d| d.json_pointer.as_deref() == Some("/scene")),
            "diagnóstico de /scene ausente: {diagnostics:?}"
        );
    }

    // A própria declaração scenes também não pode ser ignorada se tiver
    // um tipo diferente de array.
    let mut malformed_scenes = document;
    malformed_scenes["scenes"] = json!({"nodes": [0]});
    let bytes = document_bytes(&malformed_scenes);
    let result = importer().import("assets/hero.gltf", &bytes, &hero_resolver());
    assert!(result.is_err(), "scenes não-array foi aceita");
    let Err(diagnostics) = result else { return };
    assert!(
        diagnostics
            .iter()
            .any(|d| d.json_pointer.as_deref() == Some("/scenes")),
        "diagnóstico de /scenes ausente: {diagnostics:?}"
    );
}
