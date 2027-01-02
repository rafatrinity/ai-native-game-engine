//! Fatia 17 da #165: malhas glTF importadas no Vulkan lavapipe —
//! resolução compartilhada com o raster CPU, depth test e
//! determinismo no mesmo driver. Prova gated por
//! `VULKAN_LAVAPIPE_REQUIRED=1` (padrão dos demais testes lavapipe);
//! fronteira de vértices e erros estruturados rodam sem driver.
#![cfg(feature = "vulkan")]

use engine_artifact::ArtifactToolchain;
use engine_assets::{GltfImporter, ImportedAsset};
use engine_render::vulkan::{compile_graph_shaders, VulkanError};
use engine_render::{
    build_mesh_vertices_perspective, render_meshes_vulkan, MeshDraw, MeshPerspectiveView,
    BACKGROUND_RGBA,
};
use engine_scene::Transform;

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

/// Quad glTF real (importer de verdade): posições, normais +Z, índices
/// e material PBR com a cor pedida, buffer em data URI.
fn quad_asset(color: [f32; 4]) -> ImportedAsset {
    let mut buffer = Vec::new();
    for position in [
        [-0.5f32, -0.5, 0.0],
        [0.5, -0.5, 0.0],
        [0.5, 0.5, 0.0],
        [-0.5, 0.5, 0.0],
    ] {
        for component in position {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
    }
    for _ in 0..4 {
        for component in [0.0f32, 0.0, 1.0] {
            buffer.extend_from_slice(&component.to_le_bytes());
        }
    }
    for index in [0u16, 1, 2, 0, 2, 3] {
        buffer.extend_from_slice(&index.to_le_bytes());
    }
    let document = format!(
        r#"{{
        "asset": {{"version": "2.0"}},
        "scene": 0,
        "scenes": [{{"nodes": [0]}}],
        "nodes": [{{"mesh": 0}}],
        "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 2, "material": 0}}]}}],
        "materials": [{{"alphaMode": "{}", "pbrMetallicRoughness": {{"baseColorFactor": [{}, {}, {}, {}], "metallicFactor": 0.0, "roughnessFactor": 0.9}}}}],
        "buffers": [{{"byteLength": {}, "uri": "data:application/octet-stream;base64,{}"}}],
        "bufferViews": [
            {{"buffer": 0, "byteOffset": 0, "byteLength": 48}},
            {{"buffer": 0, "byteOffset": 48, "byteLength": 48}},
            {{"buffer": 0, "byteOffset": 96, "byteLength": 12}}
        ],
        "accessors": [
            {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-0.5, -0.5, 0.0], "max": [0.5, 0.5, 0.0]}},
            {{"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"}},
            {{"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"}}
        ]
    }}"#,
        if color[3] < 1.0 { "BLEND" } else { "OPAQUE" },
        color[0],
        color[1],
        color[2],
        color[3],
        buffer.len(),
        base64_encode(&buffer)
    );
    let importer = GltfImporter::new(
        ArtifactToolchain {
            name: "engine-assets".into(),
            version: "0.1.0".into(),
            checksum: format!("sha256:{}", "a".repeat(64)),
        },
        "x86_64-unknown-linux-gnu",
    );
    importer
        .import("assets/quad.gltf", document.as_bytes(), &|_, _| None)
        .unwrap_or_else(|_| std::process::abort())
}

fn view() -> MeshPerspectiveView {
    MeshPerspectiveView {
        width: 64,
        height: 64,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    }
}

fn draw(asset: &ImportedAsset, z: f64) -> MeshDraw<'_> {
    MeshDraw {
        asset,
        transform: Transform {
            position: [0.0, 0.0, z],
            ..Transform::default()
        }
        .into(),
        animation: None,
    }
}

fn center(frame: &engine_render::Rgba8Frame) -> [u8; 4] {
    let i = ((32 * 64) + 32) * 4;
    frame.pixels[i..i + 4]
        .try_into()
        .unwrap_or_else(|_| std::process::abort())
}

#[test]
fn vertices_resolvidos_e_erros_antes_do_driver() {
    let red = quad_asset([1.0, 0.0, 0.0, 1.0]);
    let (vertices, warnings, triangles) =
        build_mesh_vertices_perspective(&[draw(&red, 0.0)], view(), &[])
            .unwrap_or_else(|_| std::process::abort());
    assert_eq!(triangles, 2);
    assert_eq!(vertices.len(), 6);
    assert!(warnings.is_empty());
    assert!(vertices.iter().all(|v| !v.blended));
    assert!(
        vertices.iter().all(|v| v.color[0] > v.color[1]),
        "cor por vértice sombreada vermelha: {vertices:?}"
    );
    assert!(
        vertices
            .iter()
            .all(|v| (0.0..=1.0).contains(&v.position_ndc[2])),
        "depth NDC Vulkan em [0,1]"
    );

    // SPIR-V lixo e vista inválida reprovam antes de tocar no driver.
    let bad_spirv = render_meshes_vulkan(&[draw(&red, 0.0)], view(), &[], &[1, 2, 3], &[0; 4]);
    assert!(matches!(bad_spirv, Err(VulkanError::InvalidSpirv { .. })));
    let mut bad_view = view();
    bad_view.fov_deg = 0.0;
    let spirv = [0x03, 0x02, 0x23, 0x07];
    let invalid = render_meshes_vulkan(&[draw(&red, 0.0)], bad_view, &[], &spirv, &spirv);
    assert!(matches!(invalid, Err(VulkanError::InvalidMesh(_))));
    let mut huge = view();
    huge.width = 8192;
    let invalid = render_meshes_vulkan(&[draw(&red, 0.0)], huge, &[], &spirv, &spirv);
    assert!(matches!(
        invalid,
        Err(VulkanError::InvalidDimensions { .. })
    ));
}

#[test]
fn malha_gltf_no_lavapipe_oclusao_e_determinismo() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let work =
        std::env::temp_dir().join(format!("engine-render-vulkan-mesh-{}", std::process::id()));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_graph_shaders(&work)?;

    let red = quad_asset([1.0, 0.0, 0.0, 1.0]);
    let green = quad_asset([0.0, 1.0, 0.0, 1.0]);
    // Vermelho perto (z=1), verde longe (z=-1): depth decide, não a ordem.
    let draws = [draw(&green, -1.0), draw(&red, 1.0)];
    let first = render_meshes_vulkan(&draws, view(), &[], &vertex_spirv, &fragment_spirv)?;
    let second = render_meshes_vulkan(&draws, view(), &[], &vertex_spirv, &fragment_spirv)?;
    assert_eq!(first.frame, second.frame, "determinismo no mesmo driver");
    assert_eq!(first.triangles_drawn, 4);
    let px = center(&first.frame);
    assert!(px[0] > px[1], "vermelho próximo vence: {px:?}");
    assert_ne!(px, BACKGROUND_RGBA);
    assert_eq!(&first.frame.pixels[0..4], &BACKGROUND_RGBA);

    let reversed = [draws[1], draws[0]];
    let flipped = render_meshes_vulkan(&reversed, view(), &[], &vertex_spirv, &fragment_spirv)?;
    assert_eq!(first.frame, flipped.frame, "oclusão independente da ordem");

    // Alpha do destino também deve ser composto: BLEND vermelho 50% sobre
    // opaco azul mantém alpha final 1.0 (não 0.5, que denunciaria overwrite).
    let translucent_red = quad_asset([1.0, 0.0, 0.0, 0.5]);
    let opaque_blue = quad_asset([0.0, 0.0, 1.0, 1.0]);
    let layered = [draw(&opaque_blue, -1.0), draw(&translucent_red, 1.0)];
    let composited = render_meshes_vulkan(&layered, view(), &[], &vertex_spirv, &fragment_spirv)?;
    let blended_px = center(&composited.frame);
    assert_eq!(
        blended_px[3], 255,
        "alpha composto sobre destino opaco: {blended_px:?}"
    );
    assert!(
        (i16::from(blended_px[0]) - i16::from(blended_px[2])).abs() <= 1,
        "mistura 50/50 vermelho+azul: {blended_px:?}"
    );
    assert!(
        blended_px[1] < blended_px[0],
        "canal verde deve permanecer ausente: {blended_px:?}"
    );
    Ok(())
}
