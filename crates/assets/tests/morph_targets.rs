//! Fatia 14 da #159: importação de morph targets glTF.
use engine_artifact::ArtifactToolchain;
use engine_assets::{
    AnimationInterpolation, AnimationPath, GltfImporter, IMPORTER_VERSION, MAX_MORPH_TARGETS,
};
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

/// Triângulo com NORMAL/TANGENT base e 2 morph targets
/// POSITION/NORMAL/TANGENT; pesos default de mesh e override de nó;
/// animações `weights` LINEAR, STEP e CUBICSPLINE.
/// Accessors: 0 POSITION, 1 NORMAL, 2 TANGENT, 3..=5 target0,
/// 6..=8 target1, 9 tempos, 10 pesos linear/step, 11 pesos cubic.
fn document() -> Value {
    document_with_position_delta(0.5)
}

fn document_with_position_delta(delta_x: f32) -> Value {
    let mut buffer = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut add = |values: &[f32], count: usize, ty: &str, minmax: bool| {
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let offset = buffer.len();
        buffer.extend_from_slice(&bytes);
        while buffer.len() % 4 != 0 {
            buffer.push(0);
        }
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":bytes.len()}));
        let mut accessor =
            json!({"bufferView":views.len()-1,"componentType":5126,"count":count,"type":ty});
        if minmax {
            accessor["min"] = json!([-0.5, -0.5, 0.0]);
            accessor["max"] = json!([0.5, 0.5, 0.0]);
        }
        accessors.push(accessor);
        accessors.len() - 1
    };
    let positions = add(
        &[-0.5, -0.5, 0.0, 0.5, -0.5, 0.0, 0.0, 0.5, 0.0],
        3,
        "VEC3",
        true,
    );
    let normals = add(
        &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
        3,
        "VEC3",
        false,
    );
    let tangents = add(
        &[1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, -1.0],
        3,
        "VEC4",
        false,
    );
    let mut targets = Vec::new();
    for (dx, dn, dt) in [(delta_x, 1.0f32, 1.0f32), (0.0, 0.0, 0.0)] {
        let p = add(
            &[dx, 0.0, 0.0, dx, 0.0, 0.0, dx, 0.0, 0.0],
            3,
            "VEC3",
            false,
        );
        let n = add(
            &[dn, 0.0, 0.0, dn, 0.0, 0.0, dn, 0.0, 0.0],
            3,
            "VEC3",
            false,
        );
        let t = add(
            &[0.0, dt, 0.0, 0.0, dt, 0.0, 0.0, dt, 0.0],
            3,
            "VEC3",
            false,
        );
        targets.push(json!({"POSITION":p,"NORMAL":n,"TANGENT":t}));
    }
    let times = add(&[0.0, 1.0], 2, "SCALAR", false);
    // 2 targets x 2 keyframes: [0, 0] -> [1, 0.5].
    let weights = add(&[0.0, 0.0, 1.0, 0.5], 4, "SCALAR", false);
    // Cubic: [in, valor, out] x 2 keyframes x 2 targets.
    let cubic = add(
        &[
            0.0, 0.0, 0.0, 0.0, 1.0, 0.0, // keyframe 0
            1.0, 0.0, 1.0, 0.5, 0.0, 0.0, // keyframe 1
        ],
        12,
        "SCALAR",
        false,
    );
    json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0,"weights":[1.0,0.0]}],
        "meshes":[{"weights":[0.25,0.5],"primitives":[{
            "attributes":{"POSITION":positions,"NORMAL":normals,"TANGENT":tangents},
            "targets":targets
        }]}],
        "animations":[
            {"name":"linear","channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],
             "samplers":[{"input":times,"output":weights,"interpolation":"LINEAR"}]},
            {"name":"step","channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],
             "samplers":[{"input":times,"output":weights,"interpolation":"STEP"}]},
            {"name":"cubic","channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],
             "samplers":[{"input":times,"output":cubic,"interpolation":"CUBICSPLINE"}]}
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
fn morph_targets_pesos_e_canal_weights_importados() {
    assert_eq!(IMPORTER_VERSION, 18);
    assert_eq!(MAX_MORPH_TARGETS, 64);
    let asset = import(&document()).unwrap_or_else(|_| std::process::abort());
    let prim = &asset.meshes[0].primitives[0];
    assert_eq!(prim.morph_targets.len(), 2);
    assert_eq!(
        prim.morph_targets[0].positions.as_ref().map(|p| p[0]),
        Some([0.5, 0.0, 0.0])
    );
    assert_eq!(
        prim.morph_targets[0].normals.as_ref().map(|n| n[0]),
        Some([1.0, 0.0, 0.0])
    );
    // Tangente morph é delta xyz; handedness vem da base.
    assert_eq!(
        prim.morph_targets[0].tangents.as_ref().map(|t| t[0]),
        Some([0.0, 1.0, 0.0])
    );
    assert_eq!(asset.meshes[0].morph_weights, vec![0.25, 0.5]);
    assert_eq!(asset.nodes[0].morph_weights, Some(vec![1.0, 0.0]));
    assert_eq!(asset.animations.len(), 3);
    for (animation, interpolation) in asset.animations.iter().zip([
        AnimationInterpolation::Linear,
        AnimationInterpolation::Step,
        AnimationInterpolation::CubicSpline,
    ]) {
        assert_eq!(animation.channels[0].path, AnimationPath::Weights);
        assert_eq!(animation.samplers[0].interpolation, interpolation);
        // Sampler weights: escalar por target/keyframe, sem valores VEC.
        assert_eq!(animation.samplers[0].components, 2);
        assert!(animation.samplers[0].values.is_empty());
    }
    assert_eq!(
        asset.animations[0].samplers[0].scalar_values,
        vec![0.0, 0.0, 1.0, 0.5]
    );
    assert_eq!(asset.animations[2].samplers[0].scalar_values.len(), 12);
}

#[test]
fn sem_pesos_declarados_materializa_zeros() {
    let mut doc = document();
    doc["meshes"][0]
        .as_object_mut()
        .map(|mesh| mesh.remove("weights"));
    doc["nodes"][0]
        .as_object_mut()
        .map(|node| node.remove("weights"));
    let asset = import(&doc).unwrap_or_else(|_| std::process::abort());
    assert_eq!(asset.meshes[0].morph_weights, vec![0.0, 0.0]);
    assert_eq!(asset.nodes[0].morph_weights, None);
}

#[test]
fn sampler_weights_compartilhado_entre_nos_compativeis() {
    let mut doc = document();
    if let Some(nodes) = doc["nodes"].as_array_mut() {
        nodes.push(json!({"mesh":0}));
    }
    if let Some(channels) = doc["animations"][0]["channels"].as_array_mut() {
        channels.push(json!({"sampler":0,"target":{"node":1,"path":"weights"}}));
    }
    assert!(import(&doc).is_ok());
}

#[test]
fn morph_invalido_reprova_fail_closed() {
    type Mutate = Box<dyn Fn(&mut Value)>;
    let cases: Vec<Mutate> = vec![
        // Atributo desconhecido no target (UV fora da fatia).
        Box::new(|d| {
            d["meshes"][0]["primitives"][0]["targets"][0]["TEXCOORD_0"] = json!(0);
        }),
        // Conjuntos de atributos divergentes entre targets.
        Box::new(|d| {
            d["meshes"][0]["primitives"][0]["targets"][1]
                .as_object_mut()
                .map(|target| target.remove("NORMAL"));
        }),
        // Target vazio.
        Box::new(|d| {
            d["meshes"][0]["primitives"][0]["targets"] = json!([{}, {}]);
        }),
        // targets não é array / vazio / target não é objeto.
        Box::new(|d| d["meshes"][0]["primitives"][0]["targets"] = json!({})),
        Box::new(|d| d["meshes"][0]["primitives"][0]["targets"] = json!([])),
        Box::new(|d| d["meshes"][0]["weights"] = json!([])),
        Box::new(|d| d["meshes"][0]["primitives"][0]["targets"][0] = json!(0)),
        // Contagem de vértices divergente no delta.
        Box::new(|d| d["accessors"][3]["count"] = json!(2)),
        // Forma errada: tipo e componentType.
        Box::new(|d| d["accessors"][3]["type"] = json!("VEC2")),
        Box::new(|d| d["accessors"][3]["componentType"] = json!(5123)),
        Box::new(|d| d["accessors"][5]["type"] = json!("VEC4")),
        // NORMAL/TANGENT morph sem atributo base correspondente.
        Box::new(|d| {
            d["meshes"][0]["primitives"][0]["attributes"]
                .as_object_mut()
                .map(|attributes| attributes.remove("NORMAL"));
        }),
        Box::new(|d| {
            d["meshes"][0]["primitives"][0]["attributes"]
                .as_object_mut()
                .map(|attributes| attributes.remove("TANGENT"));
        }),
        // Pesos default: contagem e tipo.
        Box::new(|d| d["meshes"][0]["weights"] = json!([0.5])),
        Box::new(|d| d["meshes"][0]["weights"] = json!([0.5, "x"])),
        Box::new(|d| d["nodes"][0]["weights"] = json!([1.0])),
        Box::new(|d| d["nodes"][0]["weights"] = json!("x")),
        // Nó com weights sem mesh.
        Box::new(|d| {
            if let Some(nodes) = d["nodes"].as_array_mut() {
                nodes.push(json!({"weights":[0.0, 0.0]}));
            }
        }),
        // Canal weights: output com contagem errada.
        Box::new(|d| d["accessors"][10]["count"] = json!(3)),
        Box::new(|d| d["accessors"][11]["count"] = json!(8)),
        // Canal weights para nó sem mesh morph.
        Box::new(|d| {
            if let Some(nodes) = d["nodes"].as_array_mut() {
                nodes.push(json!({}));
            }
            d["animations"][0]["channels"][0]["target"]["node"] = json!(1);
        }),
        // Canal duplicado (node, weights).
        Box::new(|d| {
            let channel = d["animations"][0]["channels"][0].clone();
            if let Some(channels) = d["animations"][0]["channels"].as_array_mut() {
                channels.push(channel);
            }
        }),
        // Sampler weights compartilhado com canal TRS incompatível.
        Box::new(|d| {
            if let Some(channels) = d["animations"][0]["channels"].as_array_mut() {
                channels.push(json!({"sampler":0,"target":{"node":0,"path":"translation"}}));
            }
        }),
        // Primitivas da mesma mesh com números de targets divergentes.
        Box::new(|d| {
            let mut primitive = d["meshes"][0]["primitives"][0].clone();
            if let Some(targets) = primitive["targets"].as_array_mut() {
                targets.truncate(1);
            }
            if let Some(primitives) = d["meshes"][0]["primitives"].as_array_mut() {
                primitives.push(primitive);
            }
        }),
    ];
    for mutate in cases {
        let mut doc = document();
        mutate(&mut doc);
        assert!(import(&doc).is_err(), "deveria reprovar: {doc}");
    }
    // Delta não-finito reprova.
    assert!(import(&document_with_position_delta(f32::NAN)).is_err());
    assert!(import(&document_with_position_delta(f32::INFINITY)).is_err());
}

#[test]
fn extras_no_target_e_canal_weights_em_no_com_matrix() {
    // `extras` é metadado, não atributo morph.
    let mut doc = document();
    doc["meshes"][0]["primitives"][0]["targets"][0]["extras"] = json!({"name": "smile"});
    assert!(import(&doc).is_ok());
    // Nó com `matrix`: TRS bloqueia, pesos morph não.
    let mut doc = document();
    doc["nodes"][0]["matrix"] = json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    assert!(import(&doc).is_ok());
}

#[test]
fn teto_de_targets_por_primitiva_reprova() {
    let mut doc = document();
    let target = doc["meshes"][0]["primitives"][0]["targets"][0].clone();
    doc["meshes"][0]["primitives"][0]["targets"] =
        Value::Array(vec![target; MAX_MORPH_TARGETS + 1]);
    doc["meshes"][0]["weights"] = Value::Array(vec![json!(0.0); MAX_MORPH_TARGETS + 1]);
    doc["nodes"][0]
        .as_object_mut()
        .map(|node| node.remove("weights"));
    doc.as_object_mut().map(|root| root.remove("animations"));
    let diagnostics = import(&doc).err().unwrap_or_default();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "ASSET_LIMIT_EXCEEDED"
                && diagnostic
                    .json_pointer
                    .as_deref()
                    .is_some_and(|pointer| pointer.contains("targets"))
        }),
        "teto de targets esperado; obtido: {diagnostics:?}"
    );
}
