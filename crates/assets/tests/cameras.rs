//! Fatia 15 da #161: importação de câmeras glTF.
use engine_artifact::ArtifactToolchain;
use engine_assets::{CameraProjection, GltfImporter, IMPORTER_VERSION};
use serde_json::{json, Value};

fn document() -> Value {
    json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1]}],
        "nodes":[{"mesh":0},{"camera":0,"translation":[0.0,0.0,8.0]}],
        "cameras":[
            {"name":"main","type":"perspective","perspective":{"aspectRatio":1.5,"yfov":1.0,"zfar":100.0,"znear":0.1}},
            {"type":"orthographic","orthographic":{"xmag":2.0,"ymag":1.0,"zfar":50.0,"znear":0.0}},
            {"type":"perspective","perspective":{"yfov":0.5,"znear":0.01}}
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
fn cameras_perspectiva_e_ortografica_importadas() {
    assert_eq!(IMPORTER_VERSION, 20);
    let asset = import(&document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.cameras.len(), 3);
    assert_eq!(asset.cameras[0].name.as_deref(), Some("main"));
    assert_eq!(
        asset.cameras[0].projection,
        CameraProjection::Perspective {
            aspect_ratio: Some(1.5),
            yfov: 1.0,
            zfar: Some(100.0),
            znear: 0.1,
        }
    );
    assert_eq!(
        asset.cameras[1].projection,
        CameraProjection::Orthographic {
            xmag: 2.0,
            ymag: 1.0,
            zfar: 50.0,
            znear: 0.0,
        }
    );
    // Opcionais ausentes materializam None, nunca default inventado.
    assert_eq!(
        asset.cameras[2].projection,
        CameraProjection::Perspective {
            aspect_ratio: None,
            yfov: 0.5,
            zfar: None,
            znear: 0.01,
        }
    );
    assert_eq!(asset.nodes[1].camera, Some(0));
    assert_eq!(asset.nodes[0].camera, None);
}

#[test]
fn camera_invalida_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutate, &str)> = vec![
        (
            Box::new(|d| d["cameras"][0]["type"] = json!("fisheye")),
            "/cameras/0/type",
        ),
        (
            Box::new(|d| {
                d["cameras"][0]
                    .as_object_mut()
                    .map(|c| c.remove("perspective"));
            }),
            "/cameras/0/perspective",
        ),
        (
            Box::new(|d| {
                d["cameras"][0]["orthographic"] =
                    json!({"xmag":1.0,"ymag":1.0,"zfar":2.0,"znear":0.0});
            }),
            "/cameras/0/orthographic",
        ),
        (
            Box::new(|d| d["cameras"][0]["perspective"]["yfov"] = json!(3.2)),
            "/cameras/0/perspective/yfov",
        ),
        (
            Box::new(|d| d["cameras"][0]["perspective"]["aspectRatio"] = json!(0.0)),
            "/cameras/0/perspective/aspectRatio",
        ),
        (
            Box::new(|d| d["cameras"][0]["perspective"]["znear"] = json!(0.0)),
            "/cameras/0/perspective/znear",
        ),
        (
            Box::new(|d| d["cameras"][0]["perspective"]["zfar"] = json!(0.1)),
            "/cameras/0/perspective/zfar",
        ),
        (
            Box::new(|d| {
                d["cameras"][0]["perspective"]
                    .as_object_mut()
                    .map(|p| p.remove("yfov"));
            }),
            "/cameras/0/perspective/yfov",
        ),
        (
            Box::new(|d| d["cameras"][0]["perspective"]["extra"] = json!(1)),
            "/cameras/0/perspective/extra",
        ),
        (
            Box::new(|d| d["cameras"][1]["orthographic"]["xmag"] = json!(0.0)),
            "/cameras/1/orthographic/xmag",
        ),
        (
            Box::new(|d| d["cameras"][1]["orthographic"]["xmag"] = json!(-1.0)),
            "/cameras/1/orthographic/xmag",
        ),
        (
            Box::new(|d| d["cameras"][1]["orthographic"]["ymag"] = json!(-1.0)),
            "/cameras/1/orthographic/ymag",
        ),
        (
            Box::new(|d| d["cameras"][1]["orthographic"]["ymag"] = json!("1")),
            "/cameras/1/orthographic/ymag",
        ),
        (
            Box::new(|d| d["cameras"][1]["orthographic"]["znear"] = json!(-0.1)),
            "/cameras/1/orthographic/znear",
        ),
        (
            Box::new(|d| d["cameras"][1]["orthographic"]["zfar"] = json!(0.0)),
            "/cameras/1/orthographic/zfar",
        ),
        (Box::new(|d| d["cameras"][0] = json!([])), "/cameras/0"),
        (
            Box::new(|d| d["cameras"][0]["name"] = json!(1)),
            "/cameras/0/name",
        ),
        (
            Box::new(|d| d["cameras"][0]["extensions"] = json!({"EXT_x":{}})),
            "/cameras/0/extensions",
        ),
    ];
    for (mutate, pointer) in cases {
        let mut doc = document();
        mutate(&mut doc);
        let errors = import(&doc).err().unwrap_or_else(|| std::process::abort());
        assert!(
            errors
                .iter()
                .any(|e| e.code == "ASSET_INVALID_CAMERA"
                    && e.json_pointer.as_deref() == Some(pointer)),
            "{pointer}: {errors:?}"
        );
    }
}
