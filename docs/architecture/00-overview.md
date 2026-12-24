# Arquitetura Alvo — Visão Geral

## Camadas

1. **Client (Web Mobile-First):** Chat/orquestração dos agentes, revisão assíncrona (PNG/MP4/passes de debug) e player WebRTC opcional.
2. **Control Plane:** API leve, fila de jobs, Git como fonte da verdade, scale-to-zero e budget guard.
3. **Data Plane:**
   - **CPU Build Workers:** schemas, compilação Rust/WASM, Slang, KTX2/BC7 e `.pak`.
   - **GPU Render Workers:** RT Cores, ray/path tracing + denoiser, NVENC + WebRTC opcional.

## Fronteiras Permanentes (Crates)

- `crates/engine-ir`: parser, validador e migrações do IR (sem GPU).
- `crates/engine-core`: ECS, scene graph, ciclo de ticks determinístico.
- `crates/engine-physics`: abstração headless determinística (Rapier3D / Jolt).
- `crates/engine-script`: runtime sandboxed com hot-reload (WASM / Luau / Rhai).
- `crates/engine-assets`: glTF 2.0, KTX2/BC7/ASTC, cache por hash e `.pak`.
- `crates/engine-shaders`: Slang -> SPIR-V/DXIL/MSL e reflexão de bindings.
- `crates/engine-render`: Vulkan RT (`VK_KHR_ray_tracing_pipeline`) + passes de debug + denoiser.
- `crates/engine-audio`: interface de áudio espacial.
- `crates/engine-mcp`: servidor MCP / gRPC.
- `crates/engine-export`: pipeline IR -> binário nativo standalone.
- `crates/engine-stream`: módulo opcional NVENC + WebRTC (fora do runtime final).
- `crates/engine-cli`: entrada headless única (CI, agentes e humanos).
