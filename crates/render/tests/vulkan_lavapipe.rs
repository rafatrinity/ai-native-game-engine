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
#![cfg(feature = "vulkan")]

use std::path::PathBuf;

use engine_render::vulkan::{compile_reference_shaders, describe_fallback_adapter};
use engine_render::{
    encode_png, evaluate_windowed, rasterize_ortho, render_bodies_vulkan, ssim_windowed,
    GateThresholds, OrthoView, SnapshotBody, SnapshotBodyKind,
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
