//! Fatia 1 da #127: integração vertical gráfica executável — projeto
//! com `mesh_renderer` → export empacota glTF + dependência externa →
//! player importa do `.pak`, renderiza PBR CPU e reporta o frame.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_export::export_project;
use engine_export::player::run_pak;
use engine_ir::pak::write_pak;

static NONCE: AtomicU64 = AtomicU64::new(0);

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\ndefault_seed = 42\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0,"main":true}]},{"id":"ground","transform":{"position":[0.0,-2.0,0.0]},"components":[{"type":"rigid_body","body_type":"static","shape":{"kind":"box","size":[10.0,1.0,1.0]}}]},{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}]}"#;
const MATERIAL: &str = r#"{"schema_version":1,"material":{"id":"hero","name":"Hero"},"shading_model":"pbr_metallic_roughness","base_color":[1.0,0.0,0.0,1.0],"metallic":0.0,"roughness":0.9}"#;

/// Quad 1x1 no plano XY, normais +z, índices u16.
fn quad_bin() -> Vec<u8> {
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
    buffer
}

fn quad_gltf(bin_len: usize) -> String {
    format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}},"indices":2,"material":0}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{bin_len},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}}]}}"#
    )
}

fn skinned_quad() -> (Vec<u8>, String) {
    let mut bin = quad_bin();
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    // JOINTS_0: todos os vértices na junta 0.
    bin.extend_from_slice(&[0u8; 16]);
    // WEIGHTS_0: peso total na junta 0.
    for _ in 0..4 {
        for component in [1.0f32, 0.0, 0.0, 0.0] {
            bin.extend_from_slice(&component.to_le_bytes());
        }
    }
    // Inverse bind identidade: a junta em x=+0.75 desloca o quad.
    for component in [
        1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ] {
        bin.extend_from_slice(&component.to_le_bytes());
    }
    let gltf = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],"nodes":[{{"mesh":0,"skin":0}},{{"translation":[0.75,0.0,0.0]}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"JOINTS_0":3,"WEIGHTS_0":4}},"indices":2,"material":0}}]}}],"skins":[{{"joints":[1],"skeleton":1,"inverseBindMatrices":5}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}},{{"buffer":0,"byteOffset":108,"byteLength":16}},{{"buffer":0,"byteOffset":124,"byteLength":64}},{{"buffer":0,"byteOffset":188,"byteLength":64}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}},{{"bufferView":3,"componentType":5121,"count":4,"type":"VEC4"}},{{"bufferView":4,"componentType":5126,"count":4,"type":"VEC4"}},{{"bufferView":5,"componentType":5126,"count":1,"type":"MAT4"}}]}}"#,
        bin.len()
    );
    (bin, gltf)
}

struct Fixture {
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn fixture() -> Fixture {
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "engine-player-frame-{}-{nonce}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    for dir in ["scenes", "materials", "assets"] {
        fs::create_dir_all(root.join(dir)).unwrap_or_else(|_| std::process::abort());
    }
    fs::write(root.join("project.toml"), MANIFEST).unwrap_or_else(|_| std::process::abort());
    fs::write(root.join("scenes/main.scene.json"), SCENE).unwrap_or_else(|_| std::process::abort());
    fs::write(root.join("materials/hero.material.json"), MATERIAL)
        .unwrap_or_else(|_| std::process::abort());
    let bin = quad_bin();
    fs::write(root.join("assets/hero.gltf"), quad_gltf(bin.len()))
        .unwrap_or_else(|_| std::process::abort());
    fs::write(root.join("assets/hero.bin"), bin).unwrap_or_else(|_| std::process::abort());
    Fixture { root }
}

#[test]
fn export_packs_gltf_and_dependency_and_player_renders_frame() {
    let fixture = fixture();
    let player = fixture.root.join("fake-player");
    fs::write(&player, b"PLAYER-BYTES").unwrap_or_else(|_| std::process::abort());
    let output = fixture.root.join("dist/demo");
    let report =
        export_project(&fixture.root, &player, &output).unwrap_or_else(|_| std::process::abort());
    assert!(
        report.packed_files.contains(&"assets/hero.gltf".to_owned()),
        "{:?}",
        report.packed_files
    );
    assert!(
        report.packed_files.contains(&"assets/hero.bin".to_owned()),
        "dependência externa declarada empacotada: {:?}",
        report.packed_files
    );

    let pak_bytes =
        fs::read(fixture.root.join("dist/game.pak")).unwrap_or_else(|_| std::process::abort());
    let first = run_pak(&pak_bytes, 60, None).unwrap_or_else(|_| std::process::abort());
    let second = run_pak(&pak_bytes, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(first.rendered_meshes, 1);
    assert_eq!(first.frame_size, [320, 180]);
    assert_eq!(first.frame_hash, second.frame_hash, "frame determinístico");
    assert!(first.frame_hash.starts_with("sha256:"));

    let frame =
        engine_render::decode_png(&first.frame_png).unwrap_or_else(|_| std::process::abort());
    assert_eq!((frame.width, frame.height), (320, 180));
    let center = ((90 * 320) + 160) * 4;
    let px = &frame.pixels[center..center + 4];
    assert!(
        px[0] > 100 && px[0] > px[1],
        "quad vermelho no centro: {px:?}"
    );
    assert_eq!(&frame.pixels[0..4], &[16, 24, 40, 255], "canto é fundo");
}

fn manual_pak(scene: &str, extra: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut files = vec![
        ("project.toml".to_owned(), MANIFEST.as_bytes().to_vec()),
        (
            "scenes/main.scene.json".to_owned(),
            scene.as_bytes().to_vec(),
        ),
        (
            "materials/hero.material.json".to_owned(),
            MATERIAL.as_bytes().to_vec(),
        ),
    ];
    files.extend(
        extra
            .into_iter()
            .map(|(path, content)| (path.to_owned(), content)),
    );
    write_pak(&files).unwrap_or_else(|_| std::process::abort())
}

#[test]
fn missing_or_invalid_mesh_fails_structured() {
    // Mesh referenciado ausente no .pak.
    let pak = manual_pak(SCENE, vec![]);
    assert_eq!(
        run_pak(&pak, 60, None).err().map(|e| e.code()),
        Some("EXPORT_PLAYER_ASSET_MISSING")
    );
    // glTF inválido.
    let pak = manual_pak(SCENE, vec![("assets/hero.gltf", b"nao-e-gltf".to_vec())]);
    assert_eq!(
        run_pak(&pak, 60, None).err().map(|e| e.code()),
        Some("EXPORT_PLAYER_ASSET_INVALID")
    );
    // sha256 declarado divergente.
    let scene = SCENE.replace(
        r#""mesh":{"path":"assets/hero.gltf"}"#,
        &format!(
            r#""mesh":{{"path":"assets/hero.gltf","sha256":"sha256:{}"}}"#,
            "0".repeat(64)
        ),
    );
    let bin = quad_bin();
    let pak = manual_pak(
        &scene,
        vec![
            ("assets/hero.gltf", quad_gltf(bin.len()).into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    assert_eq!(
        run_pak(&pak, 60, None).err().map(|e| e.code()),
        Some("EXPORT_PLAYER_ASSET_HASH_MISMATCH")
    );
}

#[test]
fn camera_perspectiva_e_hierarquia_pai_compoem_frame() {
    let bin = quad_bin();
    let scene = SCENE
        .replace(r#""projection":"orthographic","ortho_size":4.0,"#, r#""projection":"perspective","fov_deg":60.0,"#)
        .replace(
            r#"{"id":"hero","transform""#,
            r#"{"id":"sun","components":[{"type":"light","kind":"directional","color":[1.0,1.0,1.0,1.0],"intensity":1.0}]},{"id":"rig","transform":{"position":[2.0,0.0,0.0]},"components":[]},{"id":"hero","parent":"rig","transform""#,
        )
        .replace(r#""position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]"#, r#""position":[-2.0,0.0,0.0],"scale":[1.0,1.0,1.0]"#);
    let pak = manual_pak(
        &scene,
        vec![
            ("assets/hero.gltf", quad_gltf(bin.len()).into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    let report = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(report.rendered_meshes, 1);
    // Perspectiva é renderizada de verdade (fatia 4 da #139): sem
    // warning de fallback, frame determinístico com quad no centro.
    assert!(
        !report.warnings.iter().any(|w| w.contains("perspectiva")),
        "{:?}",
        report.warnings
    );
    let again = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(report.frame_hash, again.frame_hash);
    let frame =
        engine_render::decode_png(&report.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    assert!(frame.pixels[center] > 100, "quad no centro em perspectiva");
    assert!(
        !report.warnings.iter().any(|w| w.contains("luzes")),
        "{:?}",
        report.warnings
    );
    assert!(
        !report.warnings.iter().any(|w| w.contains("pai")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn textura_png_externa_empacotada_e_amostrada_no_player() {
    let fixture = fixture();
    // Quad com UV0 + baseColorTexture verde (fator branco): centro verde.
    let mut bin = Vec::new();
    for position in [
        [-0.5f32, -0.5, 0.0],
        [0.5, -0.5, 0.0],
        [0.5, 0.5, 0.0],
        [-0.5, 0.5, 0.0],
    ] {
        for c in position {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for _ in 0..4 {
        for c in [0.0f32, 0.0, 1.0] {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for uv in [[0.0f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]] {
        for c in uv {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for index in [0u16, 1, 2, 0, 2, 3] {
        bin.extend_from_slice(&index.to_le_bytes());
    }
    let gltf = format!(
        r#"{{"asset":{{"version":"2.0"}},"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}},"indices":3,"material":0}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,1.0,1.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9,"baseColorTexture":{{"index":0}}}}}}],"textures":[{{"source":0}}],"images":[{{"uri":"hero.png","mimeType":"image/png"}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":32}},{{"buffer":0,"byteOffset":128,"byteLength":12}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5126,"count":4,"type":"VEC2"}},{{"bufferView":3,"componentType":5123,"count":6,"type":"SCALAR"}}]}}"#,
        bin.len()
    );
    fs::write(fixture.root.join("assets/hero.gltf"), gltf)
        .unwrap_or_else(|_| std::process::abort());
    fs::write(fixture.root.join("assets/hero.bin"), bin).unwrap_or_else(|_| std::process::abort());
    // PNG 1x1 verde.
    let green_png: Vec<u8> = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 96, 248, 207, 240,
        31, 0, 4, 1, 1, 255, 113, 235, 71, 229, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    fs::write(fixture.root.join("assets/hero.png"), green_png)
        .unwrap_or_else(|_| std::process::abort());
    let player = fixture.root.join("fake-player");
    fs::write(&player, b"PLAYER-BYTES").unwrap_or_else(|_| std::process::abort());
    let report = export_project(&fixture.root, &player, &fixture.root.join("dist/demo"))
        .unwrap_or_else(|_| std::process::abort());
    assert!(
        report.packed_files.contains(&"assets/hero.png".to_owned()),
        "{:?}",
        report.packed_files
    );
    let pak_bytes =
        fs::read(fixture.root.join("dist/game.pak")).unwrap_or_else(|_| std::process::abort());
    let first = run_pak(&pak_bytes, 60, None).unwrap_or_else(|_| std::process::abort());
    let second = run_pak(&pak_bytes, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(first.frame_hash, second.frame_hash);
    let frame =
        engine_render::decode_png(&first.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    let px = &frame.pixels[center..center + 4];
    assert!(
        px[1] > 100 && px[1] > px[0],
        "centro verde amostrado: {px:?}"
    );
}

#[test]
fn normal_map_png_externo_perturba_frame_no_player() {
    let fixture = fixture();
    let mut bin = Vec::new();
    for position in [
        [-0.5f32, -0.5, 0.0],
        [0.5, -0.5, 0.0],
        [0.5, 0.5, 0.0],
        [-0.5, 0.5, 0.0],
    ] {
        for c in position {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for _ in 0..4 {
        for c in [0.0f32, 0.0, 1.0] {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for uv in [[0.0f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]] {
        for c in uv {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for _ in 0..4 {
        for c in [1.0f32, 0.0, 0.0, 1.0] {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    for index in [0u16, 1, 2, 0, 2, 3] {
        bin.extend_from_slice(&index.to_le_bytes());
    }
    // offsets: pos 0/48, normal 48/48, uv 96/32, tangent 128/64, idx 192/12
    let gltf = format!(
        r#"{{"asset":{{"version":"2.0"}},"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2,"TANGENT":3}},"indices":4,"material":0}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,1.0,1.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}},"normalTexture":{{"index":0,"scale":1.0}}}}],"textures":[{{"source":0}}],"images":[{{"uri":"hero.png","mimeType":"image/png"}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":32}},{{"buffer":0,"byteOffset":128,"byteLength":64}},{{"buffer":0,"byteOffset":192,"byteLength":12}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5126,"count":4,"type":"VEC2"}},{{"bufferView":3,"componentType":5126,"count":4,"type":"VEC4"}},{{"bufferView":4,"componentType":5123,"count":6,"type":"SCALAR"}}]}}"#,
        bin.len()
    );
    fs::write(fixture.root.join("assets/hero.gltf"), gltf)
        .unwrap_or_else(|_| std::process::abort());
    fs::write(fixture.root.join("assets/hero.bin"), bin).unwrap_or_else(|_| std::process::abort());
    // PNG 1x1 normal inclinado +Y tangente (128,255,128).
    let normal_png: Vec<u8> = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 104, 248, 223, 240,
        31, 0, 7, 1, 2, 255, 39, 31, 202, 23, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    fs::write(fixture.root.join("assets/hero.png"), normal_png)
        .unwrap_or_else(|_| std::process::abort());
    let player = fixture.root.join("fake-player");
    fs::write(&player, b"PLAYER-BYTES").unwrap_or_else(|_| std::process::abort());
    export_project(&fixture.root, &player, &fixture.root.join("dist/demo"))
        .unwrap_or_else(|_| std::process::abort());
    let pak_bytes =
        fs::read(fixture.root.join("dist/game.pak")).unwrap_or_else(|_| std::process::abort());
    let first = run_pak(&pak_bytes, 60, None).unwrap_or_else(|_| std::process::abort());
    let second = run_pak(&pak_bytes, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(first.frame_hash, second.frame_hash);
    assert!(
        !first.warnings.iter().any(|w| w.contains("normal")),
        "{:?}",
        first.warnings
    );
    let frame =
        engine_render::decode_png(&first.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    let px = &frame.pixels[center..center + 4];
    // Branco perturbado em direção à luz: centro bem claro.
    assert!(px[0] > 180, "centro claro perturbado: {px:?}");
}

#[test]
fn no_gltf_transforms_no_identity_move_quad_no_frame_do_player() {
    // Translação, rotação Z=90° e escala X=2 devem ser compostas no nó pai.
    // Sem rotação OU escala, o pixel alto amostrado abaixo fica no fundo.
    let bin = quad_bin();
    let gltf = quad_gltf(bin.len()).replace(
        r#""nodes":[{"mesh":0}]"#,
        r#""nodes":[{"translation":[0.75,0.0,0.0],"rotation":[0.0,0.0,0.7071067811865475,0.7071067811865476],"scale":[2.0,1.0,1.0],"children":[1]},{"mesh":0}]"#,
    );
    let pak = manual_pak(
        SCENE,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    let first = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    let second = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(first.frame_hash, second.frame_hash);
    let frame =
        engine_render::decode_png(&first.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    assert_eq!(
        &frame.pixels[center..center + 4],
        &[16, 24, 40, 255],
        "centro livre: quad deslocado pelo nó"
    );
    let rotated_and_scaled = ((20 * 320) + 227) * 4;
    let px = &frame.pixels[rotated_and_scaled..rotated_and_scaled + 4];
    assert!(
        px[0] > 100 && px[0] > px[1],
        "quad vermelho no extremo vertical após rotação+escala: {px:?}"
    );
}

#[test]
fn skinning_pose_de_repouso_desloca_quad_no_player() {
    let (bin, gltf) = skinned_quad();
    let pak = manual_pak(
        SCENE,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    let first = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    let second = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(first.frame_hash, second.frame_hash);
    let frame =
        engine_render::decode_png(&first.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    assert_eq!(
        &frame.pixels[center..center + 4],
        &[16, 24, 40, 255],
        "centro livre: skinning deslocou o quad"
    );
    let skinned = ((90 * 320) + 227) * 4;
    let px = &frame.pixels[skinned..skinned + 4];
    assert!(
        px[0] > 100 && px[0] > px[1],
        "quad vermelho deslocado pela junta: {px:?}"
    );
}

/// Quad skinned + animação 0: junta translada x +0.75 (t=0) → -0.75
/// (t=1), LINEAR (mesmo fixture do render_capture, fatia 13 da #157).
fn animated_skinned_quad() -> (Vec<u8>, String) {
    let (mut bin, _) = skinned_quad();
    for component in [0.0f32, 1.0] {
        bin.extend_from_slice(&component.to_le_bytes());
    }
    for component in [0.75f32, 0.0, 0.0, -0.75, 0.0, 0.0] {
        bin.extend_from_slice(&component.to_le_bytes());
    }
    let gltf = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],"nodes":[{{"mesh":0,"skin":0}},{{"translation":[0.75,0.0,0.0]}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"JOINTS_0":3,"WEIGHTS_0":4}},"indices":2,"material":0}}]}}],"skins":[{{"joints":[1],"skeleton":1,"inverseBindMatrices":5}}],"animations":[{{"channels":[{{"sampler":0,"target":{{"node":1,"path":"translation"}}}}],"samplers":[{{"input":6,"output":7,"interpolation":"LINEAR"}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}},{{"buffer":0,"byteOffset":108,"byteLength":16}},{{"buffer":0,"byteOffset":124,"byteLength":64}},{{"buffer":0,"byteOffset":188,"byteLength":64}},{{"buffer":0,"byteOffset":252,"byteLength":8}},{{"buffer":0,"byteOffset":260,"byteLength":24}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}},{{"bufferView":3,"componentType":5121,"count":4,"type":"VEC4"}},{{"bufferView":4,"componentType":5126,"count":4,"type":"VEC4"}},{{"bufferView":5,"componentType":5126,"count":1,"type":"MAT4"}},{{"bufferView":6,"componentType":5126,"count":2,"type":"SCALAR"}},{{"bufferView":7,"componentType":5126,"count":2,"type":"VEC3"}}]}}"#,
        bin.len()
    );
    (bin, gltf)
}

fn animated_pak(extensions: &str) -> Vec<u8> {
    let (bin, gltf) = animated_skinned_quad();
    let scene = SCENE.replace(
        r#"{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}"#,
        &format!(
            r#"{{"id":"hero","transform":{{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf"}},"material":"materials/hero.material.json"}}]{extensions}}}"#
        ),
    );
    manual_pak(
        &scene,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    )
}

#[test]
fn animation_extension_uses_simulation_ticks_deterministically() {
    // Fatia 13 da #157: player amostra em ticks/tick_rate_hz (60 Hz
    // no manifesto); time_seconds declarado não define o instante.
    let legacy = run_pak(&animated_pak(""), 60, None).unwrap_or_else(|_| std::process::abort());
    // Outra extensão: frame legado byte a byte.
    let other = run_pak(&animated_pak(r#","extensions":{"test:tag":1}"#), 60, None)
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(other.frame_hash, legacy.frame_hash);
    assert_eq!(other.frame_png, legacy.frame_png);

    // time_seconds=0 declarado, mas 60 ticks = 1 s: pose de t=1,
    // diferente do repouso e repetível byte a byte.
    let pak = animated_pak(r#","extensions":{"engine:animation":{"index":0,"time_seconds":0.0}}"#);
    let at_one_second = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    let repeated = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(at_one_second.frame_hash, legacy.frame_hash);
    assert_eq!(at_one_second.frame_hash, repeated.frame_hash);
    assert_eq!(at_one_second.frame_png, repeated.frame_png);
    let frame = engine_render::decode_png(&at_one_second.frame_png)
        .unwrap_or_else(|_| std::process::abort());
    let left = ((90 * 320) + 93) * 4;
    let px = &frame.pixels[left..left + 4];
    assert!(
        px[0] > 100 && px[0] > px[1],
        "quad vermelho à esquerda em t=1 s: {px:?}"
    );

    // 30 ticks = 0.5 s: junta no centro, pose distinta de t=1 e do
    // repouso; time_seconds=99 não muda o instante do player.
    let half = run_pak(&pak, 30, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(half.frame_hash, at_one_second.frame_hash);
    assert_ne!(half.frame_hash, legacy.frame_hash);
    let declared_far = run_pak(
        &animated_pak(r#","extensions":{"engine:animation":{"index":0,"time_seconds":99.0}}"#),
        30,
        None,
    )
    .unwrap_or_else(|_| std::process::abort());
    assert_eq!(declared_far.frame_hash, half.frame_hash);
}

#[test]
fn invalid_animation_extension_fails_structured_in_player() {
    for extensions in [
        r#","extensions":{"engine:animation":0}"#,
        r#","extensions":{"engine:animation":{}}"#,
        r#","extensions":{"engine:animation":{"index":-1}}"#,
        r#","extensions":{"engine:animation":{"index":0,"time_seconds":-1.0}}"#,
        r#","extensions":{"engine:animation":{"index":0,"loop":true}}"#,
        // Índice fora do asset (só há a animação 0).
        r#","extensions":{"engine:animation":{"index":1}}"#,
    ] {
        assert_eq!(
            run_pak(&animated_pak(extensions), 60, None)
                .err()
                .map(|e| e.code()),
            Some("EXPORT_PLAYER_INVALID_ANIMATION"),
            "{extensions}"
        );
    }
    // Seleção em entidade sem mesh_renderer também reprova.
    let (bin, gltf) = animated_skinned_quad();
    let scene = SCENE.replace(
        r#"{"id":"ground""#,
        r#"{"id":"rig","components":[],"extensions":{"engine:animation":{"index":0}}},{"id":"ground""#,
    );
    let pak = manual_pak(
        &scene,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    assert_eq!(
        run_pak(&pak, 60, None).err().map(|e| e.code()),
        Some("EXPORT_PLAYER_INVALID_ANIMATION")
    );
}

/// Quad morph + animação 0 `weights`: peso 0 (t=0) → 1 (t=1),
/// delta +0.75 em x; peso default da mesh é 0 (fatia 14 da #159).
fn morph_quad() -> (Vec<u8>, String) {
    let mut bin = quad_bin();
    for _ in 0..4 {
        for component in [0.75f32, 0.0, 0.0] {
            bin.extend_from_slice(&component.to_le_bytes());
        }
    }
    for component in [0.0f32, 1.0] {
        bin.extend_from_slice(&component.to_le_bytes());
    }
    for component in [0.0f32, 1.0] {
        bin.extend_from_slice(&component.to_le_bytes());
    }
    let gltf = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"weights":[0.0],"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}},"indices":2,"material":0,"targets":[{{"POSITION":3}}]}}]}}],"animations":[{{"channels":[{{"sampler":0,"target":{{"node":0,"path":"weights"}}}}],"samplers":[{{"input":4,"output":5,"interpolation":"LINEAR"}}]}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1.0,0.0,0.0,1.0],"metallicFactor":0.0,"roughnessFactor":0.9}}}}],"buffers":[{{"byteLength":{},"uri":"hero.bin"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":12}},{{"buffer":0,"byteOffset":108,"byteLength":48}},{{"buffer":0,"byteOffset":156,"byteLength":8}},{{"buffer":0,"byteOffset":164,"byteLength":8}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.5,-0.5,0.0],"max":[0.5,0.5,0.0]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":2,"componentType":5123,"count":6,"type":"SCALAR"}},{{"bufferView":3,"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":4,"componentType":5126,"count":2,"type":"SCALAR"}},{{"bufferView":5,"componentType":5126,"count":2,"type":"SCALAR"}}]}}"#,
        bin.len()
    );
    (bin, gltf)
}

fn morph_pak(extensions: &str) -> Vec<u8> {
    let (bin, gltf) = morph_quad();
    let scene = SCENE.replace(
        r#"{"id":"hero","transform":{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]},"components":[{"type":"mesh_renderer","mesh":{"path":"assets/hero.gltf"},"material":"materials/hero.material.json"}]}"#,
        &format!(
            r#"{{"id":"hero","transform":{{"position":[0.0,0.0,0.0],"scale":[2.0,2.0,1.0]}},"components":[{{"type":"mesh_renderer","mesh":{{"path":"assets/hero.gltf"}},"material":"materials/hero.material.json"}}]{extensions}}}"#
        ),
    );
    manual_pak(
        &scene,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    )
}

#[test]
fn morph_weights_amostrados_no_player_com_hash_deterministico() {
    // Sem seleção: peso default 0, quad no centro.
    let legacy = run_pak(&morph_pak(""), 60, None).unwrap_or_else(|_| std::process::abort());
    let frame =
        engine_render::decode_png(&legacy.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    assert!(frame.pixels[center] > 100, "quad no centro sem morph");

    // 60 ticks = 1 s: peso 1 desloca o quad para a direita
    // (delta 0.75 × escala 2 da entidade); hash repetível.
    let pak = morph_pak(r#","extensions":{"engine:animation":{"index":0}}"#);
    let full = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    let repeated = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(full.frame_hash, legacy.frame_hash);
    assert_eq!(full.frame_hash, repeated.frame_hash);
    assert_eq!(full.frame_png, repeated.frame_png);
    let frame =
        engine_render::decode_png(&full.frame_png).unwrap_or_else(|_| std::process::abort());
    assert_eq!(&frame.pixels[center..center + 4], &[16, 24, 40, 255]);
    let right = ((90 * 320) + 227) * 4;
    let px = &frame.pixels[right..right + 4];
    assert!(px[0] > 100 && px[0] > px[1], "quad morph à direita: {px:?}");

    // 30 ticks = 0.5 s: peso 0.5, pose distinta das duas pontas.
    let half = run_pak(&pak, 30, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(half.frame_hash, full.frame_hash);
    assert_ne!(half.frame_hash, legacy.frame_hash);
}

#[test]
fn camera_gltf_usada_sem_camera_de_cena_no_player() {
    let bin = quad_bin();
    let gltf = quad_gltf(bin.len())
        .replace(
            r#""scenes":[{"nodes":[0]}]"#,
            r#""scenes":[{"nodes":[0,1]}]"#,
        )
        .replace(
            r#""nodes":[{"mesh":0}]"#,
            r#""nodes":[{"mesh":0},{"camera":0,"translation":[0.0,0.0,4.0]}],"cameras":[{"type":"perspective","perspective":{"yfov":1.0471975511965976,"znear":0.1}}]"#,
        );
    // Cena sem entidade de câmera; escala uniforme p/ pose pura.
    let scene = SCENE
        .replace(
            r#"{"id":"main_camera","transform":{"position":[0.0,0.0,8.0]},"components":[{"type":"camera","projection":"orthographic","ortho_size":4.0,"near":0.1,"far":100.0,"main":true}]},"#,
            "",
        )
        .replace(r#""scale":[2.0,2.0,1.0]"#, r#""scale":[1.0,1.0,1.0]"#);
    let pak = manual_pak(
        &scene,
        vec![
            ("assets/hero.gltf", gltf.clone().into_bytes()),
            ("assets/hero.bin", bin.clone()),
        ],
    );
    let report = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert!(
        !report.warnings.iter().any(|w| w.contains("sem câmera")),
        "câmera glTF dispensa o warning de default: {:?}",
        report.warnings
    );
    let again = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(report.frame_hash, again.frame_hash, "hash determinístico");
    let frame =
        engine_render::decode_png(&report.frame_png).unwrap_or_else(|_| std::process::abort());
    let center = ((90 * 320) + 160) * 4;
    assert!(frame.pixels[center] > 100, "quad no centro via câmera glTF");
    // Com câmera de cena, ela vence e o frame difere.
    let scene_with_camera = SCENE.replace(r#""scale":[2.0,2.0,1.0]"#, r#""scale":[1.0,1.0,1.0]"#);
    let pak = manual_pak(
        &scene_with_camera,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    let with_scene_camera = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(report.frame_hash, with_scene_camera.frame_hash);
}

#[test]
fn luz_gltf_soma_no_frame_do_player_com_warning() {
    let bin = quad_bin();
    let gltf = quad_gltf(bin.len())
        .replace(
            r#""asset":{"version":"2.0"}"#,
            r#""asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"directional","intensity":2.0}]}}"#,
        )
        .replace(r#""scenes":[{"nodes":[0]}]"#, r#""scenes":[{"nodes":[0,1]}]"#)
        .replace(
            r#""nodes":[{"mesh":0}]"#,
            r#""nodes":[{"mesh":0},{"extensions":{"KHR_lights_punctual":{"light":0}}}]"#,
        );
    let pak = manual_pak(
        SCENE,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin.clone()),
        ],
    );
    let report = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("KHR_lights_punctual")),
        "{:?}",
        report.warnings
    );
    let again = run_pak(&pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_eq!(report.frame_hash, again.frame_hash);
    // Legado sem luz glTF: hash distinto e sem warning de luz.
    let legacy_pak = manual_pak(
        SCENE,
        vec![
            ("assets/hero.gltf", quad_gltf(bin.len()).into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    let legacy = run_pak(&legacy_pak, 60, None).unwrap_or_else(|_| std::process::abort());
    assert_ne!(report.frame_hash, legacy.frame_hash);
    assert!(!legacy
        .warnings
        .iter()
        .any(|w| w.contains("KHR_lights_punctual")));
}

#[test]
fn luz_gltf_invalida_e_teto_reprovam_no_player() {
    let bin = quad_bin();
    // Shear na pose da luz directional: erro estruturado, sem frame.
    let gltf = quad_gltf(bin.len())
        .replace(
            r#""asset":{"version":"2.0"}"#,
            r#""asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"directional"}]}}"#,
        )
        .replace(r#""scenes":[{"nodes":[0]}]"#, r#""scenes":[{"nodes":[0,1]}]"#)
        .replace(
            r#""nodes":[{"mesh":0}]"#,
            r#""nodes":[{"mesh":0},{"matrix":[1.0,0.0,0.0,0.0,0.5,1.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,0.0,1.0],"extensions":{"KHR_lights_punctual":{"light":0}}}]"#,
        );
    let pak = manual_pak(
        SCENE,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin.clone()),
        ],
    );
    assert_eq!(
        run_pak(&pak, 60, None).err().map(|e| e.code()),
        Some("EXPORT_PLAYER_INVALID_LIGHT")
    );
    // 65 luzes alcançáveis estouram o teto de 64 sem truncar.
    let nodes: Vec<String> = std::iter::once(r#"{"mesh":0}"#.to_owned())
        .chain((0..65).map(|_| r#"{"extensions":{"KHR_lights_punctual":{"light":0}}}"#.to_owned()))
        .collect();
    let roots: Vec<String> = (0..66).map(|i| i.to_string()).collect();
    let gltf = quad_gltf(bin.len())
        .replace(
            r#""asset":{"version":"2.0"}"#,
            r#""asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"directional"}]}}"#,
        )
        .replace(
            r#""scenes":[{"nodes":[0]}]"#,
            &format!(r#""scenes":[{{"nodes":[{}]}}]"#, roots.join(",")),
        )
        .replace(
            r#""nodes":[{"mesh":0}]"#,
            &format!(r#""nodes":[{}]"#, nodes.join(",")),
        );
    let pak = manual_pak(
        SCENE,
        vec![
            ("assets/hero.gltf", gltf.into_bytes()),
            ("assets/hero.bin", bin),
        ],
    );
    assert_eq!(
        run_pak(&pak, 60, None).err().map(|e| e.code()),
        Some("EXPORT_PLAYER_INVALID_LIGHT")
    );
}

#[test]
fn render_backend_extension_opt_in_vulkan_pbr() {
    // Fatia 19 da #169: engine:render seleciona o backend do frame.
    let bin = quad_bin();
    let pak_with = |scene: &str| {
        manual_pak(
            scene,
            vec![
                ("assets/hero.gltf", quad_gltf(bin.len()).into_bytes()),
                ("assets/hero.bin", bin.clone()),
            ],
        )
    };
    let perspective = SCENE.replace(
        r#""projection":"orthographic","ortho_size":4.0,"#,
        r#""projection":"perspective","fov_deg":60.0,"#,
    );
    let with_backend = |scene: &str, backend: &str| {
        scene.replace(
            r#"{"id":"hero","transform""#,
            &format!(
                r#"{{"id":"hero","extensions":{{"engine:render":{{"backend":"{backend}"}}}},"transform""#
            ),
        )
    };
    // cpu explícito = legado byte a byte.
    let legacy =
        run_pak(&pak_with(&perspective), 60, None).unwrap_or_else(|_| std::process::abort());
    let cpu = run_pak(&pak_with(&with_backend(&perspective, "cpu")), 60, None)
        .unwrap_or_else(|_| std::process::abort());
    assert_eq!(legacy.frame_hash, cpu.frame_hash);
    // Malformado reprova estruturado.
    let invalid = with_backend(&perspective, "gpu");
    assert_eq!(
        run_pak(&pak_with(&invalid), 60, None)
            .err()
            .map(|e| e.code()),
        Some("EXPORT_PLAYER_INVALID_RENDER_BACKEND")
    );
    // Vulkan sem vista perspectiva (cena ortográfica legada).
    let ortho_vulkan = with_backend(SCENE, "vulkan-pbr");
    #[cfg(not(feature = "vulkan"))]
    assert_eq!(
        run_pak(&pak_with(&ortho_vulkan), 60, None)
            .err()
            .map(|e| e.code()),
        Some("EXPORT_PLAYER_VULKAN_NOT_COMPILED")
    );
    #[cfg(feature = "vulkan")]
    assert_eq!(
        run_pak(&pak_with(&ortho_vulkan), 60, None)
            .err()
            .map(|e| e.code()),
        Some("EXPORT_PLAYER_VULKAN_REQUIRES_PERSPECTIVE")
    );
    // Vulkan perspectiva: sem feature reprova; com feature, prova
    // gated no lavapipe (mesmo padrão dos testes de render).
    let vulkan = with_backend(&perspective, "vulkan-pbr");
    #[cfg(not(feature = "vulkan"))]
    assert_eq!(
        run_pak(&pak_with(&vulkan), 60, None)
            .err()
            .map(|e| e.code()),
        Some("EXPORT_PLAYER_VULKAN_NOT_COMPILED")
    );
    #[cfg(feature = "vulkan")]
    {
        if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
            println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida");
            return;
        }
        let first = run_pak(&pak_with(&vulkan), 60, None).unwrap_or_else(|_| std::process::abort());
        let second =
            run_pak(&pak_with(&vulkan), 60, None).unwrap_or_else(|_| std::process::abort());
        assert_eq!(
            first.frame_hash, second.frame_hash,
            "determinismo no driver"
        );
        assert!(
            first.warnings.iter().any(|w| w.contains("Vulkan PBR")),
            "{:?}",
            first.warnings
        );
        let frame =
            engine_render::decode_png(&first.frame_png).unwrap_or_else(|_| std::process::abort());
        let center = ((90 * 320) + 160) * 4;
        assert!(
            frame.pixels[center] > frame.pixels[center + 1],
            "quad vermelho no centro via Vulkan"
        );
    }
}
