//! Fatia 16 da #163: importação de luzes KHR_lights_punctual.
use engine_artifact::ArtifactToolchain;
use engine_assets::{GltfImporter, PunctualLightKind, IMPORTER_VERSION};
use serde_json::{json, Value};

fn document() -> Value {
    json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1,2,3]}],
        "extensionsUsed":["KHR_lights_punctual"],
        "extensionsRequired":["KHR_lights_punctual"],
        "extensions":{"KHR_lights_punctual":{"lights":[
            {"name":"sun","type":"directional","color":[1.0,0.5,0.25],"intensity":2.0},
            {"type":"point","range":10.0},
            {"type":"spot","color":[0.0,1.0,0.0],"intensity":3.0,"range":20.0,
             "spot":{"innerConeAngle":0.2,"outerConeAngle":0.6}},
            {"type":"spot","spot":{}}
        ]}},
        "nodes":[
            {"mesh":0},
            {"extensions":{"KHR_lights_punctual":{"light":0}}},
            {"translation":[1.0,2.0,3.0],"extensions":{"KHR_lights_punctual":{"light":1}}},
            {"extensions":{"KHR_lights_punctual":{"light":2}}}
        ],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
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
fn luzes_punctual_importadas_com_defaults() {
    assert_eq!(IMPORTER_VERSION, 20);
    let asset = import(&document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.lights.len(), 4);
    assert_eq!(asset.lights[0].name.as_deref(), Some("sun"));
    assert_eq!(asset.lights[0].kind, PunctualLightKind::Directional);
    assert_eq!(asset.lights[0].color, [1.0, 0.5, 0.25]);
    assert_eq!(asset.lights[0].intensity, 2.0);
    assert_eq!(asset.lights[0].range, None);
    assert_eq!(asset.lights[1].kind, PunctualLightKind::Point);
    assert_eq!(asset.lights[1].color, [1.0, 1.0, 1.0]);
    assert_eq!(asset.lights[1].intensity, 1.0);
    assert_eq!(asset.lights[1].range, Some(10.0));
    assert_eq!(asset.lights[2].kind, PunctualLightKind::Spot);
    assert_eq!(asset.lights[2].inner_cone_angle, Some(0.2));
    assert_eq!(asset.lights[2].outer_cone_angle, Some(0.6));
    // Defaults do spot materializados.
    assert_eq!(asset.lights[3].inner_cone_angle, Some(0.0));
    assert_eq!(
        asset.lights[3].outer_cone_angle,
        Some(std::f64::consts::FRAC_PI_4)
    );
    assert_eq!(asset.nodes[0].light, None);
    assert_eq!(asset.nodes[1].light, Some(0));
    assert_eq!(asset.nodes[2].light, Some(1));
    assert_eq!(asset.nodes[3].light, Some(2));
}

#[test]
fn luz_invalida_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let base = "/extensions/KHR_lights_punctual/lights";
    let cases: Vec<(Mutate, String, &str)> = vec![
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][0]["type"] = json!("area")
            }),
            format!("{base}/0/type"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][0]["color"] =
                    json!([1.0, -0.1, 0.0])
            }),
            format!("{base}/0/color"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][0]["color"] = json!([1.0, 0.0])
            }),
            format!("{base}/0/color"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][0]["intensity"] = json!(-1.0)
            }),
            format!("{base}/0/intensity"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["lights"][0]["range"] = json!(5.0)),
            format!("{base}/0/range"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["lights"][1]["range"] = json!(0.0)),
            format!("{base}/1/range"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][1]["spot"] =
                    json!({"outerConeAngle":0.5})
            }),
            format!("{base}/1/spot"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]
                    .as_object_mut()
                    .map(|l| l.remove("spot"));
            }),
            format!("{base}/2/spot"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]["spot"]["innerConeAngle"] =
                    json!(0.6)
            }),
            format!("{base}/2/spot/innerConeAngle"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]["spot"]["outerConeAngle"] =
                    json!(1.7)
            }),
            format!("{base}/2/spot/outerConeAngle"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]["spot"]["extra"] = json!(1)
            }),
            format!("{base}/2/spot/extra"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["lights"][0]["extra"] = json!(1)),
            format!("{base}/0/extra"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["lights"][0] = json!([])),
            format!("{base}/0"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["nodes"][1]["extensions"]["KHR_lights_punctual"]["light"] = json!(9)),
            "/nodes/1/extensions/KHR_lights_punctual/light".into(),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            Box::new(|d| d["nodes"][1]["extensions"]["KHR_lights_punctual"]["light"] = json!("0")),
            "/nodes/1/extensions/KHR_lights_punctual/light".into(),
            "ASSET_INVALID_REFERENCE",
        ),
        (
            Box::new(|d| d["nodes"][1]["extensions"]["KHR_lights_punctual"]["extra"] = json!(1)),
            "/nodes/1/extensions/KHR_lights_punctual/extra".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d.as_object_mut().map(|o| o.remove("extensionsUsed"));
            }),
            "/extensionsUsed".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensionsUsed"] = json!([])),
            "/extensionsUsed".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensionsRequired"] = json!(["KHR_lights_punctual", "EXT_x"])),
            "/extensionsRequired/1".into(),
            "ASSET_UNSUPPORTED_EXTENSION",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"] = json!({"lights":{}})),
            "/extensions/KHR_lights_punctual/lights".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["extra"] = json!(1)),
            "/extensions/KHR_lights_punctual/extra".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["lights"][0]["name"] = json!(1)),
            format!("{base}/0/name"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][0]["extensions"] =
                    json!({"EXT_x":{}})
            }),
            format!("{base}/0/extensions"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][0]["intensity"] = json!("x")
            }),
            format!("{base}/0/intensity"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"]["lights"][1]["range"] = json!("x")),
            format!("{base}/1/range"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]["spot"]["extensions"] =
                    json!({"EXT_x":{}})
            }),
            format!("{base}/2/spot/extensions"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]["spot"]["innerConeAngle"] =
                    json!("x")
            }),
            format!("{base}/2/spot/innerConeAngle"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["lights"][2]["spot"]["innerConeAngle"] =
                    json!(-0.1)
            }),
            format!("{base}/2/spot/innerConeAngle"),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["extensions"]["KHR_lights_punctual"] = json!([])),
            "/extensions/KHR_lights_punctual".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["extensions"]["KHR_lights_punctual"]["extensions"] = json!({"EXT_x":{}})
            }),
            "/extensions/KHR_lights_punctual/extensions".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| d["nodes"][1]["extensions"]["KHR_lights_punctual"] = json!([])),
            "/nodes/1/extensions/KHR_lights_punctual".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d["nodes"][1]["extensions"]["KHR_lights_punctual"]["extensions"] =
                    json!({"EXT_x":{}})
            }),
            "/nodes/1/extensions/KHR_lights_punctual/extensions".into(),
            "ASSET_INVALID_LIGHT",
        ),
        (
            Box::new(|d| {
                d.as_object_mut().map(|o| o.remove("extensions"));
                for node in d["nodes"].as_array_mut().into_iter().flatten() {
                    node.as_object_mut().map(|n| n.remove("extensions"));
                }
            }),
            "/extensionsUsed".into(),
            "ASSET_INVALID_LIGHT",
        ),
    ];
    for (mutate, pointer, code) in cases {
        let mut doc = document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors
                .iter()
                .any(|e| e.code == code && e.json_pointer.as_deref() == Some(pointer.as_str())),
            "{code} {pointer}: {errors:?}"
        );
    }
}
