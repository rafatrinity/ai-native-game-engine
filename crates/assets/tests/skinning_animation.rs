//! Fatia 12 da #155: importação de skins e animações glTF.
use engine_artifact::ArtifactToolchain;
use engine_assets::{AnimationInterpolation, AnimationPath, GltfImporter};
use serde_json::{json, Value};

fn base64(data: &[u8]) -> String {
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

fn document() -> Value {
    document_with_inverse([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -0.5, 0.0, 0.0, 1.0,
    ])
}

fn document_with_inverse(inverse_values: [f32; 16]) -> Value {
    let mut buffer = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut add = |bytes: &[u8], component: u64, count: usize, ty: &str, minmax: bool| {
        let offset = buffer.len();
        buffer.extend_from_slice(bytes);
        while buffer.len() % 4 != 0 {
            buffer.push(0);
        }
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":bytes.len()}));
        let mut accessor =
            json!({"bufferView":views.len()-1,"componentType":component,"count":count,"type":ty});
        if minmax {
            accessor["min"] = json!([-0.5, -0.5, 0.0]);
            accessor["max"] = json!([0.5, 0.5, 0.0]);
        }
        accessors.push(accessor);
        accessors.len() - 1
    };
    let f32s = |values: &[f32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let positions = add(
        &f32s(&[-0.5, -0.5, 0.0, 0.5, -0.5, 0.0, 0.0, 0.5, 0.0]),
        5126,
        3,
        "VEC3",
        true,
    );
    let joints = add(
        &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        5121,
        3,
        "VEC4",
        false,
    );
    let weights = add(
        &f32s(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]),
        5126,
        3,
        "VEC4",
        false,
    );
    let inverse = add(&f32s(&inverse_values), 5126, 1, "MAT4", false);
    let times = add(&f32s(&[0.0, 1.0]), 5126, 2, "SCALAR", false);
    let translations = add(
        &f32s(&[0.5, 0.0, 0.0, 1.5, 0.0, 0.0]),
        5126,
        2,
        "VEC3",
        false,
    );
    let cubic = add(
        &f32s(&[
            0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.5, 0.0, 0.0, 0.0, 0.0,
            0.0,
        ]),
        5126,
        6,
        "VEC3",
        false,
    );
    let rotations = add(
        &f32s(&[
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
        ]),
        5126,
        2,
        "VEC4",
        false,
    );
    json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1]}],
        "nodes":[{"mesh":0,"skin":0},{"name":"joint","translation":[0.5,0.0,0.0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":positions,"JOINTS_0":joints,"WEIGHTS_0":weights}}]}],
        "skins":[{"name":"skin","joints":[1],"skeleton":1,"inverseBindMatrices":inverse}],
        "animations":[
            {"name":"move","channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}],
             "samplers":[{"input":times,"output":translations,"interpolation":"LINEAR"}]},
            {"name":"cubic","channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}],
             "samplers":[{"input":times,"output":cubic,"interpolation":"CUBICSPLINE"}]},
            {"name":"spin","channels":[{"sampler":0,"target":{"node":1,"path":"rotation"}}],
             "samplers":[{"input":times,"output":rotations,"interpolation":"STEP"}]}
        ],
        "buffers":[{"byteLength":buffer.len(),"uri":format!("data:application/octet-stream;base64,{}",base64(&buffer))}],
        "bufferViews":views, "accessors":accessors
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
fn skin_e_animacao_importados() {
    let asset = import(&document()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.skins.len(), 1);
    assert_eq!(asset.skins[0].joints, vec![1]);
    assert_eq!(asset.skins[0].inverse_bind_matrices[0][0][3], -0.5);
    assert_eq!(asset.nodes[0].skin, Some(0));
    assert_eq!(asset.nodes[1].translation, [0.5, 0.0, 0.0]);
    let prim = &asset.meshes[0].primitives[0];
    assert_eq!(prim.joints.as_ref().map(|j| j[0]), Some([0, 0, 0, 0]));
    assert_eq!(
        prim.weights.as_ref().map(|w| w[0]),
        Some([1.0, 0.0, 0.0, 0.0])
    );
    assert_eq!(
        asset.animations[0].channels[0].path,
        AnimationPath::Translation
    );
    assert_eq!(
        asset.animations[0].samplers[0].interpolation,
        AnimationInterpolation::Linear
    );
    assert_eq!(asset.animations[0].samplers[0].times, vec![0.0, 1.0]);
    assert_eq!(asset.animations.len(), 3);
    assert_eq!(
        asset.animations[1].samplers[0].interpolation,
        AnimationInterpolation::CubicSpline
    );
    assert_eq!(
        asset.animations[2].channels[0].path,
        AnimationPath::Rotation
    );
}

#[test]
fn skin_animacao_invalidos_reprovam() {
    // Canal morph weights (fatia 14 da #159) para nó sem mesh morph
    // reprova; o suporte válido está em tests/morph_targets.rs.
    let mut doc = document();
    doc["animations"][0]["channels"][0]["target"]["path"] = json!("weights");
    assert!(import(&doc).is_err());
    // Joint fora da skin.
    let mut doc = document();
    doc["skins"][0]["joints"] = json!([9]);
    assert!(import(&doc).is_err());
    // Sampler output contagem errada (aponta p/ times SCALAR).
    let mut doc = document();
    let input = doc["animations"][0]["samplers"][0]["input"].clone();
    doc["animations"][0]["samplers"][0]["output"] = input;
    assert!(import(&doc).is_err());
    // JOINTS sem WEIGHTS.
    let mut doc = document();
    doc["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .map(|a| a.remove("WEIGHTS_0"));
    assert!(import(&doc).is_err());
    // Inverse bind singular reprova na importação, não só no render.
    let singular = document_with_inverse([
        0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -0.5, 0.0, 0.0, 1.0,
    ]);
    let diagnostics = import(&singular).err().unwrap_or_default();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "ASSET_INVALID_SKIN"
                && diagnostic.json_pointer.as_deref() == Some("/skins/0/inverseBindMatrices")
                && diagnostic.message.contains("singular")
        }),
        "diagnóstico de inverse bind singular esperado; obtido: {diagnostics:?}"
    );
}

#[test]
fn mais_invalidos_de_skin_e_animacao() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<Mutate> = vec![
        Box::new(|d| d["skins"][0]["skeleton"] = json!(9)),
        Box::new(|d| d["skins"][0]["joints"] = json!([1, 1])),
        Box::new(|d| d["skins"][0]["inverseBindMatrices"] = json!(0)),
        Box::new(|d| d["animations"][0]["samplers"][0]["interpolation"] = json!("BOUNCE")),
        Box::new(|d| d["animations"][0]["channels"][0]["target"]["path"] = json!("rotation")),
        Box::new(|d| d["animations"][0]["channels"][0]["target"]["node"] = json!(9)),
        Box::new(|d| d["nodes"][0]["skin"] = json!(9)),
        Box::new(|d| {
            d["nodes"][0].as_object_mut().map(|n| n.remove("mesh"));
        }),
    ];
    for mutate in cases {
        let mut doc = document();
        mutate(&mut doc);
        assert!(import(&doc).is_err());
    }
}

#[test]
fn matriz_de_invalidos_cobre_ramos() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<Mutate> = vec![
        Box::new(|d| {
            if let Some(s) = d["skins"][0].as_object_mut() {
                s.remove("joints");
            }
        }),
        Box::new(|d| d["skins"][0]["joints"] = json!([])),
        Box::new(|d| d["skins"][0]["joints"] = json!(["x"])),
        Box::new(|d| d["accessors"][3]["count"] = json!(2)),
        Box::new(|d| {
            d["animations"][0]
                .as_object_mut()
                .map(|a| a.remove("channels"));
        }),
        Box::new(|d| {
            d["animations"][0]
                .as_object_mut()
                .map(|a| a.remove("samplers"));
        }),
        Box::new(|d| d["animations"][0]["channels"] = json!([])),
        Box::new(|d| d["animations"][0]["channels"][0]["sampler"] = json!(9)),
        Box::new(|d| {
            d["animations"][0]["channels"][0]
                .as_object_mut()
                .map(|c| c.remove("target"));
        }),
        Box::new(|d| d["animations"][0]["channels"][0]["target"]["path"] = json!("bogus")),
        Box::new(|d| {
            d["nodes"][1]["matrix"] = json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1])
        }),
        Box::new(|d| {
            let sampler = d["animations"][0]["samplers"][0].clone();
            if let Some(s) = d["animations"][0]["samplers"].as_array_mut() {
                s.push(sampler);
            }
        }),
        Box::new(|d| {
            d["animations"][0]["samplers"][0]
                .as_object_mut()
                .map(|s| s.remove("input"));
        }),
        Box::new(|d| {
            d["animations"][0]["samplers"][0]
                .as_object_mut()
                .map(|s| s.remove("output"));
        }),
        Box::new(|d| d["animations"][0]["samplers"][0]["input"] = json!(0)),
        Box::new(|d| d["accessors"][4]["count"] = json!(1)),
        Box::new(|d| d["accessors"][5]["count"] = json!(1)),
        Box::new(|d| d["meshes"][0]["primitives"][0]["attributes"]["JOINTS_0"] = json!(0)),
        Box::new(|d| d["meshes"][0]["primitives"][0]["attributes"]["WEIGHTS_0"] = json!(0)),
        Box::new(|d| d["accessors"][1]["count"] = json!(2)),
        Box::new(|d| d["accessors"][2]["count"] = json!(2)),
    ];
    for mutate in cases {
        let mut doc = document();
        // Nó com matrix não pode ter TRS junto.
        mutate(&mut doc);
        if doc["nodes"][1].get("matrix").is_some() {
            doc["nodes"][1]
                .as_object_mut()
                .map(|n| n.remove("translation"));
        }
        assert!(import(&doc).is_err(), "deveria reprovar: {doc}");
    }
}

#[test]
fn canais_duplicados_para_mesmo_no_e_path_reprovam() {
    let mut doc = document();
    let duplicate = doc["animations"][0]["channels"][0].clone();
    if let Some(channels) = doc["animations"][0]["channels"].as_array_mut() {
        channels.push(duplicate);
    }

    let diagnostics = import(&doc).err().unwrap_or_default();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "ASSET_INVALID_ANIMATION"
                && diagnostic.json_pointer.as_deref() == Some("/animations/0/channels/1/target")
                && diagnostic.message.contains("canal duplicado")
        }),
        "diagnóstico preciso esperado; obtido: {diagnostics:?}"
    );
}

#[test]
fn no_sem_skin_com_atributos_de_skinning_reprova() {
    let mut doc = document();
    if let Some(node) = doc["nodes"][0].as_object_mut() {
        node.remove("skin");
    }
    let diagnostics = import(&doc).err().unwrap_or_default();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "ASSET_INVALID_SKIN"
                && diagnostic.json_pointer.as_deref() == Some("/nodes/0/skin")
                && diagnostic.message.contains("não declara skin")
        }),
        "diagnóstico de nó sem skin esperado; obtido: {diagnostics:?}"
    );
}

#[test]
fn mesh_skinned_sem_skin_node_reprova_mesmo_compartilhado() {
    let mut doc = document();
    let mut unskinned_node = doc["nodes"][0].clone();
    if let Some(node) = unskinned_node.as_object_mut() {
        node.remove("skin");
        node.insert("translation".into(), json!([2.0, 0.0, 0.0]));
    }
    if let Some(nodes) = doc["nodes"].as_array_mut() {
        nodes.push(unskinned_node);
    }
    let diagnostics = import(&doc).err().unwrap_or_default();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "ASSET_INVALID_SKIN"
                && diagnostic.json_pointer.as_deref() == Some("/nodes/2/skin")
        }),
        "instância sem skin do mesh compartilhado deve reprovar: {diagnostics:?}"
    );
}

#[test]
fn conjuntos_de_influencia_adicionais_reprovam_explicitamente() {
    for attribute in ["JOINTS_1", "WEIGHTS_1"] {
        let mut doc = document();
        doc["meshes"][0]["primitives"][0]["attributes"][attribute] = json!(1);
        let diagnostics = import(&doc).err().unwrap_or_default();
        let pointer = format!("/meshes/0/primitives/0/attributes/{attribute}");
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "ASSET_INVALID_GEOMETRY"
                    && diagnostic.json_pointer.as_deref() == Some(pointer.as_str())
                    && diagnostic.message.contains("não é suportado")
            }),
            "conjunto {attribute} deve reprovar explicitamente: {diagnostics:?}"
        );
    }
}
