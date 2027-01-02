//! Fatia 1 da #127: raster CPU de malha glTF importada com PBR por
//! fatores — oclusão por depth, culling, alpha e determinismo.

use engine_artifact::{ArtifactIdentity, ArtifactInputFile, ArtifactProvenance, ArtifactToolchain};
use engine_assets::{
    AlphaMode, Animation, AnimationChannel, AnimationInterpolation, AnimationPath,
    AnimationSampler, Camera, CameraProjection, DecodedImage, FilterMode, ImportedAsset, Mesh,
    MorphTarget, Node, PbrMaterial, Primitive, PunctualLight, PunctualLightKind, Sampler, Skin,
    Texture, TextureImage, TextureRef, WrapMode,
};
use engine_render::{
    asset_camera_view, asset_lights, build_mesh_pbr_scene_perspective,
    build_mesh_vertices_perspective, render_meshes_camera_view, render_meshes_ortho,
    render_meshes_ortho_with_lights, render_meshes_perspective,
    render_meshes_perspective_with_lights, MeshAnimation, MeshCameraView, MeshDraw, MeshLight,
    MeshLightKind, MeshPerspectiveView, MeshRenderError, MeshView, OrthoView,
};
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
                tangents: None,
                indices: vec![0, 1, 2, 0, 2, 3],
                material: Some(0),
                joints: None,
                weights: None,
                morph_targets: vec![],
            }],
            morph_weights: vec![],
        }],
        materials: vec![material],
        ktx2_textures: vec![],
        textures: vec![],
        nodes: vec![],
        scene_roots: vec![],
        skins: vec![],
        animations: vec![],
        cameras: vec![],
        lights: vec![],
    }
}

fn view() -> MeshView {
    MeshView {
        view: OrthoView {
            width: 32,
            height: 32,
            pixels_per_meter: 16.0,
            center: [0.0, 0.0],
        },
        camera_position: [0.0, 0.0, 0.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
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
        transform: Transform::default().into(),
        animation: None,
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
            transform: far.into(),
            animation: None,
        },
        MeshDraw {
            asset: &red,
            transform: near.into(),
            animation: None,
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
        transform: Transform::default().into(),
        animation: None,
    };
    let culled = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(culled.triangles_drawn, 0);
    assert_eq!(center_pixel(&culled.frame), [16, 24, 40, 255]);

    asset.materials[0].double_sided = true;
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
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
            transform: Transform::default().into(),
            animation: None,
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
            transform: Transform::default().into(),
            animation: None,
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
            transform: Transform::default().into(),
            animation: None,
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
    let bad_view = MeshView {
        view: OrthoView {
            width: 0,
            ..view().view
        },
        ..view()
    };
    assert!(matches!(
        render_meshes_ortho(&[], bad_view),
        Err(MeshRenderError::InvalidDimensions { .. })
    ));
    let bad_scale = MeshView {
        view: OrthoView {
            pixels_per_meter: f64::NAN,
            ..view().view
        },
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
                transform: bad_transform.into(),
                animation: None,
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
                transform: Transform::default().into(),
                animation: None,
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
            transform: moved.into(),
            animation: None,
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
            transform: rotated.into(),
            animation: None,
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
                transform: Transform::default().into(),
                animation: None,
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
                transform: Transform::default().into(),
                animation: None,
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
        transform: Transform::default().into(),
        animation: None,
    }];
    for bad_ortho in [
        OrthoView {
            width: 0,
            ..view().view
        },
        OrthoView {
            height: 0,
            ..view().view
        },
        OrthoView {
            pixels_per_meter: 0.0,
            ..view().view
        },
        OrthoView {
            pixels_per_meter: f64::NAN,
            ..view().view
        },
        OrthoView {
            center: [f64::INFINITY, 0.0],
            ..view().view
        },
    ] {
        let bad_view = MeshView {
            view: bad_ortho,
            ..view()
        };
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
                    transform: Transform::default().into(),
                    animation: None,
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
                transform: transform.into(),
                animation: None,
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
            transform: Transform::default().into(),
            animation: None,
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
            transform: Transform::default().into(),
            animation: None,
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
            }
            .into(),
            animation: None,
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

#[test]
fn normal_escala_nao_uniforme_usa_inversa_transposta() {
    // Normal diagonal; escala x4 deve incliná-la para +z (n/scale),
    // clareando o centro vs. sem escala. Sem inversa-transposta o
    // sombreamento seria idêntico.
    let mut asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let diag = std::f32::consts::FRAC_1_SQRT_2;
    asset.meshes[0].primitives[0].normals = Some(vec![[diag, 0.0, diag]; 4]);
    let plain = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let scaled = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform {
                scale: [4.0, 1.0, 1.0],
                ..Transform::default()
            }
            .into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(
        center_pixel(&scaled.frame)[0] > center_pixel(&plain.frame)[0],
        "inversa-transposta clareia: {:?} vs {:?}",
        center_pixel(&scaled.frame),
        center_pixel(&plain.frame)
    );
}

#[test]
fn camera_orientacao_gira_vista_e_culling() {
    // Câmera girada 180° em Y olha +z: quad frontal (+z) vira costas
    // (cull) e, double-sided, aparece espelhado em x.
    let turned = MeshView {
        camera_rotation: [0.0, 1.0, 0.0, 0.0],
        ..view()
    };
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let culled = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        turned,
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(culled.triangles_drawn, 0);

    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.materials[0].double_sided = true;
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform {
            position: [0.75, 0.0, 0.0],
            scale: [0.5, 0.5, 0.5],
            ..Transform::default()
        }
        .into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], turned).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 2);
    let left = ((16 * 32) + 3) * 4;
    let right = ((16 * 32) + 28) * 4;
    assert!(out.frame.pixels[left] > 16, "espelhado p/ esquerda");
    assert_eq!(&out.frame.pixels[right..right + 4], &[16, 24, 40, 255]);
    // Quaternion de câmera inválido reprova.
    let bad = MeshView {
        camera_rotation: [0.0; 4],
        ..view()
    };
    assert_eq!(
        render_meshes_ortho(&[], bad),
        Err(MeshRenderError::InvalidView)
    );
}

#[test]
fn frame_acima_do_teto_de_pixels_reprova_sem_alocar() {
    // 8192x1025 = 8_396_800 pixels, acima do teto CPU de 8_388_608
    // (mesmo do render_capture): reprova antes de alocar frame+depth.
    let mut v = view();
    v.view.width = 8192;
    v.view.height = 1025;
    assert!(matches!(
        render_meshes_ortho(&[], v),
        Err(MeshRenderError::InvalidDimensions {
            width: 8192,
            height: 1025
        })
    ));
    // Dimensões extremas: checked_mul, sem overflow/panic.
    v.view.width = u32::MAX;
    v.view.height = u32::MAX;
    assert!(matches!(
        render_meshes_ortho(&[], v),
        Err(MeshRenderError::InvalidDimensions { .. })
    ));
}

fn textured_asset(sampler: Sampler, uv_scale: f32) -> ImportedAsset {
    let mut m = material([1.0, 1.0, 1.0, 1.0]);
    m.base_color_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let mut asset = quad_asset(m);
    asset.meshes[0].primitives[0].tex_coords = Some(vec![
        [0.0, 1.0],
        [uv_scale, 1.0],
        [uv_scale, 0.0],
        [0.0, 0.0],
    ]);
    asset.textures = vec![Texture {
        sampler,
        image: TextureImage::Decoded(DecodedImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 255],
        }),
    }];
    asset
}

#[test]
fn base_color_texture_amostrada_com_uv_e_nearest() {
    let sampler = Sampler {
        mag_filter: FilterMode::Nearest,
        ..Sampler::default()
    };
    let asset = textured_asset(sampler, 1.0);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let left = &out.frame.pixels[((16 * 32) + 10) * 4..((16 * 32) + 10) * 4 + 4];
    let right = &out.frame.pixels[((16 * 32) + 22) * 4..((16 * 32) + 22) * 4 + 4];
    assert!(left[0] > left[1], "esquerda vermelha: {left:?}");
    assert!(right[1] > right[0], "direita verde: {right:?}");
}

#[test]
fn wrap_repeat_e_bilinear_sao_deterministicos() {
    // UV até 2 com repeat: metade direita repete vermelho/verde.
    let sampler = Sampler {
        mag_filter: FilterMode::Nearest,
        wrap_s: WrapMode::Repeat,
        ..Sampler::default()
    };
    let asset = textured_asset(sampler, 2.0);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let a = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let b = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(a, b);
    let repeated = &a.frame.pixels[((16 * 32) + 18) * 4..((16 * 32) + 18) * 4 + 4];
    assert!(repeated[0] > repeated[1], "repeat vermelho: {repeated:?}");

    // Bilinear no centro mistura vermelho e verde.
    let asset = textured_asset(Sampler::default(), 1.0);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let center = center_pixel(&out.frame);
    assert!(
        center[0] > 40 && center[1] > 40,
        "bilinear misto: {center:?}"
    );
}

#[test]
fn textura_ktx2_e_normal_geram_warning_explicito() {
    let mut asset = textured_asset(Sampler::default(), 1.0);
    asset.textures[0].image = TextureImage::Unsupported {
        format: "image/ktx2".into(),
    };
    asset.materials[0].normal_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: Some(1.0),
        strength: None,
    });
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.warnings.len(), 2, "{:?}", out.warnings);
    assert!(out.warnings.iter().any(|w| w.contains("image/ktx2")));
    assert!(out.warnings.iter().any(|w| w.contains("normal map")));
}

#[test]
fn slots_mr_emissive_occlusion_e_wraps_amostram() {
    // Textura 1x1: MR (G=0 roughness, B=255 metallic), emissive verde,
    // occlusion 0 (escurece ambient) — mesmo índice nos três slots.
    let mut asset = textured_asset(Sampler::default(), 1.0);
    asset.textures[0].image = TextureImage::Decoded(DecodedImage {
        width: 1,
        height: 1,
        pixels: vec![0, 255, 255, 255],
    });
    let slot = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: Some(1.0),
    });
    asset.materials[0].base_color_texture = None;
    asset.materials[0].metallic_roughness_texture = slot;
    asset.materials[0].emissive_texture = slot;
    asset.materials[0].emissive_factor = [0.0, 1.0, 0.0];
    asset.materials[0].occlusion_texture = slot;
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let center = center_pixel(&out.frame);
    assert!(
        center[1] > center[0],
        "emissive verde amostrado: {center:?}"
    );

    // Clamp e mirrored com UV fora de 0..1 não panica e determinístico.
    for wrap in [WrapMode::ClampToEdge, WrapMode::MirroredRepeat] {
        let sampler = Sampler {
            mag_filter: FilterMode::Nearest,
            wrap_s: wrap,
            wrap_t: wrap,
            ..Sampler::default()
        };
        let asset = textured_asset(sampler, 3.0);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let a = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        let b = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        assert_eq!(a, b);
    }

    // texCoord != 0: warning explícito.
    let mut asset = textured_asset(Sampler::default(), 1.0);
    if let Some(slot) = &mut asset.materials[0].base_color_texture {
        slot.tex_coord = 1;
    }
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(
        out.warnings.iter().any(|w| w.contains("texCoord 1")),
        "{:?}",
        out.warnings
    );
}

#[test]
fn bilinear_srgb_interpola_em_linear() {
    // Preto/branco 50/50: interpolar em sRGB daria albedo linear
    // ~0.214; correto é converter por texel e misturar 0.5 linear.
    let mut asset = textured_asset(Sampler::default(), 1.0);
    asset.textures[0].image = TextureImage::Decoded(DecodedImage {
        width: 2,
        height: 1,
        pixels: vec![0, 0, 0, 255, 255, 255, 255, 255],
    });
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let center = center_pixel(&out.frame);
    assert!(
        center[0] > 160,
        "mistura linear 0.5 esperada (sRGB daria bem menos): {center:?}"
    );
    assert_eq!(center[0], center[1]);
    assert_eq!(center[1], center[2]);
}

#[test]
fn min_filter_respeitado_sob_minificacao() {
    // UV 64x sobre 16px: footprint >> 1 texel/pixel = minificação.
    // magFilter Nearest não pode mandar; minFilter Linear mistura.
    let linear = Sampler {
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Linear,
        wrap_s: WrapMode::Repeat,
        wrap_t: WrapMode::Repeat,
    };
    let asset = textured_asset(linear, 64.0);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let center = center_pixel(&out.frame);
    assert!(
        center[0] > 40 && center[1] > 40,
        "minFilter linear mistura na minificação: {center:?}"
    );

    // E minFilter Nearest sob minificação não mistura, mesmo com
    // magFilter Linear.
    let nearest = Sampler {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Nearest,
        wrap_s: WrapMode::Repeat,
        wrap_t: WrapMode::Repeat,
    };
    let asset = textured_asset(nearest, 64.0);
    let out = render_meshes_ortho(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let center = center_pixel(&out.frame);
    assert!(
        center[0] < 40 || center[1] < 40,
        "minFilter nearest não mistura na minificação: {center:?}"
    );
}

#[test]
fn normal_map_perturba_com_tbn_e_handedness() {
    // Normal map 1x1 inclinado em +Y tangente (RGB 128,255,128):
    // com tangente +X e w=+1, bitangente=+Y aproxima da luz (y alto)
    // e clareia; w=-1 inverte bitangente e escurece vs geométrica.
    let make = |w: f32, with_tangent: bool| {
        let mut asset = textured_asset(Sampler::default(), 1.0);
        asset.materials[0].base_color_texture = None;
        asset.materials[0].normal_texture = Some(TextureRef {
            texture: 0,
            tex_coord: 0,
            scale: Some(1.0),
            strength: None,
        });
        asset.textures[0].image = TextureImage::Decoded(DecodedImage {
            width: 1,
            height: 1,
            pixels: vec![128, 255, 128, 255],
        });
        if with_tangent {
            asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, w]; 4]);
        }
        asset
    };
    let render = |asset: &ImportedAsset| {
        render_meshes_ortho(
            &[MeshDraw {
                asset,
                transform: Transform::default().into(),
                animation: None,
            }],
            view(),
        )
        .unwrap_or_else(|_| std::process::abort())
    };
    let plus = render(&make(1.0, true));
    let minus = render(&make(-1.0, true));
    let plain = render(&make(1.0, false));
    assert!(plus.warnings.is_empty(), "{:?}", plus.warnings);
    assert!(
        center_pixel(&plus.frame)[0] > center_pixel(&plain.frame)[0],
        "normal +Y tangente clareia: {:?} vs {:?}",
        center_pixel(&plus.frame),
        center_pixel(&plain.frame)
    );
    assert!(
        center_pixel(&minus.frame)[0] < center_pixel(&plain.frame)[0],
        "handedness -1 escurece: {:?} vs {:?}",
        center_pixel(&minus.frame),
        center_pixel(&plain.frame)
    );
    assert!(
        plain.warnings.iter().any(|w| w.contains("sem TANGENT")),
        "{:?}",
        plain.warnings
    );
    // Backface doubleSided: normal invertida já inverte a bitangente
    // via cross(N,T); handedness original deve ser mantido (inverter
    // também cancelaria). Com N=-Z e T=+X: w=+1 -> B=-Y (escuro),
    // w=-1 -> B=+Y (claro, aproxima da luz).
    let make_backface = |w: f32, with_tangent: bool| {
        let mut asset = make(w, with_tangent);
        asset.materials[0].double_sided = true;
        asset.meshes[0].primitives[0].indices = vec![0, 2, 1, 0, 3, 2];
        asset
    };
    let back_plus = render(&make_backface(1.0, true));
    let back_minus = render(&make_backface(-1.0, true));
    let back_plain = render(&make_backface(1.0, false));
    assert_eq!(back_plus.triangles_drawn, 2);
    assert!(
        center_pixel(&back_minus.frame)[0] > center_pixel(&back_plain.frame)[0],
        "backface w=-1 clareia: {:?} vs {:?}",
        center_pixel(&back_minus.frame),
        center_pixel(&back_plain.frame)
    );
    assert!(
        center_pixel(&back_plus.frame)[0] <= center_pixel(&back_plain.frame)[0],
        "backface w=+1 não clareia: {:?} vs {:?}",
        center_pixel(&back_plus.frame),
        center_pixel(&back_plain.frame)
    );
    assert!(
        center_pixel(&back_minus.frame)[0] > center_pixel(&back_plus.frame)[0],
        "backface handedness distingue: {:?} vs {:?}",
        center_pixel(&back_minus.frame),
        center_pixel(&back_plus.frame)
    );
    // Determinístico.
    assert_eq!(plus, render(&make(1.0, true)));
    // Asset construído direto: handedness fora de ±1 reprova na
    // fronteira do renderer, sem reduzir ao sinal em silêncio.
    for w in [0.0, 0.5, -0.5] {
        let asset = make(w, true);
        let err = render_meshes_ortho(
            &[MeshDraw {
                asset: &asset,
                transform: Transform::default().into(),
                animation: None,
            }],
            view(),
        )
        .err()
        .unwrap_or_else(|| std::process::abort());
        assert!(
            matches!(err, MeshRenderError::InvalidDraw { .. }),
            "w={w}: {err:?}"
        );
    }
}

fn perspective_view() -> MeshPerspectiveView {
    MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 90.0,
        near: 0.5,
        far: 20.0,
        camera_position: [0.0, 0.0, 0.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    }
}

#[test]
fn perspectiva_escala_com_distancia_e_clipa_near_far() {
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let render_at = |z: f64| {
        render_meshes_perspective(
            &[MeshDraw {
                asset: &asset,
                transform: Transform {
                    position: [0.0, 0.0, z],
                    scale: [2.0, 2.0, 1.0],
                    ..Transform::default()
                }
                .into(),
                animation: None,
            }],
            perspective_view(),
        )
        .unwrap_or_else(|_| std::process::abort())
    };
    let near = render_at(-2.0);
    let far = render_at(-4.0);
    let count = |out: &engine_render::MeshRender| {
        out.frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| **px != [16, 24, 40, 255])
            .count()
    };
    assert!(center_pixel(&near.frame)[0] > 100);
    assert!(
        count(&near) > count(&far) * 3,
        "{} vs {}",
        count(&near),
        count(&far)
    );
    assert_eq!(near, render_at(-2.0), "determinístico");
    // Atrás da câmera e além do far: nada desenhado.
    assert_eq!(render_at(2.0).triangles_drawn, 0);
    assert_eq!(render_at(-30.0).triangles_drawn, 0);
    // Cruzando o near: parte visível clipada, sem panic.
    let mut crossing = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    crossing.meshes[0].primitives[0].positions = vec![
        [-0.5, -0.5, 0.0],
        [0.5, -0.5, -4.0],
        [0.5, 0.5, -4.0],
        [-0.5, 0.5, 0.0],
    ];
    let out = render_meshes_perspective(
        &[MeshDraw {
            asset: &crossing,
            transform: Transform::default().into(),
            animation: None,
        }],
        perspective_view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(out.triangles_drawn > 0);
    assert!(count(&out) > 0);
    // Vista inválida reprova sem frame.
    for bad in [
        MeshPerspectiveView {
            fov_deg: 0.0,
            ..perspective_view()
        },
        MeshPerspectiveView {
            fov_deg: 180.0,
            ..perspective_view()
        },
        MeshPerspectiveView {
            near: 0.0,
            ..perspective_view()
        },
        MeshPerspectiveView {
            near: 20.0,
            far: 20.0,
            ..perspective_view()
        },
    ] {
        assert!(matches!(
            render_meshes_perspective(&[], bad),
            Err(MeshRenderError::InvalidView)
        ));
    }
}

#[test]
fn perspectiva_interpola_uv_perspective_correct() {
    // Quad inclinado: esquerda a 2m, direita a 6m. Textura 2x1
    // preto|vermelho nearest. Num pixel à esquerda do centro, UV
    // perspective-correct ainda está na metade preta (u<0.5);
    // interpolação afim de tela já estaria na vermelha (u>0.6).
    let mut m = material([1.0, 1.0, 1.0, 1.0]);
    m.base_color_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let mut asset = quad_asset(m);
    asset.meshes[0].primitives[0].positions = vec![
        [-1.0, -1.0, -2.0],
        [1.0, -1.0, -6.0],
        [1.0, 1.0, -6.0],
        [-1.0, 1.0, -2.0],
    ];
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.textures = vec![Texture {
        sampler: Sampler {
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            wrap_s: WrapMode::ClampToEdge,
            wrap_t: WrapMode::ClampToEdge,
        },
        image: TextureImage::Decoded(DecodedImage {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 255, 255, 0, 0, 255],
        }),
    }];
    let out = render_meshes_perspective(
        &[MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        }],
        perspective_view(),
    )
    .unwrap_or_else(|_| std::process::abort());
    let i = ((16 * 32) + 14) * 4;
    let px = &out.frame.pixels[i..i + 4];
    assert!(px[0] < 40, "metade preta perspective-correct: {px:?}");
}

#[test]
fn luzes_cena_directional_point_spot_e_invalidas() {
    let asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let light = |kind, position, direction, color, range, angle_deg| MeshLight {
        kind,
        position,
        direction,
        color,
        intensity: 2.0,
        range,
        angle_deg,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let red = render_meshes_ortho_with_lights(
        &[draw],
        view(),
        &[light(
            MeshLightKind::Directional,
            [0.0; 3],
            [0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0],
            None,
            None,
        )],
    )
    .unwrap_or_else(|_| std::process::abort());
    let px = center_pixel(&red.frame);
    assert!(px[0] > px[1] + 40, "direcional vermelha: {px:?}");
    let near = render_meshes_ortho_with_lights(
        &[draw],
        view(),
        &[light(
            MeshLightKind::Point,
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [1.0; 3],
            Some(4.0),
            None,
        )],
    )
    .unwrap_or_else(|_| std::process::abort());
    let out_of_range = render_meshes_ortho_with_lights(
        &[draw],
        view(),
        &[light(
            MeshLightKind::Point,
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [1.0; 3],
            Some(0.5),
            None,
        )],
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(center_pixel(&near.frame)[0] > center_pixel(&out_of_range.frame)[0] + 40);
    let spot_on = render_meshes_ortho_with_lights(
        &[draw],
        view(),
        &[light(
            MeshLightKind::Spot,
            [0.0, 0.0, 2.0],
            [0.0, 0.0, -1.0],
            [1.0; 3],
            None,
            Some(30.0),
        )],
    )
    .unwrap_or_else(|_| std::process::abort());
    let spot_off = render_meshes_ortho_with_lights(
        &[draw],
        view(),
        &[light(
            MeshLightKind::Spot,
            [0.0, 0.0, 2.0],
            [1.0, 0.0, 0.0],
            [1.0; 3],
            None,
            Some(30.0),
        )],
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(center_pixel(&spot_on.frame)[0] > center_pixel(&spot_off.frame)[0] + 40);
    let mut shadow = light(
        MeshLightKind::Directional,
        [0.0; 3],
        [0.0, 0.0, -1.0],
        [1.0; 3],
        None,
        None,
    );
    shadow.cast_shadow = true;
    let warned = render_meshes_ortho_with_lights(&[draw], view(), &[shadow])
        .unwrap_or_else(|_| std::process::abort());
    assert!(warned.warnings.is_empty(), "{:?}", warned.warnings);
    let mut bad = shadow;
    bad.intensity = f64::NAN;
    assert!(render_meshes_ortho_with_lights(&[draw], view(), &[bad]).is_err());
}

#[test]
fn luzes_invalidas_e_perspectiva() {
    let asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let base = MeshLight {
        kind: MeshLightKind::Point,
        position: [0.0, 0.0, 2.0],
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    for bad in [
        MeshLight {
            color: [-1.0, 0.0, 0.0],
            ..base
        },
        MeshLight {
            range: Some(0.0),
            ..base
        },
        MeshLight {
            angle_deg: Some(0.0),
            inner_angle_deg: None,
            kind: MeshLightKind::Spot,
            ..base
        },
        MeshLight {
            direction: [0.0; 3],
            kind: MeshLightKind::Directional,
            ..base
        },
        MeshLight {
            position: [f64::INFINITY, 0.0, 0.0],
            ..base
        },
    ] {
        assert!(render_meshes_ortho_with_lights(&[draw], view(), &[bad]).is_err());
    }
    assert!(render_meshes_ortho_with_lights(&[draw], view(), &vec![base; 65]).is_err());
    let coincident = MeshLight {
        position: [0.0, 0.0, 0.0],
        ..base
    };
    assert!(render_meshes_ortho_with_lights(&[draw], view(), &[coincident]).is_ok());
    let persp = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 10.0,
        camera_position: [0.0, 0.0, 2.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let lit = render_meshes_perspective_with_lights(&[draw], persp, &[base])
        .unwrap_or_else(|_| std::process::abort());
    assert!(center_pixel(&lit.frame)[0] > 100);
}

#[test]
fn nos_gltf_deslocam_repetem_e_filtram_cena() {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let node = |mesh, children, tx| Node {
        name: None,
        mesh,
        children,
        transform: [
            [1.0, 0.0, 0.0, tx],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin: None,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    // Pai desloca +0.5; filho mesh em -0.5 volta ao centro.
    asset.nodes = vec![node(None, vec![1], 0.5), node(Some(0), vec![], -0.5)];
    asset.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 2);
    assert!(center_pixel(&out.frame)[0] > 100);
    // Fora da cena: nada desenha.
    asset.scene_roots = vec![];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 0);
    // Mesma mesh em 2 nós: desenha 2x.
    asset.nodes = vec![node(Some(0), vec![], -0.5), node(Some(0), vec![], 0.5)];
    asset.scene_roots = vec![0, 1];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 4);
    // Ciclo/pai duplicado/transform inválido falham fechado.
    asset.nodes[0].children = vec![1];
    asset.nodes[1].children = vec![0];
    asset.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[draw], view()).is_err());
}

#[test]
fn ciclo_desconectado_da_cena_default_reprova_no_renderer() {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let node = |mesh, children| Node {
        name: None,
        mesh,
        children,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin: None,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    asset.nodes = vec![
        node(Some(0), vec![]),
        node(None, vec![2]),
        node(None, vec![1]),
    ];
    asset.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[draw], view()).is_err());
}

#[test]
fn nos_gltf_invalidos_falham_isoladamente() {
    let node = |mesh, children, transform| Node {
        name: None,
        mesh,
        children,
        transform,
        skin: None,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    let cases: Vec<Vec<Node>> = vec![
        // Ciclo alcançável.
        vec![node(None, vec![1], identity), node(None, vec![0], identity)],
        // Pai duplicado.
        vec![
            node(None, vec![2], identity),
            node(None, vec![2], identity),
            node(Some(0), vec![], identity),
        ],
        // Transform NaN isolado (sem ciclo).
        vec![node(
            Some(0),
            vec![],
            [[f64::NAN, 0.0, 0.0, 0.0], identity[1], identity[2]],
        )],
        // Determinante zero.
        vec![node(
            Some(0),
            vec![],
            [[0.0, 0.0, 0.0, 0.0], identity[1], identity[2]],
        )],
        // Determinante negativo (espelho).
        vec![node(
            Some(0),
            vec![],
            [[-1.0, 0.0, 0.0, 0.0], identity[1], identity[2]],
        )],
    ];
    for nodes in cases {
        let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
        asset.scene_roots = (0..nodes.len()).collect();
        asset.nodes = nodes;
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(render_meshes_ortho(&[draw], view()).is_err());
    }
}

#[test]
fn nos_gltf_rotacao_e_escala_aplicadas_no_render() {
    let red_pixels = |asset: &ImportedAsset| {
        let draw = MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        out.frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] > 100)
            .count()
    };
    let scaled = |factor: f64| {
        let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
        asset.nodes = vec![Node {
            name: None,
            mesh: Some(0),
            children: vec![],
            transform: [
                [factor, 0.0, 0.0, 0.0],
                [0.0, factor, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            skin: None,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            has_matrix: false,
            morph_weights: None,
            camera: None,
            light: None,
        }];
        asset.scene_roots = vec![0];
        asset
    };
    assert!(red_pixels(&scaled(1.5)) > red_pixels(&scaled(0.5)) * 4);
    // Pai rotaciona 90° em Z; filho desloca +0.75 em X local, que vira
    // +0.75 em Y de mundo: centro vazio, topo pintado.
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.nodes = vec![
        Node {
            name: None,
            mesh: None,
            children: vec![1],
            transform: [
                [0.0, -1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            skin: None,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            has_matrix: false,
            morph_weights: None,
            camera: None,
            light: None,
        },
        Node {
            name: None,
            mesh: Some(0),
            children: vec![],
            transform: [
                [1.0, 0.0, 0.0, 0.75],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            skin: None,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            has_matrix: false,
            morph_weights: None,
            camera: None,
            light: None,
        },
    ];
    asset.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 2);
    assert!(center_pixel(&out.frame)[0] <= 100);
    let top = &out.frame.pixels[(4 * 32 + 16) * 4..(4 * 32 + 16) * 4 + 4];
    assert!(top[0] > 100, "topo deveria estar pintado: {top:?}");
}

#[test]
fn sombras_cpu_direcional_spot_e_point_warning() {
    let receiver = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let occluder = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let draws = [
        MeshDraw {
            asset: &receiver,
            transform: Transform {
                position: [0.0, 0.0, -1.0],
                scale: [2.0, 2.0, 1.0],
                ..Transform::default()
            }
            .into(),
            animation: None,
        },
        MeshDraw {
            asset: &occluder,
            transform: Transform {
                position: [0.6, 0.6, 0.0],
                scale: [0.5, 0.5, 1.0],
                ..Transform::default()
            }
            .into(),
            animation: None,
        },
    ];
    let base = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0; 3],
        direction: [-0.5, -0.5, -1.0],
        color: [1.0; 3],
        intensity: 2.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let lit = render_meshes_ortho_with_lights(&draws, view(), &[base])
        .unwrap_or_else(|_| std::process::abort());
    let shadowed = render_meshes_ortho_with_lights(
        &draws,
        view(),
        &[MeshLight {
            cast_shadow: true,
            ..base
        }],
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(
        u16::from(center_pixel(&lit.frame)[0]) > u16::from(center_pixel(&shadowed.frame)[0]) + 40,
        "direcional: {:?} vs {:?}",
        center_pixel(&lit.frame),
        center_pixel(&shadowed.frame)
    );
    assert!(shadowed.warnings.is_empty(), "{:?}", shadowed.warnings);

    let spot = MeshLight {
        kind: MeshLightKind::Spot,
        position: [1.2, 1.2, 2.0],
        direction: [-0.4, -0.4, -1.0],
        angle_deg: Some(60.0),
        inner_angle_deg: None,
        ..base
    };
    let spot_lit = render_meshes_ortho_with_lights(&draws, view(), &[spot])
        .unwrap_or_else(|_| std::process::abort());
    let spot_shadowed = render_meshes_ortho_with_lights(
        &draws,
        view(),
        &[MeshLight {
            cast_shadow: true,
            ..spot
        }],
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(
        u16::from(center_pixel(&spot_lit.frame)[0])
            > u16::from(center_pixel(&spot_shadowed.frame)[0]) + 30,
        "spot: {:?} vs {:?}",
        center_pixel(&spot_lit.frame),
        center_pixel(&spot_shadowed.frame)
    );

    // Fora do cone: cast_shadow não pode escurecer (nem gerar warning).
    let outside = MeshLight {
        kind: MeshLightKind::Spot,
        position: [1.2, 1.2, 2.0],
        direction: [0.8, 0.8, -1.0],
        angle_deg: Some(30.0),
        inner_angle_deg: None,
        ..base
    };
    let outside_lit = render_meshes_ortho_with_lights(&draws, view(), &[outside])
        .unwrap_or_else(|_| std::process::abort());
    let outside_shadowed = render_meshes_ortho_with_lights(
        &draws,
        view(),
        &[MeshLight {
            cast_shadow: true,
            ..outside
        }],
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(
        center_pixel(&outside_lit.frame),
        center_pixel(&outside_shadowed.frame),
        "fora do cone não escurece"
    );
    assert_eq!(outside_lit.frame.pixels, outside_shadowed.frame.pixels);
    assert!(outside_shadowed.warnings.is_empty());

    let point = MeshLight {
        kind: MeshLightKind::Point,
        position: [1.2, 1.2, 2.0],
        cast_shadow: true,
        ..base
    };
    let warned = render_meshes_ortho_with_lights(&draws, view(), &[point])
        .unwrap_or_else(|_| std::process::abort());
    assert!(warned.warnings.iter().any(|w| w.contains("cast_shadow")));
}

#[test]
fn sombra_direcional_usa_caster_fora_do_frustum_da_camera() {
    let receiver = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let occluder = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let draws = [
        MeshDraw {
            asset: &receiver,
            transform: Transform {
                position: [0.0, 0.0, -2.0],
                scale: [2.0, 2.0, 1.0],
                ..Transform::default()
            }
            .into(),
            animation: None,
        },
        MeshDraw {
            asset: &occluder,
            // Atrás da câmera perspectiva: fora do near/frustum, mas
            // entre a luz direcional e o receiver no espaço de sombra.
            transform: Transform {
                position: [0.0, 0.0, 1.0],
                scale: [0.5, 0.5, 1.0],
                ..Transform::default()
            }
            .into(),
            animation: None,
        },
    ];
    let light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0; 3],
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        intensity: 2.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let lit = render_meshes_perspective_with_lights(&draws, perspective_view(), &[light])
        .unwrap_or_else(|_| std::process::abort());
    let shadowed = render_meshes_perspective_with_lights(
        &draws,
        perspective_view(),
        &[MeshLight {
            cast_shadow: true,
            ..light
        }],
    )
    .unwrap_or_else(|_| std::process::abort());
    assert!(
        u16::from(center_pixel(&lit.frame)[0]) > u16::from(center_pixel(&shadowed.frame)[0]) + 30,
        "caster atrás da câmera deve sombrear: lit={:?}, shadow={:?}",
        center_pixel(&lit.frame),
        center_pixel(&shadowed.frame)
    );
    assert_eq!(lit.triangles_drawn, shadowed.triangles_drawn);
}

#[test]
fn skinning_e_animacao_movimentam_frame() {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.meshes[0].primitives[0].joints = Some(vec![[0, 0, 0, 0]; 4]);
    asset.meshes[0].primitives[0].weights = Some(vec![[1.0, 0.0, 0.0, 0.0]; 4]);
    let node = |mesh, skin, tx| Node {
        name: None,
        mesh,
        children: vec![],
        transform: [
            [1.0, 0.0, 0.0, tx],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin,
        translation: [tx, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    asset.nodes = vec![node(Some(0), Some(0), 0.0), node(None, None, 0.5)];
    asset.scene_roots = vec![0, 1];
    asset.skins = vec![Skin {
        name: None,
        joints: vec![1],
        skeleton: Some(1),
        inverse_bind_matrices: vec![[
            [1.0, 0.0, 0.0, -0.5],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ]],
    }];
    let sampler = |interpolation, values| AnimationSampler {
        times: vec![0.0, 1.0],
        values,
        components: 3,
        interpolation,
        scalar_values: vec![],
    };
    asset.animations = vec![
        Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 1,
                path: AnimationPath::Translation,
            }],
            samplers: vec![sampler(
                AnimationInterpolation::Linear,
                vec![[0.5, 0.0, 0.0, 0.0], [2.5, 0.0, 0.0, 0.0]],
            )],
        },
        Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 1,
                path: AnimationPath::Translation,
            }],
            samplers: vec![sampler(
                AnimationInterpolation::Step,
                vec![[0.5, 0.0, 0.0, 0.0], [2.5, 0.0, 0.0, 0.0]],
            )],
        },
        Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 1,
                path: AnimationPath::Translation,
            }],
            samplers: vec![sampler(
                AnimationInterpolation::CubicSpline,
                vec![
                    [0.0, 0.0, 0.0, 0.0],
                    [0.5, 0.0, 0.0, 0.0],
                    [2.0, 0.0, 0.0, 0.0],
                    [2.0, 0.0, 0.0, 0.0],
                    [2.5, 0.0, 0.0, 0.0],
                    [0.0, 0.0, 0.0, 0.0],
                ],
            )],
        },
    ];
    let render = |animation| {
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation,
        };
        render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort())
    };
    // Repouso: junta +0.5 com inverse bind -0.5 => quad no centro.
    assert!(center_pixel(&render(None).frame)[0] > 100);
    // Linear t=0.5 e cubic t=0.5: desloca +0.5, centro vazio.
    for index in [0, 2] {
        let out = render(Some(MeshAnimation {
            index,
            time_seconds: 0.5,
        }));
        assert!(
            center_pixel(&out.frame)[0] <= 100,
            "animação {index} deveria deslocar"
        );
        assert_eq!(
            out,
            render(Some(MeshAnimation {
                index,
                time_seconds: 0.5
            }))
        );
    }
    // Step t=0.5 mantém keyframe inicial; t além do fim clampa no final.
    assert!(
        center_pixel(
            &render(Some(MeshAnimation {
                index: 1,
                time_seconds: 0.5
            }))
            .frame
        )[0] > 100
    );
    assert!(
        center_pixel(
            &render(Some(MeshAnimation {
                index: 0,
                time_seconds: 99.0
            }))
            .frame
        )[0] <= 100
    );
    // Pesos inválidos construídos direto reprovam sem panic.
    asset.meshes[0].primitives[0].weights = Some(vec![[0.5, 0.0, 0.0, 0.0]; 4]);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[draw], view()).is_err());
}

#[test]
fn animacao_rotacao_e_escala_e_invalidos() {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let node = |mesh, children| Node {
        name: None,
        mesh,
        children,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin: None,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    asset.nodes = vec![node(None, vec![1]), node(Some(0), vec![])];
    asset.scene_roots = vec![0];
    let half = std::f32::consts::FRAC_1_SQRT_2;
    asset.animations = vec![
        Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 0,
                path: AnimationPath::Rotation,
            }],
            samplers: vec![AnimationSampler {
                times: vec![0.0, 1.0],
                components: 4,
                interpolation: AnimationInterpolation::Linear,
                scalar_values: vec![],
                values: vec![[0.0, 0.0, 0.0, 1.0], [0.0, 0.0, half, half]],
            }],
        },
        Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 0,
                path: AnimationPath::Scale,
            }],
            samplers: vec![AnimationSampler {
                times: vec![0.0, 1.0],
                components: 3,
                interpolation: AnimationInterpolation::Linear,
                scalar_values: vec![],
                values: vec![[1.0, 1.0, 1.0, 0.0], [0.2, 0.2, 1.0, 0.0]],
            }],
        },
        Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 0,
                path: AnimationPath::Rotation,
            }],
            samplers: vec![AnimationSampler {
                times: vec![0.0, 1.0],
                components: 4,
                interpolation: AnimationInterpolation::Step,
                scalar_values: vec![],
                // Não-unitário construído direto: normaliza no uso.
                values: vec![[0.0, 0.0, 0.0, 2.0], [0.0, 0.0, 0.0, 2.0]],
            }],
        },
    ];
    let red = |animation| {
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        out.frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 100)
            .count()
    };
    assert!(red(None) > 0);
    assert!(
        red(Some(MeshAnimation {
            index: 1,
            time_seconds: 1.0
        })) * 4
            < red(None)
    );
    // Rotação 90° de quad quadrado: área parecida, frame diferente.
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: Some(MeshAnimation {
            index: 0,
            time_seconds: 1.0,
        }),
    };
    assert!(render_meshes_ortho(&[draw], view()).is_ok());
    assert_eq!(
        red(Some(MeshAnimation {
            index: 2,
            time_seconds: 0.0
        })),
        red(None)
    );
    for bad in [
        MeshAnimation {
            index: 9,
            time_seconds: 0.0,
        },
        MeshAnimation {
            index: 0,
            time_seconds: -1.0,
        },
        MeshAnimation {
            index: 0,
            time_seconds: f64::NAN,
        },
    ] {
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: Some(bad),
        };
        assert!(render_meshes_ortho(&[draw], view()).is_err());
    }
}

#[test]
fn skin_e_sampler_invalidos_diretos_reprovam() {
    let base = || {
        let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
        asset.meshes[0].primitives[0].joints = Some(vec![[0, 0, 0, 0]; 4]);
        asset.meshes[0].primitives[0].weights = Some(vec![[1.0, 0.0, 0.0, 0.0]; 4]);
        let node = |mesh, skin| Node {
            name: None,
            mesh,
            children: vec![],
            transform: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            skin,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            has_matrix: false,
            morph_weights: None,
            camera: None,
            light: None,
        };
        asset.nodes = vec![node(Some(0), Some(0)), node(None, None)];
        asset.scene_roots = vec![0, 1];
        asset.skins = vec![Skin {
            name: None,
            joints: vec![1],
            skeleton: None,
            inverse_bind_matrices: vec![[
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ]],
        }];
        asset.animations = vec![Animation {
            name: None,
            channels: vec![AnimationChannel {
                sampler: 0,
                node: 1,
                path: AnimationPath::Translation,
            }],
            samplers: vec![AnimationSampler {
                times: vec![0.0, 1.0],
                components: 3,
                interpolation: AnimationInterpolation::Linear,
                scalar_values: vec![],
                values: vec![[0.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]],
            }],
        }];
        asset
    };
    type Mutate = Box<dyn Fn(&mut ImportedAsset)>;
    let cases: Vec<Mutate> = vec![
        Box::new(|a| a.skins[0].joints = vec![]),
        Box::new(|a| a.skins[0].joints = vec![9]),
        Box::new(|a| a.skins[0].inverse_bind_matrices[0][0][0] = f64::NAN),
        Box::new(|a| a.skins[0].inverse_bind_matrices[0][0] = [0.0; 4]),
        Box::new(|a| a.skins[0].inverse_bind_matrices[0][0][0] = -1.0),
        Box::new(|a| a.nodes[0].skin = None),
        Box::new(|a| a.meshes[0].primitives[0].joints = None),
        Box::new(|a| a.meshes[0].primitives[0].joints = Some(vec![[7, 0, 0, 0]; 4])),
        Box::new(|a| a.animations[0].channels[0].node = 9),
        Box::new(|a| a.animations[0].channels[0].sampler = 9),
        Box::new(|a| a.animations[0].samplers[0].components = 4),
        Box::new(|a| a.animations[0].samplers[0].times = vec![1.0, 0.0]),
        Box::new(|a| a.animations[0].samplers[0].values = vec![[0.0; 4]]),
        // Quaternion zero também reprova no clamp inicial, no clamp
        // final e no STEP (não só na interpolação linear).
        Box::new(|a| {
            a.animations[0].channels[0].path = AnimationPath::Rotation;
            a.animations[0].samplers[0].components = 4;
            a.animations[0].samplers[0].times = vec![1.0, 2.0];
            a.animations[0].samplers[0].values = vec![[0.0; 4], [0.0, 0.0, 0.0, 1.0]];
        }),
        Box::new(|a| {
            a.animations[0].channels[0].path = AnimationPath::Rotation;
            a.animations[0].samplers[0].components = 4;
            a.animations[0].samplers[0].times = vec![0.0, 0.25];
            a.animations[0].samplers[0].values = vec![[0.0, 0.0, 0.0, 1.0], [0.0; 4]];
        }),
        Box::new(|a| {
            a.animations[0].channels[0].path = AnimationPath::Rotation;
            a.animations[0].samplers[0].components = 4;
            a.animations[0].samplers[0].interpolation = AnimationInterpolation::Step;
            a.animations[0].samplers[0].values = vec![[0.0; 4], [0.0, 0.0, 0.0, 1.0]];
        }),
        Box::new(|a| a.nodes[1].has_matrix = true),
    ];
    for mutate in cases {
        let mut asset = base();
        mutate(&mut asset);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: Some(MeshAnimation {
                index: 0,
                time_seconds: 0.5,
            }),
        };
        assert!(render_meshes_ortho(&[draw], view()).is_err());
    }
}

#[test]
fn skinning_blend_duas_juntas_e_cubic_rotacao() {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.meshes[0].primitives[0].joints = Some(vec![[0, 1, 0, 0]; 4]);
    asset.meshes[0].primitives[0].weights = Some(vec![[0.5, 0.5, 0.0, 0.0]; 4]);
    let node = |mesh, skin, tx| Node {
        name: None,
        mesh,
        children: vec![],
        transform: [
            [1.0, 0.0, 0.0, tx],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin,
        translation: [tx, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    asset.nodes = vec![
        node(Some(0), Some(0), 0.0),
        node(None, None, 0.0),
        node(None, None, 2.0),
    ];
    asset.scene_roots = vec![0, 1, 2];
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    asset.skins = vec![Skin {
        name: None,
        joints: vec![1, 2],
        skeleton: None,
        inverse_bind_matrices: vec![identity, identity],
    }];
    let half = std::f32::consts::FRAC_1_SQRT_2;
    asset.animations = vec![Animation {
        name: None,
        channels: vec![AnimationChannel {
            sampler: 0,
            node: 2,
            path: AnimationPath::Rotation,
        }],
        samplers: vec![AnimationSampler {
            times: vec![0.0, 1.0],
            components: 4,
            interpolation: AnimationInterpolation::CubicSpline,
            scalar_values: vec![],
            values: vec![
                [0.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 0.5, 0.0],
                [0.0, 0.0, 0.5, 0.0],
                [0.0, 0.0, half, half],
                [0.0, 0.0, 0.0, 0.0],
            ],
        }],
    }];
    // Blend 50/50 entre junta em 0 e junta em +2 => quad em +1, centro vazio.
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert!(center_pixel(&out.frame)[0] <= 100);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: Some(MeshAnimation {
            index: 0,
            time_seconds: 0.5,
        }),
    };
    assert!(render_meshes_ortho(&[draw], view()).is_ok());
}

#[test]
fn amostragem_ramos_restantes() {
    // STEP scale, LINEAR rotação com quaternion oposto, CUBIC scale,
    // animação no próprio nó da mesh e tangente skinned.
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    asset.meshes[0].primitives[0].tex_coords = Some(vec![[0.0, 0.0]; 4]);
    asset.meshes[0].primitives[0].joints = Some(vec![[0, 0, 0, 0]; 4]);
    asset.meshes[0].primitives[0].weights = Some(vec![[1.0, 0.0, 0.0, 0.0]; 4]);
    let node = |mesh, skin| Node {
        name: None,
        mesh,
        children: vec![],
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    asset.nodes = vec![node(Some(0), Some(0)), node(None, None)];
    asset.scene_roots = vec![0, 1];
    asset.skins = vec![Skin {
        name: None,
        joints: vec![1],
        skeleton: Some(1),
        inverse_bind_matrices: vec![[
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ]],
    }];
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let anim = |path, components, interpolation, values| Animation {
        name: None,
        channels: vec![AnimationChannel {
            sampler: 0,
            node: 1,
            path,
        }],
        samplers: vec![AnimationSampler {
            times: vec![0.0, 1.0],
            components,
            interpolation,
            scalar_values: vec![],
            values,
        }],
    };
    asset.animations = vec![
        anim(
            AnimationPath::Scale,
            3,
            AnimationInterpolation::Step,
            vec![[1.0, 1.0, 1.0, 0.0], [2.0, 2.0, 1.0, 0.0]],
        ),
        anim(
            AnimationPath::Rotation,
            4,
            AnimationInterpolation::Linear,
            vec![[0.0, 0.0, 0.0, 1.0], [0.0, 0.0, -half, -half]],
        ),
        anim(
            AnimationPath::Scale,
            3,
            AnimationInterpolation::CubicSpline,
            vec![
                [0.0, 0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0, 0.0],
                [0.5, 0.5, 0.0, 0.0],
                [0.5, 0.5, 0.0, 0.0],
                [2.0, 2.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 0.0],
            ],
        ),
    ];
    for index in 0..3 {
        for time_seconds in [0.0, 0.25, 0.5, 1.0] {
            let draw = MeshDraw {
                asset: &asset,
                transform: Transform::default().into(),
                animation: Some(MeshAnimation {
                    index,
                    time_seconds,
                }),
            };
            assert!(render_meshes_ortho(&[draw], view()).is_ok());
        }
    }
}

#[test]
fn skinning_matriz_misturada_singular_reprova() {
    // Duas juntas válidas com rotações opostas (0° e 180° em Z) e pesos
    // 0.5/0.5: cada junta é individualmente válida (det = +1), mas a
    // mistura linear zera a submatriz XY (det = 0) e deve falhar fechada.
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.meshes[0].primitives[0].joints = Some(vec![[0, 1, 0, 0]; 4]);
    asset.meshes[0].primitives[0].weights = Some(vec![[0.5, 0.5, 0.0, 0.0]; 4]);
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    let rot_180_z = [
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, -1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    let node = |mesh, skin, transform| Node {
        name: None,
        mesh,
        children: vec![],
        transform,
        skin,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    };
    asset.nodes = vec![
        node(Some(0), Some(0), identity),
        node(None, None, identity),
        node(None, None, rot_180_z),
    ];
    asset.scene_roots = vec![0, 1, 2];
    asset.skins = vec![Skin {
        name: None,
        joints: vec![1, 2],
        skeleton: Some(1),
        inverse_bind_matrices: vec![identity, identity],
    }];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let result = render_meshes_ortho(&[draw], view());
    assert!(
        matches!(result, Err(MeshRenderError::InvalidDraw { index: 0, ref reason }) if reason.contains("misturada")),
        "resultado inesperado: {result:?}"
    );
}

/// Asset morph (fatia 14 da #159): quad com 1 target que desloca
/// +0.5 em x (e inclina normal/tangente), peso default 1 no mesh,
/// nó sem override.
fn morph_asset() -> ImportedAsset {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let prim = &mut asset.meshes[0].primitives[0];
    prim.tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    prim.tex_coords = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    prim.morph_targets = vec![MorphTarget {
        positions: Some(vec![[0.5, 0.0, 0.0]; 4]),
        normals: Some(vec![[1.0, 0.0, 0.0]; 4]),
        tangents: Some(vec![[0.0, 1.0, 0.0]; 4]),
    }];
    asset.meshes[0].morph_weights = vec![1.0];
    asset.nodes = vec![Node {
        name: None,
        mesh: Some(0),
        children: vec![],
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin: None,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    }];
    asset.scene_roots = vec![0];
    asset
}

fn render_asset(
    asset: &ImportedAsset,
    animation: Option<MeshAnimation>,
) -> Result<engine_render::MeshRender, MeshRenderError> {
    render_meshes_ortho(
        &[MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation,
        }],
        view(),
    )
}

fn pixel(frame: &engine_render::Rgba8Frame, col: usize, row: usize) -> [u8; 4] {
    let i = ((row * 32) + col) * 4;
    frame.pixels[i..i + 4]
        .try_into()
        .unwrap_or_else(|_| std::process::abort())
}

#[test]
fn morph_default_e_override_deformam_frame() {
    // Peso default 1: quad vai de x∈[-0.5,0.5] para x∈[0,1].
    let asset = morph_asset();
    let shifted = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(pixel(&shifted.frame, 10, 16), [16, 24, 40, 255]);
    assert!(pixel(&shifted.frame, 26, 16)[0] > 100);
    assert_eq!(
        shifted,
        render_asset(&asset, None).unwrap_or_else(|_| std::process::abort()),
        "frame morph determinístico"
    );
    // Override do nó com peso 0: frame legado byte a byte.
    let mut asset = morph_asset();
    asset.nodes[0].morph_weights = Some(vec![0.0]);
    let rest = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    let mut legacy = morph_asset();
    legacy.meshes[0].primitives[0].morph_targets = vec![];
    legacy.meshes[0].morph_weights = vec![];
    assert_eq!(
        rest.frame,
        render_asset(&legacy, None)
            .unwrap_or_else(|_| std::process::abort())
            .frame
    );
    // Override 2: quad em x∈[0.5,1.5].
    asset.nodes[0].morph_weights = Some(vec![2.0]);
    let double = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(pixel(&double.frame, 20, 16), [16, 24, 40, 255]);
    assert!(pixel(&double.frame, 30, 16)[0] > 100);
    // Legado sem nós: default da mesh também deforma.
    let mut asset = morph_asset();
    asset.nodes = vec![];
    asset.scene_roots = vec![];
    let legacy_shifted = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    assert!(pixel(&legacy_shifted.frame, 26, 16)[0] > 100);
    assert_eq!(pixel(&legacy_shifted.frame, 10, 16), [16, 24, 40, 255]);
}

#[test]
fn morph_animacao_weights_step_linear_cubic() {
    let mut asset = morph_asset();
    asset.nodes[0].morph_weights = Some(vec![0.0]);
    let weights_animation = |interpolation, scalar_values| Animation {
        name: None,
        channels: vec![AnimationChannel {
            sampler: 0,
            node: 0,
            path: AnimationPath::Weights,
        }],
        samplers: vec![AnimationSampler {
            times: vec![0.0, 1.0],
            values: vec![],
            components: 1,
            interpolation,
            scalar_values,
        }],
    };
    asset.animations = vec![
        weights_animation(AnimationInterpolation::Linear, vec![0.0, 1.0]),
        weights_animation(AnimationInterpolation::Step, vec![0.0, 1.0]),
        // Cubic [in, valor, out] por keyframe: t=0.5 => peso 0.5.
        weights_animation(
            AnimationInterpolation::CubicSpline,
            vec![0.0, 0.0, 1.0, 1.0, 1.0, 0.0],
        ),
    ];
    let at = |index, time_seconds| {
        render_asset(
            &asset,
            Some(MeshAnimation {
                index,
                time_seconds,
            }),
        )
        .unwrap_or_else(|_| std::process::abort())
    };
    // Sem animação: override 0 mantém repouso.
    let rest = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    assert!(pixel(&rest.frame, 10, 16)[0] > 100);
    // Linear e cubic em t=0.5: peso 0.5, quad em x∈[-0.25,0.75].
    let linear_half = at(0, 0.5);
    assert_eq!(pixel(&linear_half.frame, 10, 16), [16, 24, 40, 255]);
    assert!(pixel(&linear_half.frame, 14, 16)[0] > 100);
    assert_eq!(at(2, 0.5).frame, linear_half.frame);
    // Step mantém o keyframe inicial até t=1 (clamp no fim).
    assert_eq!(at(1, 0.5).frame, rest.frame);
    let full = at(1, 99.0);
    assert_eq!(pixel(&full.frame, 10, 16), [16, 24, 40, 255]);
    assert!(pixel(&full.frame, 26, 16)[0] > 100);
    assert_eq!(at(0, 1.0).frame, full.frame);
    // Nó com matrix: canal weights aplica sem recalcular TRS.
    asset.nodes[0].has_matrix = true;
    let matrix_full = render_asset(
        &asset,
        Some(MeshAnimation {
            index: 0,
            time_seconds: 1.0,
        }),
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(matrix_full.frame, full.frame);
}

#[test]
fn morph_normal_e_tangente_renormalizados() {
    // Só delta de normal: [0,0,1] + [1,0,-1] => [1,0,0] renormalizada.
    let mut asset = morph_asset();
    asset.meshes[0].primitives[0].morph_targets = vec![MorphTarget {
        positions: None,
        normals: Some(vec![[1.0, 0.0, -1.0]; 4]),
        tangents: None,
    }];
    let tilted = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    asset.meshes[0].morph_weights = vec![0.0];
    let rest = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(tilted.frame, rest.frame);
    assert_eq!(tilted.triangles_drawn, rest.triangles_drawn);
    // Só delta de tangente com normal map: [1,0,0] + [-1,1,0] => [0,1,0].
    let mut asset = morph_asset();
    asset.meshes[0].primitives[0].morph_targets = vec![MorphTarget {
        positions: None,
        normals: None,
        tangents: Some(vec![[-1.0, 1.0, 0.0]; 4]),
    }];
    asset.materials[0].normal_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: Some(1.0),
        strength: None,
    });
    asset.textures = vec![Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
            height: 1,
            pixels: vec![255, 128, 255, 255],
        }),
    }];
    let rotated = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    asset.meshes[0].morph_weights = vec![0.0];
    let rest = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(rotated.frame, rest.frame);
    assert!(rotated.warnings.is_empty(), "{:?}", rotated.warnings);
}

#[test]
fn morph_antes_do_skinning() {
    // Junta rotaciona 90° em z: delta morph +x local vira +y no
    // mundo se aplicado antes do skinning (não +x depois dele).
    let mut asset = morph_asset();
    let prim = &mut asset.meshes[0].primitives[0];
    prim.joints = Some(vec![[0, 0, 0, 0]; 4]);
    prim.weights = Some(vec![[1.0, 0.0, 0.0, 0.0]; 4]);
    asset.nodes[0].skin = Some(0);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    asset.nodes.push(Node {
        name: None,
        mesh: None,
        children: vec![],
        transform: [
            [0.0, -1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        skin: None,
        translation: [0.0; 3],
        rotation: [0.0, 0.0, half, half],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light: None,
    });
    asset.scene_roots = vec![0, 1];
    asset.skins = vec![Skin {
        name: None,
        joints: vec![1],
        skeleton: Some(1),
        inverse_bind_matrices: vec![[
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ]],
    }];
    let out = render_asset(&asset, None).unwrap_or_else(|_| std::process::abort());
    // Quad deformado em y∈[0,1], x∈[-0.5,0.5]: linha 6 (y≈0.59) cheia,
    // coluna 26 (x≈0.66) vazia — morph depois do skinning encheria x.
    assert!(
        pixel(&out.frame, 16, 6)[0] > 100,
        "{:?}",
        pixel(&out.frame, 16, 6)
    );
    assert_eq!(pixel(&out.frame, 26, 16), [16, 24, 40, 255]);
    assert_eq!(pixel(&out.frame, 16, 26), [16, 24, 40, 255]);
}

#[test]
fn morph_direto_invalido_reprova_sem_panic() {
    type Mutate = Box<dyn Fn(&mut ImportedAsset)>;
    let cases: Vec<Mutate> = vec![
        Box::new(|a| a.meshes[0].morph_weights = vec![1.0, 2.0]),
        Box::new(|a| a.meshes[0].morph_weights = vec![f32::NAN]),
        Box::new(|a| a.nodes[0].morph_weights = Some(vec![])),
        Box::new(|a| a.nodes[0].morph_weights = Some(vec![f32::INFINITY])),
        Box::new(|a| {
            a.meshes[0].primitives[0].morph_targets[0].positions = Some(vec![[0.5, 0.0, 0.0]; 3]);
        }),
        Box::new(|a| {
            a.meshes[0].primitives[0].morph_targets[0].positions =
                Some(vec![[f32::NAN, 0.0, 0.0]; 4]);
        }),
        Box::new(|a| {
            a.meshes[0].primitives[0].morph_targets[0] = MorphTarget {
                positions: None,
                normals: None,
                tangents: None,
            };
        }),
        // Segundo target com conjunto de atributos divergente.
        Box::new(|a| {
            a.meshes[0].primitives[0].morph_targets.push(MorphTarget {
                positions: Some(vec![[0.0; 3]; 4]),
                normals: None,
                tangents: None,
            });
            a.meshes[0].morph_weights = vec![1.0, 0.0];
        }),
        // Delta NORMAL sem normal base.
        Box::new(|a| a.meshes[0].primitives[0].normals = None),
        // Acima do teto de targets.
        Box::new(|a| {
            let target = a.meshes[0].primitives[0].morph_targets[0].clone();
            a.meshes[0].primitives[0].morph_targets = vec![target; 65];
            a.meshes[0].morph_weights = vec![0.0; 65];
        }),
    ];
    for mutate in cases {
        let mut asset = morph_asset();
        mutate(&mut asset);
        assert!(render_asset(&asset, None).is_err());
    }
    // Canal weights incompatível construído direto.
    let weights_animation = |components, values, scalar_values| Animation {
        name: None,
        channels: vec![AnimationChannel {
            sampler: 0,
            node: 0,
            path: AnimationPath::Weights,
        }],
        samplers: vec![AnimationSampler {
            times: vec![0.0, 1.0],
            values,
            components,
            interpolation: AnimationInterpolation::Linear,
            scalar_values,
        }],
    };
    for animation in [
        weights_animation(2, vec![], vec![0.0, 0.0, 1.0, 1.0]),
        weights_animation(1, vec![], vec![0.0]),
        weights_animation(1, vec![[0.0; 4], [1.0, 0.0, 0.0, 0.0]], vec![0.0, 1.0]),
        weights_animation(1, vec![], vec![0.0, f32::NAN]),
    ] {
        let mut asset = morph_asset();
        asset.animations = vec![animation];
        assert!(render_asset(
            &asset,
            Some(MeshAnimation {
                index: 0,
                time_seconds: 0.5
            })
        )
        .is_err());
    }
    // Canal duplicado e canal para nó sem morph.
    let mut asset = morph_asset();
    let mut animation = weights_animation(1, vec![], vec![0.0, 1.0]);
    animation.channels.push(animation.channels[0]);
    asset.animations = vec![animation];
    assert!(render_asset(
        &asset,
        Some(MeshAnimation {
            index: 0,
            time_seconds: 0.5
        })
    )
    .is_err());
    let mut asset = morph_asset();
    asset.meshes[0].primitives[0].morph_targets = vec![];
    asset.meshes[0].morph_weights = vec![];
    asset.animations = vec![weights_animation(1, vec![], vec![0.0, 1.0])];
    assert!(render_asset(
        &asset,
        Some(MeshAnimation {
            index: 0,
            time_seconds: 0.5
        })
    )
    .is_err());
}

fn camera_node(mesh: Option<usize>, camera: Option<usize>, tx: f64, tz: f64) -> Node {
    Node {
        name: None,
        mesh,
        children: vec![],
        transform: [
            [1.0, 0.0, 0.0, tx],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, tz],
        ],
        skin: None,
        translation: [tx, 0.0, tz],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera,
        light: None,
    }
}

fn camera_asset(projection: CameraProjection) -> ImportedAsset {
    let mut asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    asset.cameras = vec![Camera {
        name: Some("main".into()),
        projection,
    }];
    asset.nodes = vec![
        camera_node(Some(0), None, 0.0, 0.0),
        camera_node(None, Some(0), 0.0, 8.0),
    ];
    asset.scene_roots = vec![0, 1];
    asset
}

#[test]
fn camera_gltf_perspectiva_resolve_pose_e_renderiza() {
    let asset = camera_asset(CameraProjection::Perspective {
        aspect_ratio: Some(1.0),
        yfov: std::f64::consts::FRAC_PI_3,
        zfar: None,
        znear: 0.1,
    });
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform {
            position: [0.0, 0.0, 0.0],
            scale: [2.0, 2.0, 2.0],
            ..Transform::default()
        }
        .into(),
        animation: None,
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    // A escala da entidade transforma a posição, mas é ignorada na
    // view matrix e não altera os planos da projeção glTF.
    assert_eq!(
        view,
        MeshCameraView::Perspective {
            width: 32,
            height: 32,
            yfov_rad: std::f64::consts::FRAC_PI_3,
            aspect_ratio: Some(1.0),
            near: 0.1,
            far: None,
            camera_position: [0.0, 0.0, 16.0],
            camera_rotation: [0.0, 0.0, 0.0, 1.0],
        }
    );
    let out =
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 2);
    assert!(center_pixel(&out.frame)[0] > 100);
    assert_eq!(
        out,
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort())
    );
    // Sem câmera alcançável: None, legado preservado.
    let mut legacy = camera_asset(CameraProjection::Perspective {
        aspect_ratio: None,
        yfov: 1.0,
        zfar: Some(100.0),
        znear: 0.1,
    });
    legacy.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &legacy,
        transform: Transform::default().into(),
        animation: None,
    };
    assert_eq!(
        asset_camera_view(0, &draw, 32, 32).unwrap_or_else(|_| std::process::abort()),
        None
    );
}

#[test]
fn camera_gltf_ignora_escala_na_matriz_de_visualizacao_e_projecao() {
    for scale in [[2.0, 3.0, 4.0], [1e-20, 1e-10, 1e-5]] {
        for projection in [
            CameraProjection::Perspective {
                aspect_ratio: Some(1.5),
                yfov: 0.8,
                zfar: Some(120.0),
                znear: 0.2,
            },
            CameraProjection::Orthographic {
                xmag: 2.0,
                ymag: 3.0,
                zfar: 120.0,
                znear: 0.2,
            },
        ] {
            let mut asset = camera_asset(projection);
            // Escala não-uniforme diretamente no nó que instancia a câmera.
            // glTF §3.10.2 manda ignorá-la ao derivar a view matrix.
            // Inclui escalas muito pequenas, mas ainda invertíveis.
            asset.nodes[1].transform = [
                [scale[0], 0.0, 0.0, 0.0],
                [0.0, scale[1], 0.0, 0.0],
                [0.0, 0.0, scale[2], 8.0],
            ];
            let draw = MeshDraw {
                asset: &asset,
                transform: Transform::default().into(),
                animation: None,
            };
            let view = asset_camera_view(0, &draw, 32, 32)
                .unwrap_or_else(|_| std::process::abort())
                .unwrap_or_else(|| std::process::abort());
            match (projection, view) {
                (
                    CameraProjection::Perspective { .. },
                    MeshCameraView::Perspective {
                        near,
                        far,
                        camera_position,
                        camera_rotation,
                        ..
                    },
                ) => {
                    assert_eq!(near, 0.2);
                    assert_eq!(far, Some(120.0));
                    assert_eq!(camera_position, [0.0, 0.0, 8.0]);
                    assert_eq!(camera_rotation, [0.0, 0.0, 0.0, 1.0]);
                }
                (
                    CameraProjection::Orthographic { .. },
                    MeshCameraView::Orthographic {
                        xmag,
                        ymag,
                        near,
                        far,
                        camera_position,
                        camera_rotation,
                        ..
                    },
                ) => {
                    assert_eq!((xmag, ymag, near, far), (2.0, 3.0, 0.2, 120.0));
                    assert_eq!(camera_position, [0.0, 0.0, 8.0]);
                    assert_eq!(camera_rotation, [0.0, 0.0, 0.0, 1.0]);
                }
                _ => std::process::abort(),
            }
        }
    }
}

#[test]
fn camera_gltf_ortografica_positiva_e_clipping() {
    // Semi-extensões positivas preservam a orientação: quad +x aparece à direita.
    let mut asset = camera_asset(CameraProjection::Orthographic {
        xmag: 1.0,
        ymag: 1.0,
        zfar: 100.0,
        znear: 0.0,
    });
    asset.nodes[0] = camera_node(Some(0), None, 0.5, 0.0);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    let out =
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort());
    assert_eq!(pixel(&out.frame, 6, 16), [16, 24, 40, 255]);
    assert!(pixel(&out.frame, 26, 16)[0] > 100);
    // Near além do quad (distância 8): clipping remove tudo.
    let asset = camera_asset(CameraProjection::Orthographic {
        xmag: 1.0,
        ymag: 1.0,
        zfar: 100.0,
        znear: 9.0,
    });
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    let out =
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 0);
    assert_eq!(center_pixel(&out.frame), [16, 24, 40, 255]);
}

#[test]
fn camera_gltf_animada_e_primeira_alcancavel() {
    let mut asset = camera_asset(CameraProjection::Perspective {
        aspect_ratio: None,
        yfov: 1.0,
        zfar: Some(100.0),
        znear: 0.1,
    });
    // Segunda câmera alcançável depois: a primeira (DFS) vence.
    asset.cameras.push(Camera {
        name: None,
        projection: CameraProjection::Orthographic {
            xmag: 1.0,
            ymag: 1.0,
            zfar: 100.0,
            znear: 0.0,
        },
    });
    asset.nodes.push(camera_node(None, Some(1), 0.0, 4.0));
    asset.scene_roots.push(2);
    asset.animations = vec![Animation {
        name: None,
        channels: vec![AnimationChannel {
            sampler: 0,
            node: 1,
            path: AnimationPath::Translation,
        }],
        samplers: vec![AnimationSampler {
            times: vec![0.0, 1.0],
            values: vec![[0.0, 0.0, 8.0, 0.0], [1.0, 0.0, 8.0, 0.0]],
            components: 3,
            interpolation: AnimationInterpolation::Linear,
            scalar_values: vec![],
        }],
    }];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: Some(MeshAnimation {
            index: 0,
            time_seconds: 1.0,
        }),
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    assert!(matches!(
        view,
        MeshCameraView::Perspective {
            camera_position: [1.0, 0.0, 8.0],
            ..
        }
    ));
}

#[test]
fn camera_gltf_direta_invalida_reprova_sem_panic() {
    let perspective = CameraProjection::Perspective {
        aspect_ratio: None,
        yfov: 1.0,
        zfar: Some(100.0),
        znear: 0.1,
    };
    type Mutate = Box<dyn Fn(&mut ImportedAsset)>;
    let cases: Vec<Mutate> = vec![
        Box::new(|a| a.nodes[1].camera = Some(9)),
        Box::new(|a| {
            a.cameras[0].projection = CameraProjection::Perspective {
                aspect_ratio: Some(0.0),
                yfov: 1.0,
                zfar: None,
                znear: 0.1,
            }
        }),
        Box::new(|a| {
            a.cameras[0].projection = CameraProjection::Orthographic {
                xmag: 0.0,
                ymag: 1.0,
                zfar: 10.0,
                znear: 0.0,
            }
        }),
        Box::new(|a| {
            a.cameras[0].projection = CameraProjection::Orthographic {
                xmag: -1.0,
                ymag: 1.0,
                zfar: 10.0,
                znear: 0.0,
            }
        }),
        Box::new(|a| {
            a.cameras[0].projection = CameraProjection::Orthographic {
                xmag: 1.0,
                ymag: -1.0,
                zfar: 10.0,
                znear: 0.0,
            }
        }),
        // Shear na pose da câmera continua sem decomposição válida.
        Box::new(|a| a.nodes[1].transform[0][1] = 0.5),
        // Reflexão (determinante negativo) nunca vira quaternion de rotação.
        Box::new(|a| a.nodes[1].transform[0][0] = -1.0),
    ];
    for (case, mutate) in cases.into_iter().enumerate() {
        let mut asset = camera_asset(perspective);
        mutate(&mut asset);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(asset_camera_view(0, &draw, 32, 32).is_err());
        // Referência/valores inválidos reprovam qualquer render;
        // shear só reprova ao resolver a câmera.
        if case < 3 {
            assert!(render_meshes_ortho(&[draw], view()).is_err());
        }
    }
    // Vista construída direto inválida também reprova.
    let asset = camera_asset(perspective);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    for view in [
        MeshCameraView::Perspective {
            width: 32,
            height: 32,
            yfov_rad: 0.0,
            aspect_ratio: None,
            near: 0.1,
            far: None,
            camera_position: [0.0, 0.0, 8.0],
            camera_rotation: [0.0, 0.0, 0.0, 1.0],
        },
        MeshCameraView::Orthographic {
            width: 32,
            height: 32,
            xmag: 1.0,
            ymag: 1.0,
            near: 10.0,
            far: 1.0,
            camera_position: [0.0, 0.0, 8.0],
            camera_rotation: [0.0, 0.0, 0.0, 1.0],
        },
    ] {
        assert!(render_meshes_camera_view(&[draw], view, &[]).is_err());
    }
}

#[test]
fn camera_gltf_clipping_far_e_vistas_invalidas() {
    // Perspectiva com far menor que a distância: nada desenha.
    let asset = camera_asset(CameraProjection::Perspective {
        aspect_ratio: None,
        yfov: 1.0,
        zfar: Some(4.0),
        znear: 0.1,
    });
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    let out =
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 0);
    // Ortográfica com far menor que a distância idem; sem nós, None.
    let asset = camera_asset(CameraProjection::Orthographic {
        xmag: 1.0,
        ymag: 1.0,
        zfar: 4.0,
        znear: 0.0,
    });
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    let out =
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 0);
    let mut no_nodes = camera_asset(CameraProjection::Orthographic {
        xmag: 1.0,
        ymag: 1.0,
        zfar: 100.0,
        znear: 0.0,
    });
    no_nodes.nodes = vec![];
    no_nodes.scene_roots = vec![];
    let draw = MeshDraw {
        asset: &no_nodes,
        transform: Transform::default().into(),
        animation: None,
    };
    assert_eq!(
        asset_camera_view(0, &draw, 32, 32).unwrap_or_else(|_| std::process::abort()),
        None
    );
    assert!(asset_camera_view(0, &draw, 0, 32).is_err());
    // Vistas diretas inválidas: dimensões, pose e projeção.
    let asset = camera_asset(CameraProjection::Perspective {
        aspect_ratio: None,
        yfov: 1.0,
        zfar: None,
        znear: 0.1,
    });
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let perspective =
        |width, yfov_rad, aspect_ratio, near, far, pos, rot| MeshCameraView::Perspective {
            width,
            height: 32,
            yfov_rad,
            aspect_ratio,
            near,
            far,
            camera_position: pos,
            camera_rotation: rot,
        };
    let pos = [0.0, 0.0, 8.0];
    let rot = [0.0, 0.0, 0.0, 1.0];
    for view in [
        perspective(0, 1.0, None, 0.1, None, pos, rot),
        perspective(32, f64::NAN, None, 0.1, None, pos, rot),
        perspective(32, 1.0, Some(-1.0), 0.1, None, pos, rot),
        perspective(32, 1.0, None, 0.0, None, pos, rot),
        perspective(32, 1.0, None, 0.1, Some(0.05), pos, rot),
        perspective(32, 1.0, None, 0.1, None, [f64::INFINITY, 0.0, 0.0], rot),
        perspective(32, 1.0, None, 0.1, None, pos, [0.0; 4]),
        MeshCameraView::Orthographic {
            width: 32,
            height: 0,
            xmag: 1.0,
            ymag: 1.0,
            near: 0.0,
            far: 100.0,
            camera_position: pos,
            camera_rotation: rot,
        },
        MeshCameraView::Orthographic {
            width: 32,
            height: 32,
            xmag: f64::NAN,
            ymag: 1.0,
            near: 0.0,
            far: 100.0,
            camera_position: pos,
            camera_rotation: rot,
        },
        MeshCameraView::Orthographic {
            width: 32,
            height: 32,
            xmag: 1.0,
            ymag: 1.0,
            near: -1.0,
            far: 100.0,
            camera_position: pos,
            camera_rotation: rot,
        },
        MeshCameraView::Orthographic {
            width: 32,
            height: 32,
            xmag: -1.0,
            ymag: 1.0,
            near: 0.0,
            far: 100.0,
            camera_position: pos,
            camera_rotation: rot,
        },
        MeshCameraView::Orthographic {
            width: 32,
            height: 32,
            xmag: 1.0,
            ymag: -1.0,
            near: 0.0,
            far: 100.0,
            camera_position: pos,
            camera_rotation: rot,
        },
    ] {
        assert!(render_meshes_camera_view(&[draw], view, &[]).is_err());
    }
    // Conversão p/ Vulkan PBR (fatia 19): só perspectiva com far e
    // aspecto do frame; ortográfica/sem far/aspecto diverso = None.
    let converted = perspective(64, 1.0, Some(2.0), 0.1, Some(50.0), pos, rot)
        .perspective_view()
        .unwrap_or_else(|| std::process::abort());
    assert_eq!((converted.width, converted.height), (64, 32));
    assert!((converted.fov_deg - 1.0f64.to_degrees()).abs() < 1e-12);
    assert_eq!(converted.far, 50.0);
    assert!(perspective(64, 1.0, None, 0.1, None, pos, rot)
        .perspective_view()
        .is_none());
    assert!(perspective(64, 1.0, Some(1.0), 0.1, Some(50.0), pos, rot)
        .perspective_view()
        .is_none());
    // Câmera filha via DFS e pose rotacionada 180° em Y (olha +z):
    // quad atrás da câmera não desenha.
    let mut asset = camera_asset(CameraProjection::Perspective {
        aspect_ratio: None,
        yfov: 1.0,
        zfar: None,
        znear: 0.1,
    });
    asset.nodes[1].transform = [
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0, 8.0],
    ];
    asset.nodes[0].children = vec![1];
    asset.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = asset_camera_view(0, &draw, 32, 32)
        .unwrap_or_else(|_| std::process::abort())
        .unwrap_or_else(|| std::process::abort());
    let out =
        render_meshes_camera_view(&[draw], view, &[]).unwrap_or_else(|_| std::process::abort());
    assert_eq!(out.triangles_drawn, 0);
}

fn light_node(light: Option<usize>, transform: [[f64; 4]; 3]) -> Node {
    Node {
        name: None,
        mesh: None,
        children: vec![],
        transform,
        skin: None,
        translation: [transform[0][3], transform[1][3], transform[2][3]],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        has_matrix: false,
        morph_weights: None,
        camera: None,
        light,
    }
}

fn lights_asset() -> ImportedAsset {
    let mut asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    asset.lights = vec![
        PunctualLight {
            name: Some("sun".into()),
            kind: PunctualLightKind::Directional,
            color: [1.0, 0.5, 0.25],
            intensity: 2.0,
            range: None,
            inner_cone_angle: None,
            outer_cone_angle: None,
        },
        PunctualLight {
            name: None,
            kind: PunctualLightKind::Point,
            color: [0.0, 1.0, 0.0],
            intensity: 1.0,
            range: Some(10.0),
            inner_cone_angle: None,
            outer_cone_angle: None,
        },
        PunctualLight {
            name: None,
            kind: PunctualLightKind::Spot,
            color: [0.0, 0.0, 1.0],
            intensity: 3.0,
            range: Some(20.0),
            inner_cone_angle: Some(0.2),
            outer_cone_angle: Some(0.6),
        },
    ];
    // Nó 0: mesh. Nó 1: directional rotacionada 90° em Y (emissão -x)
    // com escala não-uniforme. Nó 2: point. Nó 3: spot. Nó 4 fora da
    // cena default não entra.
    asset.nodes = vec![
        camera_node(Some(0), None, 0.0, 0.0),
        light_node(
            Some(0),
            [
                [0.0, 0.0, 2.0, 0.0],
                [0.0, 3.0, 0.0, 0.0],
                [-4.0, 0.0, 0.0, 0.0],
            ],
        ),
        light_node(
            Some(1),
            [
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 2.0],
                [0.0, 0.0, 1.0, 3.0],
            ],
        ),
        light_node(
            Some(2),
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 4.0],
            ],
        ),
        light_node(
            Some(1),
            [
                [1.0, 0.0, 0.0, 9.0],
                [0.0, 1.0, 0.0, 9.0],
                [0.0, 0.0, 1.0, 9.0],
            ],
        ),
    ];
    asset.scene_roots = vec![0, 1, 2, 3];
    asset
}

#[test]
fn luzes_gltf_resolvem_pose_cone_e_renderizam() {
    let asset = lights_asset();
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform {
            position: [10.0, 0.0, 0.0],
            ..Transform::default()
        }
        .into(),
        animation: None,
    };
    let lights = asset_lights(0, &draw).unwrap_or_else(|_| std::process::abort());
    assert_eq!(lights.len(), 3);
    assert_eq!(lights[0].kind, MeshLightKind::Directional);
    // Rotação 90° Y: -Z local vira -X; escala não altera direção.
    assert!((lights[0].direction[0] + 1.0).abs() < 1e-12);
    assert!(lights[0].direction[1].abs() < 1e-12);
    assert!(lights[0].direction[2].abs() < 1e-12);
    assert_eq!(lights[0].color, [1.0, 0.5, 0.25]);
    assert_eq!(lights[0].intensity, 2.0);
    assert!(!lights[0].cast_shadow);
    assert_eq!(lights[1].kind, MeshLightKind::Point);
    assert_eq!(lights[1].position, [11.0, 2.0, 3.0]);
    assert_eq!(lights[1].range, Some(10.0));
    assert_eq!(lights[2].kind, MeshLightKind::Spot);
    assert_eq!(lights[2].position, [10.0, 0.0, 4.0]);
    assert_eq!(lights[2].direction, [0.0, 0.0, -1.0]);
    assert_eq!(lights[2].angle_deg, Some(0.6_f64.to_degrees() * 2.0));
    assert_eq!(lights[2].inner_angle_deg, Some(0.2_f64.to_degrees() * 2.0));
    // Frame com as luzes do asset difere do legado e é determinístico.
    let plain = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let asset_lights_plain = asset_lights(0, &plain).unwrap_or_else(|_| std::process::abort());
    let lit = render_meshes_ortho_with_lights(&[plain], view(), &asset_lights_plain)
        .unwrap_or_else(|_| std::process::abort());
    let legacy = render_meshes_ortho(&[plain], view()).unwrap_or_else(|_| std::process::abort());
    assert_ne!(lit.frame, legacy.frame);
    assert_eq!(
        lit,
        render_meshes_ortho_with_lights(&[plain], view(), &asset_lights_plain)
            .unwrap_or_else(|_| std::process::abort())
    );
    // Sem luz alcançável: vazio, legado preservado.
    let mut no_lights = lights_asset();
    no_lights.scene_roots = vec![0];
    let draw = MeshDraw {
        asset: &no_lights,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(asset_lights(0, &draw)
        .unwrap_or_else(|_| std::process::abort())
        .is_empty());
}

#[test]
fn luz_gltf_animada_e_spot_inner_cone() {
    let mut asset = lights_asset();
    asset.animations = vec![Animation {
        name: None,
        channels: vec![AnimationChannel {
            sampler: 0,
            node: 2,
            path: AnimationPath::Translation,
        }],
        samplers: vec![AnimationSampler {
            times: vec![0.0, 1.0],
            values: vec![[1.0, 2.0, 3.0, 0.0], [5.0, 2.0, 3.0, 0.0]],
            components: 3,
            interpolation: AnimationInterpolation::Linear,
            scalar_values: vec![],
        }],
    }];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: Some(MeshAnimation {
            index: 0,
            time_seconds: 1.0,
        }),
    };
    let lights = asset_lights(0, &draw).unwrap_or_else(|_| std::process::abort());
    assert_eq!(lights[1].position, [5.0, 2.0, 3.0]);

    // Inner cone largo mantém intensidade plena fora do falloff
    // legado: mesmo outer, inner maior => centro mais claro ou igual
    // e pixel deslocado dentro do inner não cai.
    let quad = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    let draw = MeshDraw {
        asset: &quad,
        transform: Transform::default().into(),
        animation: None,
    };
    let spot = |inner: Option<f64>| MeshLight {
        kind: MeshLightKind::Spot,
        position: [0.0, 0.0, 2.0],
        direction: [0.0, 0.0, -1.0],
        color: [1.0, 1.0, 1.0],
        intensity: 2.0,
        range: None,
        angle_deg: Some(60.0),
        inner_angle_deg: inner,
        cast_shadow: false,
    };
    let narrow = render_meshes_ortho_with_lights(&[draw], view(), &[spot(Some(0.0))])
        .unwrap_or_else(|_| std::process::abort());
    let wide = render_meshes_ortho_with_lights(&[draw], view(), &[spot(Some(50.0))])
        .unwrap_or_else(|_| std::process::abort());
    assert!(pixel(&wide.frame, 20, 16)[0] > pixel(&narrow.frame, 20, 16)[0]);
    // Inner inválido reprova sem frame parcial.
    for inner in [Some(-1.0), Some(60.0), Some(f64::NAN)] {
        assert!(render_meshes_ortho_with_lights(&[draw], view(), &[spot(inner)]).is_err());
    }
    // Inner cone em luz não-spot também reprova.
    let mut point = spot(Some(10.0));
    point.kind = MeshLightKind::Point;
    assert!(render_meshes_ortho_with_lights(&[draw], view(), &[point]).is_err());
}

#[test]
fn luz_gltf_direta_invalida_reprova_sem_panic() {
    type Mutate = Box<dyn Fn(&mut ImportedAsset)>;
    let cases: Vec<Mutate> = vec![
        Box::new(|a| a.nodes[1].light = Some(9)),
        Box::new(|a| a.lights[0].color = [1.0, -1.0, 0.0]),
        Box::new(|a| a.lights[0].intensity = -1.0),
        Box::new(|a| a.lights[0].range = Some(5.0)),
        Box::new(|a| a.lights[1].range = Some(0.0)),
        Box::new(|a| a.lights[2].inner_cone_angle = Some(0.6)),
        Box::new(|a| a.lights[2].outer_cone_angle = Some(1.7)),
        Box::new(|a| a.lights[2].outer_cone_angle = None),
        Box::new(|a| a.lights[1].inner_cone_angle = Some(0.1)),
        // Shear na pose directional/spot.
        Box::new(|a| a.nodes[1].transform[0][1] = 0.5),
        // Reflexão.
        Box::new(|a| a.nodes[3].transform[0][0] = -1.0),
    ];
    for (case, mutate) in cases.into_iter().enumerate() {
        let mut asset = lights_asset();
        mutate(&mut asset);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(asset_lights(0, &draw).is_err(), "caso {case}");
        if case < 9 {
            assert!(render_meshes_ortho(&[draw], view()).is_err(), "caso {case}");
        }
    }
}

#[test]
fn vertices_vulkan_resolvidos_sem_driver() {
    // Fatia 17 da #165: fronteira compartilhada CPU/Vulkan testável
    // sem driver (e sem a feature vulkan).
    let asset = quad_asset(material([1.0, 0.0, 0.0, 1.0]));
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = MeshPerspectiveView {
        width: 64,
        height: 64,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let (vertices, warnings, triangles) = build_mesh_vertices_perspective(&[draw], view, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(triangles, 2);
    assert_eq!(vertices.len(), 6);
    assert!(warnings.is_empty());
    assert!(vertices
        .iter()
        .all(|v| !v.blended && v.color[0] > v.color[1]));
    assert!(vertices
        .iter()
        .all(|v| (0.0..=1.0).contains(&v.position_ndc[2])));
    // Blend ordenado depois dos opacos, com alpha preservado.
    let mut blend = quad_asset(material([0.0, 0.0, 1.0, 0.5]));
    blend.materials[0].alpha_mode = AlphaMode::Blend;
    let draws = [
        MeshDraw {
            asset: &blend,
            transform: Transform::default().into(),
            animation: None,
        },
        draw,
    ];
    let (vertices, _, triangles) = build_mesh_vertices_perspective(&draws, view, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(triangles, 4);
    assert!(vertices[..6].iter().all(|v| !v.blended));
    assert!(vertices[6..]
        .iter()
        .all(|v| v.blended && (v.color[3] - 0.5).abs() < 1e-6));
    // Vista inválida reprova estruturado.
    let mut bad = view;
    bad.near = 0.0;
    assert_eq!(
        build_mesh_vertices_perspective(&[draw], bad, &[]),
        Err(MeshRenderError::InvalidView)
    );
}

#[test]
fn cena_pbr_gpu_preparada_sem_driver() -> Result<(), Box<dyn std::error::Error>> {
    // Fatia 18 da #167: vértices crus + material/textura + batches +
    // luz/sombra para o fragment shader, testável sem driver.
    let mut asset = quad_asset(material([1.0, 1.0, 1.0, 1.0]));
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    asset.materials[0].alpha_mode = AlphaMode::Mask;
    asset.materials[0].alpha_cutoff = 0.5;
    asset.materials[0].base_color_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    asset.textures = vec![Texture {
        sampler: Sampler {
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            wrap_s: WrapMode::ClampToEdge,
            wrap_t: WrapMode::ClampToEdge,
        },
        image: TextureImage::Decoded(DecodedImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 0, 0, 0, 255, 255],
        }),
    }];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let view = MeshPerspectiveView {
        width: 64,
        height: 64,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let light = MeshLight {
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
    let scene = build_mesh_pbr_scene_perspective(&[draw], view, &[light])?;
    // Mask não descarta triângulo na preparação: quem decide é o fragmento.
    assert_eq!(scene.triangles, 2);
    assert_eq!(scene.vertices.len(), 6);
    assert_eq!(scene.batches.len(), 1);
    assert!(!scene.batches[0].blended);
    assert!(scene.batches[0].use_textures);
    assert_eq!(scene.materials.len(), 1);
    let texture = scene.materials[0].textures[0]
        .as_ref()
        .ok_or("textura baseColor ausente na cena preparada")?;
    assert!(texture.srgb);
    assert_eq!((texture.image.width, texture.image.height), (2, 1));
    assert!(scene.vertices.iter().all(|v| v.normal == [0.0, 0.0, 1.0]));
    // Câmera em z=3, quad em z=0: clip W precisa preservar a
    // perspectiva (W=1 produziria interpolação affine no fragmento).
    assert!(scene.vertices.iter().all(|v| (v.clip_w - 3.0).abs() < 1e-6));
    assert!(scene.vertices.iter().any(|v| v.uv == [1.0, 0.0]));
    assert_eq!(scene.lights.len(), 1);
    assert_eq!(scene.lights[0].shadow_index, Some(0));
    assert_eq!(scene.shadows.len(), 1);
    assert_eq!(scene.shadows[0].depth.len(), 256 * 256);
    // Vista inválida reprova estruturado.
    let mut bad = view;
    bad.far = bad.near;
    assert_eq!(
        build_mesh_pbr_scene_perspective(&[draw], bad, &[]),
        Err(MeshRenderError::InvalidView)
    );
    // Blend entra depois dos opacos/mask, em batch próprio.
    let mut blend_asset = quad_asset(material([0.0, 0.0, 1.0, 0.5]));
    blend_asset.materials[0].alpha_mode = AlphaMode::Blend;
    let blend_draw = MeshDraw {
        asset: &blend_asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let scene = build_mesh_pbr_scene_perspective(&[blend_draw, draw], view, &[])?;
    assert_eq!(scene.triangles, 4);
    assert!(!scene.batches[0].blended);
    assert!(scene.batches.last().is_some_and(|batch| batch.blended));
    // Textura acima da dimensão GPU reprova antes do upload.
    let mut huge_dim = asset.clone();
    huge_dim.textures[0].image = TextureImage::Decoded(DecodedImage {
        width: 8193,
        height: 1,
        pixels: vec![0; 8193 * 4],
    });
    let huge_draw = MeshDraw {
        asset: &huge_dim,
        transform: Transform::default().into(),
        animation: None,
    };
    assert_eq!(
        build_mesh_pbr_scene_perspective(&[huge_draw], view, &[]),
        Err(MeshRenderError::InvalidTexture {
            width: 8193,
            height: 1
        })
    );
    // Pixels de textura somados acima do teto reprovam estruturado.
    let mut huge_pixels = asset.clone();
    huge_pixels.textures[0].image = TextureImage::Decoded(DecodedImage {
        width: 8192,
        height: 2049,
        pixels: vec![0; 8192 * 2049 * 4],
    });
    let huge_draw = MeshDraw {
        asset: &huge_pixels,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(matches!(
        build_mesh_pbr_scene_perspective(&[huge_draw], view, &[]),
        Err(MeshRenderError::TooManyTexturePixels { .. })
    ));
    Ok(())
}

#[test]
fn unlit_sem_iluminacao_e_emissive_strength_escala() {
    // Unlit: cor base pura, independente de luz (sem luz declarada
    // entraria a luz fixa legada no caminho PBR).
    let mut unlit = material([0.25, 0.5, 1.0, 1.0]);
    unlit.unlit = true;
    unlit.emissive_factor = [1.0, 0.0, 0.0];
    let asset = quad_asset(unlit);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let px = center_pixel(&out.frame);
    // Gama de [0.25, 0.5, 1.0]: ~[136, 187, 255].
    assert!((130..=142).contains(&px[0]), "unlit R: {px:?}");
    assert!((181..=193).contains(&px[1]), "unlit G: {px:?}");
    assert_eq!(px[2], 255);
    // Cena GPU preparada carrega as extensões.
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert!(scene.materials[0].unlit);
    assert_eq!(scene.materials[0].emissive_strength, 1.0);

    // Emissive strength multiplica o emissivo: preto com emissivo
    // fraco fica escuro; strength 8 satura o canal.
    let mut weak = material([0.0, 0.0, 0.0, 1.0]);
    weak.emissive_factor = [0.1, 0.0, 0.0];
    let weak_asset = quad_asset(weak.clone());
    let weak_draw = MeshDraw {
        asset: &weak_asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let weak_out =
        render_meshes_ortho(&[weak_draw], view()).unwrap_or_else(|_| std::process::abort());
    let mut strong = weak;
    strong.emissive_strength = 8.0;
    let strong_asset = quad_asset(strong);
    let strong_draw = MeshDraw {
        asset: &strong_asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let strong_out =
        render_meshes_ortho(&[strong_draw], view()).unwrap_or_else(|_| std::process::abort());
    assert!(
        center_pixel(&strong_out.frame)[0] > center_pixel(&weak_out.frame)[0] + 80,
        "strength escala emissivo: {:?} vs {:?}",
        center_pixel(&strong_out.frame),
        center_pixel(&weak_out.frame)
    );
    // Asset direto inválido reprova estruturado, sem panic.
    let mut bad = material([1.0, 0.0, 0.0, 1.0]);
    bad.emissive_strength = -1.0;
    let bad_asset = quad_asset(bad);
    let bad_draw = MeshDraw {
        asset: &bad_asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[bad_draw], view()).is_err());
}

#[test]
fn ior_specular_controlam_f0_dieletrico_cpu() {
    let render = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let mut base = material([0.0, 0.0, 0.0, 1.0]);
    base.roughness_factor = 0.5;
    let default_px = render(base.clone());
    let mut no_specular = base.clone();
    no_specular.specular_factor = 0.0;
    let no_specular_px = render(no_specular);
    assert!(
        default_px[0] > no_specular_px[0] + 10,
        "specular default reflete: {default_px:?} vs {no_specular_px:?}"
    );
    let mut strong_red = base;
    strong_red.ior = 0.0;
    strong_red.specular_color_factor = [1.0, 0.0, 0.0];
    let strong_asset = quad_asset(strong_red.clone());
    let strong_draw = MeshDraw {
        asset: &strong_asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let strong_px = render(strong_red);
    assert!(
        strong_px[0] > default_px[0] + 40 && strong_px[0] > strong_px[1] + 40,
        "ior 0 + specularColor vermelho tinge e fortalece: {strong_px:?}"
    );
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[strong_draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].ior, 0.0);
    assert_eq!(scene.materials[0].specular_color_factor, [1.0, 0.0, 0.0]);
    assert_eq!(scene.materials[0].textures.len(), 21);
    let mut bad = material([1.0, 0.0, 0.0, 1.0]);
    bad.specular_factor = 2.0;
    let bad_asset = quad_asset(bad);
    let bad_draw = MeshDraw {
        asset: &bad_asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[bad_draw], view()).is_err());
}

#[test]
fn material_unlit_com_specular_direto_reprova_sem_panic() {
    let mut invalid = material([0.8, 0.7, 0.6, 1.0]);
    invalid.unlit = true;
    invalid.specular_factor = 0.5;
    let asset = quad_asset(invalid);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(matches!(
        render_meshes_ortho(&[draw], view()),
        Err(MeshRenderError::InvalidDraw { .. })
    ));

    let mut invalid_texture = material([0.8, 0.7, 0.6, 1.0]);
    invalid_texture.unlit = true;
    invalid_texture.specular_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let asset = quad_asset(invalid_texture);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(matches!(
        render_meshes_ortho(&[draw], view()),
        Err(MeshRenderError::InvalidDraw { .. })
    ));
}

#[test]
fn texturas_specular_multiplicam_fatores_cpu() {
    let mut mat = material([0.0, 0.0, 0.0, 1.0]);
    mat.roughness_factor = 0.5;
    mat.ior = 0.0;
    mat.specular_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    mat.specular_color_texture = Some(TextureRef {
        texture: 1,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.textures = vec![
        Texture {
            sampler: Sampler::default(),
            image: TextureImage::Decoded(DecodedImage {
                width: 1,
                height: 1,
                pixels: vec![0, 0, 0, 255],
            }),
        },
        Texture {
            sampler: Sampler::default(),
            image: TextureImage::Decoded(DecodedImage {
                width: 1,
                height: 1,
                pixels: vec![255, 0, 0, 255],
            }),
        },
    ];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let px = center_pixel(&out.frame);
    assert!(px[0] > px[1] + 40, "specularColorTexture vermelha: {px:?}");
    // Alpha 0 na specularTexture apaga o especular.
    asset.textures[0].image = TextureImage::Decoded(DecodedImage {
        width: 1,
        height: 1,
        pixels: vec![0, 0, 0, 0],
    });
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let dark = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert!(
        px[0] > center_pixel(&dark.frame)[0] + 10,
        "specularTexture alpha controla força"
    );
}

#[test]
fn specular_forte_suprime_difuso_conservando_energia() {
    let render = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    // Branco rugoso sem especular: difuso puro.
    let mut diffuse_only = material([1.0, 1.0, 1.0, 1.0]);
    diffuse_only.roughness_factor = 1.0;
    diffuse_only.specular_factor = 0.0;
    let diffuse_px = render(diffuse_only);
    // ior 0 + specular 1: F_dielétrico = 1, peso difuso = 0; o total
    // não pode superar o difuso puro somando os dois lobos.
    let mut strong = material([1.0, 1.0, 1.0, 1.0]);
    strong.roughness_factor = 1.0;
    strong.ior = 0.0;
    let strong_px = render(strong);
    assert!(
        strong_px[0] < diffuse_px[0],
        "difuso suprimido pelo fresnel_mix: {strong_px:?} vs {diffuse_px:?}"
    );
    // Asset direto unlit + ior não-default também reprova.
    let mut invalid = material([0.8, 0.7, 0.6, 1.0]);
    invalid.unlit = true;
    invalid.ior = 2.0;
    let asset = quad_asset(invalid);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(matches!(
        render_meshes_ortho(&[draw], view()),
        Err(MeshRenderError::InvalidDraw { .. })
    ));
}

#[test]
fn clearcoat_reflete_sobre_base_escura_cpu() {
    let render = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    // Base preta sem especular da base: só a camada clearcoat reflete.
    let mut base = material([0.0, 0.0, 0.0, 1.0]);
    base.specular_factor = 0.0;
    let dark_px = render(base.clone());
    let mut coated = base.clone();
    coated.clearcoat_factor = 1.0;
    coated.clearcoat_roughness_factor = 0.7;
    let coated_px = render(coated);
    assert!(
        coated_px[0] > dark_px[0] + 10,
        "clearcoat reflete: {coated_px:?} vs {dark_px:?}"
    );
    // Rugosidade alta espalha e enfraquece o pico no centro.
    let mut rough_coat = base;
    rough_coat.clearcoat_factor = 1.0;
    rough_coat.clearcoat_roughness_factor = 1.0;
    let rough_px = render(rough_coat);
    assert!(
        coated_px[0] > rough_px[0],
        "clearcoat liso concentra: {coated_px:?} vs {rough_px:?}"
    );
    // Asset direto inválido / unlit+clearcoat reprova sem panic.
    let mut bad = material([1.0, 0.0, 0.0, 1.0]);
    bad.clearcoat_factor = 2.0;
    let asset = quad_asset(bad);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[draw], view()).is_err());
    let mut invalid = material([0.8, 0.7, 0.6, 1.0]);
    invalid.unlit = true;
    invalid.clearcoat_factor = 0.5;
    let asset = quad_asset(invalid);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(matches!(
        render_meshes_ortho(&[draw], view()),
        Err(MeshRenderError::InvalidDraw { .. })
    ));
    // Cena GPU preparada carrega fatores e os catorze slots.
    let mut coated = material([0.0, 0.0, 0.0, 1.0]);
    coated.clearcoat_factor = 0.75;
    coated.clearcoat_roughness_factor = 0.3;
    let asset = quad_asset(coated);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].clearcoat_factor, 0.75);
    assert_eq!(scene.materials[0].clearcoat_roughness_factor, 0.3);
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn texturas_clearcoat_multiplicam_fatores_cpu() {
    let mut mat = material([0.0, 0.0, 0.0, 1.0]);
    mat.specular_factor = 0.0;
    mat.clearcoat_factor = 1.0;
    mat.clearcoat_roughness_factor = 0.7;
    mat.clearcoat_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    mat.clearcoat_roughness_texture = Some(TextureRef {
        texture: 1,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
            height: 1,
            pixels,
        }),
    };
    // R=255 mantém intensidade; G=255 mantém a rugosidade do fator.
    asset.textures = vec![tex(vec![255, 0, 0, 255]), tex(vec![0, 255, 0, 255])];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let px = center_pixel(&out.frame);
    assert!(px[0] > 10, "clearcoat texturizado reflete: {px:?}");
    // R=0 apaga a camada.
    asset.textures[0] = tex(vec![0, 0, 0, 255]);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let dark = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert!(
        px[0] > center_pixel(&dark.frame)[0] + 10,
        "clearcoatTexture R controla intensidade"
    );
}

#[test]
fn normal_clearcoat_perturba_camada_cpu() {
    let mut mat = material([0.0, 0.0, 0.0, 1.0]);
    mat.specular_factor = 0.0;
    mat.ior = 0.0;
    mat.clearcoat_factor = 1.0;
    mat.clearcoat_roughness_factor = 0.7;
    mat.clearcoat_normal_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: Some(1.0),
        strength: None,
    });
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
            height: 1,
            pixels,
        }),
    };
    // Normal neutra (128,128,255): camada alinhada à base.
    asset.textures = vec![tex(vec![128, 128, 255, 255])];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let neutral_px = center_pixel(&out.frame);
    // Normal inclinada em +x: reflexo da camada muda no centro.
    asset.textures = vec![tex(vec![255, 128, 128, 255])];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let tilted_px = center_pixel(&out.frame);
    assert_ne!(
        neutral_px, tilted_px,
        "normal clearcoat perturba: {neutral_px:?} vs {tilted_px:?}"
    );
}

#[test]
fn clearcoat_f0_independe_do_ior_da_base_cpu() {
    let render = |ior: f32| {
        let mut mat = material([0.0, 0.0, 0.0, 1.0]);
        mat.specular_factor = 0.0;
        mat.ior = ior;
        mat.clearcoat_factor = 1.0;
        mat.clearcoat_roughness_factor = 0.45;
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };

    let low_base_ior = render(0.0);
    let high_base_ior = render(2.5);
    assert_eq!(
        low_base_ior, high_base_ior,
        "F0 clearcoat deve permanecer 0.04 independentemente do IOR da base"
    );
}

#[test]
fn sheen_reflete_sobre_base_escura_cpu() {
    let render = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let mut base = material([0.0, 0.0, 0.0, 1.0]);
    base.specular_factor = 0.0;
    let dark_px = render(base.clone());
    let mut sheened = base.clone();
    sheened.sheen_color_factor = [1.0, 0.0, 0.0];
    sheened.sheen_roughness_factor = 1.0;
    let sheen_px = render(sheened);
    assert!(
        sheen_px[0] > dark_px[0] + 10 && sheen_px[0] > sheen_px[1] + 10,
        "sheen vermelho reflete: {sheen_px:?} vs {dark_px:?}"
    );
    // Asset direto inválido / unlit+sheen reprova sem panic.
    let mut bad = material([1.0, 0.0, 0.0, 1.0]);
    bad.sheen_roughness_factor = 2.0;
    let asset = quad_asset(bad);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(render_meshes_ortho(&[draw], view()).is_err());
    let mut invalid = material([0.8, 0.7, 0.6, 1.0]);
    invalid.unlit = true;
    invalid.sheen_color_factor = [0.5, 0.0, 0.0];
    let asset = quad_asset(invalid);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    assert!(matches!(
        render_meshes_ortho(&[draw], view()),
        Err(MeshRenderError::InvalidDraw { .. })
    ));
    // Cena GPU preparada carrega fatores sheen e os catorze slots.
    let mut sheened = material([0.0, 0.0, 0.0, 1.0]);
    sheened.sheen_color_factor = [0.9, 0.5, 0.25];
    sheened.sheen_roughness_factor = 0.6;
    let asset = quad_asset(sheened);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].sheen_color_factor, [0.9, 0.5, 0.25]);
    assert_eq!(scene.materials[0].sheen_roughness_factor, 0.6);
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn texturas_sheen_multiplicam_fatores_cpu() {
    let mut mat = material([0.0, 0.0, 0.0, 1.0]);
    mat.specular_factor = 0.0;
    mat.sheen_color_factor = [1.0, 1.0, 1.0];
    mat.sheen_roughness_factor = 1.0;
    mat.sheen_color_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    mat.sheen_roughness_texture = Some(TextureRef {
        texture: 1,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
            height: 1,
            pixels,
        }),
    };
    // Cor branca sRGB mantém; A=255 mantém a rugosidade do fator.
    asset.textures = vec![tex(vec![255, 255, 255, 255]), tex(vec![0, 0, 0, 255])];
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    let px = center_pixel(&out.frame);
    assert!(px[0] > 10, "sheen texturizado reflete: {px:?}");
    // Cor preta apaga a camada.
    asset.textures[0] = tex(vec![0, 0, 0, 255]);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let dark = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
    assert!(
        px[0] > center_pixel(&dark.frame)[0] + 10,
        "sheenColorTexture controla a camada"
    );
}

#[test]
fn transmission_substitui_difuso_e_volume_atenua_cpu() {
    let render_front = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let back_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let render_back = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[back_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let mut base = material([1.0, 1.0, 1.0, 1.0]);
    base.specular_factor = 0.0;
    let opaque_front = render_front(base.clone());
    let mut transmitted = base.clone();
    transmitted.transmission_factor = 1.0;
    let transmitted_front = render_front(transmitted.clone());
    assert!(
        opaque_front[0] > transmitted_front[0] + 20,
        "transmissão apaga o difuso frontal: {transmitted_front:?} vs {opaque_front:?}"
    );
    let opaque_back = render_back(base.clone());
    let transmitted_back = render_back(transmitted.clone());
    assert!(
        transmitted_back[0] > opaque_back[0] + 20,
        "luz de trás atravessa o material: {transmitted_back:?} vs {opaque_back:?}"
    );
    // Volume Beer-Lambert: thickness = attenuationDistance =>
    // atenuação por canal = attenuationColor (vermelho passa).
    let mut volumed = transmitted.clone();
    volumed.thickness_factor = 1.0;
    volumed.attenuation_distance = Some(1.0);
    volumed.attenuation_color = [1.0, 0.0, 0.0];
    let volume_px = render_back(volumed);
    assert!(
        volume_px[0] > volume_px[1] + 20 && volume_px[0] > opaque_back[0] + 20,
        "volume atenua verde/azul e deixa o vermelho: {volume_px:?}"
    );
    // Asset direto inválido / unlit+transmission reprova sem panic.
    for mutate in [
        (|m: &mut PbrMaterial| m.transmission_factor = 2.0) as fn(&mut PbrMaterial),
        |m: &mut PbrMaterial| m.thickness_factor = -1.0,
        |m: &mut PbrMaterial| m.attenuation_distance = Some(0.0),
        |m: &mut PbrMaterial| m.attenuation_color = [2.0, 1.0, 1.0],
        |m: &mut PbrMaterial| {
            m.unlit = true;
            m.transmission_factor = 0.5;
        },
    ] {
        let mut bad = material([1.0, 1.0, 1.0, 1.0]);
        mutate(&mut bad);
        let asset = quad_asset(bad);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(matches!(
            render_meshes_ortho(&[draw], view()),
            Err(MeshRenderError::InvalidDraw { .. })
        ));
    }
    // Cena GPU preparada carrega fatores e os catorze slots.
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.transmission_factor = 0.8;
    mat.thickness_factor = 2.5;
    mat.attenuation_distance = Some(4.0);
    mat.attenuation_color = [0.9, 0.5, 0.25];
    let asset = quad_asset(mat);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].transmission_factor, 0.8);
    assert_eq!(scene.materials[0].thickness_factor, 2.5);
    assert_eq!(scene.materials[0].attenuation_distance, Some(4.0));
    assert_eq!(scene.materials[0].attenuation_color, [0.9, 0.5, 0.25]);
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn texturas_transmission_thickness_multiplicam_fatores_cpu() {
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
            height: 1,
            pixels,
        }),
    };
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.specular_factor = 0.0;
    mat.transmission_factor = 1.0;
    mat.transmission_texture = Some(TextureRef {
        texture: 0,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    mat.thickness_factor = 10.0;
    mat.thickness_texture = Some(TextureRef {
        texture: 1,
        tex_coord: 0,
        scale: None,
        strength: None,
    });
    mat.attenuation_distance = Some(1.0);
    mat.attenuation_color = [0.0, 1.0, 1.0];
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    let back_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let render = |asset: &ImportedAsset| {
        let draw = MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[back_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    // R=255 mantém transmissão; G=0 zera a espessura (sem atenuação).
    asset.textures = vec![tex(vec![255, 0, 0, 255]), tex(vec![0, 0, 0, 255])];
    let bright = render(&asset);
    assert!(
        bright[0] > 20,
        "transmissão texturizada atravessa: {bright:?}"
    );
    // G=255 mantém espessura 10: vermelho totalmente absorvido.
    asset.textures[1] = tex(vec![0, 255, 0, 255]);
    let absorbed = render(&asset);
    assert!(
        bright[0] > absorbed[0] + 20 && absorbed[1] > absorbed[0] + 20,
        "thicknessTexture controla a atenuação: {absorbed:?} vs {bright:?}"
    );
    // R=0 apaga a transmissão: luz de trás não atravessa.
    asset.textures = vec![tex(vec![0, 0, 0, 255]), tex(vec![0, 0, 0, 255])];
    let opaque = render(&asset);
    assert!(
        bright[0] > opaque[0] + 20,
        "transmissionTexture controla a transmissão: {opaque:?} vs {bright:?}"
    );
}

#[test]
fn anisotropy_alonga_highlight_e_iridescence_tinge_f0_cpu() {
    let side_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0; 3],
        // toLight = normalize([0.6, 0, 0.8]): half deslocado em +X.
        direction: [-0.6, 0.0, -0.8],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let front_light = MeshLight {
        direction: [0.0, 0.0, -1.0],
        ..side_light
    };
    let render = |mat: PbrMaterial, light: MeshLight| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    // Albedo preto: só o especular dielétrico aparece.
    let mut base = material([0.0, 0.0, 0.0, 1.0]);
    base.roughness_factor = 0.35;
    let legacy = render(base.clone(), side_light);
    let mut aniso = base.clone();
    aniso.anisotropy_strength = 1.0;
    // Sem tangente geométrica: frame derivado (t=+X) alonga o GGX
    // na direção do half deslocado.
    let stretched = render(aniso.clone(), side_light);
    assert!(
        stretched[0] > legacy[0] + 20,
        "anisotropia alonga o highlight: {stretched:?} vs {legacy:?}"
    );
    // Rotação de 90 graus gira o eixo: highlight some.
    aniso.anisotropy_rotation = std::f32::consts::FRAC_PI_2;
    let rotated = render(aniso, side_light);
    assert!(
        stretched[0] > rotated[0] + 20,
        "rotação gira o eixo anisotrópico: {rotated:?} vs {stretched:?}"
    );
    // Strength 0 com rotação declarada = legado byte a byte.
    let mut zero = base.clone();
    zero.anisotropy_rotation = 1.0;
    assert_eq!(render(zero, side_light), legacy);

    // Iridescência: filme de 400 nm tinge o F0 (R alto, G baixo);
    // factor 0 = legado exato.
    base.roughness_factor = 0.5;
    let legacy_front = render(base.clone(), front_light);
    let mut film = base.clone();
    film.iridescence_factor = 1.0;
    let tinted = render(film.clone(), front_light);
    assert!(
        tinted[0] > tinted[1] + 20 && tinted[1] < legacy_front[1],
        "thin-film tinge o F0 por canal: {tinted:?} vs {legacy_front:?}"
    );
    // Espessura menor muda a interferência: G sobe.
    film.iridescence_thickness_minimum = 100.0;
    film.iridescence_thickness_maximum = 100.0;
    let thin = render(film, front_light);
    assert!(
        thin[1] > tinted[1] + 20,
        "espessura muda a interferência: {thin:?} vs {tinted:?}"
    );
    let mut no_film = base.clone();
    no_film.iridescence_thickness_maximum = 100.0;
    assert_eq!(render(no_film, front_light), legacy_front);

    // Asset direto inválido / unlit+anisotropy/iridescence reprova.
    for mutate in [
        (|m: &mut PbrMaterial| m.anisotropy_strength = 2.0) as fn(&mut PbrMaterial),
        |m: &mut PbrMaterial| m.anisotropy_rotation = f32::NAN,
        |m: &mut PbrMaterial| m.iridescence_factor = -1.0,
        |m: &mut PbrMaterial| m.iridescence_ior = 0.5,
        |m: &mut PbrMaterial| m.iridescence_thickness_minimum = -1.0,
        |m: &mut PbrMaterial| m.iridescence_thickness_maximum = 50.0,
        |m: &mut PbrMaterial| {
            m.unlit = true;
            m.anisotropy_strength = 0.5;
        },
        |m: &mut PbrMaterial| {
            m.unlit = true;
            m.iridescence_factor = 0.5;
        },
    ] {
        let mut bad = material([1.0, 1.0, 1.0, 1.0]);
        mutate(&mut bad);
        let asset = quad_asset(bad);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(matches!(
            render_meshes_ortho(&[draw], view()),
            Err(MeshRenderError::InvalidDraw { .. })
        ));
    }
    // Cena GPU preparada carrega fatores e os dezessete slots.
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.anisotropy_strength = 0.8;
    mat.anisotropy_rotation = 1.5;
    mat.iridescence_factor = 0.6;
    mat.iridescence_ior = 1.8;
    mat.iridescence_thickness_minimum = 120.0;
    mat.iridescence_thickness_maximum = 480.0;
    let asset = quad_asset(mat);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].anisotropy_strength, 0.8);
    assert_eq!(scene.materials[0].anisotropy_rotation, 1.5);
    assert_eq!(scene.materials[0].iridescence_factor, 0.6);
    assert_eq!(scene.materials[0].iridescence_ior, 1.8);
    assert_eq!(scene.materials[0].iridescence_thickness_minimum, 120.0);
    assert_eq!(scene.materials[0].iridescence_thickness_maximum, 480.0);
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn texturas_anisotropy_iridescence_controlam_cpu() {
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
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
    let front_light = MeshLight {
        direction: [0.0, 0.0, -1.0],
        ..side_light
    };
    let render = |asset: &ImportedAsset, light: MeshLight| {
        let draw = MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let mut mat = material([0.0, 0.0, 0.0, 1.0]);
    mat.roughness_factor = 0.35;
    mat.anisotropy_strength = 1.0;
    mat.anisotropy_texture = slot(0);
    mat.iridescence_factor = 1.0;
    mat.iridescence_texture = slot(1);
    mat.iridescence_thickness_texture = slot(2);
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    // Direção RG=(1,0), B=1: highlight alongado em X.
    asset.textures = vec![
        tex(vec![255, 128, 255, 255]),
        tex(vec![0, 0, 0, 255]),
        tex(vec![0, 255, 0, 255]),
    ];
    let stretched = render(&asset, side_light);
    // Direção RG=(0,1): eixo gira para Y, highlight some.
    asset.textures[0] = tex(vec![128, 255, 255, 255]);
    let turned = render(&asset, side_light);
    assert!(
        stretched[0] > turned[0] + 20,
        "anisotropyTexture RG gira a direção: {turned:?} vs {stretched:?}"
    );
    // B=0 zera a força: volta ao legado (bem abaixo do alongado).
    asset.textures[0] = tex(vec![255, 128, 0, 255]);
    let zeroed = render(&asset, side_light);
    assert!(
        stretched[0] > zeroed[0] + 20,
        "anisotropyTexture B controla a força: {zeroed:?} vs {stretched:?}"
    );
    // Iridescência texturizada: R=255 liga o filme (G da espessura
    // em 255 = maximum 400 tinge R>G); R=0 desliga.
    asset.materials[0].roughness_factor = 0.5;
    asset.materials[0].anisotropy_strength = 0.0;
    asset.textures[1] = tex(vec![255, 0, 0, 255]);
    let tinted = render(&asset, front_light);
    assert!(
        tinted[0] > tinted[1] + 20,
        "iridescenceTexture R liga o filme: {tinted:?}"
    );
    // G=0 na espessura = minimum 100: interferência muda, G sobe.
    asset.textures[2] = tex(vec![0, 0, 0, 255]);
    let thin = render(&asset, front_light);
    assert!(
        thin[1] > tinted[1] + 20,
        "iridescenceThicknessTexture G interpola a espessura: {thin:?} vs {tinted:?}"
    );
    asset.textures[1] = tex(vec![0, 0, 0, 255]);
    let plain = render(&asset, front_light);
    assert!(
        (i16::from(plain[0]) - i16::from(plain[1])).abs() <= 1,
        "R=0 desliga o filme (cinza legado): {plain:?}"
    );
}

#[test]
fn diffuse_transmission_tinge_luz_de_tras_e_reduz_frontal_cpu() {
    let back_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let render_front = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let render_back = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[back_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let mut base = material([1.0, 1.0, 1.0, 1.0]);
    base.specular_factor = 0.0;
    let opaque_front = render_front(base.clone());
    let opaque_back = render_back(base.clone());
    // Factor 1 + cor vermelha: frontal apaga, luz de trás tinge
    // só de vermelho (BTDF Lambertiano declarado).
    let mut transmitted = base.clone();
    transmitted.diffuse_transmission_factor = 1.0;
    transmitted.diffuse_transmission_color_factor = [1.0, 0.0, 0.0];
    let transmitted_front = render_front(transmitted.clone());
    assert!(
        opaque_front[0] > transmitted_front[0] + 20,
        "transmissão difusa reduz o difuso frontal: {transmitted_front:?} vs {opaque_front:?}"
    );
    let transmitted_back = render_back(transmitted.clone());
    assert!(
        transmitted_back[0] > transmitted_back[1] + 20 && transmitted_back[0] > opaque_back[0] + 20,
        "luz de trás tinge pela diffuseTransmissionColor: {transmitted_back:?} vs {opaque_back:?}"
    );
    // Cor transmitida não multiplica por baseColor: albedo preto
    // com cor verde transmite verde.
    let mut black = material([0.0, 0.0, 0.0, 1.0]);
    black.specular_factor = 0.0;
    black.diffuse_transmission_factor = 1.0;
    black.diffuse_transmission_color_factor = [0.0, 1.0, 0.0];
    let green_back = render_back(black);
    assert!(
        green_back[1] > 200 && green_back[0] < 20,
        "cor transmitida independe do baseColor: {green_back:?}"
    );
    // Metálico reduz o peso difuso transmitido.
    let mut metallic = transmitted.clone();
    metallic.metallic_factor = 1.0;
    metallic.diffuse_transmission_color_factor = [1.0, 1.0, 1.0];
    let metallic_back = render_back(metallic);
    assert!(
        transmitted_back[0] > metallic_back[0] + 20,
        "metálico reduz a transmissão difusa: {metallic_back:?} vs {transmitted_back:?}"
    );
    // Transmissão especular reduz a parcela difusa (sem dupla
    // contagem): albedo preto + transmission 1 + diffuse 1 = escuro.
    let mut both = material([0.0, 0.0, 0.0, 1.0]);
    both.specular_factor = 0.0;
    both.transmission_factor = 1.0;
    both.diffuse_transmission_factor = 1.0;
    both.diffuse_transmission_color_factor = [1.0, 0.0, 0.0];
    let both_back = render_back(both);
    assert!(
        transmitted_back[0] > both_back[0] + 20,
        "transmission especular reduz a difusa: {both_back:?} vs {transmitted_back:?}"
    );
    // Atenuação volumétrica também se aplica à difusa transmitida.
    let mut volumed = transmitted.clone();
    volumed.diffuse_transmission_color_factor = [1.0, 1.0, 1.0];
    volumed.thickness_factor = 1.0;
    volumed.attenuation_distance = Some(1.0);
    volumed.attenuation_color = [1.0, 0.0, 0.0];
    let volume_px = render_back(volumed);
    assert!(
        volume_px[0] > volume_px[1] + 20,
        "volume atenua a transmissão difusa: {volume_px:?}"
    );
    // Factor 0 com cor declarada = legado byte a byte.
    let mut zero = base.clone();
    zero.diffuse_transmission_color_factor = [1.0, 0.0, 0.0];
    assert_eq!(render_front(zero.clone()), opaque_front);
    assert_eq!(render_back(zero), opaque_back);
    // Asset direto inválido / unlit+diffuse transmission reprova.
    for mutate in [
        (|m: &mut PbrMaterial| m.diffuse_transmission_factor = 2.0) as fn(&mut PbrMaterial),
        |m: &mut PbrMaterial| m.diffuse_transmission_factor = f32::NAN,
        |m: &mut PbrMaterial| m.diffuse_transmission_color_factor = [2.0, 1.0, 1.0],
        |m: &mut PbrMaterial| m.diffuse_transmission_color_factor = [f32::NAN, 1.0, 1.0],
        |m: &mut PbrMaterial| {
            m.unlit = true;
            m.diffuse_transmission_factor = 0.5;
        },
        |m: &mut PbrMaterial| {
            m.unlit = true;
            m.diffuse_transmission_color_factor = [1.0, 0.0, 0.0];
        },
    ] {
        let mut bad = material([1.0, 1.0, 1.0, 1.0]);
        mutate(&mut bad);
        let asset = quad_asset(bad);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(matches!(
            render_meshes_ortho(&[draw], view()),
            Err(MeshRenderError::InvalidDraw { .. })
        ));
    }
    // Cena GPU preparada carrega fatores e os vinte e um slots.
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.diffuse_transmission_factor = 0.8;
    mat.diffuse_transmission_color_factor = [0.9, 0.5, 0.25];
    let asset = quad_asset(mat);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].diffuse_transmission_factor, 0.8);
    assert_eq!(
        scene.materials[0].diffuse_transmission_color_factor,
        [0.9, 0.5, 0.25]
    );
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn texturas_diffuse_transmission_controlam_cpu() {
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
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
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.specular_factor = 0.0;
    mat.diffuse_transmission_factor = 1.0;
    mat.diffuse_transmission_texture = slot(0);
    mat.diffuse_transmission_color_texture = slot(1);
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    let back_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let render = |asset: &ImportedAsset| {
        let draw = MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[back_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    // A=255 mantém o factor; cor vermelha sRGB tinge.
    asset.textures = vec![tex(vec![0, 0, 0, 255]), tex(vec![255, 0, 0, 255])];
    let red = render(&asset);
    assert!(
        red[0] > red[1] + 20,
        "diffuseTransmissionColorTexture tinge: {red:?}"
    );
    // Cena GPU: slot 17 linear (A), slot 18 sRGB (cor).
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].textures.len(), 21);
    assert!(scene.materials[0].textures[17]
        .as_ref()
        .is_some_and(|t| !t.srgb));
    assert!(scene.materials[0].textures[18]
        .as_ref()
        .is_some_and(|t| t.srgb));
    // A=0 apaga a transmissão difusa: volta o ambiente cinza.
    asset.textures[0] = tex(vec![0, 0, 0, 0]);
    let opaque = render(&asset);
    assert!(
        red[0] > opaque[0] + 20 && (i16::from(opaque[0]) - i16::from(opaque[1])).abs() <= 1,
        "diffuseTransmissionTexture A controla o factor: {opaque:?} vs {red:?}"
    );
    // A intermediário reduz proporcionalmente.
    asset.textures[0] = tex(vec![0, 0, 0, 128]);
    let half = render(&asset);
    assert!(
        red[0] > half[0] + 20 && half[0] > opaque[0] + 20,
        "A=128 transmite metade: {half:?}"
    );
    // Cor sRGB: 128 sRGB vira ~0.216 linear (não 0.5 cru).
    asset.textures = vec![tex(vec![0, 0, 0, 255]), tex(vec![128, 0, 0, 255])];
    let srgb_red = render(&asset);
    assert!(
        srgb_red[0] > 80 && srgb_red[0] < 160,
        "cor da textura é sRGB convertida: {srgb_red:?}"
    );
}

#[test]
fn dispersion_separa_canais_na_transmissao_cpu() {
    let back_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, -2.0],
        direction: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        intensity: 0.5,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let render_back = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[back_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let render_front = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let mut base = material([1.0, 1.0, 1.0, 1.0]);
    base.specular_factor = 0.0;
    base.transmission_factor = 1.0;
    base.volume_extension_present = true;
    base.dispersion_extension_present = true;
    base.thickness_factor = 1.0;
    let plain_back = render_back(base.clone());
    assert!(
        (i16::from(plain_back[0]) - i16::from(plain_back[2])).abs() <= 1,
        "sem dispersion o BTDF é cinza: {plain_back:?}"
    );
    // Dispersion máxima efetiva (clamp 20): pesos por canal
    // [0.5, 1, 1.5] separam R < G < B na luz de trás.
    let mut dispersed = base.clone();
    dispersed.dispersion_factor = 20.0;
    let dispersed_back = render_back(dispersed);
    assert!(
        dispersed_back[0] + 20 < dispersed_back[1] && dispersed_back[1] + 20 < dispersed_back[2],
        "dispersion separa canais R<G<B: {dispersed_back:?}"
    );
    assert!(
        plain_back[0] > dispersed_back[0] + 20 && dispersed_back[2] > plain_back[2] + 20,
        "vermelho reduz e azul aumenta vs legado: {dispersed_back:?} vs {plain_back:?}"
    );
    // Sem transmissão, dispersion é legado exato (declarado).
    let mut opaque = material([1.0, 1.0, 1.0, 1.0]);
    opaque.volume_extension_present = true;
    opaque.dispersion_extension_present = true;
    let opaque_front = render_front(opaque.clone());
    opaque.dispersion_factor = 2.04;
    assert_eq!(render_front(opaque), opaque_front);
    // IOR 1 com dispersion também é legado exato (declarado).
    let mut ior_one = base.clone();
    ior_one.ior = 1.0;
    let ior_one_back = render_back(ior_one.clone());
    ior_one.dispersion_factor = 20.0;
    assert_eq!(render_back(ior_one), ior_one_back);
    // Asset direto inválido / unlit+dispersion reprova estruturado.
    for mutate in [
        (|m: &mut PbrMaterial| m.dispersion_factor = -1.0) as fn(&mut PbrMaterial),
        |m: &mut PbrMaterial| m.dispersion_factor = f32::NAN,
        |m: &mut PbrMaterial| {
            m.unlit = true;
            m.dispersion_factor = 0.0;
            m.dispersion_extension_present = true;
            m.volume_extension_present = true;
        },
        |m: &mut PbrMaterial| {
            m.dispersion_factor = 0.0;
            m.dispersion_extension_present = true;
            m.volume_extension_present = false;
            m.thickness_factor = 0.0;
        },
        // Fator positivo sem metadado de extensão também exige volume:
        // asset direto não pode ativar dispersion sem KHR_materials_volume.
        |m: &mut PbrMaterial| {
            m.dispersion_factor = 1.0;
            m.dispersion_extension_present = false;
            m.volume_extension_present = false;
        },
    ] {
        let mut bad = material([1.0, 1.0, 1.0, 1.0]);
        mutate(&mut bad);
        let asset = quad_asset(bad);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(matches!(
            render_meshes_ortho(&[draw], view()),
            Err(MeshRenderError::InvalidDraw { .. })
        ));
    }
    // Cena GPU preparada carrega o escalar; slots sobem para 21.
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.dispersion_factor = 0.36;
    mat.dispersion_extension_present = true;
    mat.volume_extension_present = true;
    mat.thickness_factor = 1.0;
    let asset = quad_asset(mat);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].dispersion_factor, 0.36);
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn specular_glossiness_workflow_cpu() {
    let frontal_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, 2.0],
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let render = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let render_frontal = |mat: PbrMaterial| {
        let asset = quad_asset(mat);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[frontal_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let sg = |diffuse: [f32; 4], specular: [f32; 3], glossiness: f32| {
        let mut mat = material([0.0, 1.0, 0.0, 1.0]);
        mat.metallic_factor = 1.0;
        mat.roughness_factor = 0.0;
        mat.specular_glossiness_extension_present = true;
        mat.specular_glossiness_diffuse_factor = diffuse;
        mat.specular_glossiness_specular_factor = specular;
        mat.specular_glossiness_glossiness_factor = glossiness;
        mat
    };
    // Difuso vermelho, specular preto, glossiness 0 (roughness 1):
    // equivale ao MR vermelho metálico 0/roughness 1/specular 0 e o
    // fallback MR verde/metálico é ignorado.
    let sg_red = render(sg([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0], 0.0));
    let mut mr_red = material([1.0, 0.0, 0.0, 1.0]);
    mr_red.roughness_factor = 1.0;
    mr_red.specular_factor = 0.0;
    assert_eq!(sg_red, render(mr_red), "SG difuso = MR equivalente");
    assert!(
        sg_red[0] > sg_red[1] + 40 && sg_red[0] > sg_red[2] + 40,
        "difuso SG tinge: {sg_red:?}"
    );
    // F0 specular: difuso preto + specular branco brilha na luz
    // frontal; specular vermelho tinge o highlight.
    let black = render_frontal(sg([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0], 1.0));
    let glossy = render_frontal(sg([0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0], 1.0));
    assert!(
        glossy[0] > black[0] + 40,
        "specular SG é o F0: {glossy:?} vs {black:?}"
    );
    let red_specular = render_frontal(sg([0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 1.0));
    assert!(
        red_specular[0] > red_specular[1] + 40,
        "F0 SG tingido: {red_specular:?}"
    );
    // Glossiness: 1 (roughness clamp 0.05) concentra o highlight
    // frontal; 0 (roughness 1) espalha e escurece o centro.
    let rough = render_frontal(sg([0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0], 0.0));
    assert!(
        glossy[0] > rough[0] + 40,
        "glossiness concentra o specular: {glossy:?} vs {rough:?}"
    );
    // Conservação: difuso branco com specular branco perde o
    // difuso frontal (peso 1 - max(F), F90 = 1).
    let diffuse_only = render_frontal(sg([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0], 0.0));
    let conserved = render_frontal(sg([1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0], 0.0));
    assert!(
        diffuse_only[0] > conserved[0] + 40,
        "difuso pesado por 1 - max(F): {conserved:?} vs {diffuse_only:?}"
    );
    // Alpha do diffuse entra no mask como o baseColor.
    let mut masked = sg([1.0, 0.0, 0.0, 0.25], [0.0, 0.0, 0.0], 0.0);
    masked.alpha_mode = AlphaMode::Mask;
    masked.alpha_cutoff = 0.5;
    let masked_px = render(masked);
    assert!(
        masked_px != sg_red,
        "alpha do diffuse recorta no mask: {masked_px:?} vs {sg_red:?}"
    );
    // Asset direto inválido / exclusões / campo sem flag reprova.
    for mutate in [
        (|m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.specular_glossiness_diffuse_factor = [2.0, 1.0, 1.0, 1.0];
        }) as fn(&mut PbrMaterial),
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.specular_glossiness_specular_factor = [f32::NAN, 1.0, 1.0];
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.specular_glossiness_glossiness_factor = -0.1;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.specular_glossiness_glossiness_factor = f32::NAN;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.unlit = true;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.ior = 2.0;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.clearcoat_factor = 0.5;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.transmission_factor = 0.5;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.volume_extension_present = true;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_extension_present = true;
            m.dispersion_extension_present = true;
            m.volume_extension_present = true;
        },
        // Campo SG não-default sem a flag de presença: inconsistente.
        |m: &mut PbrMaterial| {
            m.specular_glossiness_diffuse_factor = [1.0, 0.0, 0.0, 1.0];
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_glossiness_factor = 0.5;
        },
        |m: &mut PbrMaterial| {
            m.specular_glossiness_texture = Some(TextureRef {
                texture: 0,
                tex_coord: 0,
                scale: None,
                strength: None,
            });
        },
    ] {
        let mut bad = material([1.0, 1.0, 1.0, 1.0]);
        mutate(&mut bad);
        let asset = quad_asset(bad);
        let draw = MeshDraw {
            asset: &asset,
            transform: Transform::default().into(),
            animation: None,
        };
        assert!(matches!(
            render_meshes_ortho(&[draw], view()),
            Err(MeshRenderError::InvalidDraw { .. })
        ));
    }
    // Cena GPU preparada carrega fatores SG e os 21 slots.
    let asset = quad_asset(sg([0.9, 0.5, 0.25, 0.75], [0.8, 0.4, 0.2], 0.6));
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert!(scene.materials[0].specular_glossiness_extension_present);
    assert_eq!(
        scene.materials[0].specular_glossiness_diffuse_factor,
        [0.9, 0.5, 0.25, 0.75]
    );
    assert_eq!(
        scene.materials[0].specular_glossiness_specular_factor,
        [0.8, 0.4, 0.2]
    );
    assert_eq!(
        scene.materials[0].specular_glossiness_glossiness_factor,
        0.6
    );
    assert_eq!(scene.materials[0].textures.len(), 21);
}

#[test]
fn texturas_specular_glossiness_controlam_cpu() {
    let tex = |pixels: Vec<u8>| Texture {
        sampler: Sampler::default(),
        image: TextureImage::Decoded(DecodedImage {
            width: 1,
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
    let frontal_light = MeshLight {
        kind: MeshLightKind::Directional,
        position: [0.0, 0.0, 2.0],
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        intensity: 1.0,
        range: None,
        angle_deg: None,
        inner_angle_deg: None,
        cast_shadow: false,
    };
    let mut mat = material([1.0, 1.0, 1.0, 1.0]);
    mat.specular_glossiness_extension_present = true;
    mat.specular_glossiness_diffuse_factor = [1.0, 1.0, 1.0, 1.0];
    mat.specular_glossiness_diffuse_texture = slot(0);
    mat.specular_glossiness_specular_factor = [0.0, 0.0, 0.0];
    mat.specular_glossiness_glossiness_factor = 0.0;
    let mut asset = quad_asset(mat);
    asset.meshes[0].primitives[0].tex_coords =
        Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    asset.meshes[0].primitives[0].tangents = Some(vec![[1.0, 0.0, 0.0, 1.0]; 4]);
    let render = |asset: &ImportedAsset| {
        let draw = MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho(&[draw], view()).unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    let render_frontal = |asset: &ImportedAsset| {
        let draw = MeshDraw {
            asset,
            transform: Transform::default().into(),
            animation: None,
        };
        let out = render_meshes_ortho_with_lights(&[draw], view(), &[frontal_light])
            .unwrap_or_else(|_| std::process::abort());
        center_pixel(&out.frame)
    };
    // diffuseTexture verde sRGB tinge o difuso.
    asset.textures = vec![tex(vec![0, 255, 0, 255]), tex(vec![255, 255, 255, 255])];
    let green = render(&asset);
    assert!(
        green[1] > green[0] + 40,
        "diffuseTexture tinge o difuso: {green:?}"
    );
    // Cena GPU: slot 19 (diffuse) e 20 (specularGlossiness) sRGB.
    asset.materials[0].specular_glossiness_texture = slot(1);
    let draw = MeshDraw {
        asset: &asset,
        transform: Transform::default().into(),
        animation: None,
    };
    let pview = MeshPerspectiveView {
        width: 32,
        height: 32,
        fov_deg: 60.0,
        near: 0.1,
        far: 100.0,
        camera_position: [0.0, 0.0, 3.0],
        camera_rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let scene = build_mesh_pbr_scene_perspective(&[draw], pview, &[])
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(scene.materials[0].textures.len(), 21);
    assert!(scene.materials[0].textures[19]
        .as_ref()
        .is_some_and(|t| t.srgb));
    assert!(scene.materials[0].textures[20]
        .as_ref()
        .is_some_and(|t| t.srgb));
    // specularGlossinessTexture: RGB sRGB é o F0, A linear é a
    // glossiness. Difuso preto, specular branco, glossiness 1.
    asset.materials[0].specular_glossiness_diffuse_factor = [0.0, 0.0, 0.0, 1.0];
    asset.materials[0].specular_glossiness_specular_factor = [1.0, 1.0, 1.0];
    asset.materials[0].specular_glossiness_glossiness_factor = 1.0;
    asset.textures[1] = tex(vec![255, 0, 0, 255]);
    let red_glossy = render_frontal(&asset);
    assert!(
        red_glossy[0] > red_glossy[1] + 40,
        "RGB da specularGlossinessTexture tinge o F0: {red_glossy:?}"
    );
    // A=0 zera a glossiness: highlight frontal espalha e escurece.
    asset.textures[1] = tex(vec![255, 0, 0, 0]);
    let red_rough = render_frontal(&asset);
    assert!(
        red_glossy[0] > red_rough[0] + 40,
        "A da specularGlossinessTexture controla a glossiness: {red_rough:?} vs {red_glossy:?}"
    );
    // Alpha da diffuseTexture entra no mask.
    asset.materials[0].specular_glossiness_diffuse_factor = [1.0, 0.0, 0.0, 1.0];
    asset.materials[0].specular_glossiness_specular_factor = [0.0, 0.0, 0.0];
    asset.materials[0].alpha_mode = AlphaMode::Mask;
    asset.materials[0].alpha_cutoff = 0.5;
    asset.textures[0] = tex(vec![255, 255, 255, 255]);
    let opaque = render(&asset);
    asset.textures[0] = tex(vec![255, 255, 255, 0]);
    let cut = render(&asset);
    assert!(
        opaque[0] > cut[0] + 40,
        "alpha da diffuseTexture recorta no mask: {cut:?} vs {opaque:?}"
    );
}
