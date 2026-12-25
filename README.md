# AI-Native Cloud Game Engine

> **Status:** Fase de arquitetura e contratos. Workspace Rust com fronteiras entre crates e gates mecânicos de CI; sem código de produção até o congelamento dos schemas e contratos base.

Motor de jogos próprio de alta fidelidade gráfica (**ray tracing, física determinística, shaders via IR único e assets PBR/glTF**), projetado desde o início para a arquitetura final: **operado por agentes de IA na nuvem**, dirigido por interface web leve (inclusive no celular) e capaz de exportar **jogos nativos standalone** sem dependência de streaming no produto final.

## Princípios de Engenharia

1. **Base definitiva (sem retrabalho):** Fronteiras entre IR declarativo, core, scripts, build workers e GPU workers nascem isoladas e versionadas.
2. **Text-first e declarativa:** Cenas, materiais, física e metadados vivem em JSON/TOML validados por schema e versionados em Git.
3. **Criação vs. Runtime:** A nuvem existe apenas na autoria. O jogo exportado roda localmente com latência zero e sem custo contínuo de servidor.
4. **Loop AI-Native verificável:** Ferramentas estruturadas (MCP/gRPC) com telemetria determinística, passes de debug (Albedo, Normal, Depth, Heatmap) e regression gates.
5. **CPU Build vs. GPU Render:** Compilação, shaders e compressão de texturas em CPU barata; GPUs com RT Cores sob demanda apenas para rendering e previews.

## Mapa de Documentação

- `docs/architecture/00-overview.md` — Arquitetura alvo e fronteiras de subsistemas.
- `docs/architecture/01-ir-and-schemas.md` — IR v1 versionado e contrato MCP.
- `docs/architecture/02-future-scale-and-readiness.md` — Projeção de maturidade e prevenção de retrabalho.
- `docs/adr/` — Registros de Decisão Arquitetural (ADRs).
- `docs/process/scrum-and-github-workflow.md` — Scrum, Milestones, Labels, Projects e DoD.

## Licença

MIT — veja [LICENSE](LICENSE). Para reportar vulnerabilidades, veja
[SECURITY.md](SECURITY.md).
