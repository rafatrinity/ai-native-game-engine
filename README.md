# AI-Native Cloud Game Engine

> **Status:** C0 e C1 fechados — loop vertical só-MCP provado (#69) e colisão mínima com gate visual e golden PNG (#70). Workspace Rust com 12 crates (`engine-artifact`, `engine-ir`, `engine-core`, `engine-physics`, `engine-scene`, `engine-render`, `engine-shaders`, `engine-runtime`, `engine-mcp`, `engine-script`, `engine-export`, `engine-assets`), fronteiras impostas por gate e ADRs 0001–0011. Contrato MCP v1 com 9 ferramentas declaradas, 9 implementadas (`project_validate`, `physics_step`, `scene_get`, `entity_list`, `scene_patch`, `shader_check`, `render_capture`, `regression_diff`, `export_build`) e nenhuma declarada sem implementação.

Motor de jogos próprio projetado para alta fidelidade gráfica. **Estado atual:** física determinística, shaders Slang via IR único, gate visual em CPU e operação por **agentes de IA via MCP local**. **Alvo futuro:** ray tracing (Vulkan RT), assets PBR/glTF, operação na nuvem dirigida por interface web leve (inclusive no celular) e exportação de **jogos nativos standalone** sem dependência de streaming no produto final.

## Princípios de Engenharia

1. **Base definitiva (sem retrabalho):** Fronteiras entre IR declarativo, core, scripts, build workers e GPU workers nascem isoladas e versionadas.
2. **Text-first e declarativa:** Cenas, materiais, física e metadados vivem em JSON/TOML validados por schema e versionados em Git.
3. **Criação vs. Runtime:** A nuvem existe apenas na autoria. O jogo exportado roda localmente com latência zero e sem custo contínuo de servidor.
4. **Loop AI-Native verificável:** Ferramentas estruturadas (MCP atual; gRPC é alvo futuro) com telemetria determinística, regression gates em CPU e passes de debug (Albedo, Normal, Depth, Heatmap) como alvo futuro.
5. **CPU Build vs. GPU Render (alvo futuro):** Compilação, shaders e compressão de texturas em CPU barata; GPUs com RT Cores são alvo futuro, sob demanda apenas para rendering e previews — hoje o gate visual roda em CPU.

## Mapa de Documentação

- `docs/architecture/00-overview.md` — Arquitetura alvo e fronteiras de subsistemas.
- `docs/architecture/01-ir-and-schemas.md` — IR v1 versionado e schemas.
- `docs/architecture/02-future-scale-and-readiness.md` — Projeção de maturidade e prevenção de retrabalho.
- `docs/architecture/03-mcp-contract.md` — Contrato MCP v1: 9 ferramentas, 9 implementadas.
- `docs/architecture/04-determinism-policy.md` — Política de determinismo.
- `docs/architecture/05-artifact-contract.md` — Contrato de artefatos.
- `docs/architecture/06-shaders-pipeline.md` — Pipeline de shaders Slang.
- `docs/architecture/07-visual-gate.md` — Gate visual e golden frame do C1.
- `docs/architecture/08-assets-gltf.md` — Ingestão glTF 2.0 e cache por hash (fatia 1 da #12).
- `docs/adr/` — Registros de Decisão Arquitetural (ADRs).
- `docs/process/scrum-and-github-workflow.md` — Scrum, Milestones, Labels, Projects e DoD.
- `orchestrator.yml` — Perfil declarativo para o orquestrador de agentes (checks exigidos, revisão cruzada, autonomia atual: merge só com autorização humana).

## Licença

MIT — veja [LICENSE](LICENSE). Para reportar vulnerabilidades, veja
[SECURITY.md](SECURITY.md).
