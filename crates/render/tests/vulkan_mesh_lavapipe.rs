//! Fatia 17 da #165 e fatia 18 da #167 (PBR por fragmento): malhas glTF importadas no Vulkan lavapipe —
//! resolução compartilhada com o raster CPU, depth test e
//! determinismo no mesmo driver. Prova gated por
//! `VULKAN_LAVAPIPE_REQUIRED=1` (padrão dos demais testes lavapipe);
//! fronteira de vértices e erros estruturados rodam sem driver.
#![cfg(feature = "vulkan")]

use engine_artifact::{ArtifactIdentity, ArtifactInputFile, ArtifactProvenance, ArtifactToolchain};
use engine_assets::{
    AlphaMode, DecodedImage, FilterMode, GltfImporter, ImportedAsset, Mesh, PbrMaterial, Primitive,
    Sampler, Texture, TextureImage, TextureRef, WrapMode,
};
use engine_render::vulkan::{compile_graph_shaders, compile_mesh_pbr_shaders, VulkanError};
use engine_render::{
    build_mesh_vertices_perspective, render_meshes_vulkan, render_meshes_vulkan_pbr, MeshDraw,
    MeshLight, MeshLightKind, MeshPerspectiveView, BACKGROUND_RGBA,
};
use engine_scene::Transform;

/// Serializa os testes gated deste arquivo: criação paralela de
/// devices lavapipe segfaulta no llvmpipe do CI (flake SIGSEGV
/// conhecido, agravado a cada fatia com mais renders PBR). As
/// asserções não mudam; só um teste usa o driver por vez.
fn lavapipe_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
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
fn vertices_resolvidos_e_erros_antes_do_driver() -> Result<(), Box<dyn std::error::Error>> {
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
    Ok(())
}

#[test]
fn malha_gltf_no_lavapipe_oclusao_e_determinismo() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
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

/// Quad direto (sem importer) com UV/tangentes e os cinco slots de
/// textura: baseColor 2×1 (vermelho|azul, alpha parametrizado),
/// metallicRoughness, normal flat, occlusion branca e emissive preta.
fn textured_quad_asset(
    alpha_mode: AlphaMode,
    left_alpha: u8,
) -> Result<ImportedAsset, Box<dyn std::error::Error>> {
    let texture = |width: u32, pixels: Vec<u8>| Texture {
        sampler: Sampler {
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            wrap_s: WrapMode::ClampToEdge,
            wrap_t: WrapMode::ClampToEdge,
        },
        image: TextureImage::Decoded(DecodedImage {
            width,
            height: 1,
            pixels,
        }),
    };
    let slot = |texture: usize| {
        Some(TextureRef {
            texture,
            tex_coord: 0,
            scale: None,
            strength: None,
        })
    };
    Ok(ImportedAsset {
        content_hash: "sha256:00".into(),
        provenance: ArtifactProvenance::new(ArtifactIdentity {
            source: ArtifactInputFile {
                path: "assets/quad.gltf".into(),
                sha256: format!("sha256:{}", "0".repeat(64)),
            },
            includes: vec![],
            defines: Default::default(),
            toolchain: ArtifactToolchain {
                name: "test".into(),
                version: "0".into(),
                checksum: format!("sha256:{}", "a".repeat(64)),
            },
            target: "test".into(),
            options: Default::default(),
            dependencies: vec![],
        })?,
        dependencies: vec![],
        meshes: vec![Mesh {
            name: None,
            primitives: vec![Primitive {
                positions: vec![
                    [-0.5, -0.5, 0.0],
                    [0.5, -0.5, 0.0],
                    [0.5, 0.5, 0.0],
                    [-0.5, 0.5, 0.0],
                ],
                normals: Some(vec![[0.0, 0.0, 1.0]; 4]),
                tex_coords: Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]),
                tangents: Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]),
                indices: vec![0, 1, 2, 0, 2, 3],
                material: Some(0),
                joints: None,
                weights: None,
                morph_targets: vec![],
            }],
            morph_weights: vec![],
        }],
        materials: vec![PbrMaterial {
            name: None,
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            metallic_factor: 0.0,
            roughness_factor: 0.9,
            emissive_factor: [1.0, 1.0, 1.0],
            alpha_mode,
            alpha_cutoff: 0.5,
            double_sided: false,
            base_color_texture: slot(0),
            metallic_roughness_texture: slot(1),
            normal_texture: slot(2),
            occlusion_texture: slot(3),
            emissive_texture: slot(4),
            emissive_strength: 1.0,
            unlit: false,
            ior: 1.5,
            specular_factor: 1.0,
            specular_color_factor: [1.0, 1.0, 1.0],
            specular_texture: None,
            specular_color_texture: None,
            clearcoat_factor: 0.0,
            clearcoat_texture: None,
            clearcoat_roughness_factor: 0.0,
            clearcoat_roughness_texture: None,
            clearcoat_normal_texture: None,
            sheen_color_factor: [0.0, 0.0, 0.0],
            sheen_color_texture: None,
            sheen_roughness_factor: 0.0,
            sheen_roughness_texture: None,
            transmission_factor: 0.0,
            transmission_texture: None,
            thickness_factor: 0.0,
            thickness_texture: None,
            attenuation_distance: None,
            attenuation_color: [1.0, 1.0, 1.0],
            anisotropy_strength: 0.0,
            anisotropy_rotation: 0.0,
            anisotropy_texture: None,
            iridescence_factor: 0.0,
            iridescence_texture: None,
            iridescence_ior: 1.3,
            iridescence_thickness_minimum: 100.0,
            iridescence_thickness_maximum: 400.0,
            iridescence_thickness_texture: None,
            diffuse_transmission_factor: 0.0,
            diffuse_transmission_texture: None,
            diffuse_transmission_color_factor: [1.0, 1.0, 1.0],
            diffuse_transmission_color_texture: None,
            volume_extension_present: false,
            dispersion_extension_present: false,
            dispersion_factor: 0.0,
            specular_glossiness_extension_present: false,
            specular_glossiness_diffuse_factor: [1.0, 1.0, 1.0, 1.0],
            specular_glossiness_diffuse_texture: None,
            specular_glossiness_specular_factor: [1.0, 1.0, 1.0],
            specular_glossiness_glossiness_factor: 1.0,
            specular_glossiness_texture: None,
        }],
        ktx2_textures: vec![],
        textures: vec![
            texture(2, vec![255, 0, 0, left_alpha, 0, 0, 255, 255]),
            texture(1, vec![0, 255, 0, 255]),
            texture(1, vec![128, 128, 255, 255]),
            texture(1, vec![255, 255, 255, 255]),
            texture(1, vec![0, 0, 0, 255]),
        ],
        nodes: vec![],
        scene_roots: vec![],
        skins: vec![],
        animations: vec![],
        cameras: vec![],
        lights: vec![],
    })
}

fn pixel(
    frame: &engine_render::Rgba8Frame,
    x: usize,
    y: usize,
) -> Result<[u8; 4], std::array::TryFromSliceError> {
    let i = ((y * 64) + x) * 4;
    frame.pixels[i..i + 4].try_into()
}

#[test]
fn pbr_erros_antes_do_driver() -> Result<(), Box<dyn std::error::Error>> {
    let asset = textured_quad_asset(AlphaMode::Opaque, 255)?;
    let bad_spirv =
        render_meshes_vulkan_pbr(&[draw(&asset, 0.0)], view(), &[], &[1, 2, 3], &[0; 4]);
    assert!(matches!(bad_spirv, Err(VulkanError::InvalidSpirv { .. })));
    let spirv = [0x03, 0x02, 0x23, 0x07];
    let mut bad_view = view();
    bad_view.near = 0.0;
    let invalid = render_meshes_vulkan_pbr(&[draw(&asset, 0.0)], bad_view, &[], &spirv, &spirv);
    assert!(matches!(invalid, Err(VulkanError::InvalidMesh(_))));
    let mut huge = view();
    huge.height = 8192;
    let invalid = render_meshes_vulkan_pbr(&[draw(&asset, 0.0)], huge, &[], &spirv, &spirv);
    assert!(matches!(
        invalid,
        Err(VulkanError::InvalidDimensions { .. })
    ));
    Ok(())
}

#[test]
fn pbr_por_fragmento_no_lavapipe_textura_mask_e_determinismo(
) -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work =
        std::env::temp_dir().join(format!("engine-render-vulkan-pbr-{}", std::process::id()));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    let shadow_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0; 3],
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: true,
    };

    // Textura amostrada por fragmento: mesmo quad, metade esquerda
    // vermelha e direita azul (por vértice seria uma cor só).
    let mut opaque = textured_quad_asset(AlphaMode::Opaque, 255)?;
    // A aresta esquerda fica mais distante. No pixel x=33, a
    // interpolação perspectiva correta leva u acima de 0.5 (azul);
    // interpolação affine com W=1 manteria u abaixo de 0.5 (vermelho).
    opaque.meshes[0].primitives[0].positions[0][2] = -1.0;
    opaque.meshes[0].primitives[0].positions[3][2] = -1.0;
    let draws = [draw(&opaque, 0.0)];
    let first = render_meshes_vulkan_pbr(
        &draws,
        view(),
        &[shadow_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let second = render_meshes_vulkan_pbr(
        &draws,
        view(),
        &[shadow_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    assert_eq!(first.frame, second.frame, "determinismo no mesmo driver");
    assert_eq!(first.triangles_drawn, 2);
    let left = pixel(&first.frame, 26, 32)?;
    let right = pixel(&first.frame, 38, 32)?;
    assert!(left[0] > left[2], "esquerda vermelha da textura: {left:?}");
    assert!(right[2] > right[0], "direita azul da textura: {right:?}");
    let perspective_probe = pixel(&first.frame, 33, 32)?;
    assert!(
        perspective_probe[2] > perspective_probe[0],
        "UV precisa de interpolação perspectiva (azul em x=33): {perspective_probe:?}"
    );
    assert_eq!(&first.frame.pixels[0..4], &BACKGROUND_RGBA);

    // Mask decide por fragmento: metade transparente vira fundo, a
    // outra metade do mesmo quad continua visível.
    let masked = textured_quad_asset(AlphaMode::Mask, 0)?;
    let masked_draws = [draw(&masked, 0.0)];
    let cut = render_meshes_vulkan_pbr(
        &masked_draws,
        view(),
        &[shadow_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    assert_eq!(pixel(&cut.frame, 26, 32)?, BACKGROUND_RGBA, "mask recortou");
    let kept = pixel(&cut.frame, 38, 32)?;
    assert!(kept[2] > kept[0], "mask manteve o azul: {kept:?}");

    // Luz exatamente oposta à vista no centro: toLight + view = 0.
    // O halfway degenerado cai para `view` (mesmo fallback do CPU),
    // sem NaN apagando o fragmento: só o ambiente permanece (sem
    // luzes entraria a luz fixa legada, então não compara com []).
    let opposite_light = MeshLight {
        direction: [0.0, 0.0, 1.0],
        cast_shadow: false,
        ..shadow_light
    };
    let opposite = render_meshes_vulkan_pbr(
        &draws,
        view(),
        &[opposite_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let center_px = pixel(&opposite.frame, 32, 32)?;
    assert!(
        center_px[2] > center_px[0] && center_px[2] > 0,
        "halfway degenerado não apaga o centro: {center_px:?}"
    );
    Ok(())
}

#[test]
fn pbr_unlit_e_emissive_strength_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-ext-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    // Unlit vermelho puro: sem iluminação, centro saturado em R.
    let mut unlit = quad_asset([1.0, 0.0, 0.0, 1.0]);
    unlit.materials[0].unlit = true;
    let out = render_meshes_vulkan_pbr(
        &[draw(&unlit, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let px = pixel(&out.frame, 32, 32)?;
    assert_eq!(px, [255, 0, 0, 255], "unlit puro no Vulkan: {px:?}");
    // Emissive strength: preto emissivo fraco vs strength 8.
    let mut weak = quad_asset([0.0, 0.0, 0.0, 1.0]);
    weak.materials[0].emissive_factor = [0.1, 0.0, 0.0];
    let weak_out = render_meshes_vulkan_pbr(
        &[draw(&weak, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut strong = weak.clone();
    strong.materials[0].emissive_strength = 8.0;
    let strong_out = render_meshes_vulkan_pbr(
        &[draw(&strong, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    assert!(
        pixel(&strong_out.frame, 32, 32)?[0] > pixel(&weak_out.frame, 32, 32)?[0] + 80,
        "strength escala emissivo no Vulkan"
    );
    Ok(())
}

#[test]
fn pbr_ior_specular_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-ior-specular-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    let mut no_specular = quad_asset([0.0, 0.0, 0.0, 1.0]);
    no_specular.materials[0].roughness_factor = 0.5;
    no_specular.materials[0].specular_factor = 0.0;
    let dark = render_meshes_vulkan_pbr(
        &[draw(&no_specular, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut strong_red = no_specular.clone();
    strong_red.materials[0].specular_factor = 1.0;
    strong_red.materials[0].ior = 0.0;
    strong_red.materials[0].specular_color_factor = [1.0, 0.0, 0.0];
    let bright = render_meshes_vulkan_pbr(
        &[draw(&strong_red, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let dark_px = pixel(&dark.frame, 32, 32)?;
    let bright_px = pixel(&bright.frame, 32, 32)?;
    assert!(
        bright_px[0] > dark_px[0] + 40 && bright_px[0] > bright_px[1] + 40,
        "ior/specular no Vulkan: {bright_px:?} vs {dark_px:?}"
    );
    Ok(())
}

#[test]
fn pbr_clearcoat_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-clearcoat-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    let mut dark_asset = quad_asset([0.0, 0.0, 0.0, 1.0]);
    dark_asset.materials[0].specular_factor = 0.0;
    dark_asset.materials[0].ior = 0.0;
    let dark = render_meshes_vulkan_pbr(
        &[draw(&dark_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut coated = dark_asset.clone();
    coated.materials[0].clearcoat_factor = 1.0;
    coated.materials[0].clearcoat_roughness_factor = 0.5;
    let bright = render_meshes_vulkan_pbr(
        &[draw(&coated, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut other_base_ior = coated.clone();
    other_base_ior.materials[0].ior = 2.5;
    let other_ior = render_meshes_vulkan_pbr(
        &[draw(&other_base_ior, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let dark_px = pixel(&dark.frame, 32, 32)?;
    let bright_px = pixel(&bright.frame, 32, 32)?;
    let other_ior_px = pixel(&other_ior.frame, 32, 32)?;
    assert!(
        bright_px[0] > dark_px[0],
        "clearcoat deve acrescentar reflexão: {bright_px:?} vs {dark_px:?}"
    );
    assert_eq!(
        bright_px, other_ior_px,
        "F0 clearcoat no Vulkan independe do IOR da base"
    );
    Ok(())
}

#[test]
fn pbr_sheen_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-sheen-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    let mut dark_asset = quad_asset([0.0, 0.0, 0.0, 1.0]);
    dark_asset.materials[0].specular_factor = 0.0;
    let dark = render_meshes_vulkan_pbr(
        &[draw(&dark_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut sheened = dark_asset.clone();
    sheened.materials[0].sheen_color_factor = [1.0, 0.0, 0.0];
    sheened.materials[0].sheen_roughness_factor = 1.0;
    let bright = render_meshes_vulkan_pbr(
        &[draw(&sheened, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let dark_px = pixel(&dark.frame, 32, 32)?;
    let bright_px = pixel(&bright.frame, 32, 32)?;
    assert!(
        bright_px[0] > dark_px[0] + 10 && bright_px[0] > bright_px[1] + 10,
        "sheen vermelho no Vulkan: {bright_px:?} vs {dark_px:?}"
    );
    Ok(())
}

#[test]
fn pbr_transmission_volume_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-transmission-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    // Luz frontal default: transmissão apaga o difuso branco.
    let mut opaque_asset = quad_asset([1.0, 1.0, 1.0, 1.0]);
    opaque_asset.materials[0].specular_factor = 0.0;
    let opaque = render_meshes_vulkan_pbr(
        &[draw(&opaque_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut transmitted_asset = opaque_asset.clone();
    transmitted_asset.materials[0].transmission_factor = 1.0;
    let transmitted = render_meshes_vulkan_pbr(
        &[draw(&transmitted_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let opaque_px = pixel(&opaque.frame, 32, 32)?;
    let transmitted_px = pixel(&transmitted.frame, 32, 32)?;
    assert!(
        opaque_px[0] > transmitted_px[0] + 20,
        "transmissão apaga difuso frontal no Vulkan: {transmitted_px:?} vs {opaque_px:?}"
    );
    // Volume: thickness = attenuationDistance e cor vermelha =>
    // verde/azul absorvidos na luz de trás atravessando.
    let back_light = engine_render::MeshLight {
        kind: engine_render::MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let mut volumed_asset = transmitted_asset.clone();
    volumed_asset.materials[0].thickness_factor = 1.0;
    volumed_asset.materials[0].attenuation_distance = Some(1.0);
    volumed_asset.materials[0].attenuation_color = [1.0, 0.0, 0.0];
    let volumed = render_meshes_vulkan_pbr(
        &[draw(&volumed_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let volume_px = pixel(&volumed.frame, 32, 32)?;
    assert!(
        volume_px[0] > volume_px[1] + 20,
        "volume atenua verde/azul no Vulkan: {volume_px:?}"
    );
    Ok(())
}

#[test]
fn pbr_anisotropy_iridescence_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-anisotropy-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    // Albedo preto: só especular. Luz lateral desloca o half em +X;
    // anisotropia (frame derivado, quad sem tangente) alonga o GGX.
    // Também prova os 17 slots textura+sampler (bindings 5-38)
    // acima do default wgpu de 16 por stage.
    let side_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0; 3],
        direction: [-0.6, 0.0, -0.8],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let mut legacy_asset = quad_asset([0.0, 0.0, 0.0, 1.0]);
    legacy_asset.materials[0].roughness_factor = 0.35;
    let legacy = render_meshes_vulkan_pbr(
        &[draw(&legacy_asset, 0.0)],
        view(),
        &[side_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut aniso_asset = legacy_asset.clone();
    aniso_asset.materials[0].anisotropy_strength = 1.0;
    let stretched = render_meshes_vulkan_pbr(
        &[draw(&aniso_asset, 0.0)],
        view(),
        &[side_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let legacy_px = pixel(&legacy.frame, 32, 32)?;
    let stretched_px = pixel(&stretched.frame, 32, 32)?;
    assert!(
        stretched_px[0] > legacy_px[0] + 20,
        "anisotropia alonga o highlight no Vulkan: {stretched_px:?} vs {legacy_px:?}"
    );
    aniso_asset.materials[0].anisotropy_rotation = std::f32::consts::FRAC_PI_2;
    let rotated = render_meshes_vulkan_pbr(
        &[draw(&aniso_asset, 0.0)],
        view(),
        &[side_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let rotated_px = pixel(&rotated.frame, 32, 32)?;
    assert!(
        stretched_px[0] > rotated_px[0] + 20,
        "rotação gira o eixo anisotrópico no Vulkan: {rotated_px:?} vs {stretched_px:?}"
    );
    // Iridescência: filme de 400 nm tinge o F0 (R alto, G baixo).
    let front_light = MeshLight {
        direction: [0.0, 0.0, -1.0],
        ..side_light
    };
    let mut film_asset = legacy_asset.clone();
    film_asset.materials[0].roughness_factor = 0.5;
    film_asset.materials[0].iridescence_factor = 1.0;
    let tinted = render_meshes_vulkan_pbr(
        &[draw(&film_asset, 0.0)],
        view(),
        &[front_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let tinted_px = pixel(&tinted.frame, 32, 32)?;
    assert!(
        tinted_px[0] > tinted_px[1] + 20,
        "thin-film tinge o F0 no Vulkan: {tinted_px:?}"
    );
    Ok(())
}

#[test]
fn pbr_diffuse_transmission_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-diffuse-transmission-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    // Também prova os 19 slots textura+sampler (bindings 5-42)
    // acima do default wgpu de 16 por stage.
    let mut opaque_asset = quad_asset([1.0, 1.0, 1.0, 1.0]);
    opaque_asset.materials[0].specular_factor = 0.0;
    let opaque = render_meshes_vulkan_pbr(
        &[draw(&opaque_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    // Luz frontal default: factor 1 apaga o difuso frontal.
    let mut transmitted_asset = opaque_asset.clone();
    transmitted_asset.materials[0].diffuse_transmission_factor = 1.0;
    transmitted_asset.materials[0].diffuse_transmission_color_factor = [1.0, 0.0, 0.0];
    let transmitted = render_meshes_vulkan_pbr(
        &[draw(&transmitted_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let opaque_px = pixel(&opaque.frame, 32, 32)?;
    let transmitted_px = pixel(&transmitted.frame, 32, 32)?;
    assert!(
        opaque_px[0] > transmitted_px[0] + 20,
        "transmissão difusa reduz frontal no Vulkan: {transmitted_px:?} vs {opaque_px:?}"
    );
    // Luz de trás: tinge só de vermelho (cor transmitida, sem
    // baseColor — albedo branco aqui, verde/azul ausentes).
    let back_light = engine_render::MeshLight {
        kind: engine_render::MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let back = render_meshes_vulkan_pbr(
        &[draw(&transmitted_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let back_px = pixel(&back.frame, 32, 32)?;
    assert!(
        back_px[0] > back_px[1] + 20 && back_px[0] > 200,
        "luz de trás tinge pela diffuseTransmissionColor no Vulkan: {back_px:?}"
    );
    // Factor 0 com cor declarada = legado (mesmo pixel do opaco).
    let mut zero_asset = opaque_asset.clone();
    zero_asset.materials[0].diffuse_transmission_color_factor = [1.0, 0.0, 0.0];
    let zero = render_meshes_vulkan_pbr(
        &[draw(&zero_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let opaque_back = render_meshes_vulkan_pbr(
        &[draw(&opaque_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    assert_eq!(
        pixel(&zero.frame, 32, 32)?,
        pixel(&opaque_back.frame, 32, 32)?,
        "factor 0 = legado no Vulkan"
    );
    Ok(())
}

#[test]
fn pbr_dispersion_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-dispersion-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    let back_light = engine_render::MeshLight {
        kind: engine_render::MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 0.5,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let mut plain_asset = quad_asset([1.0, 1.0, 1.0, 1.0]);
    plain_asset.materials[0].specular_factor = 0.0;
    plain_asset.materials[0].transmission_factor = 1.0;
    plain_asset.materials[0].volume_extension_present = true;
    plain_asset.materials[0].dispersion_extension_present = true;
    plain_asset.materials[0].thickness_factor = 1.0;
    let plain = render_meshes_vulkan_pbr(
        &[draw(&plain_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let plain_px = pixel(&plain.frame, 32, 32)?;
    // Dispersion máxima efetiva (clamp 20): pesos [0.5, 1, 1.5]
    // separam R < G < B no BTDF de trás, mesma semântica do CPU.
    let mut dispersed_asset = plain_asset.clone();
    dispersed_asset.materials[0].dispersion_factor = 20.0;
    let dispersed = render_meshes_vulkan_pbr(
        &[draw(&dispersed_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let dispersed_px = pixel(&dispersed.frame, 32, 32)?;
    assert!(
        dispersed_px[0] + 20 < dispersed_px[1] && dispersed_px[1] + 20 < dispersed_px[2],
        "dispersion separa canais R<G<B no Vulkan: {dispersed_px:?}"
    );
    assert!(
        plain_px[0] > dispersed_px[0] + 20 && dispersed_px[2] > plain_px[2] + 20,
        "vermelho reduz e azul aumenta vs legado no Vulkan: {dispersed_px:?} vs {plain_px:?}"
    );
    // Sem transmissão, dispersion é legado (mesmo pixel do opaco).
    let mut opaque_asset = quad_asset([1.0, 1.0, 1.0, 1.0]);
    opaque_asset.materials[0].specular_factor = 0.0;
    opaque_asset.materials[0].volume_extension_present = true;
    opaque_asset.materials[0].dispersion_extension_present = true;
    let opaque = render_meshes_vulkan_pbr(
        &[draw(&opaque_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    opaque_asset.materials[0].dispersion_factor = 2.04;
    let opaque_dispersed = render_meshes_vulkan_pbr(
        &[draw(&opaque_asset, 0.0)],
        view(),
        &[back_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    assert_eq!(
        pixel(&opaque_dispersed.frame, 32, 32)?,
        pixel(&opaque.frame, 32, 32)?,
        "dispersion sem transmissão = legado no Vulkan"
    );
    Ok(())
}

#[test]
fn pbr_specular_glossiness_no_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    let _guard = lavapipe_guard();
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-pbr-specular-glossiness-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_mesh_pbr_shaders(&work)?;
    // Também prova os 21 slots textura+sampler (bindings 5-46)
    // acima do default wgpu de 16 por stage.
    // SG difuso vermelho/specular preto/glossiness 0.1 equivale ao
    // MR vermelho roughness 0.9/specular 0 (fallback MR ignorado).
    let mut mr_asset = quad_asset([1.0, 0.0, 0.0, 1.0]);
    mr_asset.materials[0].specular_factor = 0.0;
    let mr = render_meshes_vulkan_pbr(
        &[draw(&mr_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut sg_asset = quad_asset([0.0, 1.0, 0.0, 1.0]);
    sg_asset.materials[0].metallic_factor = 1.0;
    sg_asset.materials[0].roughness_factor = 0.0;
    sg_asset.materials[0].specular_glossiness_extension_present = true;
    sg_asset.materials[0].specular_glossiness_diffuse_factor = [1.0, 0.0, 0.0, 1.0];
    sg_asset.materials[0].specular_glossiness_specular_factor = [0.0, 0.0, 0.0];
    sg_asset.materials[0].specular_glossiness_glossiness_factor = 0.1;
    let sg = render_meshes_vulkan_pbr(
        &[draw(&sg_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mr_px = pixel(&mr.frame, 32, 32)?;
    let sg_px = pixel(&sg.frame, 32, 32)?;
    assert!(
        sg_px[0] > sg_px[1] + 40,
        "difuso SG tinge no Vulkan: {sg_px:?}"
    );
    for channel in 0..3 {
        assert!(
            (i16::from(sg_px[channel]) - i16::from(mr_px[channel])).abs() <= 1,
            "SG difuso = MR equivalente no Vulkan: {sg_px:?} vs {mr_px:?}"
        );
    }
    // Specular/glossiness com luz frontal: glossiness 1 concentra
    // o highlight, 0 espalha.
    let frontal_light = engine_render::MeshLight {
        kind: engine_render::MeshLightKind::Directional,
        position: [0.0, 0.0, 2.0],
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let mut glossy_asset = quad_asset([1.0, 1.0, 1.0, 1.0]);
    glossy_asset.materials[0].specular_glossiness_extension_present = true;
    glossy_asset.materials[0].specular_glossiness_diffuse_factor = [0.0, 0.0, 0.0, 1.0];
    glossy_asset.materials[0].specular_glossiness_specular_factor = [1.0, 1.0, 1.0];
    glossy_asset.materials[0].specular_glossiness_glossiness_factor = 1.0;
    let glossy = render_meshes_vulkan_pbr(
        &[draw(&glossy_asset, 0.0)],
        view(),
        &[frontal_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let mut rough_asset = glossy_asset.clone();
    rough_asset.materials[0].specular_glossiness_glossiness_factor = 0.0;
    let rough = render_meshes_vulkan_pbr(
        &[draw(&rough_asset, 0.0)],
        view(),
        &[frontal_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let glossy_px = pixel(&glossy.frame, 32, 32)?;
    let rough_px = pixel(&rough.frame, 32, 32)?;
    assert!(
        glossy_px[0] > rough_px[0] + 40,
        "glossiness concentra o specular no Vulkan: {glossy_px:?} vs {rough_px:?}"
    );
    // Texturas SG (slots 19/20): diffuseTexture esquerda vermelha/
    // direita azul; specularGlossinessTexture tinge o F0 igual.
    let slot = |texture: usize| {
        Some(TextureRef {
            texture,
            tex_coord: 0,
            scale: None,
            strength: None,
        })
    };
    let mut diffuse_tex_asset = textured_quad_asset(AlphaMode::Opaque, 255)?;
    diffuse_tex_asset.materials[0].emissive_factor = [0.0, 0.0, 0.0];
    diffuse_tex_asset.materials[0].specular_glossiness_extension_present = true;
    diffuse_tex_asset.materials[0].specular_glossiness_diffuse_factor = [1.0, 1.0, 1.0, 1.0];
    diffuse_tex_asset.materials[0].specular_glossiness_diffuse_texture = slot(0);
    diffuse_tex_asset.materials[0].specular_glossiness_specular_factor = [0.0, 0.0, 0.0];
    diffuse_tex_asset.materials[0].specular_glossiness_glossiness_factor = 0.0;
    let diffuse_tex = render_meshes_vulkan_pbr(
        &[draw(&diffuse_tex_asset, 0.0)],
        view(),
        &[],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let left = pixel(&diffuse_tex.frame, 28, 32)?;
    let right = pixel(&diffuse_tex.frame, 36, 32)?;
    assert!(
        left[0] > left[2] + 40 && right[2] > right[0] + 40,
        "diffuseTexture tinge por UV no Vulkan: {left:?} {right:?}"
    );
    let mut sg_tex_asset = diffuse_tex_asset.clone();
    sg_tex_asset.materials[0].specular_glossiness_diffuse_factor = [0.0, 0.0, 0.0, 1.0];
    sg_tex_asset.materials[0].specular_glossiness_diffuse_texture = None;
    sg_tex_asset.materials[0].specular_glossiness_specular_factor = [1.0, 1.0, 1.0];
    sg_tex_asset.materials[0].specular_glossiness_glossiness_factor = 1.0;
    sg_tex_asset.materials[0].specular_glossiness_texture = slot(0);
    let sg_tex = render_meshes_vulkan_pbr(
        &[draw(&sg_tex_asset, 0.0)],
        view(),
        &[frontal_light],
        &vertex_spirv,
        &fragment_spirv,
    )?;
    let left = pixel(&sg_tex.frame, 28, 32)?;
    let right = pixel(&sg_tex.frame, 36, 32)?;
    assert!(
        left[0] > left[2] + 40 && right[2] > right[0] + 40,
        "specularGlossinessTexture tinge o F0 por UV no Vulkan: {left:?} {right:?}"
    );
    Ok(())
}
