//! Fatia 20 da #171: emissive_strength + unlit; fatia 21 da
//! #173: ior + specular; fatia 26 da #183: diffuse_transmission;
//! fatia 27 da #185: dispersion; fatia 28 da #187:
//! pbrSpecularGlossiness.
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
    assert_eq!(IMPORTER_VERSION, 20);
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

fn ior_specular_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_ior",
        "KHR_materials_specular"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_ior", "KHR_materials_specular"]);
    doc["materials"][0]["extensions"]["KHR_materials_ior"] = json!({"ior": 2.0});
    doc["materials"][0]["extensions"]["KHR_materials_specular"] = json!({
        "specularFactor": 0.5,
        "specularColorFactor": [2.0, 0.5, 0.25],
        "specularTexture": {"index": 0},
        "specularColorTexture": {"index": 0}
    });
    doc["materials"][2]["extensions"] = json!({
        "KHR_materials_ior": {},
        "KHR_materials_specular": {}
    });
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn ior_specular_importados_com_defaults_e_texturas() {
    let asset = import(&ior_specular_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].ior, 2.0);
    assert_eq!(asset.materials[0].specular_factor, 0.5);
    assert_eq!(asset.materials[0].specular_color_factor, [2.0, 0.5, 0.25]);
    assert!(asset.materials[0].specular_texture.is_some());
    assert!(asset.materials[0].specular_color_texture.is_some());
    assert_eq!(asset.materials[2].ior, 1.5);
    assert_eq!(asset.materials[2].specular_factor, 1.0);
    assert_eq!(asset.materials[2].specular_color_factor, [1.0, 1.0, 1.0]);
}

#[test]
fn ior_specular_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| d["materials"][0]["extensions"]["KHR_materials_ior"]["ior"] = json!(-0.5)),
            "/materials/0/extensions/KHR_materials_ior/ior",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_specular"]["specularFactor"] =
                    json!(1.5)
            }),
            "/materials/0/extensions/KHR_materials_specular/specularFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_specular"]["specularColorFactor"] =
                    json!([1.0, -1.0, 1.0])
            }),
            "/materials/0/extensions/KHR_materials_specular/specularColorFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_specular"]["extra"] = json!(1)
            }),
            "/materials/0/extensions/KHR_materials_specular/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_specular"]["specularTexture"] =
                    json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_specular/specularTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_specular"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_specular",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_ior"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_ior",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] = json!([
                    "KHR_materials_emissive_strength",
                    "KHR_materials_unlit",
                    "KHR_materials_specular"
                ]);
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = ior_specular_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}

fn clearcoat_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_clearcoat"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_clearcoat"]);
    doc["materials"][0]["extensions"]["KHR_materials_clearcoat"] = json!({
        "clearcoatFactor": 0.8,
        "clearcoatTexture": {"index": 0},
        "clearcoatRoughnessFactor": 0.25,
        "clearcoatRoughnessTexture": {"index": 0},
        "clearcoatNormalTexture": {"index": 0, "scale": 0.5}
    });
    doc["materials"][2]["extensions"] = json!({"KHR_materials_clearcoat": {}});
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn clearcoat_importado_com_defaults_e_texturas() {
    let asset = import(&clearcoat_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].clearcoat_factor, 0.8);
    assert_eq!(asset.materials[0].clearcoat_roughness_factor, 0.25);
    assert!(asset.materials[0].clearcoat_texture.is_some());
    assert!(asset.materials[0].clearcoat_roughness_texture.is_some());
    assert_eq!(
        asset.materials[0]
            .clearcoat_normal_texture
            .and_then(|t| t.scale),
        Some(0.5)
    );
    assert_eq!(asset.materials[2].clearcoat_factor, 0.0);
    assert_eq!(asset.materials[2].clearcoat_roughness_factor, 0.0);
}

#[test]
fn clearcoat_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_clearcoat"]["clearcoatFactor"] =
                    json!(1.5)
            }),
            "/materials/0/extensions/KHR_materials_clearcoat/clearcoatFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_clearcoat"]
                    ["clearcoatRoughnessFactor"] = json!(-0.1)
            }),
            "/materials/0/extensions/KHR_materials_clearcoat/clearcoatRoughnessFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_clearcoat"]["extra"] = json!(1)
            }),
            "/materials/0/extensions/KHR_materials_clearcoat/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_clearcoat"]["clearcoatTexture"] =
                    json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_clearcoat/clearcoatTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_clearcoat"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_clearcoat",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = clearcoat_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}

fn sheen_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_sheen"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_sheen"]);
    doc["materials"][0]["extensions"]["KHR_materials_sheen"] = json!({
        "sheenColorFactor": [0.9, 0.5, 0.25],
        "sheenColorTexture": {"index": 0},
        "sheenRoughnessFactor": 0.6,
        "sheenRoughnessTexture": {"index": 0}
    });
    doc["materials"][2]["extensions"] = json!({"KHR_materials_sheen": {}});
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn sheen_importado_com_defaults_e_texturas() {
    let asset = import(&sheen_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].sheen_color_factor, [0.9, 0.5, 0.25]);
    assert_eq!(asset.materials[0].sheen_roughness_factor, 0.6);
    assert!(asset.materials[0].sheen_color_texture.is_some());
    assert!(asset.materials[0].sheen_roughness_texture.is_some());
    assert_eq!(asset.materials[2].sheen_color_factor, [0.0, 0.0, 0.0]);
    assert_eq!(asset.materials[2].sheen_roughness_factor, 0.0);
}

#[test]
fn sheen_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_sheen"]["sheenColorFactor"] =
                    json!([1.5, 0.0, 0.0])
            }),
            "/materials/0/extensions/KHR_materials_sheen/sheenColorFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_sheen"]["sheenRoughnessFactor"] =
                    json!(-0.1)
            }),
            "/materials/0/extensions/KHR_materials_sheen/sheenRoughnessFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_sheen"]["extra"] = json!(1)
            }),
            "/materials/0/extensions/KHR_materials_sheen/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_sheen"]["sheenColorTexture"] =
                    json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_sheen/sheenColorTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_sheen"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_sheen",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = sheen_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}

fn transmission_volume_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_transmission",
        "KHR_materials_volume"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_transmission", "KHR_materials_volume"]);
    doc["materials"][0]["extensions"]["KHR_materials_transmission"] = json!({
        "transmissionFactor": 0.8,
        "transmissionTexture": {"index": 0}
    });
    doc["materials"][0]["extensions"]["KHR_materials_volume"] = json!({
        "thicknessFactor": 2.5,
        "thicknessTexture": {"index": 0},
        "attenuationDistance": 4.0,
        "attenuationColor": [0.9, 0.5, 0.25]
    });
    doc["materials"][2]["extensions"] = json!({
        "KHR_materials_transmission": {},
        "KHR_materials_volume": {}
    });
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn transmission_volume_importados_com_defaults_e_texturas() {
    let asset = import(&transmission_volume_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].transmission_factor, 0.8);
    assert!(asset.materials[0].transmission_texture.is_some());
    assert_eq!(asset.materials[0].thickness_factor, 2.5);
    assert!(asset.materials[0].thickness_texture.is_some());
    assert_eq!(asset.materials[0].attenuation_distance, Some(4.0));
    assert_eq!(asset.materials[0].attenuation_color, [0.9, 0.5, 0.25]);
    assert_eq!(asset.materials[2].transmission_factor, 0.0);
    assert_eq!(asset.materials[2].thickness_factor, 0.0);
    assert_eq!(asset.materials[2].attenuation_distance, None);
    assert_eq!(asset.materials[2].attenuation_color, [1.0, 1.0, 1.0]);
}

#[test]
fn transmission_volume_invalidos_reprovam_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_transmission"]
                    ["transmissionFactor"] = json!(1.5)
            }),
            "/materials/0/extensions/KHR_materials_transmission/transmissionFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_transmission"]["extra"] = json!(1)
            }),
            "/materials/0/extensions/KHR_materials_transmission/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_transmission"]
                    ["transmissionTexture"] = json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_transmission/transmissionTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_volume"]["thicknessFactor"] =
                    json!(-1.0)
            }),
            "/materials/0/extensions/KHR_materials_volume/thicknessFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_volume"]["attenuationDistance"] =
                    json!(0.0)
            }),
            "/materials/0/extensions/KHR_materials_volume/attenuationDistance",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_volume"]["attenuationColor"] =
                    json!([1.5, 0.0, 0.0])
            }),
            "/materials/0/extensions/KHR_materials_volume/attenuationColor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_volume"]["thicknessTexture"] =
                    json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_volume/thicknessTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_transmission"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_transmission",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_volume"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_volume",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = transmission_volume_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}

fn anisotropy_iridescence_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_anisotropy",
        "KHR_materials_iridescence"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_anisotropy", "KHR_materials_iridescence"]);
    doc["materials"][0]["extensions"]["KHR_materials_anisotropy"] = json!({
        "anisotropyStrength": 0.8,
        "anisotropyRotation": 1.5,
        "anisotropyTexture": {"index": 0}
    });
    doc["materials"][0]["extensions"]["KHR_materials_iridescence"] = json!({
        "iridescenceFactor": 0.6,
        "iridescenceTexture": {"index": 0},
        "iridescenceIor": 1.8,
        "iridescenceThicknessMinimum": 120.0,
        "iridescenceThicknessMaximum": 480.0,
        "iridescenceThicknessTexture": {"index": 0}
    });
    doc["materials"][2]["extensions"] = json!({
        "KHR_materials_anisotropy": {},
        "KHR_materials_iridescence": {}
    });
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn anisotropy_iridescence_importados_com_defaults_e_texturas() {
    let asset =
        import(&anisotropy_iridescence_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].anisotropy_strength, 0.8);
    assert_eq!(asset.materials[0].anisotropy_rotation, 1.5);
    assert!(asset.materials[0].anisotropy_texture.is_some());
    assert_eq!(asset.materials[0].iridescence_factor, 0.6);
    assert!(asset.materials[0].iridescence_texture.is_some());
    assert_eq!(asset.materials[0].iridescence_ior, 1.8);
    assert_eq!(asset.materials[0].iridescence_thickness_minimum, 120.0);
    assert_eq!(asset.materials[0].iridescence_thickness_maximum, 480.0);
    assert!(asset.materials[0].iridescence_thickness_texture.is_some());
    assert_eq!(asset.materials[2].anisotropy_strength, 0.0);
    assert_eq!(asset.materials[2].anisotropy_rotation, 0.0);
    assert_eq!(asset.materials[2].iridescence_factor, 0.0);
    assert_eq!(asset.materials[2].iridescence_ior, 1.3);
    assert_eq!(asset.materials[2].iridescence_thickness_minimum, 100.0);
    assert_eq!(asset.materials[2].iridescence_thickness_maximum, 400.0);
}

#[test]
fn anisotropy_iridescence_invalidos_reprovam_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_anisotropy"]["anisotropyStrength"] =
                    json!(1.5)
            }),
            "/materials/0/extensions/KHR_materials_anisotropy/anisotropyStrength",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_anisotropy"]["anisotropyRotation"] =
                    json!("lado")
            }),
            "/materials/0/extensions/KHR_materials_anisotropy/anisotropyRotation",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_anisotropy"]["extra"] = json!(1)
            }),
            "/materials/0/extensions/KHR_materials_anisotropy/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_anisotropy"]["anisotropyTexture"] =
                    json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_anisotropy/anisotropyTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_iridescence"]["iridescenceFactor"] =
                    json!(-0.1)
            }),
            "/materials/0/extensions/KHR_materials_iridescence/iridescenceFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_iridescence"]["iridescenceIor"] =
                    json!(0.5)
            }),
            "/materials/0/extensions/KHR_materials_iridescence/iridescenceIor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_iridescence"]
                    ["iridescenceThicknessMinimum"] = json!(-10.0)
            }),
            "/materials/0/extensions/KHR_materials_iridescence/iridescenceThicknessMinimum",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_iridescence"]
                    ["iridescenceThicknessMaximum"] = json!(50.0)
            }),
            "/materials/0/extensions/KHR_materials_iridescence/iridescenceThicknessMaximum",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_iridescence"]
                    ["iridescenceThicknessTexture"] = json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_iridescence/iridescenceThicknessTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_anisotropy"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_anisotropy",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_iridescence"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_iridescence",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = anisotropy_iridescence_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}

fn diffuse_transmission_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_diffuse_transmission"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_diffuse_transmission"]);
    doc["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"] = json!({
        "diffuseTransmissionFactor": 0.8,
        "diffuseTransmissionTexture": {"index": 0},
        "diffuseTransmissionColorFactor": [0.9, 0.5, 0.25],
        "diffuseTransmissionColorTexture": {"index": 0}
    });
    doc["materials"][2]["extensions"] = json!({
        "KHR_materials_diffuse_transmission": {}
    });
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn diffuse_transmission_importado_com_defaults_e_texturas() {
    let asset = import(&diffuse_transmission_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].diffuse_transmission_factor, 0.8);
    assert!(asset.materials[0].diffuse_transmission_texture.is_some());
    assert_eq!(
        asset.materials[0].diffuse_transmission_color_factor,
        [0.9, 0.5, 0.25]
    );
    assert!(asset.materials[0]
        .diffuse_transmission_color_texture
        .is_some());
    assert_eq!(asset.materials[2].diffuse_transmission_factor, 0.0);
    assert!(asset.materials[2].diffuse_transmission_texture.is_none());
    assert_eq!(
        asset.materials[2].diffuse_transmission_color_factor,
        [1.0, 1.0, 1.0]
    );
    assert!(asset.materials[2]
        .diffuse_transmission_color_texture
        .is_none());
    // Legado sem extensão: defaults serde/importador intactos.
    assert_eq!(asset.materials[1].diffuse_transmission_factor, 0.0);
    assert_eq!(
        asset.materials[1].diffuse_transmission_color_factor,
        [1.0, 1.0, 1.0]
    );
}

#[test]
fn diffuse_transmission_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]
                    ["diffuseTransmissionFactor"] = json!(1.5)
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/diffuseTransmissionFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]
                    ["diffuseTransmissionFactor"] = json!("muito")
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/diffuseTransmissionFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]
                    ["diffuseTransmissionColorFactor"] = json!([1.5, 0.0, 0.0])
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/diffuseTransmissionColorFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]
                    ["diffuseTransmissionColorFactor"] = json!([0.5, 0.5])
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/diffuseTransmissionColorFactor",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]["extra"] =
                    json!(1)
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/extra",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"] =
                    json!(true)
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]
                    ["diffuseTransmissionTexture"] = json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/diffuseTransmissionTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_diffuse_transmission"]
                    ["diffuseTransmissionColorTexture"] = json!({"index": 9})
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission/diffuseTransmissionColorTexture/index",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_diffuse_transmission"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_diffuse_transmission",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"] = json!({});
            }),
            "/materials/0/extensions/KHR_materials_diffuse_transmission",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]
                    .as_object_mut()
                    .unwrap_or_else(|| std::process::abort())
                    .remove("KHR_materials_diffuse_transmission");
                d["materials"][2]["extensions"] = json!({});
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = diffuse_transmission_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer)
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}

fn dispersion_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_volume",
        "KHR_materials_dispersion"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_dispersion"]);
    doc["materials"][0]["extensions"]["KHR_materials_volume"] = json!({"thicknessFactor": 1.0});
    doc["materials"][0]["extensions"]["KHR_materials_dispersion"] = json!({"dispersion": 2.04});
    doc["materials"][2]["extensions"] = json!({
        "KHR_materials_volume": {},
        "KHR_materials_dispersion": {}
    });
    doc
}

#[test]
fn dispersion_importado_com_default() {
    let asset = import(&dispersion_document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.materials[0].dispersion_factor, 2.04);
    assert!(asset.materials[0].volume_extension_present);
    assert!(asset.materials[0].dispersion_extension_present);
    assert_eq!(asset.materials[2].dispersion_factor, 0.0);
    assert!(asset.materials[2].volume_extension_present);
    assert!(asset.materials[2].dispersion_extension_present);
    // Legado sem extensão: default serde/importador intacto.
    assert_eq!(asset.materials[1].dispersion_factor, 0.0);
}

#[test]
fn dispersion_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_dispersion"]["dispersion"] =
                    json!(-0.5)
            }),
            "/materials/0/extensions/KHR_materials_dispersion/dispersion",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_dispersion"]["dispersion"] =
                    json!("muito")
            }),
            "/materials/0/extensions/KHR_materials_dispersion/dispersion",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_dispersion"]["extra"] = json!(1)
            }),
            "/materials/0/extensions/KHR_materials_dispersion/extra",
        ),
        (
            Box::new(|d| d["materials"][0]["extensions"]["KHR_materials_dispersion"] = json!(true)),
            "/materials/0/extensions/KHR_materials_dispersion",
        ),
        (
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_dispersion"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_dispersion",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"] = json!({});
            }),
            "/materials/0/extensions/KHR_materials_dispersion",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_dispersion"]["dispersion"] =
                    json!(0.0);
                d["materials"][0]["extensions"]
                    .as_object_mut()
                    .unwrap_or_else(|| std::process::abort())
                    .remove("KHR_materials_volume");
            }),
            "/materials/0/extensions/KHR_materials_dispersion",
        ),
        (
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed",
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]
                    .as_object_mut()
                    .unwrap_or_else(|| std::process::abort())
                    .remove("KHR_materials_dispersion");
                d["materials"][2]["extensions"] = json!({});
            }),
            "/extensionsUsed",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = dispersion_document();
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

fn specular_glossiness_document() -> Value {
    let mut doc = document();
    doc["extensionsUsed"] = json!([
        "KHR_materials_emissive_strength",
        "KHR_materials_unlit",
        "KHR_materials_pbrSpecularGlossiness"
    ]);
    doc["extensionsRequired"] = json!(["KHR_materials_pbrSpecularGlossiness"]);
    // Fallback MR coexistindo (ignorado no shading com SG ativo) e
    // emissive_strength válido ao lado do SG.
    doc["materials"][0]["pbrMetallicRoughness"] = json!({
        "baseColorFactor": [0.0, 1.0, 0.0, 1.0],
        "metallicFactor": 1.0,
        "roughnessFactor": 0.0
    });
    doc["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"] = json!({
        "diffuseFactor": [0.9, 0.5, 0.25, 0.75],
        "diffuseTexture": {"index": 0},
        "specularFactor": [0.8, 0.4, 0.2],
        "glossinessFactor": 0.6,
        "specularGlossinessTexture": {"index": 0}
    });
    doc["materials"][2]["extensions"] = json!({
        "KHR_materials_pbrSpecularGlossiness": {}
    });
    doc["textures"] = json!([{"source": 0}]);
    doc["images"] = json!([{
        "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg=="
    }]);
    doc
}

#[test]
fn specular_glossiness_importado_com_defaults_e_texturas() {
    let asset = import(&specular_glossiness_document()).unwrap_or_else(|_| std::process::abort());
    assert!(asset.materials[0].specular_glossiness_extension_present);
    assert_eq!(
        asset.materials[0].specular_glossiness_diffuse_factor,
        [0.9, 0.5, 0.25, 0.75]
    );
    assert!(asset.materials[0]
        .specular_glossiness_diffuse_texture
        .is_some());
    assert_eq!(
        asset.materials[0].specular_glossiness_specular_factor,
        [0.8, 0.4, 0.2]
    );
    assert_eq!(
        asset.materials[0].specular_glossiness_glossiness_factor,
        0.6
    );
    assert!(asset.materials[0].specular_glossiness_texture.is_some());
    // Extensão presente só com defaults: flag ligada, fatores default.
    assert!(asset.materials[2].specular_glossiness_extension_present);
    assert_eq!(
        asset.materials[2].specular_glossiness_diffuse_factor,
        [1.0, 1.0, 1.0, 1.0]
    );
    assert!(asset.materials[2]
        .specular_glossiness_diffuse_texture
        .is_none());
    assert_eq!(
        asset.materials[2].specular_glossiness_specular_factor,
        [1.0, 1.0, 1.0]
    );
    assert_eq!(
        asset.materials[2].specular_glossiness_glossiness_factor,
        1.0
    );
    assert!(asset.materials[2].specular_glossiness_texture.is_none());
    // Legado sem extensão: flag desligada e defaults serde/importador.
    assert!(!asset.materials[1].specular_glossiness_extension_present);
    assert_eq!(
        asset.materials[1].specular_glossiness_diffuse_factor,
        [1.0, 1.0, 1.0, 1.0]
    );
    assert_eq!(
        asset.materials[1].specular_glossiness_glossiness_factor,
        1.0
    );
}

#[test]
fn specular_glossiness_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let sg = "/materials/0/extensions/KHR_materials_pbrSpecularGlossiness";
    let cases: Vec<(Mutate, String)> = vec![
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["diffuseFactor"] = json!([1.5, 0.0, 0.0, 1.0])
            }),
            format!("{sg}/diffuseFactor"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["diffuseFactor"] = json!([0.5, 0.5, 0.5])
            }),
            format!("{sg}/diffuseFactor"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["specularFactor"] = json!([0.0, -0.1, 0.0])
            }),
            format!("{sg}/specularFactor"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["specularFactor"] = json!([0.5, 0.5, 0.5, 0.5])
            }),
            format!("{sg}/specularFactor"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["glossinessFactor"] = json!(1.5)
            }),
            format!("{sg}/glossinessFactor"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["glossinessFactor"] = json!("muito")
            }),
            format!("{sg}/glossinessFactor"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]["extra"] =
                    json!(1)
            }),
            format!("{sg}/extra"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"] = json!(true)
            }),
            sg.to_string(),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["diffuseTexture"] = json!({"index": 9})
            }),
            format!("{sg}/diffuseTexture/index"),
        ),
        (
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_pbrSpecularGlossiness"]
                    ["specularGlossinessTexture"] = json!({"index": 9})
            }),
            format!("{sg}/specularGlossinessTexture/index"),
        ),
        (
            // SG + unlit no mesmo material (materials[1] é unlit).
            Box::new(|d| {
                d["materials"][1]["extensions"]["KHR_materials_pbrSpecularGlossiness"] = json!({});
            }),
            "/materials/1/extensions/KHR_materials_pbrSpecularGlossiness".to_string(),
        ),
        (
            // SG + ior: o loop de exclusão reprova no pointer do ior.
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_ior"] = json!({});
            }),
            "/materials/0/extensions/KHR_materials_ior".to_string(),
        ),
        (
            // SG + clearcoat: idem.
            Box::new(|d| {
                d["materials"][0]["extensions"]["KHR_materials_clearcoat"] = json!({});
            }),
            "/materials/0/extensions/KHR_materials_clearcoat".to_string(),
        ),
        (
            // Uso sem declaração em extensionsUsed.
            Box::new(|d| {
                d["extensionsUsed"] =
                    json!(["KHR_materials_emissive_strength", "KHR_materials_unlit"]);
            }),
            "/extensionsUsed".to_string(),
        ),
        (
            // Declaração sem uso.
            Box::new(|d| {
                d["materials"][0]["extensions"]
                    .as_object_mut()
                    .unwrap_or_else(|| std::process::abort())
                    .remove("KHR_materials_pbrSpecularGlossiness");
                d["materials"][2]["extensions"] = json!({});
            }),
            "/extensionsUsed".to_string(),
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = specular_glossiness_document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors.iter().any(|e| {
                matches!(
                    e.code.as_str(),
                    "ASSET_INVALID_MATERIAL" | "ASSET_INVALID_REFERENCE"
                ) && e.json_pointer.as_deref() == Some(pointer.as_str())
            }),
            "esperado ASSET_INVALID_MATERIAL em {pointer}, veio {errors:?}"
        );
    }
}
