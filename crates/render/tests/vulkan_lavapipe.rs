//! Backend Vulkan headless em lavapipe (fatia 1 da #11): compila as fontes
//! Slang de referência pelo pipeline pinado (`engine-shaders`), renderiza
//! a cena chão estático + caixa dinâmica offscreen duas vezes e confronta
//! com o raster CPU pelo gate SSIM por janela/canal.
//!
//! Só roda de verdade com `VULKAN_LAVAPIPE_REQUIRED=1` (job
//! `vulkan-lavapipe` do CI e prova local), no mesmo padrão do
//! `SLANGC_REAL_REQUIRED` de `crates/shaders/tests/wave1.rs`: sem o env é
//! no-op declarado (máquina sem lavapipe/slangc não reprova a suíte
//! padrão); com ele, qualquer ausência/divergência falha o teste. Sem a
//! feature `vulkan` o arquivo inteiro sai da compilação.
//!
//! Cena: chão estático `[0,-0.5,0]` meia-extensões `[5,0.5,0.5]` (topo em
//! y=0) e caixa dinâmica `[1,0.5,0]` meia-extensões `[0.5,0.5,0.5]`,
//! ordem chão → caixa. Vista do golden C1 (`c1_golden.rs`): 128×96,
//! 32 px/m, centro `[0,0.5]` — bordas alinhadas a pixel inteiro, então a
//! cobertura por centro de pixel do Vulkan deve casar com a do raster CPU
//! sem briga de antialiasing; a tolerância cobrada é SSIM médio e pior
//! bloco `>= 0.98` (baseline v2), não igualdade de bytes entre drivers.
//! Determinismo cobrado: duas renderizações no mesmo driver, PNG byte a
//! byte igual. Evidência: PNG em `VULKAN_EVIDENCE_PNG` ou
//! `target/vulkan-lavapipe.png`.
//!
//! Cobertura adicional da mesma fatia: largura não múltipla de 64
//! (100 px ⇒ linha de 400 bytes com padding de readback para 512; ignorar
//! o padding deslocaria as linhas e o confronto com o raster CPU
//! reprovaria) e corpos sobrepostos nas duas ordens de entrada (painter:
//! o último corpo fica por cima, sem depth).
#![cfg(feature = "vulkan")]

use std::path::PathBuf;

use engine_render::vulkan::{compile_reference_shaders, describe_fallback_adapter};
use engine_render::{
    encode_png, evaluate_windowed, rasterize_ortho, render_bodies_vulkan, ssim_windowed,
    GateThresholds, OrthoView, Rgba8Frame, SnapshotBody, SnapshotBodyKind, BACKGROUND_RGBA,
    DYNAMIC_RGBA, STATIC_RGBA,
};

fn view() -> OrthoView {
    OrthoView {
        width: 128,
        height: 96,
        pixels_per_meter: 32.0,
        center: [0.0, 0.5],
    }
}

fn scene() -> [SnapshotBody; 2] {
    [
        SnapshotBody {
            position: [0.0, -0.5, 0.0],
            half_extents: [5.0, 0.5, 0.5],
            kind: SnapshotBodyKind::Static,
        },
        SnapshotBody {
            position: [1.0, 0.5, 0.0],
            half_extents: [0.5, 0.5, 0.5],
            kind: SnapshotBodyKind::Dynamic,
        },
    ]
}

/// Sem `VULKAN_LAVAPIPE_REQUIRED=1` a prova não é exigida neste ambiente
/// (no-op declarado, como no teste principal).
fn lavapipe_required() -> bool {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return false;
    }
    true
}

/// SPIR-V de referência compilado pelo slangc pinado num diretório de
/// trabalho próprio do teste (testes rodam em paralelo no mesmo processo).
type ReferenceShaders = (PathBuf, Vec<u8>, Vec<u8>);

fn reference_shaders(label: &str) -> Result<ReferenceShaders, Box<dyn std::error::Error>> {
    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-lavapipe-{label}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_reference_shaders(&work)?;
    Ok((work, vertex_spirv, fragment_spirv))
}

/// Confronto Vulkan×CPU pelo gate visual: SSIM médio e pior bloco
/// `>= 0.98` (baseline v2). Devolve os pixels divergentes para evidência.
fn assert_matches_cpu(
    label: &str,
    gpu: &Rgba8Frame,
    cpu: &Rgba8Frame,
) -> Result<usize, Box<dyn std::error::Error>> {
    assert_eq!(gpu.width, cpu.width, "{label}: largura divergente");
    assert_eq!(gpu.height, cpu.height, "{label}: altura divergente");
    assert!(gpu.is_well_formed(), "{label}: frame Vulkan malformado");
    let report = ssim_windowed(gpu, cpu)?;
    let differing_pixels = gpu
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(cpu.pixels.as_chunks::<4>().0.iter())
        .filter(|(gpu, cpu)| gpu != cpu)
        .count();
    println!(
        "{label}: SSIM Vulkan×CPU médio {:.6}, pior bloco {:.6}, pixels divergentes {}/{}",
        report.mean_ssim,
        report.worst_block_ssim,
        differing_pixels,
        gpu.width * gpu.height
    );
    assert!(
        report.mean_ssim >= 0.98,
        "{label}: SSIM médio {} abaixo de 0.98",
        report.mean_ssim
    );
    assert!(
        report.worst_block_ssim >= 0.98,
        "{label}: pior bloco {} abaixo de 0.98",
        report.worst_block_ssim
    );
    Ok(differing_pixels)
}

fn pixel_at(frame: &Rgba8Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * frame.width + x) * 4) as usize;
    [
        frame.pixels[i],
        frame.pixels[i + 1],
        frame.pixels[i + 2],
        frame.pixels[i + 3],
    ]
}

#[test]
fn vulkan_lavapipe_matches_cpu_raster() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return Ok(());
    }
    // Identidade do adapter efetivo: describe e render passam pelo mesmo
    // request_fallback_adapter, que valida o get_info() do adapter
    // selecionado (Vulkan + CPU + lavapipe/llvmpipe) antes de renderizar;
    // divergência seria VulkanError::UnexpectedAdapter, não frame.
    let adapter = describe_fallback_adapter()?;
    println!("adapter fallback: {adapter}");
    let adapter_lower = adapter.to_lowercase();
    assert!(
        adapter_lower.contains("lavapipe") || adapter_lower.contains("llvmpipe"),
        "adapter efetivo não é lavapipe/llvmpipe: {adapter}"
    );
    assert!(
        adapter.contains("Cpu"),
        "adapter efetivo não é CPU/software: {adapter}"
    );
    assert!(
        adapter.contains("Vulkan"),
        "adapter efetivo não é Vulkan: {adapter}"
    );

    let work = std::env::temp_dir().join(format!(
        "engine-render-vulkan-lavapipe-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work)?;
    let (vertex_spirv, fragment_spirv) = compile_reference_shaders(&work)?;
    println!(
        "SPIR-V compilado pelo slangc pinado: vertex {} bytes, fragment {} bytes",
        vertex_spirv.len(),
        fragment_spirv.len()
    );

    let bodies = scene();
    let first = render_bodies_vulkan(&bodies, &view(), &vertex_spirv, &fragment_spirv)?;
    let second = render_bodies_vulkan(&bodies, &view(), &vertex_spirv, &fragment_spirv)?;
    assert_eq!(first.width, 128);
    assert_eq!(first.height, 96);
    assert!(first.is_well_formed());

    // Determinismo no mesmo driver: PNG byte a byte igual nas duas
    // execuções (hash é consequência; sem dependência de sha aqui).
    let first_png = encode_png(&first)?;
    let second_png = encode_png(&second)?;
    assert_eq!(first_png, second_png, "duas renderizações divergiram");
    println!("PNG determinístico: {} bytes", first_png.len());

    // Confronto com o raster CPU pelo gate visual (SSIM janela/canal).
    let cpu = rasterize_ortho(&bodies, view())?;
    let report = ssim_windowed(&first, &cpu)?;
    let differing_pixels = first
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(cpu.pixels.as_chunks::<4>().0.iter())
        .filter(|(gpu, cpu)| gpu != cpu)
        .count();
    println!(
        "SSIM Vulkan×CPU: médio {:.6}, pior bloco {:.6} em {:?} canal {}, por canal {:?}, pixels divergentes {}/{}",
        report.mean_ssim,
        report.worst_block_ssim,
        report.worst_block,
        report.worst_channel,
        report.channel_ssim,
        differing_pixels,
        first.width * first.height
    );
    assert!(
        report.mean_ssim >= 0.98,
        "SSIM médio {} abaixo de 0.98",
        report.mean_ssim
    );
    assert!(
        report.worst_block_ssim >= 0.98,
        "pior bloco {} abaixo de 0.98",
        report.worst_block_ssim
    );
    let evidence = evaluate_windowed(
        &first,
        &cpu,
        GateThresholds {
            min_mean_luma: 0.01,
            min_ssim: 0.98,
            min_worst_block_ssim: 0.98,
        },
    )?;
    println!(
        "gate aprovado: mean_luma {:.6}, ssim {:.6}, pior bloco {:.6}",
        evidence.mean_luma, evidence.ssim, evidence.worst_block_ssim
    );

    // Evidência PNG para inspeção/hash fora do teste.
    let evidence_path = std::env::var_os("VULKAN_EVIDENCE_PNG").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/vulkan-lavapipe.png"),
        PathBuf::from,
    );
    if let Some(parent) = evidence_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&evidence_path, &first_png)?;
    println!("evidência PNG: {}", evidence_path.display());

    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

/// Largura não múltipla de 64: 100 px ⇒ linha útil de 400 bytes, staging
/// com padding para 512 bytes/linha (alinhamento de 256 do
/// `copy_texture_to_buffer`). Se o readback ignorasse o padding, cada
/// linha deslocaria 112 bytes em relação à anterior e o frame não casaria
/// com o raster CPU — o SSIM reprovaria e os pixels de borda/última linha
/// abaixo não teriam as cores esperadas. Bordas da cena caem entre centros
/// de pixel nesta vista, sem briga de regra de preenchimento.
#[test]
fn vulkan_lavapipe_non_multiple_of_64_width_readback_padding(
) -> Result<(), Box<dyn std::error::Error>> {
    if !lavapipe_required() {
        return Ok(());
    }
    let view = OrthoView {
        width: 100,
        height: 72,
        pixels_per_meter: 32.0,
        center: [0.0, 0.5],
    };
    assert_ne!(view.width % 64, 0, "largura precisa não ser múltipla de 64");
    let row_bytes = view.width * 4;
    let padded_row = row_bytes.div_ceil(256) * 256;
    assert_eq!(row_bytes, 400);
    assert_eq!(padded_row, 512, "padding de readback precisa existir");

    let (work, vertex_spirv, fragment_spirv) = reference_shaders("padding")?;
    let bodies = scene();
    let gpu = render_bodies_vulkan(&bodies, &view, &vertex_spirv, &fragment_spirv)?;
    let cpu = rasterize_ortho(&bodies, view)?;
    assert_matches_cpu("largura 100 (padding)", &gpu, &cpu)?;

    // Pixels que só têm esta cor se cada linha foi lida do offset com
    // padding: borda direita da caixa, coluna seguinte (fundo), última
    // coluna/linha sobre o chão e canto superior (fundo).
    assert_eq!(
        pixel_at(&gpu, 97, 20),
        DYNAMIC_RGBA,
        "borda direita da caixa"
    );
    assert_eq!(pixel_at(&gpu, 98, 20), BACKGROUND_RGBA, "ao lado da caixa");
    assert_eq!(
        pixel_at(&gpu, 99, 71),
        STATIC_RGBA,
        "última coluna/linha: chão"
    );
    assert_eq!(
        pixel_at(&gpu, 99, 0),
        BACKGROUND_RGBA,
        "canto superior: fundo"
    );
    assert_eq!(
        pixel_at(&gpu, 0, 71),
        STATIC_RGBA,
        "primeira coluna, última linha"
    );

    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

/// Painter sem depth: corpo dinâmico totalmente sobreposto ao estático.
/// Na ordem estático → dinâmico o centro da sobreposição é dinâmico; na
/// ordem inversa é estático. Se houvesse depth/ordenação implícita, uma
/// das ordens (ou as duas) pintaria a cor errada no centro. Cada ordem
/// também casa com o raster CPU da mesma entrada pelo gate SSIM.
#[test]
fn vulkan_lavapipe_overlapping_bodies_painter_order() -> Result<(), Box<dyn std::error::Error>> {
    if !lavapipe_required() {
        return Ok(());
    }
    let view = view();
    let static_body = SnapshotBody {
        position: [0.0, 0.5, 0.0],
        half_extents: [1.5, 1.0, 0.5],
        kind: SnapshotBodyKind::Static,
    };
    let dynamic_body = SnapshotBody {
        position: [0.25, 0.5, 0.0],
        half_extents: [0.75, 0.5, 0.5],
        kind: SnapshotBodyKind::Dynamic,
    };

    let (work, vertex_spirv, fragment_spirv) = reference_shaders("painter")?;

    // Centro da sobreposição: pixel (63, 47), mundo ≈ (-0.016, 0.516),
    // dentro dos dois corpos.
    let dynamic_on_top = [static_body, dynamic_body];
    let gpu = render_bodies_vulkan(&dynamic_on_top, &view, &vertex_spirv, &fragment_spirv)?;
    let cpu = rasterize_ortho(&dynamic_on_top, view)?;
    assert_matches_cpu("painter dinâmico por cima", &gpu, &cpu)?;
    assert_eq!(
        pixel_at(&gpu, 63, 47),
        DYNAMIC_RGBA,
        "último corpo (dinâmico) fica por cima na sobreposição"
    );
    // Região só do estático continua estática nas duas ordens.
    assert_eq!(pixel_at(&gpu, 20, 47), STATIC_RGBA);

    let static_on_top = [dynamic_body, static_body];
    let gpu = render_bodies_vulkan(&static_on_top, &view, &vertex_spirv, &fragment_spirv)?;
    let cpu = rasterize_ortho(&static_on_top, view)?;
    assert_matches_cpu("painter estático por cima", &gpu, &cpu)?;
    assert_eq!(
        pixel_at(&gpu, 63, 47),
        STATIC_RGBA,
        "último corpo (estático) fica por cima na sobreposição"
    );
    assert_eq!(pixel_at(&gpu, 20, 47), STATIC_RGBA);

    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

/// Fatia 2 da #11: render graph Color+Depth sob perspectiva — oclusão
/// independente da ordem (depth test, não painter) e frame de depth.
#[test]
fn vulkan_graph_depth_occlusion_order_independent() -> Result<(), Box<dyn std::error::Error>> {
    if !lavapipe_required() {
        return Ok(());
    }
    use engine_render::vulkan::compile_graph_shaders;
    use engine_render::{
        default_render_graph, render_graph_vulkan, render_graph_vulkan_with_passes, PerspectiveView,
    };
    let work = std::env::temp_dir().join(format!("engine-render-graph-{}", std::process::id()));
    std::fs::create_dir_all(&work)?;
    let (vs, fs) = compile_graph_shaders(&work)?;
    let view = PerspectiveView {
        width: 128,
        height: 96,
        eye: [0.0, 0.0, 6.0],
        target: [0.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y_degrees: 60.0,
        near: 0.1,
        far: 100.0,
    };
    let near_body = SnapshotBody {
        position: [0.0, 0.0, 1.0],
        half_extents: [0.7, 0.7, 0.7],
        kind: SnapshotBodyKind::Dynamic,
    };
    let far_body = SnapshotBody {
        position: [0.3, 0.2, -1.5],
        half_extents: [1.2, 1.2, 0.7],
        kind: SnapshotBodyKind::Static,
    };
    let a = render_graph_vulkan(&[far_body, near_body], &view, &vs, &fs)?;
    let b = render_graph_vulkan(&[near_body, far_body], &view, &vs, &fs)?;
    // Depth decide, não a ordem de entrada: frames byte a byte iguais.
    assert_eq!(a.color.pixels, b.color.pixels, "oclusão depende da ordem");
    assert_eq!(a.depth.pixels, b.depth.pixels);
    // Executor consome a ordem topológica do validador, não a declarada:
    // declarar readback antes de color_depth executa o mesmo graph e
    // produz os mesmos frames.
    let graph = default_render_graph();
    let reversed = [graph[1].clone(), graph[0].clone()];
    let c = render_graph_vulkan_with_passes(&[far_body, near_body], &view, &reversed, &vs, &fs)?;
    assert_eq!(
        a.color.pixels, c.color.pixels,
        "ordem declarada vazou p/ execução"
    );
    assert_eq!(a.depth.pixels, c.depth.pixels);
    // Centro é o corpo próximo (dinâmico, face +z sem sombreamento).
    let center = ((48 * 128 + 64) * 4) as usize;
    assert_eq!(&a.color.pixels[center..center + 4], &DYNAMIC_RGBA);
    // Depth: centro (perto) mais claro que canto (fundo preto).
    assert!(a.depth.pixels[center] > 0);
    assert_eq!(a.depth.pixels[0], 0);
    // Gate SSIM da cor contra ela mesma invertida reprova (sanidade) e
    // determinismo: segunda execução idêntica já provada por b.
    let evidence = encode_png(&a.color)?;
    let path = std::env::var("VULKAN_GRAPH_EVIDENCE_PNG").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("vulkan-graph.png")
            .to_string_lossy()
            .into_owned()
    });
    std::fs::write(&path, &evidence)?;
    println!("graph color PNG {} bytes em {path}", evidence.len());
    Ok(())
}

/// Single-writer por recurso e caixa cruzando o near plane: erros
/// estruturados antes de SPIR-V/driver, por isso sem o gate de env do
/// lavapipe (rodam em qualquer máquina com a feature ligada).
#[test]
fn graph_single_writer_and_near_plane_crossing_rejected() {
    use engine_render::{
        render_graph_vulkan, validate_render_graph, GraphOperation, GraphPass, GraphResource,
        PerspectiveView, VulkanError,
    };
    let two_writers = [
        GraphPass {
            name: "writer_a",
            operation: GraphOperation::ColorDepth,
            reads: &[],
            writes: &[GraphResource::Depth],
        },
        GraphPass {
            name: "writer_b",
            operation: GraphOperation::ColorDepth,
            reads: &[],
            writes: &[GraphResource::Depth],
        },
    ];
    assert!(matches!(
        validate_render_graph(&two_writers),
        Err(VulkanError::InvalidGraph(detail))
            if detail.contains("single-writer") && detail.contains("Depth")
    ));

    let view = PerspectiveView {
        width: 128,
        height: 96,
        eye: [0.0, 0.0, 6.0],
        target: [0.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y_degrees: 60.0,
        near: 0.1,
        far: 100.0,
    };
    // Face z=5.3 à frente do near plane, face z=6.3 atrás da câmera:
    // sem clipping nesta fatia, erro estruturado nomeando o corpo.
    let crossing = SnapshotBody {
        position: [0.0, 0.0, 5.8],
        half_extents: [0.5, 0.5, 0.5],
        kind: SnapshotBodyKind::Dynamic,
    };
    assert_eq!(
        render_graph_vulkan(&[crossing], &view, &[], &[]),
        Err(VulkanError::InvalidBody { index: 0 })
    );
}

/// Depth intermediário em lavapipe: mesma caixa a duas distâncias produz
/// cinza de depth distinto, intermediário (nem fundo 0 nem saturado 255),
/// perto mais claro que longe e coerente com a fórmula perspectiva.
#[test]
fn vulkan_graph_depth_intermediate_values_two_distances() -> Result<(), Box<dyn std::error::Error>>
{
    if !lavapipe_required() {
        return Ok(());
    }
    use engine_render::vulkan::compile_graph_shaders;
    use engine_render::{render_graph_vulkan, PerspectiveView};
    let work =
        std::env::temp_dir().join(format!("engine-render-graph-depth-{}", std::process::id()));
    std::fs::create_dir_all(&work)?;
    let (vs, fs) = compile_graph_shaders(&work)?;
    // near=1/far=20: com near=0.1/far=100 o depth cola em ~1 e o cinza
    // satura perto de 0, sem distinguir distâncias.
    let view = PerspectiveView {
        width: 128,
        height: 96,
        eye: [0.0, 0.0, 6.0],
        target: [0.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y_degrees: 60.0,
        near: 1.0,
        far: 20.0,
    };
    let center_gray = |center_z: f64| -> Result<u8, Box<dyn std::error::Error>> {
        let body = SnapshotBody {
            position: [0.0, 0.0, center_z],
            half_extents: [0.7, 0.7, 0.7],
            kind: SnapshotBodyKind::Dynamic,
        };
        let frames = render_graph_vulkan(&[body], &view, &vs, &fs)?;
        // Centro é a face +z da caixa nas duas distâncias.
        assert_eq!(pixel_at(&frames.color, 64, 48), DYNAMIC_RGBA);
        assert_eq!(pixel_at(&frames.depth, 0, 0), [0, 0, 0, 255], "fundo");
        Ok(pixel_at(&frames.depth, 64, 48)[0])
    };
    let near_gray = center_gray(1.0)?; // face a 4.3 da câmera
    let far_gray = center_gray(-4.0)?; // face a 9.3 da câmera
                                       // Esperado pela fórmula: depth(z)=far/(far-near)*(1-near/z),
                                       // cinza=(1-depth)*255 => z=4.3: ~49; z=9.3: ~15 (tolerância p/
                                       // interpolação/rounding do rasterizador).
    println!("depth cinza centro: perto {near_gray}, longe {far_gray}");
    assert!((47..=51).contains(&near_gray), "perto: {near_gray}");
    assert!((13..=17).contains(&far_gray), "longe: {far_gray}");
    assert!(0 < far_gray && far_gray < near_gray && near_gray < 255);
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}
