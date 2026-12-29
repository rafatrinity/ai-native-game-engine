# AI-Native Cloud Game Engine

> **Status:** C0 e C1 fechados — loop vertical só-MCP provado (#69) e colisão mínima com gate visual e golden PNG (#70). Workspace Rust com 10 crates (`engine-ir`, `engine-core`, `engine-physics`, `engine-scene`, `engine-render`, `engine-shaders`, `engine-runtime`, `engine-mcp`, `engine-script`, `engine-export`), fronteiras impostas por gate e ADRs 0001–0011. Contrato MCP v1 com 9 ferramentas declaradas, 5 implementadas (`project_validate`, `physics_step`, `scene_get`, `entity_list`, `scene_patch`) e 4 declaradas sem implementação (`shader_check`, `render_capture`, `regression_diff`, `export_build`).

Motor de jogos próprio de alta fidelidade gráfica (**ray tracing, física determinística, shaders via IR único e assets PBR/glTF**), projetado desde o início para a arquitetura final: **operado por agentes de IA na nuvem**, dirigido por interface web leve (inclusive no celular) e capaz de exportar **jogos nativos standalone** sem dependência de streaming no produto final.

## Princípios de Engenharia

1. **Base definitiva (sem retrabalho):** Fronteiras entre IR declarativo, core, scripts, build workers e GPU workers nascem isoladas e versionadas.
2. **Text-first e declarativa:** Cenas, materiais, física e metadados vivem em JSON/TOML validados por schema e versionados em Git.
3. **Criação vs. Runtime:** A nuvem existe apenas na autoria. O jogo exportado roda localmente com latência zero e sem custo contínuo de servidor.
4. **Loop AI-Native verificável:** Ferramentas estruturadas (MCP/gRPC) com telemetria determinística, passes de debug (Albedo, Normal, Depth, Heatmap) e regression gates.
5. **CPU Build vs. GPU Render:** Compilação, shaders e compressão de texturas em CPU barata; GPUs com RT Cores sob demanda apenas para rendering e previews.

## Mapa de Documentação

- `docs/architecture/00-overview.md` — Arquitetura alvo e fronteiras de subsistemas.
- `docs/architecture/01-ir-and-schemas.md` — IR v1 versionado e schemas.
- `docs/architecture/02-future-scale-and-readiness.md` — Projeção de maturidade e prevenção de retrabalho.
- `docs/architecture/03-mcp-contract.md` — Contrato MCP v1: 9 ferramentas, 5 implementadas.
- `docs/architecture/04-determinism-policy.md` — Política de determinismo.
- `docs/architecture/05-artifact-contract.md` — Contrato de artefatos.
- `docs/architecture/06-shaders-pipeline.md` — Pipeline de shaders Slang.
- `docs/architecture/07-visual-gate.md` — Gate visual e golden frame do C1.
- `docs/adr/` — Registros de Decisão Arquitetural (ADRs).
- `docs/process/scrum-and-github-workflow.md` — Scrum, Milestones, Labels, Projects e DoD.

## Licença

MIT — veja [LICENSE](LICENSE). Para reportar vulnerabilidades, veja
[SECURITY.md](SECURITY.md).
