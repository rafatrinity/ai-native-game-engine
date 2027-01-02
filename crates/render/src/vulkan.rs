//! Backend Vulkan headless offscreen (fatia 1 da #11), atrás da feature
//! `vulkan` (desligada por padrão; o gate CPU não puxa wgpu).
//!
//! Escopo desta fatia: rasterização mínima dos mesmos corpos do raster CPU
//! ([`SnapshotBody`]/[`OrthoView`], mesmas cores e mesma projeção
//! ortográfica XY) numa textura `Rgba8Unorm` fora de tela, via wgpu sobre
//! Vulkan, com readback para [`Rgba8Frame`]. Sem janela, sem surface, sem
//! depth: os corpos são desenhados na ordem de entrada (painter, o último
//! fica por cima), exatamente como em [`crate::rasterize_ortho`]. RT/PBR e
//! GPU física são alvo futuro; este backend é o nível de CI
//! [`crate::CiTier::Lavapipe`].
//!
//! Adapter: `force_fallback_adapter = true` de propósito. O objetivo é o
//! driver de software determinístico (lavapipe/Mesa no CI), não a GPU que
//! por acaso estiver na máquina — mesma cena no mesmo driver produz os
//! mesmos bytes; entre drivers/versões a igualdade byte a byte **não** é
//! prometida, e é por isso que a comparação com o raster CPU é por SSIM
//! (gate visual), não por hash. Sem adapter fallback, o erro é
//! estruturado ([`VulkanError::NoFallbackAdapter`]), nunca fallback
//! silencioso para GPU física. `force_fallback_adapter` sozinho não é
//! prova de identidade: o `adapter.get_info()` do adapter efetivamente
//! selecionado é validado antes de `request_device` (backend Vulkan,
//! `device_type` CPU e nome/driver contendo `lavapipe` ou `llvmpipe`);
//! divergência é [`VulkanError::UnexpectedAdapter`], sem renderizar.
//!
//! Shaders: SPIR-V binário produzido fora daqui pelo pipeline Slang pinado
//! (`engine-shaders`), entry point `main` nos dois estágios, compilados
//! separadamente com `-stage vertex`/`-stage fragment` (convenção do
//! `shader_check`). [`REFERENCE_VERTEX_SLANG`]/[`REFERENCE_FRAGMENT_SLANG`]
//! são as fontes de referência deste backend (posição NDC + cor por
//! vértice); [`compile_reference_shaders`] as compila pelo pipeline pinado.
//! O SPIR-V é entregue ao wgpu como [`wgpu::ShaderSource::SpirV`] (feature
//! `spirv`, caminho validado pelo Naga — sem `unsafe`, que o workspace
//! proíbe).
//!
//! Fatia 2 da #11: render graph mínimo Color+Depth sob perspectiva
//! ([`render_graph_vulkan`]). Fatia 3: passes de debug sobre o mesmo graph
//! ([`render_debug_graph_vulkan`]) — MRT com color/albedo/normal + depth
//! num único render pass e heatmap de profundidade derivado na CPU a
//! partir do depth lido de volta (não é pass GPU; ver
//! [`depth_heatmap_rgba`]). RT/PBR e GPU física continuam alvo futuro.

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_assets::{AlphaMode, FilterMode, WrapMode};

use crate::mesh::{
    build_mesh_pbr_scene_perspective, build_mesh_vertices_perspective, MeshDraw, MeshLight,
    MeshLightKind, MeshPbrMaterial, MeshPbrScene, MeshPerspectiveView, MeshRender, MeshVertex,
    MESH_SHADOW_RESOLUTION,
};
use crate::raster::{
    OrthoView, SnapshotBody, SnapshotBodyKind, BACKGROUND_RGBA, DYNAMIC_RGBA, STATIC_RGBA,
};
use crate::Rgba8Frame;

/// Maior largura/altura aceita por eixo, em pixels. Coerente com o teto de
/// textura 2D dos limites padrão do wgpu e muito acima do frame do gate
/// (128×96); acima disso é erro estruturado, não alocação hostil.
pub const MAX_VULKAN_DIMENSION: u32 = 4096;
/// Teto de pixels do frame (`4096×4096`): o staging de readback com padding
/// de 256 bytes/linha fica em 64 MiB no pior caso.
pub const MAX_VULKAN_PIXELS: u64 = 4096 * 4096;
/// Teto de corpos por chamada: 6 vértices × 24 bytes por corpo mantém o
/// vertex buffer abaixo do `max_buffer_size` padrão do wgpu (256 MiB).
pub const MAX_VULKAN_BODIES: usize = 1_000_000;

/// Fonte Slang de referência do estágio vertex: posição NDC (`POSITION`,
/// location 0) e cor RGBA (`COLOR`, location 1) por vértice; a cor sai
/// como varying `COLOR` (location 0). Compilar com entry `main`, stage
/// `vertex`, pelo pipeline pinado de `engine-shaders`.
pub const REFERENCE_VERTEX_SLANG: &str = "\
struct VSIn { float2 pos : POSITION; float4 color : COLOR; };
struct VSOut { float4 pos : SV_Position; float4 color : COLOR; };
[shader(\"vertex\")]
VSOut main(VSIn input)
{
    VSOut output;
    output.pos = float4(input.pos, 0.0, 1.0);
    output.color = input.color;
    return output;
}
";

/// Fonte Slang de referência do estágio fragment: devolve a cor interpolada
/// do varying `COLOR` (location 0) como `SV_Target`. Compilar com entry
/// `main`, stage `fragment`, pelo pipeline pinado de `engine-shaders`.
pub const REFERENCE_FRAGMENT_SLANG: &str = "\
struct FSIn { float4 color : COLOR; };
[shader(\"fragment\")]
float4 main(FSIn input) : SV_Target
{
    return input.color;
}
";

/// Falha do backend Vulkan, sem panic e sem frame parcial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VulkanError {
    /// Dimensões zero, acima de [`MAX_VULKAN_DIMENSION`] por eixo ou acima
    /// de [`MAX_VULKAN_PIXELS`] no total.
    InvalidDimensions {
        /// Largura pedida.
        width: u32,
        /// Altura pedida.
        height: u32,
    },
    /// Escala ou centro não-finito, ou escala `<= 0` (mesma regra do
    /// raster CPU).
    InvalidView,
    /// Corpo com posição/meia-extensão não-finita ou meia-extensão
    /// negativa (mesma regra do raster CPU).
    InvalidBody {
        /// Índice do corpo na entrada.
        index: usize,
    },
    /// Corpos acima de [`MAX_VULKAN_BODIES`].
    TooManyBodies {
        /// Quantidade pedida.
        count: usize,
    },
    /// SPIR-V inválido antes ou durante a criação do shader module:
    /// vazio, tamanho não múltiplo de 4, magic errado ou rejeitado pela
    /// validação do wgpu/Naga.
    InvalidSpirv {
        /// Estágio: `"vertex"` ou `"fragment"`.
        stage: &'static str,
        /// Detalhe legível da rejeição.
        detail: String,
    },
    /// Compilação Slang das fontes de referência falhou no pipeline
    /// pinado (diagnóstico `SHADER_*` de `engine-shaders`).
    ShaderCompile(String),
    /// Nenhum adapter Vulkan fallback (software/lavapipe) disponível.
    NoFallbackAdapter(String),
    /// Adapter selecionado, mas `get_info()` diverge da identidade
    /// esperada (Vulkan + CPU + lavapipe/llvmpipe): o detalhe nomeia o
    /// adapter efetivo. Nada é renderizado nesse adapter.
    UnexpectedAdapter(String),
    /// `request_device` recusado pelo adapter.
    DeviceRequest(String),
    /// Erro de validação/OOM/internal capturado por error scope ou pelo
    /// handler de erros não capturados do wgpu (que por padrão panica;
    /// aqui vira erro estruturado).
    Validation(String),
    /// Readback falhou: poll estourou o teto, `map_async` recusou ou o
    /// range mapeado não pôde ser lido.
    MapFailed(String),
    /// Malha/vista/luz inválida na resolução compartilhada com o
    /// raster CPU (fatia 17 da #165), antes de tocar no driver.
    InvalidMesh(String),
    /// Render graph inválido (ciclo, leitura sem escritor, nome duplicado,
    /// múltiplos escritores do mesmo recurso ou operação incompatível com
    /// as declarações do pass).
    InvalidGraph(String),
}

impl std::fmt::Display for VulkanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "vulkan: dimensões inválidas {width}x{height}")
            }
            Self::InvalidView => write!(f, "vulkan: vista inválida (escala/centro)"),
            Self::InvalidBody { index } => write!(f, "vulkan: corpo {index} inválido"),
            Self::TooManyBodies { count } => {
                write!(f, "vulkan: corpos demais ({count} > {MAX_VULKAN_BODIES})")
            }
            Self::InvalidSpirv { stage, detail } => {
                write!(f, "vulkan: SPIR-V {stage} inválido: {detail}")
            }
            Self::ShaderCompile(detail) => write!(f, "vulkan: compilação Slang: {detail}"),
            Self::NoFallbackAdapter(detail) => {
                write!(f, "vulkan: sem adapter fallback (lavapipe): {detail}")
            }
            Self::UnexpectedAdapter(detail) => {
                write!(
                    f,
                    "vulkan: adapter inesperado (esperado lavapipe/llvmpipe): {detail}"
                )
            }
            Self::DeviceRequest(detail) => write!(f, "vulkan: request_device: {detail}"),
            Self::Validation(detail) => write!(f, "vulkan: validação wgpu: {detail}"),
            Self::MapFailed(detail) => write!(f, "vulkan: readback: {detail}"),
            Self::InvalidMesh(detail) => write!(f, "vulkan: malha inválida: {detail}"),
            Self::InvalidGraph(detail) => write!(f, "vulkan: render graph: {detail}"),
        }
    }
}
impl std::error::Error for VulkanError {}

/// Compila as fontes de referência ([`REFERENCE_VERTEX_SLANG`] e
/// [`REFERENCE_FRAGMENT_SLANG`]) para SPIR-V pelo pipeline Slang pinado de
/// `engine-shaders` (`SLANGC`/PATH, identidade conferida), entry `main`,
/// stages `vertex`/`fragment`. Devolve `(vertex_spirv, fragment_spirv)`
/// prontos para [`render_bodies_vulkan`].
///
/// # Errors
/// [`VulkanError::ShaderCompile`] com o diagnóstico `SHADER_*` do pipeline
/// (toolchain ausente/divergente, falha de compilação, timeout).
pub fn compile_reference_shaders(work_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), VulkanError> {
    let vertex = engine_shaders::compile(REFERENCE_VERTEX_SLANG, "main", "vertex", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    let fragment = engine_shaders::compile(REFERENCE_FRAGMENT_SLANG, "main", "fragment", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    Ok((vertex.spirv, fragment.spirv))
}

/// Valida vista e corpos com as mesmas regras do raster CPU, mais os tetos
/// próprios deste backend. Roda antes de tocar em qualquer driver: entrada
/// inválida reprova igual com ou sem lavapipe instalado.
fn validate_input(bodies: &[SnapshotBody], view: &OrthoView) -> Result<(), VulkanError> {
    if view.width == 0
        || view.height == 0
        || view.width > MAX_VULKAN_DIMENSION
        || view.height > MAX_VULKAN_DIMENSION
        || u64::from(view.width) * u64::from(view.height) > MAX_VULKAN_PIXELS
    {
        return Err(VulkanError::InvalidDimensions {
            width: view.width,
            height: view.height,
        });
    }
    if !view.pixels_per_meter.is_finite()
        || view.pixels_per_meter <= 0.0
        || !view.center[0].is_finite()
        || !view.center[1].is_finite()
    {
        return Err(VulkanError::InvalidView);
    }
    if bodies.len() > MAX_VULKAN_BODIES {
        return Err(VulkanError::TooManyBodies {
            count: bodies.len(),
        });
    }
    for (index, body) in bodies.iter().enumerate() {
        let valid = body.position.iter().all(|v| v.is_finite())
            && body.half_extents.iter().all(|v| v.is_finite() && *v >= 0.0);
        if !valid {
            return Err(VulkanError::InvalidBody { index });
        }
    }
    Ok(())
}

fn rgba_f32(rgba: [u8; 4]) -> [f32; 4] {
    [
        f32::from(rgba[0]) / 255.0,
        f32::from(rgba[1]) / 255.0,
        f32::from(rgba[2]) / 255.0,
        f32::from(rgba[3]) / 255.0,
    ]
}

/// Vértices `[x_ndc, y_ndc, r, g, b, a]` dos corpos, na ordem de entrada:
/// dois triângulos por corpo (retângulo AABB no plano XY, `z` ignorado),
/// mesma projeção do raster CPU — `x` para a direita, `y` para cima,
/// escala `pixels_per_meter`, centro do mundo no centro do frame. Função
/// pura: é a fronteira testável sem driver. Pressupõe entrada já validada
/// por [`validate_input`]; NDC fora de `[-1, 1]` é recortado pelo hardware
/// (corpo fora da vista simplesmente não aparece, como no raster CPU).
fn build_vertices(bodies: &[SnapshotBody], view: &OrthoView) -> Vec<[f32; 6]> {
    let scale_x = view.pixels_per_meter * 2.0 / f64::from(view.width);
    let scale_y = view.pixels_per_meter * 2.0 / f64::from(view.height);
    let mut vertices = Vec::with_capacity(bodies.len() * 6);
    for body in bodies {
        let color = rgba_f32(match body.kind {
            SnapshotBodyKind::Dynamic => DYNAMIC_RGBA,
            SnapshotBodyKind::Static => STATIC_RGBA,
        });
        let min_x = ((body.position[0] - body.half_extents[0]) - view.center[0]) * scale_x;
        let max_x = ((body.position[0] + body.half_extents[0]) - view.center[0]) * scale_x;
        let min_y = ((body.position[1] - body.half_extents[1]) - view.center[1]) * scale_y;
        let max_y = ((body.position[1] + body.half_extents[1]) - view.center[1]) * scale_y;
        // Cantos em f32: a conversão é o único arredondamento além do
        // rasterizador; bordas alinhadas a pixel inteiro (cena do gate)
        // caem exatas.
        let corners = [
            (min_x as f32, min_y as f32),
            (max_x as f32, min_y as f32),
            (max_x as f32, max_y as f32),
            (min_x as f32, max_y as f32),
        ];
        for index in [0usize, 1, 2, 0, 2, 3] {
            let (x, y) = corners[index];
            vertices.push([x, y, color[0], color[1], color[2], color[3]]);
        }
    }
    vertices
}

/// Bytes por linha do staging de readback: `width*4` alinhado a 256, como
/// exige `copy_texture_to_buffer` sem `UNRESTRICTED_BYTES_PER_ROW`.
fn padded_bytes_per_row(width: u32) -> u32 {
    let row = width * 4;
    row.div_ceil(256) * 256
}

/// SPIR-V em palavras `u32` (little-endian), com rejeição estruturada de
/// vazio, tamanho não múltiplo de 4 e magic divergente antes de entregar
/// ao wgpu.
fn spirv_words(bytes: &[u8], stage: &'static str) -> Result<Vec<u32>, VulkanError> {
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return Err(VulkanError::InvalidSpirv {
            stage,
            detail: format!("{} bytes (esperado múltiplo de 4, não vazio)", bytes.len()),
        });
    }
    let words: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect();
    if words.first() != Some(&0x0723_0203) {
        return Err(VulkanError::InvalidSpirv {
            stage,
            detail: "magic SPIR-V divergente".to_owned(),
        });
    }
    Ok(words)
}

/// Descrição legível de um [`wgpu::AdapterInfo`] (nome, tipo, backend,
/// driver) — a mesma forma na evidência e no erro de identidade.
fn describe_adapter_info(info: &wgpu::AdapterInfo) -> String {
    format!(
        "{} (tipo {:?}, backend {:?}, driver {} {})",
        info.name, info.device_type, info.backend, info.driver, info.driver_info
    )
}

/// Valida a identidade do adapter efetivo a partir do seu `get_info()`:
/// backend Vulkan, `device_type` CPU (software) e nome/driver/driver_info
/// contendo `lavapipe` ou `llvmpipe` (o Mesa reporta o device como
/// `llvmpipe (LLVM ...)`; o driver Vulkan é o lavapipe). Qualquer
/// divergência é [`VulkanError::UnexpectedAdapter`] nomeando o adapter
/// recebido — `force_fallback_adapter` pede software, mas quem prova é
/// esta conferência, feita antes de `request_device`/renderização.
fn validate_adapter_info(info: &wgpu::AdapterInfo) -> Result<(), VulkanError> {
    let identity = format!("{} {} {}", info.name, info.driver, info.driver_info).to_lowercase();
    let is_lavapipe = identity.contains("lavapipe") || identity.contains("llvmpipe");
    if info.backend == wgpu::Backend::Vulkan
        && info.device_type == wgpu::DeviceType::Cpu
        && is_lavapipe
    {
        Ok(())
    } else {
        Err(VulkanError::UnexpectedAdapter(describe_adapter_info(info)))
    }
}

/// Instância Vulkan + adapter fallback (software) com identidade
/// validada por [`validate_adapter_info`] sobre o `get_info()` do adapter
/// selecionado. A instância volta junto para viver tanto quanto o
/// adapter/device derivados dela.
fn request_fallback_adapter() -> Result<(wgpu::Instance, wgpu::Adapter), VulkanError> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(descriptor);
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: true,
        compatible_surface: None,
        ..Default::default()
    };
    let adapter = pollster::block_on(instance.request_adapter(&options))
        .map_err(|e| VulkanError::NoFallbackAdapter(e.to_string()))?;
    validate_adapter_info(&adapter.get_info())?;
    Ok((instance, adapter))
}

/// Descrição legível do adapter fallback que [`render_bodies_vulkan`]
/// usaria (nome, tipo, backend, driver) — evidência de qual lavapipe
/// produziu um frame, sem renderizar nada.
///
/// # Errors
/// [`VulkanError::NoFallbackAdapter`] se não houver adapter de software;
/// [`VulkanError::UnexpectedAdapter`] se o adapter selecionado não for
/// lavapipe/llvmpipe (mesma validação do caminho de renderização).
pub fn describe_fallback_adapter() -> Result<String, VulkanError> {
    let (_instance, adapter) = request_fallback_adapter()?;
    Ok(describe_adapter_info(&adapter.get_info()))
}

/// Teto de espera do readback: lavapipe renderiza a cena do gate em
/// milissegundos; 30 s é folga para máquina de CI carregada sem travar o
/// job para sempre num driver pendurado.
const READBACK_TIMEOUT: Duration = Duration::from_secs(30);

/// Atributos do vertex buffer: posição `Float32x2` na location 0 e cor
/// `Float32x4` na location 1, casando com [`REFERENCE_VERTEX_SLANG`].
const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 2] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 8,
        shader_location: 1,
    },
];

/// Renderiza os corpos offscreen via Vulkan (adapter fallback/lavapipe) e
/// devolve o frame RGBA8 lido de volta. Mesma projeção, cores, fundo
/// ([`BACKGROUND_RGBA`]) e ordem de pintura (entrada, sem depth) do
/// raster CPU [`crate::rasterize_ortho`]; sem antialiasing (1 sample), a
/// cobertura é a do centro do pixel, como no raster CPU.
///
/// `vertex_spirv`/`fragment_spirv` são SPIR-V binário com entry `main`
/// (ver [`compile_reference_shaders`]); os layouts de vértice/varying são
/// os das fontes de referência.
///
/// Determinismo: mesma entrada + mesmo driver = mesmos bytes. Entre
/// drivers/versões, compare por SSIM (gate visual), não por hash.
///
/// # Errors
/// [`VulkanError`] estruturado em entrada inválida (antes de tocar no
/// driver), SPIR-V inválido, adapter fallback ausente, adapter com
/// identidade divergente de lavapipe/llvmpipe (validado via `get_info()`
/// do adapter efetivo, antes de renderizar), device recusado, validação
/// wgpu ou readback falho; nenhum frame parcial é devolvido.
pub fn render_bodies_vulkan(
    bodies: &[SnapshotBody],
    view: &OrthoView,
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<Rgba8Frame, VulkanError> {
    validate_input(bodies, view)?;
    let vertex_words = spirv_words(vertex_spirv, "vertex")?;
    let fragment_words = spirv_words(fragment_spirv, "fragment")?;
    let vertices = build_vertices(bodies, view);

    let (_instance, adapter) = request_fallback_adapter()?;
    let device_descriptor = wgpu::DeviceDescriptor {
        label: Some("engine-render vulkan lavapipe"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&device_descriptor))
        .map_err(|e| VulkanError::DeviceRequest(e.to_string()))?;

    // Erros do wgpu viram erro estruturado: o handler padrão panica, e
    // error scope de validação captura o resto. O escopo é sempre
    // desempilhado, inclusive nos caminhos de erro internos.
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&captured);
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        if let Ok(mut errors) = sink.lock() {
            errors.push(error.to_string());
        }
    }));
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let result = render_with_device(
        &device,
        &queue,
        view,
        &vertices,
        vertex_words,
        fragment_words,
    );
    let scope_error = pollster::block_on(scope.pop());
    let frame = result?;
    if let Some(error) = scope_error {
        return Err(VulkanError::Validation(error.to_string()));
    }
    if let Ok(errors) = captured.lock() {
        if !errors.is_empty() {
            return Err(VulkanError::Validation(errors.join("; ")));
        }
    }
    Ok(frame)
}

/// Cria o shader module e confere a compilation info: SPIR-V rejeitado
/// pelo Naga/wgpu é [`VulkanError::InvalidSpirv`] com a mensagem, não um
/// pipeline inválido silencioso.
fn shader_module(
    device: &wgpu::Device,
    words: Vec<u32>,
    stage: &'static str,
) -> Result<wgpu::ShaderModule, VulkanError> {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(stage),
        source: wgpu::ShaderSource::SpirV(Cow::Owned(words)),
    });
    let info = pollster::block_on(module.get_compilation_info());
    let errors: Vec<&str> = info
        .messages
        .iter()
        .filter(|message| message.message_type == wgpu::CompilationMessageType::Error)
        .map(|message| message.message.as_str())
        .collect();
    if errors.is_empty() {
        Ok(module)
    } else {
        Err(VulkanError::InvalidSpirv {
            stage,
            detail: errors.join("; "),
        })
    }
}

/// Núcleo com device pronto: pipeline, textura offscreen, draw na ordem de
/// entrada, cópia para staging com padding de 256 e readback mapeado.
fn render_with_device(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    view: &OrthoView,
    vertices: &[[f32; 6]],
    vertex_words: Vec<u32>,
    fragment_words: Vec<u32>,
) -> Result<Rgba8Frame, VulkanError> {
    let vertex_module = shader_module(device, vertex_words, "vertex")?;
    let fragment_module = shader_module(device, fragment_words, "fragment")?;

    let vertex_layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 24,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRIBUTES,
    })];
    let targets = [Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("engine-render vulkan corpos"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &vertex_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &vertex_layouts,
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &fragment_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    });

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("engine-render vulkan frame"),
        size: wgpu::Extent3d {
            width: view.width,
            height: view.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    let vertex_bytes: Vec<u8> = vertices
        .iter()
        .flat_map(|vertex| vertex.iter().flat_map(|value| value.to_le_bytes()))
        .collect();
    let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("engine-render vulkan vertices"),
        // Buffer de tamanho zero é inválido; cena vazia mantém 1 vértice
        // de folga e desenha 0 vértices (só o fundo).
        size: u64::try_from(vertex_bytes.len().max(24)).unwrap_or(u64::MAX),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !vertex_bytes.is_empty() {
        queue.write_buffer(&vertex_buffer, 0, &vertex_bytes);
    }

    let padded_row = padded_bytes_per_row(view.width);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("engine-render vulkan staging"),
        size: u64::from(padded_row) * u64::from(view.height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let background = rgba_f32(BACKGROUND_RGBA);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("engine-render vulkan encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("engine-render vulkan pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &texture_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(background[0]),
                        g: f64::from(background[1]),
                        b: f64::from(background[2]),
                        a: f64::from(background[3]),
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        let vertex_count = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        pass.draw(0..vertex_count, 0..1);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(view.height),
            },
        },
        wgpu::Extent3d {
            width: view.width,
            height: view.height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let (sender, receiver) = std::sync::mpsc::channel();
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(READBACK_TIMEOUT),
        })
        .map_err(|e| VulkanError::MapFailed(format!("poll: {e}")))?;
    receiver
        .recv_timeout(READBACK_TIMEOUT)
        .map_err(|e| VulkanError::MapFailed(format!("map_async sem resposta: {e}")))?
        .map_err(|e| VulkanError::MapFailed(e.to_string()))?;

    let row_bytes = (view.width as usize) * 4;
    let mut pixels = Vec::with_capacity(row_bytes * (view.height as usize));
    {
        let mapped = staging
            .get_mapped_range(..)
            .map_err(|e| VulkanError::MapFailed(e.to_string()))?;
        for row in 0..view.height as usize {
            let start = row * (padded_row as usize);
            let Some(slice) = mapped.get(start..start + row_bytes) else {
                return Err(VulkanError::MapFailed(
                    "range mapeado menor que o frame".to_owned(),
                ));
            };
            pixels.extend_from_slice(slice);
        }
    }
    staging.unmap();
    Ok(Rgba8Frame {
        width: view.width,
        height: view.height,
        pixels,
    })
}

// ---- Fatia 2 da #11: render graph mínimo (Color + Depth) ----

/// Fonte Slang vertex do graph: posição NDC xyz + cor por vértice.
pub const GRAPH_VERTEX_SLANG: &str = "\
struct VSIn { float3 pos : POSITION; float4 color : COLOR; };
struct VSOut { float4 pos : SV_Position; float4 color : COLOR; };
[shader(\"vertex\")]
VSOut main(VSIn input)
{
    VSOut output;
    output.pos = float4(input.pos, 1.0);
    output.color = input.color;
    return output;
}
";

/// Vista perspectiva: câmera `eye` olhando `target`, `up` aproximado,
/// FOV vertical em graus, planos `near`/`far` (0 < near < far).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerspectiveView {
    /// Largura px.
    pub width: u32,
    /// Altura px.
    pub height: u32,
    /// Posição da câmera no mundo.
    pub eye: [f64; 3],
    /// Ponto alvo.
    pub target: [f64; 3],
    /// Direção "para cima" aproximada.
    pub up: [f64; 3],
    /// FOV vertical (graus, 1..179).
    pub fov_y_degrees: f64,
    /// Plano próximo (>0).
    pub near: f64,
    /// Plano distante (>near).
    pub far: f64,
}

/// Recurso do render graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphResource {
    /// Textura de cor RGBA8 (sombreada).
    Color,
    /// Textura de profundidade Depth32Float.
    Depth,
    /// Textura de albedo RGBA8 (cor base sem sombreamento, fatia 3).
    Albedo,
    /// Textura de normais RGBA8 codificadas `(n*0.5+0.5)`, fundo preto
    /// (fatia 3).
    Normal,
    /// Frame RGBA8 do heatmap de profundidade, derivado na CPU do depth
    /// lido de volta — não é textura GPU (fatia 3, ver
    /// [`depth_heatmap_rgba`]).
    Heatmap,
}

/// Operação executável associada à declaração de um pass. O executor
/// despacha por esta operação — nunca por nome nem por posição declarada —
/// e o planner confere que `reads`/`writes` declarados são exatamente os
/// da operação, para declaração e execução não divergirem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphOperation {
    /// Rasteriza as caixas escrevendo Color+Depth com depth test.
    /// Declaração exigida: `reads=[]`, `writes=[Color, Depth]`.
    ColorDepth,
    /// Copia os recursos lidos para staging de readback.
    /// Declaração exigida: `reads=[Color, Depth]`, `writes=[]`.
    Readback,
    /// Rasteriza as caixas num único render pass MRT escrevendo
    /// Color+Albedo+Normal com depth test em Depth (fatia 3).
    /// Declaração exigida: `reads=[]`,
    /// `writes=[Color, Albedo, Normal, Depth]`.
    DebugMrt,
    /// Deriva o heatmap na CPU a partir do Depth lido de volta via
    /// staging (fatia 3). Não é shader nem pass GPU: a cópia do depth e
    /// a paleta rodam na CPU, e é isso que a declaração diz.
    /// Declaração exigida: `reads=[Depth]`, `writes=[Heatmap]`.
    Heatmap,
    /// Copia Color+Albedo+Normal+Depth para staging de readback
    /// (fatia 3). O Heatmap não entra: já é frame CPU produzido pelo
    /// pass [`GraphOperation::Heatmap`], não há textura para copiar.
    /// Declaração exigida: `reads=[Color, Albedo, Normal, Depth]`,
    /// `writes=[]`.
    DebugReadback,
}

/// Pass declarado do graph: operação executável mais recursos lidos/
/// escritos; dependência é derivada (quem lê depende de quem escreveu).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphPass {
    /// Nome do pass (rótulo/diagnóstico; não decide execução).
    pub name: &'static str,
    /// Operação que o executor roda para este pass.
    pub operation: GraphOperation,
    /// Recursos lidos.
    pub reads: &'static [GraphResource],
    /// Recursos escritos.
    pub writes: &'static [GraphResource],
}

/// Graph padrão da fatia 2: pass `color_depth` escreve Color+Depth com
/// depth test; pass `readback` lê Color+Depth (dependência explícita dos
/// dois recursos que copia para staging).
#[must_use]
pub fn default_render_graph() -> [GraphPass; 2] {
    [
        GraphPass {
            name: "color_depth",
            operation: GraphOperation::ColorDepth,
            reads: &[],
            writes: &[GraphResource::Color, GraphResource::Depth],
        },
        GraphPass {
            name: "readback",
            operation: GraphOperation::Readback,
            reads: &[GraphResource::Color, GraphResource::Depth],
            writes: &[],
        },
    ]
}

/// Valida o graph e devolve ordem topológica de execução (índices).
/// Reprova: nome duplicado/vazio, recurso repetido em `reads`/`writes` do
/// mesmo pass, **múltiplos escritores do mesmo recurso** (política
/// single-writer desta fatia: cada recurso tem no máximo um pass escritor;
/// escrita sequencial/composição é fatia futura), leitura sem escritor e
/// ciclo de dependências. Determinístico (desempate por índice).
///
/// # Errors
/// [`VulkanError::InvalidGraph`] nomeando o problema.
pub fn validate_render_graph(passes: &[GraphPass]) -> Result<Vec<usize>, VulkanError> {
    if passes.is_empty() {
        return Err(VulkanError::InvalidGraph("graph vazio".to_owned()));
    }
    for (i, pass) in passes.iter().enumerate() {
        if pass.name.is_empty() || passes[..i].iter().any(|p| p.name == pass.name) {
            return Err(VulkanError::InvalidGraph(format!(
                "nome de pass vazio/duplicado: {:?}",
                pass.name
            )));
        }
        for (kind, resources) in [("reads", pass.reads), ("writes", pass.writes)] {
            for (j, resource) in resources.iter().enumerate() {
                if resources[..j].contains(resource) {
                    return Err(VulkanError::InvalidGraph(format!(
                        "pass {} repete {resource:?} em {kind}",
                        pass.name
                    )));
                }
            }
        }
    }
    // Single-writer por recurso: sem isto, "quem lê depende de quem
    // escreveu" é ambíguo e a ordem entre escritores decidiria o frame
    // sem declaração que a justifique.
    for resource in [
        GraphResource::Color,
        GraphResource::Depth,
        GraphResource::Albedo,
        GraphResource::Normal,
        GraphResource::Heatmap,
    ] {
        let writers: Vec<&str> = passes
            .iter()
            .filter(|pass| pass.writes.contains(&resource))
            .map(|pass| pass.name)
            .collect();
        if writers.len() > 1 {
            return Err(VulkanError::InvalidGraph(format!(
                "recurso {resource:?} com múltiplos escritores ({}) — política single-writer desta fatia",
                writers.join(", ")
            )));
        }
    }
    for (i, pass) in passes.iter().enumerate() {
        for resource in pass.reads {
            let written = passes
                .iter()
                .enumerate()
                .any(|(j, p)| j != i && p.writes.contains(resource));
            if !written {
                return Err(VulkanError::InvalidGraph(format!(
                    "pass {} lê {resource:?} sem escritor",
                    pass.name
                )));
            }
        }
    }
    // Kahn determinístico.
    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); passes.len()];
    for (i, pass) in passes.iter().enumerate() {
        for resource in pass.reads {
            for (j, writer) in passes.iter().enumerate() {
                if j != i && writer.writes.contains(resource) && !deps[i].contains(&j) {
                    deps[i].push(j);
                }
            }
        }
    }
    let mut order = Vec::with_capacity(passes.len());
    let mut done = vec![false; passes.len()];
    while order.len() < passes.len() {
        let next = (0..passes.len()).find(|&i| !done[i] && deps[i].iter().all(|&d| done[d]));
        match next {
            Some(i) => {
                done[i] = true;
                order.push(i);
            }
            None => {
                return Err(VulkanError::InvalidGraph(
                    "ciclo de dependências entre passes".to_owned(),
                ))
            }
        }
    }
    Ok(order)
}

/// Conjunto de recursos declarado é exatamente o esperado (ordem livre;
/// duplicados já foram reprovados pelo validador).
fn resources_match(actual: &[GraphResource], expected: &[GraphResource]) -> bool {
    actual.len() == expected.len() && expected.iter().all(|r| actual.contains(r))
}

/// Plano de execução do graph nesta fatia: passes **na ordem topológica
/// devolvida por [`validate_render_graph`]** (a ordem declarada não
/// executa nada), conferindo que há exatamente um pass de cada operação
/// suportada e que `reads`/`writes` de cada pass são os da sua operação.
/// É este plano — não uma pipeline hardcoded — que o executor consome.
///
/// # Errors
/// [`VulkanError::InvalidGraph`] do validador ou de operação/contagem/
/// declaração incompatível com o executor desta fatia.
fn plan_graph_execution(passes: &[GraphPass]) -> Result<Vec<GraphPass>, VulkanError> {
    let order = validate_render_graph(passes)?;
    // Operações de debug (fatia 3) têm executor próprio
    // (`plan_debug_graph_execution`); aqui são declaração incompatível,
    // nunca ignoradas em silêncio.
    for pass in passes {
        if matches!(
            pass.operation,
            GraphOperation::DebugMrt | GraphOperation::Heatmap | GraphOperation::DebugReadback
        ) {
            return Err(VulkanError::InvalidGraph(format!(
                "pass {} operação {:?} é do graph de debug, não do executor Color+Depth",
                pass.name, pass.operation
            )));
        }
    }
    for operation in [GraphOperation::ColorDepth, GraphOperation::Readback] {
        let count = passes.iter().filter(|p| p.operation == operation).count();
        if count != 1 {
            return Err(VulkanError::InvalidGraph(format!(
                "executor desta fatia exige exatamente um pass {operation:?}, graph declara {count}"
            )));
        }
    }
    for pass in passes {
        // Operações de debug já foram rejeitadas acima; `None` aqui é só
        // a forma sem panic de dizer o mesmo.
        let expected: Option<(&[GraphResource], &[GraphResource])> = match pass.operation {
            GraphOperation::ColorDepth => {
                Some((&[], &[GraphResource::Color, GraphResource::Depth]))
            }
            GraphOperation::Readback => Some((&[GraphResource::Color, GraphResource::Depth], &[])),
            GraphOperation::DebugMrt | GraphOperation::Heatmap | GraphOperation::DebugReadback => {
                None
            }
        };
        let Some((reads, writes)) = expected else {
            return Err(VulkanError::InvalidGraph(format!(
                "pass {} operação {:?} é do graph de debug, não do executor Color+Depth",
                pass.name, pass.operation
            )));
        };
        if !resources_match(pass.reads, reads) || !resources_match(pass.writes, writes) {
            return Err(VulkanError::InvalidGraph(format!(
                "pass {} operação {:?} incompatível com reads={:?} writes={:?} declarados",
                pass.name, pass.operation, pass.reads, pass.writes
            )));
        }
    }
    Ok(order.into_iter().map(|i| passes[i].clone()).collect())
}

/// Frames do graph: cor e profundidade visualizada (cinza, perto=claro).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphFrames {
    /// Frame de cor RGBA8.
    pub color: Rgba8Frame,
    /// Frame de profundidade RGBA8 (cinza; fundo preto).
    pub depth: Rgba8Frame,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot(v, v).sqrt();
    if len.is_finite() && len > 0.0 {
        Some([v[0] / len, v[1] / len, v[2] / len])
    } else {
        None
    }
}

/// Base ortonormal da câmera: (right, up, forward).
type CameraBasis = ([f64; 3], [f64; 3], [f64; 3]);

/// Base da câmera ou `None` se degenerada.
fn camera_basis(view: &PerspectiveView) -> Option<CameraBasis> {
    let forward = normalize(sub(view.target, view.eye))?;
    let right = normalize(cross(forward, view.up))?;
    let up = cross(right, forward);
    Some((right, up, forward))
}

fn validate_perspective(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
) -> Result<CameraBasis, VulkanError> {
    if view.width == 0
        || view.height == 0
        || view.width > MAX_VULKAN_DIMENSION
        || view.height > MAX_VULKAN_DIMENSION
        || u64::from(view.width) * u64::from(view.height) > MAX_VULKAN_PIXELS
    {
        return Err(VulkanError::InvalidDimensions {
            width: view.width,
            height: view.height,
        });
    }
    let finite = view
        .eye
        .iter()
        .chain(&view.target)
        .chain(&view.up)
        .all(|v| v.is_finite())
        && view.fov_y_degrees.is_finite()
        && view.near.is_finite()
        && view.far.is_finite();
    if !finite
        || !(1.0..179.0).contains(&view.fov_y_degrees)
        || view.near <= 0.0
        || view.far <= view.near
    {
        return Err(VulkanError::InvalidView);
    }
    let basis = camera_basis(view).ok_or(VulkanError::InvalidView)?;
    if bodies.len() > MAX_VULKAN_BODIES {
        return Err(VulkanError::TooManyBodies {
            count: bodies.len(),
        });
    }
    for (index, body) in bodies.iter().enumerate() {
        let valid = body.position.iter().all(|v| v.is_finite())
            && body.half_extents.iter().all(|v| v.is_finite() && *v >= 0.0);
        if !valid {
            return Err(VulkanError::InvalidBody { index });
        }
        // Todos os cantos à frente do plano near: sem clipping de
        // triângulo nesta fatia, corpo cruzando a câmera é erro explícito.
        for corner in box_corners(body) {
            let rel = sub(corner, view.eye);
            if dot(rel, basis.2) <= view.near {
                return Err(VulkanError::InvalidBody { index });
            }
        }
    }
    Ok(basis)
}

fn box_corners(body: &SnapshotBody) -> [[f64; 3]; 8] {
    let (p, h) = (body.position, body.half_extents);
    [
        [p[0] - h[0], p[1] - h[1], p[2] - h[2]],
        [p[0] + h[0], p[1] - h[1], p[2] - h[2]],
        [p[0] + h[0], p[1] + h[1], p[2] - h[2]],
        [p[0] - h[0], p[1] + h[1], p[2] - h[2]],
        [p[0] - h[0], p[1] - h[1], p[2] + h[2]],
        [p[0] + h[0], p[1] - h[1], p[2] + h[2]],
        [p[0] + h[0], p[1] + h[1], p[2] + h[2]],
        [p[0] - h[0], p[1] + h[1], p[2] + h[2]],
    ]
}

/// Faces da caixa (cantos, sombreamento fixo por face, normal de face em
/// espaço de mundo — caixas são AABB, a normal é o eixo da face).
const BOX_FACES: [([usize; 4], f32, [f32; 3]); 6] = [
    ([4, 5, 6, 7], 1.0, [0.0, 0.0, 1.0]),   // +z
    ([1, 0, 3, 2], 0.55, [0.0, 0.0, -1.0]), // -z
    ([5, 1, 2, 6], 0.8, [1.0, 0.0, 0.0]),   // +x
    ([0, 4, 7, 3], 0.65, [-1.0, 0.0, 0.0]), // -x
    ([7, 6, 2, 3], 0.9, [0.0, 1.0, 0.0]),   // +y
    ([0, 1, 5, 4], 0.45, [0.0, -1.0, 0.0]), // -y
];

/// Projeta ponto do mundo para NDC (divide na CPU; depth NDC Vulkan em
/// [0,1], y invertido p/ framebuffer). Pressupõe ponto à frente do near
/// plane (validado por [`validate_perspective`]).
fn project_point(view: &PerspectiveView, basis: CameraBasis, point: [f64; 3]) -> [f32; 3] {
    let (right, up, forward) = basis;
    let focal = 1.0 / (view.fov_y_degrees.to_radians() / 2.0).tan();
    let aspect = f64::from(view.width) / f64::from(view.height);
    let rel = sub(point, view.eye);
    let x = dot(rel, right);
    let y = dot(rel, up);
    let z = dot(rel, forward);
    let ndc_x = focal * x / (aspect * z);
    let ndc_y = -focal * y / z;
    // z_view em [near,far] -> depth [0,1] (perspectiva padrão).
    let depth = view.far / (view.far - view.near) * (1.0 - view.near / z);
    [ndc_x as f32, ndc_y as f32, depth as f32]
}

/// Vértices NDC xyz + cor das caixas sob perspectiva (divide na CPU;
/// depth NDC Vulkan em [0,1], y invertido p/ framebuffer).
fn build_graph_vertices(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
    basis: CameraBasis,
) -> Vec<[f32; 7]> {
    let mut vertices = Vec::with_capacity(bodies.len() * 36);
    for body in bodies {
        let base = rgba_f32(match body.kind {
            SnapshotBodyKind::Dynamic => DYNAMIC_RGBA,
            SnapshotBodyKind::Static => STATIC_RGBA,
        });
        let corners = box_corners(body);
        for (face, shade, _normal) in BOX_FACES {
            let color = [base[0] * shade, base[1] * shade, base[2] * shade, 1.0];
            for index in [0usize, 1, 2, 0, 2, 3] {
                let p = project_point(view, basis, corners[face[index]]);
                vertices.push([p[0], p[1], p[2], color[0], color[1], color[2], color[3]]);
            }
        }
    }
    vertices
}

/// Compila vertex do graph + fragment de referência pelo Slang pinado.
///
/// # Errors
/// [`VulkanError::ShaderCompile`].
pub fn compile_graph_shaders(work_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), VulkanError> {
    let vertex = engine_shaders::compile(GRAPH_VERTEX_SLANG, "main", "vertex", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    let fragment = engine_shaders::compile(REFERENCE_FRAGMENT_SLANG, "main", "fragment", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    Ok((vertex.spirv, fragment.spirv))
}

/// Executa o render graph padrão ([`default_render_graph`]) offscreen em
/// lavapipe: caixas 3D sob perspectiva com depth test — oclusão
/// independente da ordem de entrada dos corpos.
///
/// # Errors
/// [`VulkanError`] estruturado; nenhum frame parcial.
pub fn render_graph_vulkan(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<GraphFrames, VulkanError> {
    render_graph_vulkan_with_passes(
        bodies,
        view,
        &default_render_graph(),
        vertex_spirv,
        fragment_spirv,
    )
}

/// Como [`render_graph_vulkan`], executando o graph declarado em `passes`:
/// o executor roda os passes **na ordem topológica de
/// [`validate_render_graph`]** (declarar `readback` antes de `color_depth`
/// executa igual), despachando pela [`GraphOperation`] de cada declaração
/// — não há pipeline hardcoded divergente das declarações. Nesta fatia o
/// graph precisa de exatamente um pass `ColorDepth` e um `Readback`, com
/// `reads`/`writes` coerentes com a operação e single-writer por recurso;
/// fora disso é [`VulkanError::InvalidGraph`] antes de tocar no driver.
///
/// # Errors
/// [`VulkanError`] estruturado; nenhum frame parcial.
pub fn render_graph_vulkan_with_passes(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
    passes: &[GraphPass],
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<GraphFrames, VulkanError> {
    let basis = validate_perspective(bodies, view)?;
    let ordered_passes = plan_graph_execution(passes)?;
    let vertex_words = spirv_words(vertex_spirv, "vertex")?;
    let fragment_words = spirv_words(fragment_spirv, "fragment")?;
    let vertices = build_graph_vertices(bodies, view, basis);
    run_with_device(16, |device, queue| {
        render_graph_with_device(
            device,
            queue,
            view,
            &vertices,
            &ordered_passes,
            vertex_words,
            fragment_words,
        )
    })
}

/// Device lavapipe + error scopes, compartilhado pelos caminhos.
/// `sampled_textures` é o número de slots textura+sampler do fragment
/// shader do caminho: o default wgpu/WebGPU é 16 por stage e o PBR
/// por fragmento usa 21 slots (fatia 28 da #187), então o limite é
/// pedido explicitamente ao adapter — adapter abaixo do pedido
/// reprova estruturado ([`VulkanError::DeviceRequest`]), nunca
/// fallback silencioso para menos slots.
fn run_with_device<T>(
    sampled_textures: u32,
    f: impl FnOnce(&wgpu::Device, &wgpu::Queue) -> Result<T, VulkanError>,
) -> Result<T, VulkanError> {
    let (_instance, adapter) = request_fallback_adapter()?;
    let adapter_limits = adapter.limits();
    if adapter_limits.max_sampled_textures_per_shader_stage < sampled_textures
        || adapter_limits.max_samplers_per_shader_stage < sampled_textures
    {
        return Err(VulkanError::DeviceRequest(format!(
            "adapter suporta {}/{} sampled textures/samplers por stage, caminho exige {sampled_textures}",
            adapter_limits.max_sampled_textures_per_shader_stage,
            adapter_limits.max_samplers_per_shader_stage
        )));
    }
    let mut required_limits = wgpu::Limits::default();
    required_limits.max_sampled_textures_per_shader_stage = required_limits
        .max_sampled_textures_per_shader_stage
        .max(sampled_textures);
    required_limits.max_samplers_per_shader_stage = required_limits
        .max_samplers_per_shader_stage
        .max(sampled_textures);
    let device_descriptor = wgpu::DeviceDescriptor {
        label: Some("engine-render vulkan lavapipe"),
        required_features: wgpu::Features::empty(),
        required_limits,
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&device_descriptor))
        .map_err(|e| VulkanError::DeviceRequest(e.to_string()))?;
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&captured);
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        if let Ok(mut errors) = sink.lock() {
            errors.push(error.to_string());
        }
    }));
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let result = f(&device, &queue);
    let scope_error = pollster::block_on(scope.pop());
    let value = result?;
    if let Some(error) = scope_error {
        return Err(VulkanError::Validation(error.to_string()));
    }
    if let Ok(errors) = captured.lock() {
        if !errors.is_empty() {
            return Err(VulkanError::Validation(errors.join("; ")));
        }
    }
    Ok(value)
}

const GRAPH_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 2] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 12,
        shader_location: 1,
    },
];

fn readback_buffer(
    device: &wgpu::Device,
    staging: &wgpu::Buffer,
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
) -> Result<Vec<u8>, VulkanError> {
    let (sender, receiver) = std::sync::mpsc::channel();
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(READBACK_TIMEOUT),
        })
        .map_err(|e| VulkanError::MapFailed(format!("poll: {e}")))?;
    receiver
        .recv_timeout(READBACK_TIMEOUT)
        .map_err(|e| VulkanError::MapFailed(format!("map_async sem resposta: {e}")))?
        .map_err(|e| VulkanError::MapFailed(e.to_string()))?;
    let padded_row = padded_bytes_per_row(width) as usize;
    let row_bytes = width as usize * bytes_per_pixel;
    let mut out = Vec::with_capacity(row_bytes * height as usize);
    {
        let mapped = staging
            .get_mapped_range(..)
            .map_err(|e| VulkanError::MapFailed(e.to_string()))?;
        for row in 0..height as usize {
            let start = row * padded_row;
            let slice = mapped
                .get(start..start + row_bytes)
                .ok_or_else(|| VulkanError::MapFailed("range mapeado menor".to_owned()))?;
            out.extend_from_slice(slice);
        }
    }
    staging.unmap();
    Ok(out)
}

/// Executor do graph: consome `ordered_passes` (plano topológico de
/// [`plan_graph_execution`]) na ordem recebida, despachando cada pass pela
/// operação declarada. Recursos/texturas são criados uma vez; o que roda,
/// e em que ordem, vem só das declarações.
fn render_graph_with_device(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    view: &PerspectiveView,
    vertices: &[[f32; 7]],
    ordered_passes: &[GraphPass],
    vertex_words: Vec<u32>,
    fragment_words: Vec<u32>,
) -> Result<GraphFrames, VulkanError> {
    let vertex_module = shader_module(device, vertex_words, "vertex")?;
    let fragment_module = shader_module(device, fragment_words, "fragment")?;
    let vertex_layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 28,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &GRAPH_VERTEX_ATTRIBUTES,
    })];
    let targets = [Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("engine-render graph color_depth"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &vertex_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &vertex_layouts,
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &fragment_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    });
    let size = wgpu::Extent3d {
        width: view.width,
        height: view.height,
        depth_or_array_layers: 1,
    };
    let color_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("graph color"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("graph depth"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let vertex_bytes: Vec<u8> = vertices
        .iter()
        .flat_map(|v| v.iter().flat_map(|x| x.to_le_bytes()))
        .collect();
    let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("graph vertices"),
        size: u64::try_from(vertex_bytes.len().max(28)).unwrap_or(u64::MAX),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !vertex_bytes.is_empty() {
        queue.write_buffer(&vertex_buffer, 0, &vertex_bytes);
    }
    let padded_row = padded_bytes_per_row(view.width);
    let staging = |label: &'static str| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: u64::from(padded_row) * u64::from(view.height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let color_staging = staging("graph color staging");
    let depth_staging = staging("graph depth staging");
    let background = rgba_f32(BACKGROUND_RGBA);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("graph encoder"),
    });
    for pass_decl in ordered_passes {
        match pass_decl.operation {
            GraphOperation::ColorDepth => {
                // Escreve exatamente os recursos declarados (planner
                // conferiu writes=[Color, Depth]): attachments de cor e
                // depth, draw com depth test.
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(pass_decl.name),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: f64::from(background[0]),
                                g: f64::from(background[1]),
                                b: f64::from(background[2]),
                                a: f64::from(background[3]),
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipeline);
                pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                pass.draw(0..u32::try_from(vertices.len()).unwrap_or(u32::MAX), 0..1);
            }
            GraphOperation::Readback => {
                // Copia exatamente os recursos declarados em `reads`, na
                // ordem declarada (planner conferiu reads=[Color, Depth]).
                for resource in pass_decl.reads {
                    let (texture, buffer, aspect) = match resource {
                        GraphResource::Color => {
                            (&color_texture, &color_staging, wgpu::TextureAspect::All)
                        }
                        GraphResource::Depth => (
                            &depth_texture,
                            &depth_staging,
                            wgpu::TextureAspect::DepthOnly,
                        ),
                        // O planner confere reads=[Color, Depth]; recurso
                        // de debug aqui seria declaração divergente da
                        // execução, então erro estruturado, não cópia
                        // inventada.
                        GraphResource::Albedo | GraphResource::Normal | GraphResource::Heatmap => {
                            return Err(VulkanError::InvalidGraph(format!(
                                "readback Color+Depth não copia {resource:?} (recurso do graph de debug)"
                            )));
                        }
                    };
                    encoder.copy_texture_to_buffer(
                        wgpu::TexelCopyTextureInfo {
                            texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect,
                        },
                        wgpu::TexelCopyBufferInfo {
                            buffer,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(padded_row),
                                rows_per_image: Some(view.height),
                            },
                        },
                        size,
                    );
                }
            }
            // O planner rejeita operações de debug neste executor; se uma
            // chegar aqui, é divergência declaração/execução, não algo a
            // executar em silêncio.
            GraphOperation::DebugMrt | GraphOperation::Heatmap | GraphOperation::DebugReadback => {
                return Err(VulkanError::InvalidGraph(format!(
                    "pass {} operação {:?} é do graph de debug, não do executor Color+Depth",
                    pass_decl.name, pass_decl.operation
                )));
            }
        }
    }
    queue.submit([encoder.finish()]);
    let color_pixels = readback_buffer(device, &color_staging, view.width, view.height, 4)?;
    let depth_bytes = readback_buffer(device, &depth_staging, view.width, view.height, 4)?;
    let mut depth_pixels = Vec::with_capacity(depth_bytes.len());
    for chunk in depth_bytes.as_chunks::<4>().0 {
        let d = f32::from_le_bytes(*chunk).clamp(0.0, 1.0);
        let gray = ((1.0 - d) * 255.0).round() as u8;
        depth_pixels.extend_from_slice(&[gray, gray, gray, 255]);
    }
    Ok(GraphFrames {
        color: Rgba8Frame {
            width: view.width,
            height: view.height,
            pixels: color_pixels,
        },
        depth: Rgba8Frame {
            width: view.width,
            height: view.height,
            pixels: depth_pixels,
        },
    })
}

// ---- Fatia 3 da #11: passes de debug (albedo/normal/depth/heatmap) ----

/// Fonte Slang vertex de debug: posição NDC xyz (location 0), cor
/// sombreada (1), albedo RGB sem sombreamento (2) e normal de face em
/// espaço de mundo (3); varyings `COLOR`/`TEXCOORD0`/`TEXCOORD1`
/// (locations 0/1/2). Compilar com entry `main`, stage `vertex`, pelo
/// pipeline pinado de `engine-shaders` (ver [`compile_debug_shaders`]).
pub const DEBUG_VERTEX_SLANG: &str = "\
struct VSIn { float3 pos : POSITION; float4 color : COLOR; float3 albedo : TEXCOORD0; float3 normal : TEXCOORD1; };
struct VSOut { float4 pos : SV_Position; float4 color : COLOR; float3 albedo : TEXCOORD0; float3 normal : TEXCOORD1; };
[shader(\"vertex\")]
VSOut main(VSIn input)
{
    VSOut output;
    output.pos = float4(input.pos, 1.0);
    output.color = input.color;
    output.albedo = input.albedo;
    output.normal = input.normal;
    return output;
}
";

/// Fonte Slang fragment de debug, MRT com três saídas: `SV_Target0` cor
/// sombreada, `SV_Target1` albedo (alpha 1), `SV_Target2` normal
/// codificada `RGB = n*0.5+0.5` (alpha 1). Compilar com entry `main`,
/// stage `fragment`, pelo pipeline pinado (ver [`compile_debug_shaders`]).
pub const DEBUG_FRAGMENT_SLANG: &str = "\
struct FSIn { float4 color : COLOR; float3 albedo : TEXCOORD0; float3 normal : TEXCOORD1; };
struct FSOut { float4 color : SV_Target0; float4 albedo : SV_Target1; float4 normal : SV_Target2; };
[shader(\"fragment\")]
FSOut main(FSIn input)
{
    FSOut output;
    output.color = input.color;
    output.albedo = float4(input.albedo, 1.0);
    output.normal = float4(input.normal * 0.5 + 0.5, 1.0);
    return output;
}
";

/// Compila os shaders de debug ([`DEBUG_VERTEX_SLANG`]/
/// [`DEBUG_FRAGMENT_SLANG`]) pelo Slang pinado.
///
/// # Errors
/// [`VulkanError::ShaderCompile`].
pub fn compile_debug_shaders(work_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), VulkanError> {
    let vertex = engine_shaders::compile(DEBUG_VERTEX_SLANG, "main", "vertex", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    let fragment = engine_shaders::compile(DEBUG_FRAGMENT_SLANG, "main", "fragment", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    Ok((vertex.spirv, fragment.spirv))
}

/// Graph de debug declarado (fatia 3): `debug_mrt` escreve
/// Color+Albedo+Normal+Depth num único render pass MRT; `heatmap` lê
/// Depth e escreve Heatmap **na CPU** (derivação do depth lido de volta,
/// não pass GPU); `debug_readback` lê Color+Albedo+Normal+Depth e copia
/// para staging. Dependências derivadas das declarações, single-writer
/// por recurso como na fatia 2.
#[must_use]
pub fn debug_render_graph() -> [GraphPass; 3] {
    [
        GraphPass {
            name: "debug_mrt",
            operation: GraphOperation::DebugMrt,
            reads: &[],
            writes: &[
                GraphResource::Color,
                GraphResource::Albedo,
                GraphResource::Normal,
                GraphResource::Depth,
            ],
        },
        GraphPass {
            name: "heatmap",
            operation: GraphOperation::Heatmap,
            reads: &[GraphResource::Depth],
            writes: &[GraphResource::Heatmap],
        },
        GraphPass {
            name: "debug_readback",
            operation: GraphOperation::DebugReadback,
            reads: &[
                GraphResource::Color,
                GraphResource::Albedo,
                GraphResource::Normal,
                GraphResource::Depth,
            ],
            writes: &[],
        },
    ]
}

/// Plano de execução do graph de debug: ordem topológica de
/// [`validate_render_graph`], exatamente um pass de cada operação de
/// debug, `reads`/`writes` coerentes com a operação. Operações da
/// fatia 2 (`ColorDepth`/`Readback`) são incompatíveis aqui — cada
/// executor roda só o graph que declara executar.
///
/// # Errors
/// [`VulkanError::InvalidGraph`] do validador ou de operação/contagem/
/// declaração incompatível.
fn plan_debug_graph_execution(passes: &[GraphPass]) -> Result<Vec<GraphPass>, VulkanError> {
    let order = validate_render_graph(passes)?;
    for pass in passes {
        if matches!(
            pass.operation,
            GraphOperation::ColorDepth | GraphOperation::Readback
        ) {
            return Err(VulkanError::InvalidGraph(format!(
                "pass {} operação {:?} é do executor Color+Depth, não do graph de debug",
                pass.name, pass.operation
            )));
        }
    }
    for operation in [
        GraphOperation::DebugMrt,
        GraphOperation::Heatmap,
        GraphOperation::DebugReadback,
    ] {
        let count = passes.iter().filter(|p| p.operation == operation).count();
        if count != 1 {
            return Err(VulkanError::InvalidGraph(format!(
                "executor de debug exige exatamente um pass {operation:?}, graph declara {count}"
            )));
        }
    }
    for pass in passes {
        let expected: Option<(&[GraphResource], &[GraphResource])> = match pass.operation {
            GraphOperation::DebugMrt => Some((
                &[],
                &[
                    GraphResource::Color,
                    GraphResource::Albedo,
                    GraphResource::Normal,
                    GraphResource::Depth,
                ],
            )),
            GraphOperation::Heatmap => Some((&[GraphResource::Depth], &[GraphResource::Heatmap])),
            GraphOperation::DebugReadback => Some((
                &[
                    GraphResource::Color,
                    GraphResource::Albedo,
                    GraphResource::Normal,
                    GraphResource::Depth,
                ],
                &[],
            )),
            GraphOperation::ColorDepth | GraphOperation::Readback => None,
        };
        let Some((reads, writes)) = expected else {
            return Err(VulkanError::InvalidGraph(format!(
                "pass {} operação {:?} é do executor Color+Depth, não do graph de debug",
                pass.name, pass.operation
            )));
        };
        if !resources_match(pass.reads, reads) || !resources_match(pass.writes, writes) {
            return Err(VulkanError::InvalidGraph(format!(
                "pass {} operação {:?} incompatível com reads={:?} writes={:?} declarados",
                pass.name, pass.operation, pass.reads, pass.writes
            )));
        }
    }
    Ok(order.into_iter().map(|i| passes[i].clone()).collect())
}

/// Vértice de debug: posição NDC, cor sombreada, albedo sem sombreamento
/// e normal de face em espaço de mundo. É a fronteira testável sem
/// driver dos passes de debug (ver [`build_debug_vertices`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebugVertex {
    /// Posição NDC xyz (depth em [0,1]).
    pub position_ndc: [f32; 3],
    /// Cor sombreada RGBA (mesmo sombreamento fixo por face da fatia 2).
    pub color: [f32; 4],
    /// Albedo RGB: cor base do corpo, sem sombreamento.
    pub albedo: [f32; 3],
    /// Normal de face em espaço de mundo (eixo unitário; caixas AABB).
    pub normal: [f32; 3],
}

/// Vértices de debug das caixas sob perspectiva: mesma projeção e
/// sombreamento de [`build_graph_vertices`], mais albedo (cor base) e
/// normal de face por vértice. Valida vista/corpos com as mesmas regras
/// do graph da fatia 2 (corpo cruzando o near plane é
/// [`VulkanError::InvalidBody`], sem clipping nesta fatia).
///
/// # Errors
/// [`VulkanError`] de validação de vista/corpos, antes de qualquer
/// driver.
pub fn build_debug_vertices(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
) -> Result<Vec<DebugVertex>, VulkanError> {
    let basis = validate_perspective(bodies, view)?;
    let mut vertices = Vec::with_capacity(bodies.len() * 36);
    for body in bodies {
        let base = rgba_f32(match body.kind {
            SnapshotBodyKind::Dynamic => DYNAMIC_RGBA,
            SnapshotBodyKind::Static => STATIC_RGBA,
        });
        let corners = box_corners(body);
        for (face, shade, normal) in BOX_FACES {
            let color = [base[0] * shade, base[1] * shade, base[2] * shade, 1.0];
            for index in [0usize, 1, 2, 0, 2, 3] {
                vertices.push(DebugVertex {
                    position_ndc: project_point(view, basis, corners[face[index]]),
                    color,
                    albedo: [base[0], base[1], base[2]],
                    normal,
                });
            }
        }
    }
    Ok(vertices)
}

/// Paleta determinística do heatmap de profundidade: função pura do
/// depth NDC lido de volta, derivada **na CPU** (não é pass GPU).
/// `t = 1 - depth` (perto = quente): azul (t=0) → ciano (0.25) → verde
/// (0.5) → amarelo (0.75) → vermelho (t=1), interpolação linear por
/// canal com arredondamento. Fundo (`depth >= 1.0`, o clear, ou depth
/// não-finito) é preto `[0, 0, 0, 255]`; `depth < 0` satura em vermelho.
#[must_use]
pub fn depth_heatmap_rgba(depth: f32) -> [u8; 4] {
    if !depth.is_finite() || depth >= 1.0 {
        return [0, 0, 0, 255];
    }
    let t = (1.0 - depth).clamp(0.0, 1.0);
    // Paradas da paleta em t crescente (longe/frio -> perto/quente).
    const STOPS: [[f32; 3]; 5] = [
        [0.0, 0.0, 255.0],   // azul
        [0.0, 255.0, 255.0], // ciano
        [0.0, 255.0, 0.0],   // verde
        [255.0, 255.0, 0.0], // amarelo
        [255.0, 0.0, 0.0],   // vermelho
    ];
    let scaled = t * 4.0;
    let segment = (scaled.floor() as usize).min(3);
    let frac = scaled - segment as f32;
    let (from, to) = (STOPS[segment], STOPS[segment + 1]);
    let channel = |i: usize| (from[i] + (to[i] - from[i]) * frac).round() as u8;
    [channel(0), channel(1), channel(2), 255]
}

/// Frames dos passes de debug (fatia 3), todos RGBA8 no tamanho da vista.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugFrames {
    /// Cor sombreada (fundo [`BACKGROUND_RGBA`]).
    pub color: Rgba8Frame,
    /// Albedo sem sombreamento (fundo [`BACKGROUND_RGBA`], como a cor).
    pub albedo: Rgba8Frame,
    /// Normal codificada `RGB=(n*0.5+0.5)*255` em espaço de mundo
    /// (fundo preto `[0,0,0,255]`).
    pub normal: Rgba8Frame,
    /// Profundidade visualizada em cinza, perto claro (fundo preto) —
    /// mesma conversão do frame de depth da fatia 2.
    pub depth: Rgba8Frame,
    /// Heatmap de profundidade ([`depth_heatmap_rgba`]): perto vermelho,
    /// longe azul, fundo preto. Derivado na CPU do depth lido de volta.
    pub heatmap: Rgba8Frame,
}

/// Executa o graph de debug padrão ([`debug_render_graph`]) offscreen em
/// lavapipe: MRT color/albedo/normal + depth num único render pass e
/// heatmap derivado na CPU do depth.
///
/// # Errors
/// [`VulkanError`] estruturado; nenhum frame parcial.
pub fn render_debug_graph_vulkan(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<DebugFrames, VulkanError> {
    render_debug_graph_vulkan_with_passes(
        bodies,
        view,
        &debug_render_graph(),
        vertex_spirv,
        fragment_spirv,
    )
}

/// Como [`render_debug_graph_vulkan`], executando o graph declarado em
/// `passes` na ordem topológica do planner (declarar fora de ordem
/// executa igual), despachando pela [`GraphOperation`] de cada pass. O
/// graph precisa de exatamente um `DebugMrt`, um `Heatmap` e um
/// `DebugReadback`, com declarações coerentes e single-writer por
/// recurso; fora disso é [`VulkanError::InvalidGraph`] antes de tocar no
/// driver. O pass `Heatmap` copia o Depth para staging, lê de volta e
/// aplica [`depth_heatmap_rgba`] na CPU — não há shader de heatmap.
///
/// # Errors
/// [`VulkanError`] estruturado; nenhum frame parcial.
pub fn render_debug_graph_vulkan_with_passes(
    bodies: &[SnapshotBody],
    view: &PerspectiveView,
    passes: &[GraphPass],
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<DebugFrames, VulkanError> {
    let vertices = build_debug_vertices(bodies, view)?;
    let ordered_passes = plan_debug_graph_execution(passes)?;
    let vertex_words = spirv_words(vertex_spirv, "vertex")?;
    let fragment_words = spirv_words(fragment_spirv, "fragment")?;
    run_with_device(16, |device, queue| {
        render_debug_graph_with_device(
            device,
            queue,
            view,
            &vertices,
            &ordered_passes,
            vertex_words,
            fragment_words,
        )
    })
}

const DEBUG_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 4] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 12,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 28,
        shader_location: 2,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 40,
        shader_location: 3,
    },
];

/// Executor do graph de debug: consome `ordered_passes` na ordem do
/// planner, um submit por pass. `DebugMrt` é o único render pass (MRT
/// 3 targets + depth); `Heatmap` lê o Depth de volta e deriva na CPU;
/// `DebugReadback` copia as quatro texturas para staging.
fn render_debug_graph_with_device(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    view: &PerspectiveView,
    vertices: &[DebugVertex],
    ordered_passes: &[GraphPass],
    vertex_words: Vec<u32>,
    fragment_words: Vec<u32>,
) -> Result<DebugFrames, VulkanError> {
    let vertex_module = shader_module(device, vertex_words, "vertex")?;
    let fragment_module = shader_module(device, fragment_words, "fragment")?;
    let vertex_layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 52,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &DEBUG_VERTEX_ATTRIBUTES,
    })];
    let target = Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let targets = [target.clone(), target.clone(), target];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("engine-render debug mrt"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &vertex_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &vertex_layouts,
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &fragment_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    });
    let size = wgpu::Extent3d {
        width: view.width,
        height: view.height,
        depth_or_array_layers: 1,
    };
    let make_texture = |label: &'static str, format: wgpu::TextureFormat| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let color_texture = make_texture("debug color", wgpu::TextureFormat::Rgba8Unorm);
    let albedo_texture = make_texture("debug albedo", wgpu::TextureFormat::Rgba8Unorm);
    let normal_texture = make_texture("debug normal", wgpu::TextureFormat::Rgba8Unorm);
    let depth_texture = make_texture("debug depth", wgpu::TextureFormat::Depth32Float);
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let albedo_view = albedo_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let normal_view = normal_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut vertex_bytes: Vec<u8> = Vec::with_capacity(vertices.len() * 52);
    for vertex in vertices {
        for value in vertex
            .position_ndc
            .iter()
            .chain(&vertex.color)
            .chain(&vertex.albedo)
            .chain(&vertex.normal)
        {
            vertex_bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("debug vertices"),
        size: u64::try_from(vertex_bytes.len().max(52)).unwrap_or(u64::MAX),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !vertex_bytes.is_empty() {
        queue.write_buffer(&vertex_buffer, 0, &vertex_bytes);
    }

    let padded_row = padded_bytes_per_row(view.width);
    let make_staging = |label: &'static str| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: u64::from(padded_row) * u64::from(view.height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let color_staging = make_staging("debug color staging");
    let albedo_staging = make_staging("debug albedo staging");
    let normal_staging = make_staging("debug normal staging");
    let depth_staging = make_staging("debug depth staging");

    let background = rgba_f32(BACKGROUND_RGBA);
    let clear_background = wgpu::Color {
        r: f64::from(background[0]),
        g: f64::from(background[1]),
        b: f64::from(background[2]),
        a: f64::from(background[3]),
    };
    let clear_black = wgpu::Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    let copy_to_staging = |encoder: &mut wgpu::CommandEncoder,
                           texture: &wgpu::Texture,
                           buffer: &wgpu::Buffer,
                           aspect: wgpu::TextureAspect| {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect,
            },
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(view.height),
                },
            },
            size,
        );
    };
    let frame = |pixels: Vec<u8>| Rgba8Frame {
        width: view.width,
        height: view.height,
        pixels,
    };

    let mut heatmap: Option<Rgba8Frame> = None;
    let mut readback: Option<(Rgba8Frame, Rgba8Frame, Rgba8Frame, Rgba8Frame)> = None;
    for pass_decl in ordered_passes {
        match pass_decl.operation {
            GraphOperation::DebugMrt => {
                // Escreve exatamente os recursos declarados (planner
                // conferiu writes=[Color, Albedo, Normal, Depth]): três
                // attachments MRT + depth, um único draw com depth test.
                // Fundos: color/albedo BACKGROUND, normal preto.
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some(pass_decl.name),
                });
                {
                    fn attachment<'a>(
                        view: &'a wgpu::TextureView,
                        clear: wgpu::Color,
                    ) -> Option<wgpu::RenderPassColorAttachment<'a>> {
                        Some(wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        })
                    }
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some(pass_decl.name),
                        color_attachments: &[
                            attachment(&color_view, clear_background),
                            attachment(&albedo_view, clear_background),
                            attachment(&normal_view, clear_black),
                        ],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                    pass.draw(0..u32::try_from(vertices.len()).unwrap_or(u32::MAX), 0..1);
                }
                queue.submit([encoder.finish()]);
            }
            GraphOperation::Heatmap => {
                // Lê o Depth declarado via staging e deriva o heatmap na
                // CPU (paleta pura de `depth_heatmap_rgba`). Não é pass
                // GPU e não finge ser: o custo é cópia + map + CPU.
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some(pass_decl.name),
                });
                copy_to_staging(
                    &mut encoder,
                    &depth_texture,
                    &depth_staging,
                    wgpu::TextureAspect::DepthOnly,
                );
                queue.submit([encoder.finish()]);
                let depth_bytes =
                    readback_buffer(device, &depth_staging, view.width, view.height, 4)?;
                let mut pixels = Vec::with_capacity(depth_bytes.len());
                for chunk in depth_bytes.as_chunks::<4>().0 {
                    pixels.extend_from_slice(&depth_heatmap_rgba(f32::from_le_bytes(*chunk)));
                }
                heatmap = Some(frame(pixels));
            }
            GraphOperation::DebugReadback => {
                // Copia exatamente os recursos declarados em `reads`
                // (planner conferiu [Color, Albedo, Normal, Depth]).
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some(pass_decl.name),
                });
                for resource in pass_decl.reads {
                    let (texture, buffer, aspect) = match resource {
                        GraphResource::Color => {
                            (&color_texture, &color_staging, wgpu::TextureAspect::All)
                        }
                        GraphResource::Albedo => {
                            (&albedo_texture, &albedo_staging, wgpu::TextureAspect::All)
                        }
                        GraphResource::Normal => {
                            (&normal_texture, &normal_staging, wgpu::TextureAspect::All)
                        }
                        GraphResource::Depth => (
                            &depth_texture,
                            &depth_staging,
                            wgpu::TextureAspect::DepthOnly,
                        ),
                        GraphResource::Heatmap => {
                            return Err(VulkanError::InvalidGraph(
                                "debug_readback não copia Heatmap (frame CPU, sem textura)"
                                    .to_owned(),
                            ));
                        }
                    };
                    copy_to_staging(&mut encoder, texture, buffer, aspect);
                }
                queue.submit([encoder.finish()]);
                let color = frame(readback_buffer(
                    device,
                    &color_staging,
                    view.width,
                    view.height,
                    4,
                )?);
                let albedo = frame(readback_buffer(
                    device,
                    &albedo_staging,
                    view.width,
                    view.height,
                    4,
                )?);
                let normal = frame(readback_buffer(
                    device,
                    &normal_staging,
                    view.width,
                    view.height,
                    4,
                )?);
                let depth_bytes =
                    readback_buffer(device, &depth_staging, view.width, view.height, 4)?;
                let mut depth_pixels = Vec::with_capacity(depth_bytes.len());
                for chunk in depth_bytes.as_chunks::<4>().0 {
                    let d = f32::from_le_bytes(*chunk).clamp(0.0, 1.0);
                    let gray = ((1.0 - d) * 255.0).round() as u8;
                    depth_pixels.extend_from_slice(&[gray, gray, gray, 255]);
                }
                readback = Some((color, albedo, normal, frame(depth_pixels)));
            }
            GraphOperation::ColorDepth | GraphOperation::Readback => {
                return Err(VulkanError::InvalidGraph(format!(
                    "pass {} operação {:?} é do executor Color+Depth, não do graph de debug",
                    pass_decl.name, pass_decl.operation
                )));
            }
        }
    }
    // O planner exige exatamente um pass de cada operação, então os dois
    // produtos existem; ausência seria divergência planner/executor.
    let (Some(heatmap), Some((color, albedo, normal, depth))) = (heatmap, readback) else {
        return Err(VulkanError::InvalidGraph(
            "graph de debug executou sem produzir heatmap/readback".to_owned(),
        ));
    };
    Ok(DebugFrames {
        color,
        albedo,
        normal,
        depth,
        heatmap,
    })
}

// ---- Fatia 17 da #165: malhas glTF no Vulkan lavapipe ----

/// Renderiza malhas glTF importadas offscreen via Vulkan lavapipe
/// (fatia 17 da #165), devolvendo o mesmo [`MeshRender`] do raster CPU
/// (frame + triângulos + warnings).
///
/// A geometria é resolvida pela fronteira compartilhada
/// [`build_mesh_vertices_perspective`]: hierarquia/nós, morph,
/// skinning/animação, culling/clipping near/far, materiais/texturas/
/// normal map amostrados e luzes/sombras CPU entram na cor **por
/// vértice**, interpolada pelo rasterizador Vulkan com depth test
/// `Depth32Float` (`Less`). Opacos/mask escrevem depth; blend (já
/// ordenado de trás para frente na resolução) testa sem escrever.
/// Não é PBR por fragmento em shader e não promete igualdade byte a
/// byte com o frame CPU — mesma entrada no mesmo driver, sim.
///
/// `vertex_spirv`/`fragment_spirv` são os shaders do graph
/// (posição NDC xyz + cor por vértice, ver [`compile_graph_shaders`]).
///
/// # Errors
/// [`VulkanError`] estruturado: dimensões acima dos tetos Vulkan,
/// malha/vista/luz inválida ([`VulkanError::InvalidMesh`], antes do
/// driver), SPIR-V inválido, adapter fallback ausente/divergente,
/// device recusado, validação wgpu ou readback falho. Nenhum frame
/// parcial e nenhum fallback silencioso para CPU/GPU física.
pub fn render_meshes_vulkan(
    draws: &[MeshDraw<'_>],
    view: MeshPerspectiveView,
    lights: &[MeshLight],
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<MeshRender, VulkanError> {
    if view.width == 0
        || view.height == 0
        || view.width > MAX_VULKAN_DIMENSION
        || view.height > MAX_VULKAN_DIMENSION
        || u64::from(view.width) * u64::from(view.height) > MAX_VULKAN_PIXELS
    {
        return Err(VulkanError::InvalidDimensions {
            width: view.width,
            height: view.height,
        });
    }
    let vertex_words = spirv_words(vertex_spirv, "vertex")?;
    let fragment_words = spirv_words(fragment_spirv, "fragment")?;
    let (vertices, warnings, triangles) = build_mesh_vertices_perspective(draws, view, lights)
        .map_err(|e| VulkanError::InvalidMesh(e.to_string()))?;
    let frame = run_with_device(16, |device, queue| {
        render_meshes_with_device(
            device,
            queue,
            view.width,
            view.height,
            &vertices,
            vertex_words,
            fragment_words,
        )
    })?;
    Ok(MeshRender {
        frame,
        triangles_drawn: triangles,
        warnings,
    })
}

/// Executor Vulkan das malhas: um render pass Color+Depth, pipeline
/// opaco (depth write) e pipeline blend (alpha, sem depth write)
/// sobre o mesmo vertex buffer; readback da cor.
fn render_meshes_with_device(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    vertices: &[MeshVertex],
    vertex_words: Vec<u32>,
    fragment_words: Vec<u32>,
) -> Result<Rgba8Frame, VulkanError> {
    let vertex_module = shader_module(device, vertex_words, "vertex")?;
    let fragment_module = shader_module(device, fragment_words, "fragment")?;
    let vertex_layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 28,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &GRAPH_VERTEX_ATTRIBUTES,
    })];
    let pipeline = |label: &'static str, blend: Option<wgpu::BlendState>, depth_write: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: None,
            vertex: wgpu::VertexState {
                module: &vertex_module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &vertex_layouts,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fragment_module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let opaque_pipeline = pipeline("engine-render vulkan malhas opacas", None, true);
    let blend_pipeline = pipeline(
        "engine-render vulkan malhas blend",
        Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            // Straight-alpha "over": Aout = Asrc + Adst * (1 - Asrc).
            // Overwrite (One/Zero) loses destination coverage after a
            // translucent layer, even when the RGB channels are composed.
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        }),
        false,
    );
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = |label: &'static str, format: wgpu::TextureFormat| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let color_texture = texture("malhas color", wgpu::TextureFormat::Rgba8Unorm);
    let depth_texture = texture("malhas depth", wgpu::TextureFormat::Depth32Float);
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let vertex_bytes: Vec<u8> = vertices
        .iter()
        .flat_map(|vertex| {
            vertex
                .position_ndc
                .iter()
                .chain(&vertex.color)
                .flat_map(|value| value.to_le_bytes())
        })
        .collect();
    let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("malhas vertices"),
        size: u64::try_from(vertex_bytes.len().max(28)).unwrap_or(u64::MAX),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !vertex_bytes.is_empty() {
        queue.write_buffer(&vertex_buffer, 0, &vertex_bytes);
    }
    let padded_row = padded_bytes_per_row(width);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("malhas staging"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // A resolução emite opacos/mask primeiro e blend ordenado depois.
    let opaque_count = vertices.iter().take_while(|v| !v.blended).count();
    let background = rgba_f32(BACKGROUND_RGBA);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("malhas encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("malhas pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(background[0]),
                        g: f64::from(background[1]),
                        b: f64::from(background[2]),
                        a: f64::from(background[3]),
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        let total = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        let opaque = u32::try_from(opaque_count).unwrap_or(u32::MAX);
        pass.set_pipeline(&opaque_pipeline);
        pass.draw(0..opaque, 0..1);
        pass.set_pipeline(&blend_pipeline);
        pass.draw(opaque..total, 0..1);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let pixels = readback_buffer(device, &staging, width, height, 4)?;
    Ok(Rgba8Frame {
        width,
        height,
        pixels,
    })
}

// ---- Fatia 18 da #167: PBR por fragmento no Vulkan lavapipe ----

/// Fonte Slang vertex do PBR por fragmento: posição NDC (location 0),
/// posição em espaço de câmera (1), normal (2), tangente+handedness
/// (3) e UV0 (4); varyings nas mesmas locations semânticas.
pub const MESH_PBR_VERTEX_SLANG: &str = r##"struct VSIn { float3 pos : POSITION; float3 cameraPos : TEXCOORD0; float3 normal : NORMAL; float4 tangent : TANGENT; float2 uv : TEXCOORD1; float clipW : TEXCOORD2; };
struct VSOut { float4 pos : SV_Position; float3 cameraPos : TEXCOORD0; float3 normal : NORMAL; float4 tangent : TANGENT; float2 uv : TEXCOORD1; };
[shader("vertex")]
VSOut main(VSIn input)
{
    VSOut output;
    // Reconstrói clip-space com W=distância da câmera. W=1 achatava
    // a perspectiva e fazia UV/posição/normal interpolarem affine.
    output.pos = float4(input.pos * input.clipW, input.clipW);
    output.cameraPos = input.cameraPos;
    output.normal = input.normal;
    output.tangent = input.tangent;
    output.uv = input.uv;
    return output;
}
"##;

/// Fonte Slang fragment do PBR por fragmento (fatia 18 da #167):
/// replica o contrato do `shade` CPU por fragmento — fatores ×
/// texturas por slot (sRGB só baseColor/emissive via formato da
/// textura), normal map, ambiente+emissivo, luzes
/// directional/point/spot com atenuação/cone, GGX simplificado,
/// sombras amostrando o shadow map CPU (storage buffer 256² por
/// camada, leitura por texel), mask com `discard` por fragmento e
/// codificação gama do
/// frame CPU. Bindings num único descriptor set (regra do pipeline
/// Slang): 0 cena, 1 luzes, 2 parâmetros de sombra, 3 shadow maps,
/// 4 material, 5–46 texturas/samplers dos vinte e um slots.
pub const MESH_PBR_FRAGMENT_SLANG: &str = r##"struct SceneParams { float4 counts; };
struct Light {
    float4 positionKind;
    float4 directionRange;
    float4 radianceCosOuter;
    float4 cosInnerShadow;
};
struct Shadow {
    float4 rightBias;
    float4 upPerspective;
    float4 forwardTanHalf;
    float4 originPad;
    float4 minExtent;
};
struct Material {
    float4 baseColor;
    float4 emissiveMetallic;
    float4 roughnessCutoffNormalScaleOcclusion;
    float4 slotFlags;
    float4 modeFlags;
    float4 extensionFlags;
    float4 specularColor;
    float4 slotFlags2;
    float4 clearcoatFlags;
    float4 sheenColor;
    float4 slotFlags3;
    float4 transmissionParams;
    float4 attenuationSigma;
    float4 slotFlags4;
    float4 anisotropyParams;
    float4 iridescenceParams;
    float4 diffuseTransmissionColor;
    float4 slotFlags5;
    float4 sgDiffuse;
    float4 sgSpecularGlossiness;
};
[[vk::binding(0, 0)]] ConstantBuffer<SceneParams> sceneParams;
[[vk::binding(1, 0)]] StructuredBuffer<Light> lights;
[[vk::binding(2, 0)]] StructuredBuffer<Shadow> shadows;
[[vk::binding(3, 0)]] StructuredBuffer<float> shadowMaps;
[[vk::binding(4, 0)]] ConstantBuffer<Material> material;
[[vk::binding(5, 0)]] Texture2D<float4> baseColorTex;
[[vk::binding(6, 0)]] SamplerState baseColorSampler;
[[vk::binding(7, 0)]] Texture2D<float4> metallicRoughnessTex;
[[vk::binding(8, 0)]] SamplerState metallicRoughnessSampler;
[[vk::binding(9, 0)]] Texture2D<float4> normalTex;
[[vk::binding(10, 0)]] SamplerState normalSampler;
[[vk::binding(11, 0)]] Texture2D<float4> occlusionTex;
[[vk::binding(12, 0)]] SamplerState occlusionSampler;
[[vk::binding(13, 0)]] Texture2D<float4> emissiveTex;
[[vk::binding(14, 0)]] SamplerState emissiveSampler;
[[vk::binding(15, 0)]] Texture2D<float4> specularTex;
[[vk::binding(16, 0)]] SamplerState specularSampler;
[[vk::binding(17, 0)]] Texture2D<float4> specularColorTex;
[[vk::binding(18, 0)]] SamplerState specularColorSampler;
[[vk::binding(19, 0)]] Texture2D<float4> clearcoatTex;
[[vk::binding(20, 0)]] SamplerState clearcoatSampler;
[[vk::binding(21, 0)]] Texture2D<float4> clearcoatRoughnessTex;
[[vk::binding(22, 0)]] SamplerState clearcoatRoughnessSampler;
[[vk::binding(23, 0)]] Texture2D<float4> clearcoatNormalTex;
[[vk::binding(24, 0)]] SamplerState clearcoatNormalSampler;
[[vk::binding(25, 0)]] Texture2D<float4> sheenColorTex;
[[vk::binding(26, 0)]] SamplerState sheenColorSampler;
[[vk::binding(27, 0)]] Texture2D<float4> sheenRoughnessTex;
[[vk::binding(28, 0)]] SamplerState sheenRoughnessSampler;
[[vk::binding(29, 0)]] Texture2D<float4> transmissionTex;
[[vk::binding(30, 0)]] SamplerState transmissionSampler;
[[vk::binding(31, 0)]] Texture2D<float4> thicknessTex;
[[vk::binding(32, 0)]] SamplerState thicknessSampler;
[[vk::binding(33, 0)]] Texture2D<float4> anisotropyTex;
[[vk::binding(34, 0)]] SamplerState anisotropySampler;
[[vk::binding(35, 0)]] Texture2D<float4> iridescenceTex;
[[vk::binding(36, 0)]] SamplerState iridescenceSampler;
[[vk::binding(37, 0)]] Texture2D<float4> iridescenceThicknessTex;
[[vk::binding(38, 0)]] SamplerState iridescenceThicknessSampler;
[[vk::binding(39, 0)]] Texture2D<float4> diffuseTransmissionTex;
[[vk::binding(40, 0)]] SamplerState diffuseTransmissionSampler;
[[vk::binding(41, 0)]] Texture2D<float4> diffuseTransmissionColorTex;
[[vk::binding(42, 0)]] SamplerState diffuseTransmissionColorSampler;
[[vk::binding(43, 0)]] Texture2D<float4> diffuseTex;
[[vk::binding(44, 0)]] SamplerState diffuseSampler;
[[vk::binding(45, 0)]] Texture2D<float4> specularGlossinessTex;
[[vk::binding(46, 0)]] SamplerState specularGlossinessSampler;

struct FSIn { float3 cameraPos : TEXCOORD0; float3 normal : NORMAL; float4 tangent : TANGENT; float2 uv : TEXCOORD1; };

bool shadowOccluded(int shadowIndex, float3 fragment)
{
    // The Rust entry point validates every light index and exact layer
    // length before creating GPU buffers; no shader-side silent fallback.
    Shadow shadow = shadows[shadowIndex];
    float3 rel = fragment - shadow.originPad.xyz;
    float t = dot(rel, shadow.forwardTanHalf.xyz);
    float2 uv;
    float depth;
    if (shadow.upPerspective.w > 0.5) {
        if (t <= 1e-9) { return false; }
        uv = float2(dot(rel, shadow.rightBias.xyz), dot(rel, shadow.upPerspective.xyz))
            / (t * shadow.forwardTanHalf.w);
        depth = 1.0 / t;
    } else {
        uv = float2(dot(rel, shadow.rightBias.xyz), dot(rel, shadow.upPerspective.xyz));
        depth = t;
    }
    float2 texel = floor((uv - shadow.minExtent.xy) / shadow.minExtent.zw * 256.0);
    if (texel.x < 0.0 || texel.x >= 256.0 || texel.y < 0.0 || texel.y >= 256.0) {
        return false;
    }
    int linearIndex = shadowIndex * 65536 + int(texel.y) * 256 + int(texel.x);
    float stored = shadowMaps[linearIndex];
    if (shadow.upPerspective.w > 0.5) {
        return stored == stored && abs(stored) <= 3.4028234e38
            && depth < stored - shadow.rightBias.w * stored;
    }
    return stored == stored && abs(stored) <= 3.4028234e38
        && depth > stored + shadow.rightBias.w;
}

[shader("fragment")]
float4 main(FSIn input) : SV_Target
{
    bool useTextures = material.modeFlags.y > 0.5;
    float3 albedo = clamp(material.baseColor.rgb, 0.0, 1.0);
    float alpha = clamp(material.baseColor.a, 0.0, 1.0);
    float metallic = clamp(material.emissiveMetallic.w, 0.0, 1.0);
    float roughness = clamp(material.roughnessCutoffNormalScaleOcclusion.x, 0.0, 1.0);
    float3 emissive = max(material.emissiveMetallic.rgb, 0.0)
        * max(material.extensionFlags.x, 0.0);
    float occlusion = 1.0;
    float specularFactor = clamp(material.extensionFlags.z, 0.0, 1.0);
    float3 specularColor = max(material.specularColor.rgb, 0.0);
    float clearcoat = clamp(material.clearcoatFlags.x, 0.0, 1.0);
    float clearcoatRoughness = clamp(material.clearcoatFlags.y, 0.0, 1.0);
    float3 sheenColor = clamp(material.sheenColor.rgb, 0.0, 1.0);
    float sheenRoughness = clamp(material.sheenColor.w, 0.0, 1.0);
    float transmission = clamp(material.transmissionParams.x, 0.0, 1.0);
    float thickness = max(material.transmissionParams.y, 0.0);
    // transmissionParams.z: dispersion (KHR_materials_dispersion).
    float dispersion = clamp(material.transmissionParams.z, 0.0, 20.0);
    // anisotropyParams: strength, sin(rotation), cos(rotation),
    // iridescenceFactor (sin/cos precomputados no CPU: rotacao
    // finita arbitraria nao vira NaN no f32). iridescenceParams:
    // iridescenceIor, thicknessMinimum, thicknessMaximum, pad.
    float anisotropyStrength = clamp(material.anisotropyParams.x, 0.0, 1.0);
    float2 anisotropyDirection = float2(1.0, 0.0);
    float iridescenceFactor = clamp(material.anisotropyParams.w, 0.0, 1.0);
    float iridescenceThickness = max(material.iridescenceParams.z, 0.0);
    // diffuseTransmissionColor: rgb cor linear, w factor.
    float diffuseTransmission = clamp(material.diffuseTransmissionColor.w, 0.0, 1.0);
    float3 diffuseTransmissionColor = clamp(
        material.diffuseTransmissionColor.rgb, 0.0, 1.0);
    // KHR_materials_pbrSpecularGlossiness, mesma semantica
    // declarada do CPU: extensionFlags.w = workflow SG ativo,
    // difuso = sgDiffuse x diffuseTexture (alpha incluso),
    // F0 = sgSpecularGlossiness.rgb x textura.rgb (sRGB),
    // roughness = 1 - glossiness x textura.a (linear),
    // metallic efetivo 0, F90 = 1. Fallback MR ignorado.
    bool sgActive = material.extensionFlags.w > 0.5;
    float3 sgF0 = clamp(material.sgSpecularGlossiness.rgb, 0.0, 1.0);
    float glossiness = clamp(material.sgSpecularGlossiness.w, 0.0, 1.0);
    if (sgActive) {
        albedo = clamp(material.sgDiffuse.rgb, 0.0, 1.0);
        alpha = clamp(material.sgDiffuse.a, 0.0, 1.0);
        metallic = 0.0;
    }
    if (sgActive && useTextures && material.slotFlags5.z > 0.5) {
        float4 texel = diffuseTex.Sample(diffuseSampler, input.uv);
        albedo *= texel.rgb;
        alpha *= texel.a;
    }
    if (!sgActive && useTextures && material.slotFlags.x > 0.5) {
        float4 texel = baseColorTex.Sample(baseColorSampler, input.uv);
        albedo *= texel.rgb;
        alpha *= texel.a;
    }
    if (material.modeFlags.x > 0.5 && material.modeFlags.x < 1.5
        && alpha < material.roughnessCutoffNormalScaleOcclusion.y) {
        discard;
    }
    if (material.modeFlags.w > 0.5) {
        // KHR_materials_unlit: só base color, sem iluminação.
        float3 encodedUnlit = pow(clamp(albedo, 0.0, 1.0), 1.0 / 2.2);
        float outAlphaUnlit = material.modeFlags.x > 1.5 ? clamp(alpha, 0.0, 1.0) : 1.0;
        return float4(encodedUnlit, outAlphaUnlit);
    }
    if (!sgActive && useTextures && material.slotFlags.y > 0.5) {
        float4 texel = metallicRoughnessTex.Sample(metallicRoughnessSampler, input.uv);
        roughness *= texel.g;
        metallic *= texel.b;
    }
    if (sgActive && useTextures && material.slotFlags5.w > 0.5) {
        // RGB sRGB (formato converte so o RGB), A linear.
        float4 texel = specularGlossinessTex.Sample(
            specularGlossinessSampler, input.uv);
        sgF0 *= texel.rgb;
        glossiness *= texel.a;
    }
    if (useTextures && material.slotFlags.w > 0.5) {
        float4 texel = emissiveTex.Sample(emissiveSampler, input.uv);
        emissive *= texel.rgb;
    }
    if (useTextures && material.slotFlags2.x > 0.5) {
        float4 texel = specularTex.Sample(specularSampler, input.uv);
        specularFactor *= texel.a;
    }
    if (useTextures && material.slotFlags2.y > 0.5) {
        float4 texel = specularColorTex.Sample(specularColorSampler, input.uv);
        specularColor *= texel.rgb;
    }
    if (useTextures && material.slotFlags2.z > 0.5) {
        float4 texel = clearcoatTex.Sample(clearcoatSampler, input.uv);
        clearcoat *= texel.r;
    }
    if (useTextures && material.slotFlags2.w > 0.5) {
        float4 texel = clearcoatRoughnessTex.Sample(clearcoatRoughnessSampler, input.uv);
        clearcoatRoughness *= texel.g;
    }
    if (useTextures && material.slotFlags3.x > 0.5) {
        float4 texel = sheenColorTex.Sample(sheenColorSampler, input.uv);
        sheenColor *= texel.rgb;
    }
    if (useTextures && material.slotFlags3.y > 0.5) {
        float4 texel = sheenRoughnessTex.Sample(sheenRoughnessSampler, input.uv);
        sheenRoughness *= texel.a;
    }
    if (useTextures && material.slotFlags3.z > 0.5) {
        float4 texel = transmissionTex.Sample(transmissionSampler, input.uv);
        transmission *= texel.r;
    }
    if (useTextures && material.slotFlags3.w > 0.5) {
        float4 texel = thicknessTex.Sample(thicknessSampler, input.uv);
        thickness *= texel.g;
    }
    if (useTextures && material.slotFlags4.x > 0.5) {
        float4 texel = anisotropyTex.Sample(anisotropySampler, input.uv);
        anisotropyStrength *= texel.b;
        anisotropyDirection = texel.rg * 2.0 - 1.0;
    }
    if (useTextures && material.slotFlags4.y > 0.5) {
        float4 texel = iridescenceTex.Sample(iridescenceSampler, input.uv);
        iridescenceFactor *= texel.r;
    }
    if (useTextures && material.slotFlags4.z > 0.5) {
        float4 texel = iridescenceThicknessTex.Sample(
            iridescenceThicknessSampler, input.uv);
        float minimum = max(material.iridescenceParams.y, 0.0);
        iridescenceThickness = minimum
            + (iridescenceThickness - minimum) * clamp(texel.g, 0.0, 1.0);
    }
    if (useTextures && material.slotFlags5.x > 0.5) {
        float4 texel = diffuseTransmissionTex.Sample(
            diffuseTransmissionSampler, input.uv);
        diffuseTransmission *= texel.a;
    }
    if (useTextures && material.slotFlags5.y > 0.5) {
        float4 texel = diffuseTransmissionColorTex.Sample(
            diffuseTransmissionColorSampler, input.uv);
        diffuseTransmissionColor *= texel.rgb;
    }
    if (useTextures && material.slotFlags.z > 0.5) {
        // slotFlags.z is occlusion presence; normal presence is modeFlags.z
        float4 texel = occlusionTex.Sample(occlusionSampler, input.uv);
        float strength = clamp(material.roughnessCutoffNormalScaleOcclusion.w, 0.0, 1.0);
        occlusion = 1.0 - strength + strength * texel.r;
    }
    if (sgActive) {
        roughness = 1.0 - glossiness;
    }
    roughness = clamp(roughness, 0.05, 1.0);
    float3 geometricN = normalize(input.normal);
    float3 n = geometricN;
    if (material.modeFlags.z > 0.5) {
        float4 texel = normalTex.Sample(normalSampler, input.uv);
        float scaleFactor = material.roughnessCutoffNormalScaleOcclusion.z;
        float3 tangentSpace = float3(
            (texel.r * 2.0 - 1.0) * scaleFactor,
            (texel.g * 2.0 - 1.0) * scaleFactor,
            texel.b * 2.0 - 1.0);
        float3 tRaw = input.tangent.xyz;
        float3 t = tRaw - n * dot(n, tRaw);
        if (dot(t, t) > 0.0) {
            t = normalize(t);
            float handedness = input.tangent.w < 0.0 ? -1.0 : 1.0;
            float3 b = cross(n, t) * handedness;
            float3 perturbed = t * tangentSpace.x + b * tangentSpace.y + n * tangentSpace.z;
            if (dot(perturbed, perturbed) > 0.0) {
                n = normalize(perturbed);
            }
        }
    }
    float3 clearcoatN = n;
    if (useTextures && material.clearcoatFlags.w > 0.5) {
        float4 texel = clearcoatNormalTex.Sample(clearcoatNormalSampler, input.uv);
        float scaleFactor = material.clearcoatFlags.z;
        float3 tangentSpace = float3(
            (texel.r * 2.0 - 1.0) * scaleFactor,
            (texel.g * 2.0 - 1.0) * scaleFactor,
            texel.b * 2.0 - 1.0);
        float3 tRaw = input.tangent.xyz;
        float3 t = tRaw - geometricN * dot(geometricN, tRaw);
        if (dot(t, t) > 0.0) {
            t = normalize(t);
            float handedness = input.tangent.w < 0.0 ? -1.0 : 1.0;
            float3 b = cross(geometricN, t) * handedness;
            float3 perturbed = t * tangentSpace.x + b * tangentSpace.y
                + geometricN * tangentSpace.z;
            if (dot(perturbed, perturbed) > 0.0) {
                clearcoatN = normalize(perturbed);
            }
        }
    }
    float3 view = normalize(-input.cameraPos);
    float nDotV = max(dot(n, view), 0.0);
    float r2 = roughness * roughness;
    float a2 = r2 * r2;
    // KHR_materials_specular fresnel_mix: base difusa pesada por
    // 1 - max(F_dieletrico), mesma conservacao de energia do CPU.
    float ior = max(material.extensionFlags.y, 0.0);
    // KHR_materials_dispersion, mesma semantica declarada do CPU:
    // IOR por canal [max(nd-delta,1), nd, nd+delta] com
    // delta=(nd-1)*dispersion/40, nd clampado a [1,10] so para a
    // derivacao, efeito so com transmission > 0 e ior > 1; F0 por
    // canal e peso BTDF por canal clamp((ior_canal-1)/(nd-1),0,2).
    // Sem framebuffer de refracao: separacao angular vira
    // redistribuicao de energia entre canais (limite declarado).
    float3 channelIor = float3(ior, ior, ior);
    float3 dispersionWeight = float3(1.0, 1.0, 1.0);
    if (!sgActive && dispersion > 0.0 && transmission > 0.0 && ior > 1.0) {
        float nd = clamp(ior, 1.0, 10.0);
        float halfSpread = (nd - 1.0) * dispersion / 40.0;
        channelIor = float3(max(nd - halfSpread, 1.0), nd,
            nd + halfSpread);
        dispersionWeight = clamp(
            (channelIor - 1.0) / (nd - 1.0), 0.0, 2.0);
    }
    float3 ratio = (channelIor - 1.0) / (channelIor + 1.0);
    float3 dielectricF0 = min(ratio * ratio * specularColor, 1.0)
        * specularFactor;
    // KHR_materials_iridescence: thin-film Fresnel aproximado
    // declarado, mesma semantica do CPU (lambda RGB 650/550/450 nm,
    // fase 4*pi*ior*espessura*cos_t/lambda, cos_t por Snell).
    // Factor 0 = F0 legado exato.
    if (iridescenceFactor > 0.0) {
        // Clamps declarados identicos ao CPU: IOR [1,10], espessura
        // efetiva ate 10000 nm.
        float filmIor = clamp(material.iridescenceParams.x, 1.0, 10.0);
        float filmThickness = min(iridescenceThickness, 10000.0);
        float sin2T = (1.0 - nDotV * nDotV) / (filmIor * filmIor);
        float cosT = sqrt(max(1.0 - sin2T, 0.0));
        float filmRatio = (filmIor - 1.0) / (filmIor + 1.0);
        float filmScale = min(4.0 * filmRatio * filmRatio, 1.0) * specularFactor;
        float3 delta = 4.0 * 3.141592653589793 * filmIor
            * filmThickness * cosT / float3(650.0, 550.0, 450.0);
        float3 filmF0 = 0.5 * (1.0 - cos(delta)) * filmScale;
        dielectricF0 = dielectricF0
            + (filmF0 - dielectricF0) * iridescenceFactor;
    }
    // SG: F0 direto e F90 = 1 (sem ior/specular/iridescence).
    if (sgActive) {
        dielectricF0 = sgF0;
    }
    float f90Dielectric = sgActive ? 1.0 : specularFactor;
    float omv = 1.0 - nDotV;
    float omv2 = omv * omv;
    float omv5 = omv2 * omv2 * omv;
    float3 dielectricFresnel = dielectricF0
        + (f90Dielectric - dielectricF0) * omv5;
    float diffuseWeight = 1.0 - clamp(
        max(dielectricFresnel.x, max(dielectricFresnel.y, dielectricFresnel.z)),
        0.0, 1.0);
    // KHR_materials_clearcoat fresnel_coat, mesma camada do CPU.
    float clearcoatNDotV = max(dot(clearcoatN, view), 0.0);
    float coatOmv = 1.0 - clearcoatNDotV;
    float coatOmv2 = coatOmv * coatOmv;
    // KHR_materials_clearcoat fixa IOR da camada em 1.5: F0 = 0.04,
    // independente do IOR configurado para o dielétrico da camada base.
    float clearcoatFresnel = 0.04 + 0.96 * (coatOmv2 * coatOmv2 * coatOmv);
    float coatWeight = clamp(clearcoat * clearcoatFresnel, 0.0, 1.0);
    float coatR = clamp(clearcoatRoughness, 0.05, 1.0);
    float coatA2 = (coatR * coatR) * (coatR * coatR);
    // KHR_materials_sheen Charlie + albedo-scaling simplificado,
    // mesma semantica declarada do CPU.
    float sheenMax = max(sheenColor.x, max(sheenColor.y, sheenColor.z));
    float sheenScaling = clamp(1.0 - sheenMax * (1.0 - nDotV), 0.0, 1.0);
    float sheenR = clamp(sheenRoughness, 0.05, 1.0);
    float sheenAlphaG = sheenR * sheenR;
    float3 sheenRgb = float3(0.0, 0.0, 0.0);
    float3 coatRgb = float3(0.0, 0.0, 0.0);
    // KHR_materials_transmission/volume, mesma semantica declarada
    // do CPU: difuso substituido, BTDF de tras aproximado e
    // atenuacao Beer-Lambert exp(-thickness * sigma) por canal
    // (sigma precomputado no uniform; espessura zero => 1).
    // KHR_materials_anisotropy: GGX anisotropico, mesma semantica
    // declarada do CPU (alphaT = alpha*(1+strength),
    // alphaB = alpha*(1-0.9*strength); frame tangente geometrico
    // ortogonalizado ou derivado do eixo menos alinhado; direcao
    // da textura rotacionada por anisotropyRotation).
    float anisotropyAlpha = roughness * roughness;
    float alphaT = anisotropyAlpha * (1.0 + anisotropyStrength);
    float alphaB = anisotropyAlpha * (1.0 - 0.9 * anisotropyStrength);
    float3 anisoT0;
    float3 anisoB0;
    float3 tangentRaw = input.tangent.xyz
        - n * dot(n, input.tangent.xyz);
    if (dot(tangentRaw, tangentRaw) > 0.0) {
        anisoT0 = normalize(tangentRaw);
        float handedness = input.tangent.w < 0.0 ? -1.0 : 1.0;
        anisoB0 = cross(n, anisoT0) * handedness;
    } else {
        float3 axis = abs(n.y) < 0.9
            ? float3(0.0, 1.0, 0.0)
            : float3(1.0, 0.0, 0.0);
        anisoT0 = normalize(cross(axis, n));
        anisoB0 = cross(n, anisoT0);
    }
    float dirLen = length(anisotropyDirection);
    float2 anisoDir = dirLen > 1e-6
        ? anisotropyDirection / dirLen
        : float2(1.0, 0.0);
    float sinR = material.anisotropyParams.y;
    float cosR = material.anisotropyParams.z;
    float2 rotated = float2(
        anisoDir.x * cosR - anisoDir.y * sinR,
        anisoDir.x * sinR + anisoDir.y * cosR);
    float3 anisoT = anisoT0 * rotated.x + anisoB0 * rotated.y;
    float3 anisoB = anisoT0 * -rotated.y + anisoB0 * rotated.x;
    float transmittedWeight = transmission * (1.0 - metallic);
    // KHR_materials_diffuse_transmission, mesma semantica declarada
    // do CPU: BTDF Lambertiano de tras tingido so pela
    // diffuseTransmissionColor (sem baseColor); peso
    // factor*(1-metallic)*(1-transmission); atenuacao volumetrica
    // tambem se aplica. Factor 0 = legado exato.
    float diffuseTransmittedWeight = diffuseTransmission
        * (1.0 - metallic) * (1.0 - transmission);
    float3 volumeAttenuation = thickness <= 0.0
        ? float3(1.0, 1.0, 1.0)
        : exp(-min(thickness * material.attenuationSigma.rgb, 100.0));
    float3 rgb = albedo * 0.15 * (1.0 - metallic * 0.5)
        * (1.0 - transmittedWeight)
        * (1.0 - diffuseTransmittedWeight) * occlusion + emissive;
    // Sem `continue` aninhado no loop: a forma com desvios travava o
    // llvmpipe (observado localmente); flags/fatores clampados dão a
    // mesma matemática do `shade` CPU.
    int lightCount = min(int(sceneParams.counts.x), 64);
    for (int i = 0; i < lightCount; i++) {
        Light light = lights[i];
        int shadowIndex = int(light.cosInnerShadow.y);
        bool active = shadowIndex < 0 || !shadowOccluded(shadowIndex, input.cameraPos);
        float kind = light.positionKind.w;
        float3 toLight = -light.directionRange.xyz;
        float attenuation = 1.0;
        if (kind > 0.5) {
            float3 delta = light.positionKind.xyz - input.cameraPos;
            float d2 = dot(delta, delta);
            float d = sqrt(max(d2, 1e-12));
            float3 dir = delta / d;
            attenuation = 1.0 / (1.0 + d2);
            if (d2 <= 0.0) {
                active = false;
            }
            float range = light.directionRange.w;
            if (range > 0.0) {
                float dr = d / range;
                float x = clamp(1.0 - dr * dr, 0.0, 1.0);
                attenuation *= x * x;
            }
            if (kind > 1.5) {
                float cosang = dot(-dir, light.directionRange.xyz);
                float f = clamp(
                    (cosang - light.radianceCosOuter.w)
                        / (light.cosInnerShadow.x - light.radianceCosOuter.w),
                    0.0, 1.0);
                attenuation *= f * f;
            }
            toLight = dir;
        }
        float nDotL = max(dot(n, toLight), 0.0);
        if (active && nDotL > 0.0) {
            float3 halfSum = toLight + view;
            float3 halfVec = dot(halfSum, halfSum) > 0.0
                ? normalize(halfSum)
                : view;
            float nDotH = max(dot(n, halfVec), 0.0);
            float distribution;
            if (anisotropyStrength > 0.0) {
                float tDotH = dot(anisoT, halfVec) / alphaT;
                float bDotH = dot(anisoB, halfVec) / alphaB;
                float denom = tDotH * tDotH + bDotH * bDotH
                    + nDotH * nDotH;
                distribution = 1.0 / (3.141592653589793 * alphaT
                    * alphaB * denom * denom);
            } else {
                float denom = nDotH * nDotH * (a2 - 1.0) + 1.0;
                distribution = a2
                    / (3.141592653589793 * denom * denom);
            }
            float3 f0 = dielectricF0 + (albedo - dielectricF0) * metallic;
            float f90 = f90Dielectric + (1.0 - f90Dielectric) * metallic;
            float3 fresnel = f0 + (f90 - f0) * omv5;
            float3 specular = distribution * fresnel * nDotL
                / (4.0 * max(nDotV, 0.001) + 0.001);
            float3 diffuse = albedo * (1.0 - metallic) * nDotL
                * diffuseWeight * (1.0 - transmission)
                * (1.0 - diffuseTransmission);
            rgb += (diffuse + specular) * light.radianceCosOuter.rgb * attenuation;
        }
        float backDotL = max(dot(-n, toLight), 0.0);
        if (active && transmittedWeight > 0.0 && backDotL > 0.0) {
            rgb += albedo * transmittedWeight * dispersionWeight
                * volumeAttenuation * backDotL * diffuseWeight
                * light.radianceCosOuter.rgb * attenuation;
        }
        if (active && diffuseTransmittedWeight > 0.0 && backDotL > 0.0) {
            rgb += diffuseTransmissionColor * diffuseTransmittedWeight
                * volumeAttenuation * backDotL * diffuseWeight
                * light.radianceCosOuter.rgb * attenuation;
        }
        float coatNDotL = max(dot(clearcoatN, toLight), 0.0);
        if (active && coatWeight > 0.0 && coatNDotL > 0.0) {
            float3 halfSum = toLight + view;
            float3 halfVec = dot(halfSum, halfSum) > 0.0
                ? normalize(halfSum)
                : view;
            float coatNDotH = max(dot(clearcoatN, halfVec), 0.0);
            float denom = coatNDotH * coatNDotH * (coatA2 - 1.0) + 1.0;
            float distribution = coatA2 / (3.141592653589793 * denom * denom);
            float coatSpecular = distribution * coatWeight * coatNDotL
                / (4.0 * max(clearcoatNDotV, 0.001) + 0.001);
            coatRgb += coatSpecular * light.radianceCosOuter.rgb * attenuation;
        }
        if (active && sheenMax > 0.0 && nDotL > 0.0) {
            float3 halfSum = toLight + view;
            float3 halfVec = dot(halfSum, halfSum) > 0.0
                ? normalize(halfSum)
                : view;
            float nDotH = max(dot(n, halfVec), 0.0);
            float sin2h = max(1.0 - nDotH * nDotH, 0.0);
            float invR = 1.0 / sheenAlphaG;
            float distribution = (2.0 + invR) * pow(sin2h, invR * 0.5)
                / (2.0 * 3.141592653589793);
            float visibility = 1.0
                / (4.0 * max(nDotL + nDotV - nDotL * nDotV, 0.001));
            float sheenBrdf = distribution * visibility * nDotL;
            sheenRgb += sheenColor * sheenBrdf
                * light.radianceCosOuter.rgb * attenuation;
        }
    }
    rgb = (rgb * sheenScaling + sheenRgb) * (1.0 - coatWeight) + coatRgb;
    float3 encoded = pow(clamp(rgb, 0.0, 1.0), 1.0 / 2.2);
    float outAlpha = material.modeFlags.x > 1.5 ? clamp(alpha, 0.0, 1.0) : 1.0;
    return float4(encoded, outAlpha);
}
"##;

/// Compila os shaders PBR por fragmento pelo Slang pinado.
///
/// # Errors
/// [`VulkanError::ShaderCompile`].
pub fn compile_mesh_pbr_shaders(work_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), VulkanError> {
    let vertex = engine_shaders::compile(MESH_PBR_VERTEX_SLANG, "main", "vertex", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    let fragment = engine_shaders::compile(MESH_PBR_FRAGMENT_SLANG, "main", "fragment", work_dir)
        .map_err(|e| VulkanError::ShaderCompile(e.to_string()))?;
    Ok((vertex.spirv, fragment.spirv))
}

/// Renderiza malhas glTF com PBR **por fragmento** offscreen via
/// Vulkan lavapipe (fatia 18 da #167), devolvendo o mesmo
/// [`MeshRender`] do raster CPU. A geometria/materiais/luzes/sombras
/// vêm da cena preparada compartilhada
/// ([`build_mesh_pbr_scene_perspective`]); texturas são amostradas no
/// shader com UV interpolado, mask recorta por fragmento e o
/// sombreamento replica o contrato do `shade` CPU. Não promete
/// igualdade byte a byte com o frame CPU — mesma entrada no mesmo
/// driver, sim. O caminho por vértice ([`render_meshes_vulkan`]) e o
/// raster CPU seguem intactos.
///
/// # Errors
/// [`VulkanError`] estruturado: dimensões acima dos tetos Vulkan,
/// malha/vista/luz/textura inválida ([`VulkanError::InvalidMesh`],
/// antes do driver), SPIR-V inválido, adapter fallback
/// ausente/divergente, device recusado, validação wgpu ou readback
/// falho. Nenhum frame parcial e nenhum fallback silencioso.
pub fn render_meshes_vulkan_pbr(
    draws: &[MeshDraw<'_>],
    view: MeshPerspectiveView,
    lights: &[MeshLight],
    vertex_spirv: &[u8],
    fragment_spirv: &[u8],
) -> Result<MeshRender, VulkanError> {
    if view.width == 0
        || view.height == 0
        || view.width > MAX_VULKAN_DIMENSION
        || view.height > MAX_VULKAN_DIMENSION
        || u64::from(view.width) * u64::from(view.height) > MAX_VULKAN_PIXELS
    {
        return Err(VulkanError::InvalidDimensions {
            width: view.width,
            height: view.height,
        });
    }
    let vertex_words = spirv_words(vertex_spirv, "vertex")?;
    let fragment_words = spirv_words(fragment_spirv, "fragment")?;
    let scene = build_mesh_pbr_scene_perspective(draws, view, lights)
        .map_err(|e| VulkanError::InvalidMesh(e.to_string()))?;
    validate_pbr_shadow_inputs(&scene)?;
    let triangles = scene.triangles;
    let warnings = scene.warnings.clone();
    // 21 slots textura+sampler (bindings 5-46) > default wgpu 16.
    let frame = run_with_device(21, |device, queue| {
        render_meshes_pbr_with_device(
            device,
            queue,
            view.width,
            view.height,
            &scene,
            vertex_words,
            fragment_words,
        )
    })?;
    Ok(MeshRender {
        frame,
        triangles_drawn: triangles,
        warnings,
    })
}

const MESH_PBR_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 6] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32,
        offset: 12,
        shader_location: 5,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 16,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 28,
        shader_location: 2,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 40,
        shader_location: 3,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 56,
        shader_location: 4,
    },
];

fn f32_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn gpu_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: u64::try_from(bytes.len().max(16)).unwrap_or(u64::MAX),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !bytes.is_empty() {
        queue.write_buffer(&buffer, 0, bytes);
    }
    buffer
}

fn pbr_sampler(device: &wgpu::Device, sampler: engine_assets::Sampler) -> wgpu::Sampler {
    let filter = |mode: FilterMode| match mode {
        FilterMode::Nearest => wgpu::FilterMode::Nearest,
        FilterMode::Linear => wgpu::FilterMode::Linear,
    };
    let wrap = |mode: WrapMode| match mode {
        WrapMode::Repeat => wgpu::AddressMode::Repeat,
        WrapMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
        WrapMode::MirroredRepeat => wgpu::AddressMode::MirrorRepeat,
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("pbr sampler"),
        address_mode_u: wrap(sampler.wrap_s),
        address_mode_v: wrap(sampler.wrap_t),
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: filter(sampler.mag_filter),
        min_filter: filter(sampler.min_filter),
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

/// Upload de uma textura de slot (ou dummy 1×1 branco no slot ausente,
/// nunca amostrado por causa das flags do material).
fn pbr_texture_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    material: &MeshPbrMaterial,
    slot: usize,
) -> (wgpu::TextureView, wgpu::Sampler) {
    let srgb = material.textures[slot]
        .as_ref()
        .is_some_and(|texture| texture.srgb);
    let format = if srgb {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let dummy = [255u8, 255, 255, 255];
    let (width, height, pixels, sampler) = match &material.textures[slot] {
        Some(texture) => (
            texture.image.width,
            texture.image.height,
            texture.image.pixels.as_slice(),
            texture.sampler,
        ),
        None => (1, 1, dummy.as_slice(), Default::default()),
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pbr slot texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    (
        texture.create_view(&wgpu::TextureViewDescriptor::default()),
        pbr_sampler(device, sampler),
    )
}

/// Buffers de cena do PBR por fragmento (bindings 0–3).
struct PbrSceneBuffers {
    scene_params: wgpu::Buffer,
    lights_buffer: wgpu::Buffer,
    shadows_buffer: wgpu::Buffer,
    shadow_depths_buffer: wgpu::Buffer,
}

fn pbr_scene_buffers(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &MeshPbrScene,
) -> PbrSceneBuffers {
    // Cena: contagens, luzes, parâmetros e depth dos shadow maps.
    let scene_params = gpu_buffer(
        device,
        queue,
        "pbr scene params",
        &f32_bytes(&[
            scene.lights.len() as f32,
            scene.shadows.len() as f32,
            (scene.shadows.len() * 256 * 256) as f32,
            0.0,
        ]),
        wgpu::BufferUsages::UNIFORM,
    );
    let mut light_values: Vec<f32> = Vec::new();
    for light in &scene.lights {
        let kind = match light.kind {
            MeshLightKind::Directional => 0.0,
            MeshLightKind::Point => 1.0,
            MeshLightKind::Spot => 2.0,
        };
        light_values.extend_from_slice(&light.position);
        light_values.push(kind);
        light_values.extend_from_slice(&light.direction);
        light_values.push(light.range.unwrap_or(-1.0));
        light_values.extend_from_slice(&light.radiance);
        light_values.push(light.cos_outer);
        light_values.push(light.cos_inner);
        light_values.push(light.shadow_index.map_or(-1.0, |i| i as f32));
        light_values.extend_from_slice(&[0.0, 0.0]);
    }
    if light_values.is_empty() {
        light_values = vec![0.0; 16];
    }
    let lights_buffer = gpu_buffer(
        device,
        queue,
        "pbr lights",
        &f32_bytes(&light_values),
        wgpu::BufferUsages::STORAGE,
    );
    let mut shadow_values: Vec<f32> = Vec::new();
    for shadow in &scene.shadows {
        shadow_values.extend_from_slice(&shadow.right);
        shadow_values.push(shadow.bias);
        shadow_values.extend_from_slice(&shadow.up);
        shadow_values.push(if shadow.perspective { 1.0 } else { 0.0 });
        shadow_values.extend_from_slice(&shadow.forward);
        shadow_values.push(shadow.tan_half);
        shadow_values.extend_from_slice(&shadow.origin);
        shadow_values.push(0.0);
        shadow_values.extend_from_slice(&shadow.min);
        shadow_values.extend_from_slice(&shadow.extent);
    }
    if shadow_values.is_empty() {
        shadow_values = vec![0.0; 20];
    }
    let shadows_buffer = gpu_buffer(
        device,
        queue,
        "pbr shadow params",
        &f32_bytes(&shadow_values),
        wgpu::BufferUsages::STORAGE,
    );
    // Depth dos shadow maps concatenado por camada (256² f32 cada);
    // storage buffer em vez de texture array porque o frontend SPIR-V
    // do Naga não aceita `Load` em `Texture2DArray<float>` do Slang.
    let mut shadow_depths: Vec<f32> = Vec::new();
    for shadow in &scene.shadows {
        shadow_depths.extend_from_slice(&shadow.depth);
    }
    if shadow_depths.is_empty() {
        shadow_depths = vec![0.0];
    }
    let shadow_depths_buffer = gpu_buffer(
        device,
        queue,
        "pbr shadow depths",
        &f32_bytes(&shadow_depths),
        wgpu::BufferUsages::STORAGE,
    );

    PbrSceneBuffers {
        scene_params,
        lights_buffer,
        shadows_buffer,
        shadow_depths_buffer,
    }
}

fn pbr_bind_layout(device: &wgpu::Device) -> (wgpu::BindGroupLayout, wgpu::PipelineLayout) {
    // Layout único: 0 cena, 1 luzes, 2 sombras, 3 shadow maps,
    // 4 material, 5–46 textura+sampler dos vinte e um slots.
    let uniform_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let storage_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let texture_entry = |binding: u32,
                         sample_type: wgpu::TextureSampleType,
                         view_dimension: wgpu::TextureViewDimension| {
        wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension,
                multisampled: false,
            },
            count: None,
        }
    };
    let sampler_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    };
    let mut layout_entries = vec![
        uniform_entry(0),
        storage_entry(1),
        storage_entry(2),
        storage_entry(3),
        uniform_entry(4),
    ];
    for slot in 0..21u32 {
        layout_entries.push(texture_entry(
            5 + slot * 2,
            wgpu::TextureSampleType::Float { filterable: true },
            wgpu::TextureViewDimension::D2,
        ));
        layout_entries.push(sampler_entry(6 + slot * 2));
    }
    let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("pbr bind layout"),
        entries: &layout_entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pbr pipeline layout"),
        bind_group_layouts: &[Some(&bind_layout)],
        immediate_size: 0,
    });

    (bind_layout, pipeline_layout)
}

/// Uniform do material+batch (fatores, flags de slot e de modo).
fn pbr_material_values(material: &MeshPbrMaterial, batch: &crate::mesh::MeshPbrBatch) -> [f32; 80] {
    // Sigma Beer-Lambert por canal: -ln(attenuationColor) /
    // attenuationDistance; distância infinita ou cor branca => 0,
    // cor zero com distância finita => infinito (shader limita o
    // expoente e espessura zero devolve atenuação 1).
    let sigma = material.attenuation_color.map(|color| {
        let color = color.clamp(0.0, 1.0);
        match material.attenuation_distance {
            None => 0.0,
            Some(distance) => {
                if color >= 1.0 {
                    0.0
                } else if color <= 0.0 {
                    f32::INFINITY
                } else {
                    -color.ln() / distance
                }
            }
        }
    });
    let alpha_mode = match material.alpha_mode {
        AlphaMode::Opaque => 0.0,
        AlphaMode::Mask => 1.0,
        AlphaMode::Blend => 2.0,
    };
    let slot_flag = |slot: usize| {
        if batch.use_textures && material.textures[slot].is_some() {
            1.0
        } else {
            0.0
        }
    };
    // slotFlags: x baseColor, y metallicRoughness, z occlusion,
    // w emissive (normal entra via modeFlags.z = use_normal_map).
    [
        material.base_color_factor[0],
        material.base_color_factor[1],
        material.base_color_factor[2],
        material.base_color_factor[3],
        material.emissive_factor[0],
        material.emissive_factor[1],
        material.emissive_factor[2],
        material.metallic_factor,
        material.roughness_factor,
        material.alpha_cutoff,
        material.normal_scale,
        material.occlusion_strength,
        slot_flag(0),
        slot_flag(1),
        slot_flag(3),
        slot_flag(4),
        alpha_mode,
        if batch.use_textures { 1.0 } else { 0.0 },
        if batch.use_normal_map { 1.0 } else { 0.0 },
        if material.unlit { 1.0 } else { 0.0 },
        material.emissive_strength,
        material.ior,
        material.specular_factor,
        // extensionFlags.w = workflow specular-glossiness ativo.
        if material.specular_glossiness_extension_present {
            1.0
        } else {
            0.0
        },
        material.specular_color_factor[0],
        material.specular_color_factor[1],
        material.specular_color_factor[2],
        0.0,
        slot_flag(5),
        slot_flag(6),
        slot_flag(7),
        slot_flag(8),
        material.clearcoat_factor,
        material.clearcoat_roughness_factor,
        material.clearcoat_normal_scale,
        slot_flag(9),
        material.sheen_color_factor[0],
        material.sheen_color_factor[1],
        material.sheen_color_factor[2],
        material.sheen_roughness_factor,
        slot_flag(10),
        slot_flag(11),
        slot_flag(12),
        slot_flag(13),
        material.transmission_factor,
        material.thickness_factor,
        // transmissionParams.z = dispersion (pad anterior).
        material.dispersion_factor,
        0.0,
        sigma[0],
        sigma[1],
        sigma[2],
        0.0,
        slot_flag(14),
        slot_flag(15),
        slot_flag(16),
        0.0,
        material.anisotropy_strength,
        // sin/cos da rotação pré-computados em f64: rotação finita
        // arbitrária não vira NaN no sin/cos f32 do shader.
        f64::from(material.anisotropy_rotation).sin() as f32,
        f64::from(material.anisotropy_rotation).cos() as f32,
        material.iridescence_factor,
        material.iridescence_ior,
        material.iridescence_thickness_minimum,
        material.iridescence_thickness_maximum,
        0.0,
        material.diffuse_transmission_color_factor[0],
        material.diffuse_transmission_color_factor[1],
        material.diffuse_transmission_color_factor[2],
        material.diffuse_transmission_factor,
        slot_flag(17),
        slot_flag(18),
        slot_flag(19),
        slot_flag(20),
        // sgDiffuse: diffuseFactor RGBA linear do workflow SG.
        material.specular_glossiness_diffuse_factor[0],
        material.specular_glossiness_diffuse_factor[1],
        material.specular_glossiness_diffuse_factor[2],
        material.specular_glossiness_diffuse_factor[3],
        // sgSpecularGlossiness: specularFactor RGB + glossiness.
        material.specular_glossiness_specular_factor[0],
        material.specular_glossiness_specular_factor[1],
        material.specular_glossiness_specular_factor[2],
        material.specular_glossiness_glossiness_factor,
    ]
}

fn pbr_bind_groups(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &MeshPbrScene,
    bind_layout: &wgpu::BindGroupLayout,
    scene_buffers: &PbrSceneBuffers,
    material_textures: &[Vec<(wgpu::TextureView, wgpu::Sampler)>],
) -> (Vec<wgpu::BindGroup>, Vec<wgpu::Buffer>) {
    let mut material_buffers: Vec<wgpu::Buffer> = Vec::new();
    let mut bind_groups: Vec<wgpu::BindGroup> = Vec::new();
    for batch in &scene.batches {
        let material = &scene.materials[batch.material_index];
        let material_values = pbr_material_values(material, batch);
        let material_buffer = gpu_buffer(
            device,
            queue,
            "pbr material",
            &f32_bytes(&material_values),
            wgpu::BufferUsages::UNIFORM,
        );
        let textures = &material_textures[batch.material_index];
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: scene_buffers.scene_params.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: scene_buffers.lights_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: scene_buffers.shadows_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: scene_buffers.shadow_depths_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: material_buffer.as_entire_binding(),
            },
        ];
        for (slot, (view, sampler)) in textures.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 5 + slot as u32 * 2,
                resource: wgpu::BindingResource::TextureView(view),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 6 + slot as u32 * 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            });
        }
        bind_groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr bind group"),
            layout: bind_layout,
            entries: &entries,
        }));
        material_buffers.push(material_buffer);
    }

    (bind_groups, material_buffers)
}

fn pbr_pipelines(
    device: &wgpu::Device,
    pipeline_layout: &wgpu::PipelineLayout,
    vertex_module: &wgpu::ShaderModule,
    fragment_module: &wgpu::ShaderModule,
) -> (wgpu::RenderPipeline, wgpu::RenderPipeline) {
    let vertex_layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &MESH_PBR_VERTEX_ATTRIBUTES,
    })];
    let pipeline = |label: &'static str, blend: Option<wgpu::BlendState>, depth_write: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: vertex_module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &vertex_layouts,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: fragment_module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let opaque_pipeline = pipeline("engine-render vulkan pbr opacas", None, true);
    let blend_pipeline = pipeline(
        "engine-render vulkan pbr blend",
        Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        }),
        false,
    );
    (opaque_pipeline, blend_pipeline)
}

fn pbr_vertex_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &MeshPbrScene,
) -> wgpu::Buffer {
    let mut vertex_values: Vec<f32> = Vec::with_capacity(scene.vertices.len() * 16);
    for vertex in &scene.vertices {
        vertex_values.extend_from_slice(&vertex.position_ndc);
        vertex_values.push(vertex.clip_w);
        vertex_values.extend_from_slice(&vertex.camera_position);
        vertex_values.extend_from_slice(&vertex.normal);
        vertex_values.extend_from_slice(&vertex.tangent);
        vertex_values.extend_from_slice(&vertex.uv);
    }
    gpu_buffer(
        device,
        queue,
        "pbr vertices",
        &f32_bytes(&vertex_values),
        wgpu::BufferUsages::VERTEX,
    )
}

/// Valida a integridade estrutural dos índices e camadas de shadow map
/// antes do upload. O shader não tenta recuperar índices inválidos: a
/// entrada é rejeitada aqui, evitando fallback silencioso para "sem sombra".
fn validate_pbr_shadow_inputs(scene: &MeshPbrScene) -> Result<(), VulkanError> {
    let layer_len = MESH_SHADOW_RESOLUTION
        .checked_mul(MESH_SHADOW_RESOLUTION)
        .ok_or_else(|| VulkanError::InvalidMesh("dimensão de shadow map excedeu usize".into()))?;
    let total_len =
        scene.shadows.len().checked_mul(layer_len).ok_or_else(|| {
            VulkanError::InvalidMesh("buffer de shadow maps excedeu usize".into())
        })?;
    if total_len > i32::MAX as usize {
        return Err(VulkanError::InvalidMesh(
            "buffer de shadow maps excede o índice máximo do shader".into(),
        ));
    }
    for (index, shadow) in scene.shadows.iter().enumerate() {
        if shadow.depth.len() != layer_len {
            return Err(VulkanError::InvalidMesh(format!(
                "shadow map {index} tem {} texels; esperado {layer_len}",
                shadow.depth.len()
            )));
        }
    }
    for (index, light) in scene.lights.iter().enumerate() {
        if let Some(shadow_index) = light.shadow_index {
            if shadow_index >= scene.shadows.len() {
                return Err(VulkanError::InvalidMesh(format!(
                    "luz {index} referencia shadow map {shadow_index}, mas há {} camadas",
                    scene.shadows.len()
                )));
            }
        }
    }
    Ok(())
}

/// Executor Vulkan do PBR por fragmento: um descriptor set (cena +
/// material), bind group por batch, pipelines opaco/blend com o
/// mesmo depth/blend da fatia 17, readback da cor.
fn render_meshes_pbr_with_device(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    scene: &MeshPbrScene,
    vertex_words: Vec<u32>,
    fragment_words: Vec<u32>,
) -> Result<Rgba8Frame, VulkanError> {
    let vertex_module = shader_module(device, vertex_words, "vertex")?;
    let fragment_module = shader_module(device, fragment_words, "fragment")?;
    let scene_buffers = pbr_scene_buffers(device, queue, scene);
    let (bind_layout, pipeline_layout) = pbr_bind_layout(device);

    // Texturas por material (upload uma vez); bind group por batch
    // porque as flags use_textures/use_normal_map são do batch.
    let material_textures: Vec<Vec<(wgpu::TextureView, wgpu::Sampler)>> = scene
        .materials
        .iter()
        .map(|material| {
            (0..21)
                .map(|slot| pbr_texture_view(device, queue, material, slot))
                .collect()
        })
        .collect();
    let (bind_groups, _material_buffers) = pbr_bind_groups(
        device,
        queue,
        scene,
        &bind_layout,
        &scene_buffers,
        &material_textures,
    );
    let (opaque_pipeline, blend_pipeline) =
        pbr_pipelines(device, &pipeline_layout, &vertex_module, &fragment_module);
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = |label: &'static str, format: wgpu::TextureFormat| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let color_texture = texture("pbr color", wgpu::TextureFormat::Rgba8Unorm);
    let depth_texture = texture("pbr depth", wgpu::TextureFormat::Depth32Float);
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let vertex_buffer = pbr_vertex_buffer(device, queue, scene);
    let padded_row = padded_bytes_per_row(width);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pbr staging"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let background = rgba_f32(BACKGROUND_RGBA);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("pbr encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(background[0]),
                        g: f64::from(background[1]),
                        b: f64::from(background[2]),
                        a: f64::from(background[3]),
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        for (batch, bind_group) in scene.batches.iter().zip(&bind_groups) {
            pass.set_pipeline(if batch.blended {
                &blend_pipeline
            } else {
                &opaque_pipeline
            });
            pass.set_bind_group(0, bind_group, &[]);
            let start = u32::try_from(batch.vertex_start).unwrap_or(u32::MAX);
            let end = u32::try_from(batch.vertex_start + batch.vertex_count).unwrap_or(u32::MAX);
            pass.draw(start..end, 0..1);
        }
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let pixels = readback_buffer(device, &staging, width, height, 4)?;
    Ok(Rgba8Frame {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        build_vertices, padded_bytes_per_row, render_bodies_vulkan, spirv_words,
        validate_adapter_info, validate_input, validate_pbr_shadow_inputs, VulkanError,
        MAX_VULKAN_DIMENSION,
    };
    use crate::mesh::{MeshLightKind, MeshPbrLight, MeshPbrScene, MeshPbrShadow};
    use crate::raster::{OrthoView, SnapshotBody, SnapshotBodyKind, DYNAMIC_RGBA, STATIC_RGBA};

    fn view() -> OrthoView {
        OrthoView {
            width: 128,
            height: 96,
            pixels_per_meter: 32.0,
            center: [0.0, 0.5],
        }
    }

    fn ground() -> SnapshotBody {
        SnapshotBody {
            position: [0.0, -0.5, 0.0],
            half_extents: [5.0, 0.5, 0.5],
            kind: SnapshotBodyKind::Static,
        }
    }

    fn crate_body() -> SnapshotBody {
        SnapshotBody {
            position: [1.0, 0.5, 0.0],
            half_extents: [0.5, 0.5, 0.5],
            kind: SnapshotBodyKind::Dynamic,
        }
    }

    #[test]
    fn vertices_project_corners_colors_and_order() {
        let vertices = build_vertices(&[ground(), crate_body()], &view());
        assert_eq!(vertices.len(), 12);
        // Chão primeiro (ordem de entrada = ordem de pintura), cor estática.
        let static_color = [
            f32::from(STATIC_RGBA[0]) / 255.0,
            f32::from(STATIC_RGBA[1]) / 255.0,
            f32::from(STATIC_RGBA[2]) / 255.0,
            1.0,
        ];
        assert_eq!(vertices[0][2..], static_color);
        // Chão: x em [-5,5] estoura a vista (NDC além de ±1, recorte do
        // hardware), y em [-1,0] com centro 0.5 e 32px/m em 96px:
        // min_y = -1.5*64/96 = -1, max_y = -0.5*64/96 = -1/3.
        assert_eq!(vertices[0][1], -1.0);
        assert!((vertices[2][1] - (-1.0 / 3.0)).abs() < 1e-6);
        // Caixa dinâmica depois, cor dinâmica; x em [0.5,1.5]:
        // min_x = 0.5*64/128 = 0.25, max_x = 1.5*64/128 = 0.75.
        let dynamic_color = [
            f32::from(DYNAMIC_RGBA[0]) / 255.0,
            f32::from(DYNAMIC_RGBA[1]) / 255.0,
            f32::from(DYNAMIC_RGBA[2]) / 255.0,
            1.0,
        ];
        assert_eq!(vertices[6][2..], dynamic_color);
        assert_eq!(vertices[6][0], 0.25);
        assert_eq!(vertices[7][0], 0.75);
        // y da caixa em [0,1]: min_y=-1/3, max_y=1/3 (y para cima).
        assert!((vertices[6][1] - (-1.0 / 3.0)).abs() < 1e-6);
        assert!((vertices[8][1] - (1.0 / 3.0)).abs() < 1e-6);
        // Cena vazia: nenhum vértice (só fundo).
        assert!(build_vertices(&[], &view()).is_empty());
    }

    #[test]
    fn input_validation_mirrors_cpu_raster_plus_caps() {
        assert!(validate_input(&[ground(), crate_body()], &view()).is_ok());
        let mut bad = view();
        bad.width = 0;
        assert!(matches!(
            validate_input(&[], &bad),
            Err(VulkanError::InvalidDimensions { .. })
        ));
        bad = view();
        bad.width = MAX_VULKAN_DIMENSION + 1;
        assert!(matches!(
            validate_input(&[], &bad),
            Err(VulkanError::InvalidDimensions { .. })
        ));
        bad = view();
        bad.pixels_per_meter = f64::NAN;
        assert_eq!(validate_input(&[], &bad), Err(VulkanError::InvalidView));
        let mut body = crate_body();
        body.half_extents[1] = -0.5;
        assert_eq!(
            validate_input(&[ground(), body], &view()),
            Err(VulkanError::InvalidBody { index: 1 })
        );
    }

    #[test]
    fn spirv_words_rejects_garbage_before_driver() {
        assert!(matches!(
            spirv_words(&[], "vertex"),
            Err(VulkanError::InvalidSpirv {
                stage: "vertex",
                ..
            })
        ));
        assert!(spirv_words(&[0x03, 0x02, 0x23], "vertex").is_err());
        assert!(spirv_words(&[0, 0, 0, 0], "fragment").is_err());
        assert_eq!(
            spirv_words(&[0x03, 0x02, 0x23, 0x07], "vertex"),
            Ok(vec![0x0723_0203])
        );
        // A rejeição acontece antes de procurar adapter: sem lavapipe na
        // máquina, SPIR-V inválido continua sendo InvalidSpirv.
        let result = render_bodies_vulkan(&[crate_body()], &view(), &[1, 2, 3], &[0; 4]);
        assert!(matches!(
            result,
            Err(VulkanError::InvalidSpirv {
                stage: "vertex",
                ..
            })
        ));
    }

    fn adapter_info(
        name: &str,
        device_type: wgpu::DeviceType,
        backend: wgpu::Backend,
        driver: &str,
        driver_info: &str,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: driver.to_owned(),
            driver_info: driver_info.to_owned(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    fn pbr_shadow_scene(shadow_index: Option<usize>, depth: Vec<f32>) -> MeshPbrScene {
        let lights = vec![MeshPbrLight {
            kind: MeshLightKind::Directional,
            position: [0.0; 3],
            direction: [0.0, 0.0, -1.0],
            radiance: [1.0; 3],
            range: None,
            cos_outer: 1.0,
            cos_inner: 1.0,
            shadow_index,
        }];
        let shadows = if depth.is_empty() {
            Vec::new()
        } else {
            vec![MeshPbrShadow {
                right: [1.0, 0.0, 0.0],
                up: [0.0, 1.0, 0.0],
                forward: [0.0, 0.0, -1.0],
                origin: [0.0; 3],
                min: [0.0; 2],
                extent: [1.0; 2],
                bias: 0.0,
                perspective: false,
                tan_half: 1.0,
                depth,
            }]
        };
        MeshPbrScene {
            vertices: Vec::new(),
            materials: Vec::new(),
            batches: Vec::new(),
            lights,
            shadows,
            warnings: Vec::new(),
            triangles: 0,
        }
    }

    #[test]
    fn pbr_shadow_indices_and_layer_lengths_fail_closed_before_upload() {
        let invalid_index = pbr_shadow_scene(Some(0), Vec::new());
        assert!(matches!(
            validate_pbr_shadow_inputs(&invalid_index),
            Err(VulkanError::InvalidMesh(message)) if message.contains("referencia shadow map")
        ));

        let invalid_layer = pbr_shadow_scene(Some(0), vec![0.0]);
        assert!(matches!(
            validate_pbr_shadow_inputs(&invalid_layer),
            Err(VulkanError::InvalidMesh(message)) if message.contains("texels; esperado")
        ));

        let valid_layer = pbr_shadow_scene(Some(0), vec![0.0; 256 * 256]);
        assert_eq!(validate_pbr_shadow_inputs(&valid_layer), Ok(()));
    }

    #[test]
    fn adapter_identity_requires_vulkan_cpu_lavapipe() {
        // Forma real do Mesa/lavapipe: device llvmpipe, tipo CPU, Vulkan.
        let lavapipe = adapter_info(
            "llvmpipe (LLVM 20.1.2, 256 bits)",
            wgpu::DeviceType::Cpu,
            wgpu::Backend::Vulkan,
            "llvmpipe",
            "Mesa 25.2.8",
        );
        assert_eq!(validate_adapter_info(&lavapipe), Ok(()));
        // Nome lavapipe explícito também passa (driver pode reportar assim).
        let named = adapter_info(
            "lavapipe",
            wgpu::DeviceType::Cpu,
            wgpu::Backend::Vulkan,
            "Mesa",
            "",
        );
        assert_eq!(validate_adapter_info(&named), Ok(()));

        // GPU física, outro backend e software sem identidade lavapipe
        // divergem: erro estruturado nomeando o adapter efetivo.
        for info in [
            adapter_info(
                "NVIDIA GeForce RTX 4070",
                wgpu::DeviceType::DiscreteGpu,
                wgpu::Backend::Vulkan,
                "NVIDIA",
                "",
            ),
            adapter_info(
                "llvmpipe",
                wgpu::DeviceType::Cpu,
                wgpu::Backend::Gl,
                "llvmpipe",
                "Mesa",
            ),
            adapter_info(
                "SwiftShader Device",
                wgpu::DeviceType::Cpu,
                wgpu::Backend::Vulkan,
                "SwiftShader",
                "",
            ),
            adapter_info(
                "llvmpipe",
                wgpu::DeviceType::IntegratedGpu,
                wgpu::Backend::Vulkan,
                "llvmpipe",
                "Mesa",
            ),
        ] {
            let result = validate_adapter_info(&info);
            assert!(
                matches!(&result, Err(VulkanError::UnexpectedAdapter(detail)) if detail.contains(&info.name)),
                "esperado UnexpectedAdapter nomeando {}, veio {result:?}",
                info.name
            );
        }
    }

    #[test]
    fn padded_row_aligns_to_256() {
        assert_eq!(padded_bytes_per_row(128), 512);
        assert_eq!(padded_bytes_per_row(64), 256);
        assert_eq!(padded_bytes_per_row(65), 512);
        assert_eq!(padded_bytes_per_row(1), 256);
        assert_eq!(padded_bytes_per_row(4096), 16384);
    }
    #[test]
    fn graph_validation_orders_and_rejects() {
        use super::{
            default_render_graph, plan_graph_execution, validate_render_graph, GraphOperation,
            GraphPass, GraphResource, VulkanError,
        };
        assert_eq!(
            validate_render_graph(&default_render_graph()),
            Ok(vec![0, 1])
        );
        // Ordem declarada invertida: topológica corrige, e o plano que o
        // executor consome sai na ordem de execução, não na declarada.
        let g = default_render_graph();
        let reversed = [g[1].clone(), g[0].clone()];
        assert_eq!(validate_render_graph(&reversed), Ok(vec![1, 0]));
        let plan = plan_graph_execution(&reversed);
        assert!(
            matches!(&plan, Ok(passes) if passes.iter().map(|p| p.name).collect::<Vec<_>>() == ["color_depth", "readback"]
                && passes[0].operation == GraphOperation::ColorDepth
                && passes[1].operation == GraphOperation::Readback),
            "plano fora da ordem topológica: {plan:?}"
        );
        let orphan = [GraphPass {
            name: "x",
            operation: GraphOperation::Readback,
            reads: &[GraphResource::Depth],
            writes: &[],
        }];
        assert!(validate_render_graph(&orphan).is_err());
        let cycle = [
            GraphPass {
                name: "a",
                operation: GraphOperation::ColorDepth,
                reads: &[GraphResource::Color],
                writes: &[GraphResource::Depth],
            },
            GraphPass {
                name: "b",
                operation: GraphOperation::Readback,
                reads: &[GraphResource::Depth],
                writes: &[GraphResource::Color],
            },
        ];
        assert!(matches!(
            validate_render_graph(&cycle),
            Err(VulkanError::InvalidGraph(detail)) if detail.contains("ciclo")
        ));
        // Declaração incompatível com a operação não executa: readback que
        // declara ler só Depth (mas copiará Color) é InvalidGraph no plano.
        let mut incoherent = default_render_graph();
        incoherent[1].reads = &[GraphResource::Depth];
        assert!(matches!(
            plan_graph_execution(&incoherent),
            Err(VulkanError::InvalidGraph(detail)) if detail.contains("incompatível")
        ));
        // Dois readbacks: single-writer não reprova (não escrevem), mas o
        // executor desta fatia exige exatamente um de cada operação.
        let g = default_render_graph();
        let duplicate_readback = [
            g[0].clone(),
            g[1].clone(),
            GraphPass {
                name: "readback2",
                ..g[1].clone()
            },
        ];
        assert!(validate_render_graph(&duplicate_readback).is_ok());
        assert!(matches!(
            plan_graph_execution(&duplicate_readback),
            Err(VulkanError::InvalidGraph(detail)) if detail.contains("exatamente um")
        ));
    }

    #[test]
    fn graph_single_writer_per_resource() {
        use super::{validate_render_graph, GraphOperation, GraphPass, GraphResource, VulkanError};
        // Dois escritores de Depth (e, simetricamente, de Color) reprovam
        // nomeando recurso, escritores e a política — mesmo com leitor
        // válido e sem ciclo.
        for (resource, only) in [
            (GraphResource::Depth, &[GraphResource::Depth][..]),
            (GraphResource::Color, &[GraphResource::Color][..]),
        ] {
            let graph = [
                GraphPass {
                    name: "writer_a",
                    operation: GraphOperation::ColorDepth,
                    reads: &[],
                    writes: only,
                },
                GraphPass {
                    name: "writer_b",
                    operation: GraphOperation::ColorDepth,
                    reads: &[],
                    writes: only,
                },
                GraphPass {
                    name: "reader",
                    operation: GraphOperation::Readback,
                    reads: only,
                    writes: &[],
                },
            ];
            assert!(
                matches!(
                    validate_render_graph(&graph),
                    Err(VulkanError::InvalidGraph(detail))
                        if detail.contains("single-writer")
                            && detail.contains("writer_a")
                            && detail.contains("writer_b")
                ),
                "múltiplos escritores de {resource:?} não reprovaram"
            );
        }
        // Recurso repetido no mesmo pass também é declaração inválida.
        let repeated = [GraphPass {
            name: "dup",
            operation: GraphOperation::ColorDepth,
            reads: &[],
            writes: &[GraphResource::Depth, GraphResource::Depth],
        }];
        assert!(matches!(
            validate_render_graph(&repeated),
            Err(VulkanError::InvalidGraph(detail)) if detail.contains("repete")
        ));
    }

    #[test]
    fn perspective_projection_and_validation() {
        use super::{build_graph_vertices, validate_perspective, PerspectiveView};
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
        let basis = validate_perspective(&[crate_body()], &view);
        assert!(basis.is_ok());
        let Ok(basis) = basis else {
            return;
        };
        let verts = build_graph_vertices(&[crate_body()], &view, basis);
        assert_eq!(verts.len(), 36);
        assert!(verts.iter().all(|v| (0.0..=1.0).contains(&v[2])));
        // Corpo atrás da câmera reprova antes do driver.
        let mut behind = crate_body();
        behind.position = [0.0, 0.0, 10.0];
        assert!(validate_perspective(&[behind], &view).is_err());
    }

    #[test]
    fn box_crossing_near_plane_is_structured_error() {
        use super::{render_graph_vulkan, validate_perspective, PerspectiveView, VulkanError};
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
        // Caixa cruzando o near plane: cantos da face z=5.3 estão a 0.7 da
        // câmera (à frente do near=0.1), cantos da face z=6.3 estão atrás
        // da câmera. Sem clipping nesta fatia: erro estruturado nomeando o
        // corpo, nunca projeção invertida/clipada em silêncio.
        let crossing = SnapshotBody {
            position: [0.0, 0.0, 5.8],
            half_extents: [0.5, 0.5, 0.5],
            kind: SnapshotBodyKind::Dynamic,
        };
        assert_eq!(
            validate_perspective(&[crossing], &view),
            Err(VulkanError::InvalidBody { index: 0 })
        );
        // Mesmo erro pela API pública, antes de SPIR-V/driver (SPIR-V vazio
        // aqui de propósito: a validação do corpo vem primeiro).
        assert_eq!(
            render_graph_vulkan(&[crossing], &view, &[], &[]),
            Err(VulkanError::InvalidBody { index: 0 })
        );
        // Caixa inteira à frente do near (face próxima a 0.2) passa.
        let just_in_front = SnapshotBody {
            position: [0.0, 0.0, 5.3],
            half_extents: [0.5, 0.5, 0.5],
            kind: SnapshotBodyKind::Dynamic,
        };
        assert!(validate_perspective(&[just_in_front], &view).is_ok());
    }

    #[test]
    fn depth_values_intermediate_distinct_and_coherent() {
        use super::{build_graph_vertices, validate_perspective, PerspectiveView};
        // near/far escolhidos para depth intermediário legível: com
        // near=0.1/far=100 tudo cola em ~1 e o cinza satura perto de 0.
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
        let basis = validate_perspective(&[], &view);
        assert!(basis.is_ok());
        let Ok(basis) = basis else {
            return;
        };
        // Mesma caixa a duas distâncias; face +z (primeira, 6 vértices) é a
        // voltada para a câmera, com depth constante por vértice.
        let front_depth = |center_z: f64| {
            let body = SnapshotBody {
                position: [0.0, 0.0, center_z],
                half_extents: [0.7, 0.7, 0.7],
                kind: SnapshotBodyKind::Dynamic,
            };
            let verts = build_graph_vertices(&[body], &view, basis);
            assert!(verts[..6].iter().all(|v| v[2] == verts[0][2]));
            verts[0][2]
        };
        let near_depth = front_depth(1.0); // face a 6-(1+0.7)=4.3 da câmera
        let far_depth = front_depth(-4.0); // face a 6-(-4+0.7)=9.3
                                           // Coerência com a fórmula perspectiva depth(z) =
                                           // far/(far-near) * (1-near/z), calculada aqui de forma independente.
        let expected = |z: f64| (20.0 / 19.0 * (1.0 - 1.0 / z)) as f32;
        assert!((near_depth - expected(4.3)).abs() < 1e-6, "{near_depth}");
        assert!((far_depth - expected(9.3)).abs() < 1e-6, "{far_depth}");
        // Intermediários e distintos, perto com depth menor (convenção
        // Less/clear=1.0), e o cinza de visualização também distingue.
        assert!(0.0 < near_depth && near_depth < far_depth && far_depth < 1.0);
        let gray = |d: f32| ((1.0 - d) * 255.0).round() as u8;
        assert!(
            0 < gray(far_depth) && gray(far_depth) < gray(near_depth) && gray(near_depth) < 255
        );
    }
}
