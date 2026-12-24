# Projeção de Maturidade e Prevenção de Retrabalho

| Dimensão | Necessidade Futura (Escala AAA) | Preparação Desde o Início |
| :--- | :--- | :--- |
| Gráficos / RT | GI, reflexos, denoiser temporal, upscaling, path tracer | Render graph em `engine-render`, Slang e passes de debug desde o início. |
| Assets | LODs, animação esquelética, retargeting | glTF 2.0 canônico + cache por hash em `engine-assets`. |
| Áudio | Áudio espacial 3D e oclusão | Campos no IR + crate `engine-audio` (stub limpo). |
| Mundos grandes | Streaming assíncrono de chunks | Múltiplas cenas/chunks por manifesto (sem `scene.json` único). |
| Física / Rede | Destruição, rollback/replay | Fixed-timestep, seed explícita e estado serializável. |
| Múltiplos agentes | Trabalho paralelo por módulo | Lógica em WASM/script + `project_validate` e `regression_diff` em CI. |
| Custos / Infra | GPUs spot e filas paralelas | CPU Build vs. GPU Render, idle timeout (3-5 min) e teto de custo. |
| Segurança | Código/shaders gerados por IA | Sandbox WASM, rede restrita no render worker, artefatos assinados. |
| Distribuição | Windows, Linux, Steam Deck, consoles | Cross-compile, feature flags removendo `engine-mcp` e `engine-stream`. |
| Observabilidade | Perfilamento GPU e histórico visual | Logs JSON, frame-time por passe, VRAM e snapshots por commit. |
