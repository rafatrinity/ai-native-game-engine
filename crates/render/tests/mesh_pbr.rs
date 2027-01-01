//! Fatia 1 da #127: raster CPU de malha glTF importada com PBR por
//! fatores — oclusão por depth, culling, alpha e determinismo.

use engine_artifact::{ArtifactIdentity, ArtifactInputFile, ArtifactProvenance, ArtifactToolchain};
use engine_assets::{AlphaMode, ImportedAsset, Mesh, PbrMaterial, Primitive, TextureRef};
use engine_render::{render_meshes_ortho, MeshDraw, MeshRenderError, OrthoView};
use engine_scene::Transform;

fn material(color: [f32; 4]) -> PbrMaterial {
    PbrMaterial {
        name: None,
        base_color_factor: color,
        metallic_factor: 0.0,
        roughness_factor: 0.9,
        emissive_factor: [0.0, 0.0, 0.0],
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        double_sided: false,
        base_color_texture: None,
        metallic_roughness_texture: None,
        normal_texture: None,
        occlusion_texture: None,
        emissive_texture: None,
    }
}

fn quad_asset(material: PbrMaterial) -> ImportedAsset {
    ImportedAsset {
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
        })
        .unwrap_or_else(|_| std::process::abort()),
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
                tex_coords: None,
                indices: vec![0, 1, 2, 0, 2, 3],
                material: Some(0),
            }],
        }],
        materials: vec![material],
        ktx2_textures: vec![],
    }
}

fn view() -> OrthoView {
    OrthoView {
        width: 32,
        height: 32,
        pixels_per_meter: 16.0,
        center: [0.0, 0.0],
    }
}

fn center_pixel(frame: &engine_render::Rgba8Frame) -> [u8; 4] {
    let i = ((16 * 32) + 16) * 4;
    frame.pixels[i..i + 4]
        .try_into()
        .unwrap_or_else(|_| std::process::abort())
}

#[test]
fn quad_pbr_sombreado_e_deterministico() {
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default(),
    };
    let a = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let b = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(a, b);
    assert_eq!(a.triangles_drawn, 2);
    assert!(a.warnings.is_empty());
    let px = center_pixel(&a.frame);
    assert!(px[0] > 100, "vermelho sombreado esperado, veio {px:?}");
    assert!(px[0] > px[1] && px[0] > px[2]);
    assert_eq!(px[3], 255);
    // Canto é fundo.
    assert_eq!(&a.frame.pixels[0..4], &[16, 24, 40, 255]);
}

#[test]
fn oclusao_por_depth_independe_da_ordem() {
    let red = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let green = quad_asset(material([0.0, 1.0, 0.0, 1.0]));
    let near = Transform {
        position: [0.0, 0.0, 1.0],
        ..Transform::default()
    };
    let far = Transform {
        position: [0.0, 0.0, -1.0],
        ..Transform::default()
    };
    let draws = [
        MeshDraw {
            asset: &green,
            transform: far,
        },
        MeshDraw {
            asset: &red,
            transform: near,
        },
    ];
    let a = render_meshes_ortho(&draws, view()).unwrap_or_else(|_| std::process::abort());
    let reversed = [draws[1], draws[0]];
    let b = render_meshes_ortho(&reversed, view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(a.frame, b.frame);
    let px = center_pixel(&a.frame);
    assert!(px[0] > px[1], "vermelho próximo vence: {px:?}");
}

#[test]
fn backface_e_cullado_e_double_sided_desenha() {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    // Inverte o winding: frente vira costas.
    asset.meshes[0].primitives[0].indices = vec![0, 2, 1, 0, 3, 2];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default(),
    };
    let culled = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(culled.triangles_drawn, 0);
    assert_eq!(center_pixel(&culled.frame), [16, 24, 40, 255]);

    asset.materials[0].double_sided = true;
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default(),
    };
    let drawn = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(drawn.triangles_drawn, 2);
    assert!(center_pixel(&drawn.frame)[0] > 100);
}

#[test]
fn alpha_mask_descarta_e_blend_mistura() {
    let mut masked = material([1.0, 0.0, 0.0, 0.2]);
    masked.alpha_mode = AlphaMode::Mask;
    let asset = quad_asset(masked);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default(),
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(center_pixel(&out.frame), [16, 24, 40, 255]);

    let mut blended = material([1.0, 0.0, 0.0, 0.5]);
    blended.alpha_mode = AlphaMode::Blend;
    let asset = quad_asset(blended);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default(),
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let px = center_pixel(&out.frame);
    assert!(px[0] > 16 && px[0] < 255, "blend parcial: {px:?}");
}

#[test]
fn textura_declarada_gera_warning_explicito() {
    let mut m = material([0.0, 0.0, 1.0, 1.0]);
    m.base_color_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let asset = quad_asset(m);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default(),
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.warnings.len(), 1);
    assert!(out.warnings[0].contains("textura"));
}

#[test]
fn invalidos_reprovam_sem_frame() {
    let asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let bad_view = OrthoView { width: 0, ..view() };
    assert!(matches!(
        render_meshes_ortho(&[], bad_view),
        Err(MeshRenderError::InvalidDimensions { .. })
    ));
    let bad_scale = OrthoView {
        pixels_per_meter: f64::NAN,
        ..view()
    };
    assert_eq!(
        render_meshes_ortho(&[], bad_scale),
        Err(MeshRenderError::InvalidView)
    );
    let bad_transform = Transform {
        scale: [0.0, 1.0, 1.0],
        ..Transform::default()
    };
    assert!(matches!(
        render_meshes_ortho(
            &[MeshDraw {
                asset: &asset,
                transform: bad_transform
            }],
            view()
        ),
        Err(MeshRenderError::InvalidDraw { index: 0, .. })
    ));
    let mut broken = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    broken.meshes[0].primitives[0].indices = vec![0, 1, 99];
    assert!(matches!(
        render_meshes_ortho(
            &[MeshDraw {
                asset: &broken,
                transform: Transform::default()
            }],
            view()
        ),
        Err(MeshRenderError::InvalidDraw { .. })
    ));
}

#[test]
fn transform_move_e_escala_o_quad() {
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let moved = Transform {
        position: [0.75, 0.0, 0.0],
        scale: [0.5, 0.5, 0.5],
        ..Transform::default()
    };
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: moved,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(center_pixel(&out.frame), [16, 24, 40, 255]);
    // Pixel à direita do centro está pintado.
    let i = ((16 * 32) + 28) * 4;
    assert!(out.frame.pixels[i] > 100);
}

#[test]
fn metalico_emissivo_sem_normais_e_rotacao() {
    let mut m = material([0.8, 0.8, 0.8, 1.0]);
    m.metallic_factor = 1.0;
    m.roughness_factor = 0.2;
    m.emissive_factor = [0.1, 0.0, 0.0];
    let mut asset = quad_asset(m);
    asset.meshes[0].primitives[0].normals = None;
    let rotated = Transform {
        rotation: [
            0.0,
            0.0,
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ],
        ..Transform::default()
    };
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: rotated,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 2);
    let px = center_pixel(&out.frame);
    assert!(px[0] > 16, "metal/emissivo pinta o centro: {px:?}");
}

#[test]
fn teto_de_triangulos_e_material_invalido() {
    let mut asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    asset.meshes[0].primitives[0].indices = [0, 1, 2].repeat(engine_render::MAX_MESH_TRIANGLES + 1);
    assert!(matches!(
        render_meshes_ortho(
            &[MeshDraw {
                asset: &asset,
                transform: Transform::default()
            }],
            view()
        ),
        Err(MeshRenderError::TooManyTriangles { .. })
    ));
    let mut bad = material([f32::NAN, 0.0, 0.0, 1.0]);
    bad.metallic_factor = f32::INFINITY;
    let asset = quad_asset(bad);
    assert!(matches!(
        render_meshes_ortho(
            &[MeshDraw {
                asset: &asset,
                transform: Transform::default()
            }],
            view()
        ),
        Err(MeshRenderError::InvalidDraw { .. })
    ));
}

#[test]
fn vista_e_draw_invalidos_sem_frame() {
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let draw = [MeshDraw {
        asset: &asset,
        transform: Transform::default(),
    }];
    for bad_view in [
        OrthoView { width: 0, ..view() },
        OrthoView {
            height: 0,
            ..view()
        },
        OrthoView {
            pixels_per_meter: 0.0,
            ..view()
        },
        OrthoView {
            pixels_per_meter: f64::NAN,
            ..view()
        },
        OrthoView {
            center: [f64::INFINITY, 0.0],
            ..view()
        },
    ] {
        assert!(
            render_meshes_ortho(&draw, bad_view).is_err(),
            "{bad_view:?}"
        );
    }
    // Display dos erros é factual.
    assert!(MeshRenderError::InvalidView.to_string().contains("vista"));
    assert!(MeshRenderError::InvalidDimensions {
        width: 0,
        height: 9
    }
    .to_string()
    .contains("0x9"));
    assert!(MeshRenderError::TooManyTriangles { count: 7 }
        .to_string()
        .contains('7'));
}

#[test]
fn geometria_e_transform_invalidos() {
    let base = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let mut cases: Vec<ImportedAsset> = Vec::new();
    let mut a = base.clone();
    a.meshes[0].primitives[0].indices = vec![0, 1];
    cases.push(a);
    let mut a = base.clone();
    a.meshes[0].primitives[0].positions[0][0] = f32::NAN;
    cases.push(a);
    let mut a = base.clone();
    a.meshes[0].primitives[0].normals = Some(vec![[0.0, 0.0, 1.0]; 2]);
    cases.push(a);
    let mut a = base.clone();
    a.meshes[0].primitives[0].indices = vec![0, 1, 99];
    cases.push(a);
    let mut a = base.clone();
    a.meshes[0].primitives[0].material = Some(9);
    cases.push(a);
    for asset in &cases {
        assert!(matches!(
            render_meshes_ortho(
                &[MeshDraw {
                    asset,
                    transform: Transform::default()
                }],
                view()
            ),
            Err(MeshRenderError::InvalidDraw { index: 0, .. })
        ));
    }
    for transform in [
        Transform {
            scale: [0.0, 1.0, 1.0],
            ..Transform::default()
        },
        Transform {
            position: [f64::NAN, 0.0, 0.0],
            ..Transform::default()
        },
        Transform {
            rotation: [0.0, 0.0, 0.0, 0.0],
            ..Transform::default()
        },
    ] {
        assert!(render_meshes_ortho(
            &[MeshDraw {
                asset: &base,
                transform
            }],
            view()
        )
        .is_err());
    }
}

#[test]
fn sem_material_degenerado_e_fora_da_tela() {
    // Sem material: padrão branco opaco.
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.meshes[0].primitives[0].material = None;
    asset.materials.clear();
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default(),
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 2);
    assert!(center_pixel(&out.frame)[0] > 16);
    // Degenerado (área zero) não pinta nem quebra.
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.meshes[0].primitives[0].positions = vec![[0.0, 0.0, 0.0]; 4];
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default(),
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(center_pixel(&out.frame), [16, 24, 40, 255]);
    // Fora da tela: frame só fundo.
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform {
                position: [100.0, 100.0, 0.0],
                ..Transform::default()
            },
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(center_pixel(&out.frame), [16, 24, 40, 255]);
    // Sem draws: fundo determinístico.
    let out = render_meshes_ortho(&[], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 0);
    assert!(out.warnings.is_empty());
}
