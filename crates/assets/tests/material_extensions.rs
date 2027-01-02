//! Fatia 20 da #171: KHR_materials_emissive_strength + unlit.
use engine_artifact::ArtifactToolchain;
use engine_assets::{GltfImporter, IMPORTER_VERSION};
use serde_json::{json, Value};

fn document() -> Value {
    json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "extensionsUsed":["KHR_materials_emissive_strength","KHR_materials_unlit"],
        "extensionsRequired":["KHR_materials_emissive_strength","KHR_materials_unlit"],
        "nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
        "materials":[
            {"emissiveFactor":[0.25,0.5,1.0],
             "extensions":{"KHR_materials_emissive_strength":{"emissiveStrength":4.0}}},
            {"extensions":{"KHR_materials_unlit":{},"KHR_materials_emissive_strength":{}}},
            {}
        ],
        "buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAvwAAAL8AAAAAAAAAPwAAAL8AAAAAAAAAAAAAAD8AAAAA"}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}]
    })
}

fn import(document: &Value) -> Result<engine_assets::ImportedAsset, Vec<engine_ir::Diagnostic>> {
    GltfImporter::new(
        ArtifactToolchain {
            name: "test".into(),
            version: "0".into(),
            checksum: format!("sha256:{}", "a".repeat(64)),
        },
        "test",
    )
    .import(
        "hero.gltf",
        &serde_json::to_vec(document).unwrap_or_default(),
        &|_, _| None,
    )
}

#[test]
fn extensoes_importadas_com_defaults() {
    assert_eq!(IMPORTER_VERSION, 11);
    let asset = import(&document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].emissive_strength, 4.0);
    assert!(!asset.materials[0].unlit);
    assert_eq!(asset.materials[1].emissive_strength, 1.0);
    assert!(asset.materials[1].unlit);
    assert_eq!(asset.materials[2].emissive_strength, 1.0);
    assert!(!asset.materials[2].unlit);
}

#[test]
fn extensao_invalida_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_emissive_strength"]
                    ["emissiveStrength"] = json!(-1.0)
            }),
            "/materials/0/extensions/KHR_materials_emissive_strength/emissiveStrength",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_emissive_strength"]["extra"] =
                    json!(1)
            }),
            "/materials/0/extensions/KHR_materials_emissive_strength/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_unlit"] = json!({"extra": 1})
            }),
            "/materials/1/extensions/KHR_materials_unlit/extra",
        ),
        (
            Box::new(|d| d["materials"][1]["extensions"]["KHR_materials_unlit"] = json!(true)),
            "/materials/1/extensions/KHR_materials_unlit",
        ),
        (
            Box::new(|d| d["materials"][0]["extensions"] = json!([])),
            "/materials/0/extensions",
        ),
        (
            Box::new(|d| d["extensionsUsed"] = json!(["KHR_materials_unlit"])),
            "/extensionsUsed",
        ),
        (
            Box::new(|d| {
                d["materials"] = json!([{}]);
                d["extensionsRequired"] = json!([]);
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                e.code == "ASSET_INVALID_MATERIAL" && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}
