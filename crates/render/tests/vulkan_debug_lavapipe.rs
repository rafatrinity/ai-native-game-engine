//! Passes de debug do render graph (fatia 3 da #11): MRT
//! color/albedo/normal + depth num único render pass e heatmap de
//! profundidade derivado na CPU do depth lido de volta.
//!
//! Mesmo padrão de `vulkan_lavapipe.rs`: sem a feature `vulkan` o arquivo
//! sai da compilação; os testes de planner/paleta/vértices não tocam
//! driver e rodam sempre (com a feature); a prova em lavapipe só roda de
//! verdade com `VULKAN_LAVAPIPE_REQUIRED=1` (job `vulkan-lavapipe` do CI),
//! sem o env é no-op declarado.
#![cfg(feature = "vulkan")]

use engine_render::{
    build_debug_vertices, debug_render_graph, depth_heatmap_rgba, render_debug_graph_vulkan,
    render_debug_graph_vulkan_with_passes, render_graph_vulkan_with_passes, validate_render_graph,
    GraphOperation, GraphPass, GraphResource, PerspectiveView, Rgba8Frame, SnapshotBody,
    SnapshotBodyKind, VulkanError, BACKGROUND_RGBA, DYNAMIC_RGBA, STATIC_RGBA,
};

fn view() -> PerspectiveView {
    PerspectiveView {
        width: 128,
        height: 96,
        eye: [0.0, 0.0, 6.0],
        target: [0.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y_degrees: 60.0,
        // near/far com depth intermediário legível (como no teste de
        // depth da fatia 2): o heatmap distingue perto de longe.
        near: 1.0,
        far: 20.0,
    }
}

fn body(position: [f64; 3], half: f64, kind: SnapshotBodyKind) -> SnapshotBody {
    SnapshotBody {
        position,
        half_extents: [half, half, half],
        kind,
    }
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

/// Planner do graph de debug: ordem topológica, single-writer nos
/// recursos novos, coerência operação/declaração e rejeição cruzada
/// entre os executores da fatia 2 e da fatia 3 — tudo antes de
/// SPIR-V/driver (SPIR-V vazio de propósito nas chamadas públicas).
#[test]
fn debug_graph_planner_orders_and_rejects() {
    let graph = debug_render_graph();
    assert_eq!(validate_render_graph(&graph), Ok(vec![0, 1, 2]));
    // Declarado ao contrário: a topológica põe o MRT (único escritor)
    // primeiro, heatmap/readback depois.
    let reversed = [graph[2].clone(), graph[1].clone(), graph[0].clone()];
    let order = validate_render_graph(&reversed);
    assert!(
        matches!(&order, Ok(order) if order[0] == 2 && order.len() == 3),
        "ordem topológica inesperada: {order:?}"
    );

    let bodies = [body([0.0, 0.0, 0.0], 0.7, SnapshotBodyKind::Dynamic)];

    // Heatmap que declara não ler Depth (mas lê na execução): incoerente.
    let mut incoherent = debug_render_graph();
    incoherent[1].reads = &[];
    assert!(matches!(
        render_debug_graph_vulkan_with_passes(&bodies, &view(), &incoherent, &[], &[]),
        Err(VulkanError::InvalidGraph(detail)) if detail.contains("incompatível")
    ));
    // Sem o pass Heatmap: executor exige exatamente um de cada operação.
    let missing_heatmap = [graph[0].clone(), graph[2].clone()];
    assert!(matches!(
        render_debug_graph_vulkan_with_passes(&bodies, &view(), &missing_heatmap, &[], &[]),
        Err(VulkanError::InvalidGraph(detail)) if detail.contains("exatamente um")
    ));
    // Dois escritores de Albedo: single-writer vale para recurso novo.
    let two_albedo_writers = [
        graph[0].clone(),
        GraphPass {
            name: "albedo_extra",
            operation: GraphOperation::DebugMrt,
            reads: &[],
            writes: &[GraphResource::Albedo],
        },
        graph[1].clone(),
        graph[2].clone(),
    ];
    assert!(matches!(
        validate_render_graph(&two_albedo_writers),
        Err(VulkanError::InvalidGraph(detail))
            if detail.contains("single-writer") && detail.contains("Albedo")
    ));
    // Operação da fatia 2 no graph de debug, e vice-versa: cada executor
    // rejeita o graph do outro em vez de executar metade em silêncio.
    let mut wrong_executor = debug_render_graph();
    wrong_executor[0].operation = GraphOperation::ColorDepth;
    assert!(matches!(
        render_debug_graph_vulkan_with_passes(&bodies, &view(), &wrong_executor, &[], &[]),
        Err(VulkanError::InvalidGraph(detail)) if detail.contains("Color+Depth")
    ));
    assert!(matches!(
        render_graph_vulkan_with_passes(&bodies, &view(), &graph, &[], &[]),
        Err(VulkanError::InvalidGraph(detail)) if detail.contains("debug")
    ));
    // Heatmap lendo recurso sem escritor reprova no validador.
    let orphan = [GraphPass {
        name: "heatmap",
        operation: GraphOperation::Heatmap,
        reads: &[GraphResource::Depth],
        writes: &[GraphResource::Heatmap],
    }];
    assert!(validate_render_graph(&orphan).is_err());
}

/// Paleta do heatmap: paradas exatas, fundo preto, perto mais quente que
/// longe e determinismo (função pura, sem driver).
#[test]
fn heatmap_palette_deterministic() {
    // Paradas: depth 0 = vermelho, 0.25 amarelo, 0.5 verde, 0.75 ciano.
    assert_eq!(depth_heatmap_rgba(0.0), [255, 0, 0, 255]);
    assert_eq!(depth_heatmap_rgba(0.25), [255, 255, 0, 255]);
    assert_eq!(depth_heatmap_rgba(0.5), [0, 255, 0, 255]);
    assert_eq!(depth_heatmap_rgba(0.75), [0, 255, 255, 255]);
    // Fundo (clear = 1.0), além do far e não-finito: preto.
    assert_eq!(depth_heatmap_rgba(1.0), [0, 0, 0, 255]);
    assert_eq!(depth_heatmap_rgba(2.0), [0, 0, 0, 255]);
    assert_eq!(depth_heatmap_rgba(f32::NAN), [0, 0, 0, 255]);
    assert_eq!(depth_heatmap_rgba(f32::INFINITY), [0, 0, 0, 255]);
    // Antes do near satura em vermelho, sem wrap.
    assert_eq!(depth_heatmap_rgba(-1.0), [255, 0, 0, 255]);
    // Perto mais quente que longe: R sobe e B desce conforme depth cai.
    let near = depth_heatmap_rgba(0.2);
    let far = depth_heatmap_rgba(0.9);
    assert!(
        near[0] > far[0],
        "perto {near:?} não é mais quente que longe {far:?}"
    );
    assert!(
        near[2] < far[2],
        "perto {near:?} não é menos azul que longe {far:?}"
    );
    // Determinismo: mesma entrada, mesma saída, sempre.
    for depth in [0.0, 0.13, 0.468, 0.807, 0.939, 0.999] {
        assert_eq!(depth_heatmap_rgba(depth), depth_heatmap_rgba(depth));
    }
}

/// Vértices de debug sem driver: albedo é a cor base sem sombreamento,
/// cor é albedo × shade da face, normal é o eixo da face em mundo.
#[test]
fn debug_vertices_albedo_normal_and_shade() {
    let dynamic = body([0.0, 0.0, 0.0], 0.7, SnapshotBodyKind::Dynamic);
    let vertices = build_debug_vertices(&[dynamic], &view());
    assert!(vertices.is_ok());
    let Ok(vertices) = vertices else {
        return;
    };
    assert_eq!(vertices.len(), 36);
    let albedo = [
        f32::from(DYNAMIC_RGBA[0]) / 255.0,
        f32::from(DYNAMIC_RGBA[1]) / 255.0,
        f32::from(DYNAMIC_RGBA[2]) / 255.0,
    ];
    // Face +z (primeiros 6 vértices): normal +Z, shade 1.0, cor = albedo.
    for vertex in &vertices[..6] {
        assert_eq!(vertex.normal, [0.0, 0.0, 1.0]);
        assert_eq!(vertex.albedo, albedo);
        assert_eq!(vertex.color, [albedo[0], albedo[1], albedo[2], 1.0]);
        assert!((0.0..=1.0).contains(&vertex.position_ndc[2]));
    }
    // Face -z (vértices 6..12): normal -Z, shade 0.55 na cor, albedo
    // intacto — é a diferença albedo × cor que o pass de debug expõe.
    for vertex in &vertices[6..12] {
        assert_eq!(vertex.normal, [0.0, 0.0, -1.0]);
        assert_eq!(vertex.albedo, albedo);
        assert_eq!(
            vertex.color,
            [albedo[0] * 0.55, albedo[1] * 0.55, albedo[2] * 0.55, 1.0]
        );
    }
    // Todas as 6 normais de eixo aparecem, 6 vértices cada.
    for normal in [
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
    ] {
        assert_eq!(
            vertices.iter().filter(|v| v.normal == normal).count(),
            6,
            "normal {normal:?}"
        );
    }
    // Corpo estático: albedo é a cor estática base.
    let static_vertices = build_debug_vertices(
        &[body([0.0, 0.0, -2.0], 0.7, SnapshotBodyKind::Static)],
        &view(),
    );
    assert!(matches!(&static_vertices, Ok(v) if v[0].albedo == [
        f32::from(STATIC_RGBA[0]) / 255.0,
        f32::from(STATIC_RGBA[1]) / 255.0,
        f32::from(STATIC_RGBA[2]) / 255.0,
    ]));
    // Caixa cruzando o near plane: mesmo erro estruturado da fatia 2.
    let crossing = body([0.0, 0.0, 5.8], 0.5, SnapshotBodyKind::Dynamic);
    assert_eq!(
        build_debug_vertices(&[crossing], &view()),
        Err(VulkanError::InvalidBody { index: 0 })
    );
    assert_eq!(
        render_debug_graph_vulkan(&[crossing], &view(), &[], &[]),
        Err(VulkanError::InvalidBody { index: 0 })
    );
}

/// Sem `VULKAN_LAVAPIPE_REQUIRED=1` a prova não é exigida neste ambiente
/// (no-op declarado, como em `vulkan_lavapipe.rs`).
fn lavapipe_required() -> bool {
    if std::env::var("VULKAN_LAVAPIPE_REQUIRED").as_deref() != Ok("1") {
        println!("VULKAN_LAVAPIPE_REQUIRED != 1: prova lavapipe não exigida neste ambiente");
        return false;
    }
    true
}

/// Prova lavapipe da fatia 3: centro da face frontal com albedo exato e
/// normal +Z codificada, fundos documentados por frame, heatmap perto
/// mais quente que longe, oclusão por depth nos três targets MRT,
/// ordem declarada não vaza para a execução e determinismo byte a byte
/// dos cinco frames em duas execuções no mesmo driver.
#[test]
fn vulkan_debug_passes_lavapipe() -> Result<(), Box<dyn std::error::Error>> {
    if !lavapipe_required() {
        return Ok(());
    }
    use engine_render::vulkan::compile_debug_shaders;
    let work = std::env::temp_dir().join(format!("engine-render-debug-{}", std::process::id()));
    std::fs::create_dir_all(&work)?;
    let (vs, fs) = compile_debug_shaders(&work)?;
    println!(
        "SPIR-V debug compilado pelo slangc pinado: vertex {} bytes, fragment {} bytes",
        vs.len(),
        fs.len()
    );

    let near_body = body([0.0, 0.0, 1.0], 0.7, SnapshotBodyKind::Dynamic);
    let far_body = SnapshotBody {
        position: [0.3, 0.2, -1.5],
        half_extents: [1.2, 1.2, 0.7],
        kind: SnapshotBodyKind::Static,
    };
    let frames = render_debug_graph_vulkan(&[far_body, near_body], &view(), &vs, &fs)?;
    for frame in [
        &frames.color,
        &frames.albedo,
        &frames.normal,
        &frames.depth,
        &frames.heatmap,
    ] {
        assert_eq!((frame.width, frame.height), (128, 96));
        assert!(frame.is_well_formed());
    }
    // Centro: face +z do corpo dinâmico próximo. Cor e albedo exatos
    // (shade da face +z é 1.0, então coincidem aqui), normal +Z
    // codificada (0.5, 0.5, 1.0)*255, depth cinza intermediário.
    assert_eq!(pixel_at(&frames.color, 64, 48), DYNAMIC_RGBA);
    assert_eq!(pixel_at(&frames.albedo, 64, 48), DYNAMIC_RGBA);
    let normal_center = pixel_at(&frames.normal, 64, 48);
    assert!(
        (127..=128).contains(&normal_center[0])
            && (127..=128).contains(&normal_center[1])
            && normal_center[2] == 255
            && normal_center[3] == 255,
        "normal +Z codificada inesperada: {normal_center:?}"
    );
    let depth_center = pixel_at(&frames.depth, 64, 48);
    assert!(0 < depth_center[0] && depth_center[0] < 255);
    // Fundos documentados: color/albedo BACKGROUND, normal/depth/heatmap
    // pretos.
    assert_eq!(pixel_at(&frames.color, 0, 0), BACKGROUND_RGBA);
    assert_eq!(pixel_at(&frames.albedo, 0, 0), BACKGROUND_RGBA);
    assert_eq!(pixel_at(&frames.normal, 0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&frames.depth, 0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&frames.heatmap, 0, 0), [0, 0, 0, 255]);

    // Oclusão por depth nos três targets: ordem de entrada não muda
    // frame algum (MRT escreve com o mesmo depth test da fatia 2).
    let swapped = render_debug_graph_vulkan(&[near_body, far_body], &view(), &vs, &fs)?;
    assert_eq!(frames, swapped, "oclusão MRT depende da ordem de entrada");
    // Ordem declarada invertida executa o mesmo graph (planner topológico).
    let graph = debug_render_graph();
    let reversed = [graph[2].clone(), graph[1].clone(), graph[0].clone()];
    let reordered = render_debug_graph_vulkan_with_passes(
        &[far_body, near_body],
        &view(),
        &reversed,
        &vs,
        &fs,
    )?;
    assert_eq!(frames, reordered, "ordem declarada vazou p/ execução");
    // Determinismo no mesmo driver: segunda execução idêntica nos cinco
    // frames (swapped/reordered já são execuções independentes iguais).
    let again = render_debug_graph_vulkan(&[far_body, near_body], &view(), &vs, &fs)?;
    assert_eq!(frames, again, "duas execuções divergiram");

    // Heatmap perto × longe: mesma caixa dinâmica a duas distâncias,
    // centro da face +z. Perto (face a 1.8 da câmera) é mais quente
    // (R maior, B menor) que longe (face a 9.3).
    let heatmap_center = |center_z: f64| -> Result<[u8; 4], Box<dyn std::error::Error>> {
        let single = body([0.0, 0.0, center_z], 0.7, SnapshotBodyKind::Dynamic);
        let frames = render_debug_graph_vulkan(&[single], &view(), &vs, &fs)?;
        assert_eq!(pixel_at(&frames.albedo, 64, 48), DYNAMIC_RGBA);
        assert_eq!(pixel_at(&frames.heatmap, 0, 0), [0, 0, 0, 255], "fundo");
        Ok(pixel_at(&frames.heatmap, 64, 48))
    };
    let heat_near = heatmap_center(3.5)?;
    let heat_far = heatmap_center(-4.0)?;
    println!("heatmap centro: perto {heat_near:?}, longe {heat_far:?}");
    assert!(
        heat_near[0] > heat_far[0],
        "heatmap perto não é mais quente: {heat_near:?} vs {heat_far:?}"
    );
    assert!(
        heat_near[2] < heat_far[2],
        "heatmap perto não é menos azul: {heat_near:?} vs {heat_far:?}"
    );

    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}
