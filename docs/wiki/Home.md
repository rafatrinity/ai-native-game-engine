# AI-Native Cloud Game Engine — Wiki

![status](https://img.shields.io/badge/status-C0_e_C1_fechados-green)
![core](https://img.shields.io/badge/core-Rust-000000?logo=rust)
![IR](https://img.shields.io/badge/IR-v1_(JSON%2FTOML)-blue)
![shaders](https://img.shields.io/badge/shaders-Slang-6f42c1)
![render](https://img.shields.io/badge/render-CPU_(Vulkan_RT_alvo_futuro)-ac162c?logo=vulkan)
![AI](https://img.shields.io/badge/AI-MCP_(gRPC_alvo_futuro)-0e7490)

> [!IMPORTANT]
> **Status atual:** C0 e C1 fechados — loop vertical só-MCP provado (#69)
> e colisão mínima com gate visual e golden PNG (#70). Workspace Rust com
> 12 crates implementadas (`engine-artifact`, `engine-ir`, `engine-core`, `engine-physics`, `engine-scene`, `engine-render`, `engine-shaders`, `engine-runtime`, `engine-mcp`, `engine-script`, `engine-export`, `engine-assets`), ADRs 0001–0012 e gates mecânicos de CI ativos.
> Contrato MCP v1 com 9 ferramentas declaradas, 9 implementadas (`project_validate`, `physics_step`, `scene_get`, `entity_list`, `scene_patch`, `shader_check`, `render_capture`, `regression_diff`, `export_build`)
> e nenhuma declarada sem implementação.
> **Fonte da verdade:** esta Wiki é sincronizada automaticamente a partir de
> `docs/` na branch `main`. Não edite páginas diretamente pela interface web
> da Wiki — a próxima sincronização sobrescreve. (Foi assim que os diagramas
> desta página sumiram uma vez; agora eles vivem em `docs/wiki/Home.md`.)

Motor de jogos em **Rust** projetado para alta fidelidade gráfica. **Estado
atual:** física determinística, shaders Slang via IR único, gate visual em CPU
e operação por **agentes de IA via MCP local**. **Alvo futuro:** ray tracing
(Vulkan RT), assets PBR/glTF, operação na nuvem dirigida por **interface web
leve (inclusive no celular)** e exportação de **jogos nativos standalone** sem
dependência de streaming no produto final.

---

## Visão Geral e Stack Base

O projeto separa claramente o ambiente de **autoria** (na nuvem, orientado por
IA e web) do **runtime final** (execução local nativa).

| Camada / Domínio | Tecnologia / Abordagem | Papel no Projeto |
| --- | --- | --- |
| **Core do Motor** | Rust | Base nativa com fronteiras isoladas e versionadas entre subsistemas |
| **Representação Intermediária** | IR v1 (JSON / TOML) | Descrição declarativa de cenas, materiais, física e metadados validados por schema |
| **Shaders** | Slang | Pipeline de shaders via IR único |
| **Renderização** | CPU (gate visual, raster ortográfico, PNG) — Vulkan RT é alvo futuro | Hoje: gate visual e golden PNG em CPU; ray tracing em GPUs com RT Cores é o alvo futuro |
| **Física** | Física determinística | Simulação reproduzível e telemetria determinística |
| **Assets** | PBR / glTF | Pipeline de materiais fisicamente baseados e ativos padronizados |
| **Orquestração AI-Native** | MCP (atual) / gRPC (alvo futuro) | Exposição de ferramentas estruturadas para agentes de IA; hoje MCP stdio local |
| **Validação Visual e Testes** | Passes de debug + Regression gates | Inspeção via `Albedo`, `Normal`, `Depth` e `Heatmap` |
| **Interface de Direção** | Web leve (Desktop / Celular) | Controle de criação acessível remotamente |
| **Distribuição** | Exportação nativa standalone | Execução local com latência zero e sem custo contínuo de servidor |

---

## Princípios de Engenharia

1. **Base definitiva (sem retrabalho):** fronteiras entre IR declarativo, core, scripts, build workers e GPU workers nascem isoladas e versionadas.
2. **Text-first e declarativa:** cenas, materiais, física e metadados vivem em JSON/TOML validados por schema e versionados em Git.
3. **Criação vs. Runtime:** a nuvem existe apenas na autoria. O jogo exportado roda localmente com latência zero e sem custo contínuo de servidor.
4. **Loop AI-Native verificável:** ferramentas estruturadas (MCP atual; gRPC é alvo futuro) com telemetria determinística, regression gates em CPU e passes de debug (`Albedo`, `Normal`, `Depth`, `Heatmap`) como alvo futuro.
5. **CPU Build vs. GPU Render (alvo futuro):** compilação, shaders e compressão de texturas rodam em CPU barata; GPU workers com RT Cores são alvo futuro e entram sob demanda apenas para rendering e previews — hoje o gate visual roda em CPU.

---

## Arquitetura Conceitual

```mermaid
flowchart TB
    subgraph Autoria ["Autoria na Nuvem"]
        UI["Interface Web Leve (Desktop / Celular)"]
        AI["Agentes de IA (MCP atual / gRPC alvo futuro)"]
        IR["IR v1 Declarativo (JSON / TOML + Schemas em Git)"]
        CPU["Build Workers (CPU)<br/>Compilação, Slang, Compressão"]
        GPU["GPU Workers — alvo futuro (RT Cores / Vulkan RT)<br/>Rendering, Previews e Passes de Debug"]

        UI --> AI
        AI <--> IR
        IR --> CPU
        IR --> GPU
        GPU -. "Telemetria e Regression Gates<br/>(Albedo, Normal, Depth, Heatmap)" .-> AI
    end

    subgraph Runtime ["Produto Final (Local)"]
        BIN["Jogo Nativo Standalone<br/>Latência zero • Sem streaming"]
    end

    CPU --> BIN
```

O detalhamento por camadas (client, control plane, data plane) e o grafo de
dependências entre as crates estão em
[[Visão geral da arquitetura|architecture-00-overview]].

---

## Ciclo de Maturação da Base

```mermaid
flowchart LR
    M0["M0 ✓<br/>Governança, Arquitetura<br/>& Contratos (IR v1, MCP v1)"] --> M1["M1 ✓<br/>Fundação do Motor &<br/>Simulação Headless"]
    M1 --> M2["M2<br/>Interface Nativa de IA<br/>(MCP, Hot-Reload, Gates)"]
    M2 --> M3["M3<br/>Pipeline Gráfico<br/>(Slang, Vulkan RT, PBR/glTF)"]
    M3 --> M4["M4<br/>Exportador Nativo<br/>Multiplataforma"]
    M4 --> M5["M5<br/>Orquestração Cloud<br/>& Web Mobile-First"]
    M5 --> M6["M6<br/>Streaming Interativo<br/>& Escala"]
```

---

## Mapa de Documentação

Cada arquivo de `docs/` na branch `main` é espelhado como página própria na
Wiki:

| Página na Wiki | Fonte na `main` | Descrição |
| --- | --- | --- |
| [[Visão geral da arquitetura\|architecture-00-overview]] | `docs/architecture/00-overview.md` | Arquitetura alvo, camadas, diagramas e fronteiras entre crates |
| [[IR e schemas\|architecture-01-ir-and-schemas]] | `docs/architecture/01-ir-and-schemas.md` | IR v1 versionado e validação |
| [[Escala futura e prontidão\|architecture-02-future-scale-and-readiness]] | `docs/architecture/02-future-scale-and-readiness.md` | Projeção de maturidade e prevenção de retrabalho |
| [[Contrato MCP\|architecture-03-mcp-contract]] | `docs/architecture/03-mcp-contract.md` | Contrato MCP v1: 9 ferramentas, 9 implementadas |
| [[Determinismo\|architecture-04-determinism-policy]] | `docs/architecture/04-determinism-policy.md` | Política de determinismo |
| [[Artefatos\|architecture-05-artifact-contract]] | `docs/architecture/05-artifact-contract.md` | Contrato de artefatos |
| [[Shaders\|architecture-06-shaders-pipeline]] | `docs/architecture/06-shaders-pipeline.md` | Pipeline de shaders Slang |
| [[Gate visual\|architecture-07-visual-gate]] | `docs/architecture/07-visual-gate.md` | Gate visual e golden frame do C1 |
| ADRs (na barra lateral, prefixo `adr-`) | `docs/adr/` | Registros de Decisão Arquitetural 0001–0012 |
| [[Processo Scrum e fluxo no GitHub\|process-scrum-and-github-workflow]] | `docs/process/scrum-and-github-workflow.md` | Scrum, Milestones, Labels, Projects e DoD |

---

## Glossário Rápido

- **IR v1 (Intermediate Representation):** formato declarativo versionado (JSON/TOML) que descreve cenas, materiais, física e metadados, validado por schema.
- **MCP (Model Context Protocol):** protocolo usado para expor ferramentas estruturadas aos agentes de IA na nuvem.
- **Slang:** linguagem/pipeline de shaders adotado via IR único.
- **Vulkan RT:** backend gráfico voltado a ray tracing em GPUs com RT Cores.
- **PBR / glTF:** padrão de materiais fisicamente baseados e formato de intercâmbio de assets 3D.
- **Passes de Debug:** saídas intermediárias (`Albedo`, `Normal`, `Depth`, `Heatmap`) usadas para inspeção e verificação automatizada.
- **Regression Gates:** portões de verificação apoiados em telemetria determinística e passes de debug no loop operado por IA.

---

## Links do Projeto

- **Repositório:** [rafatrinity/ai-native-game-engine](https://github.com/rafatrinity/ai-native-game-engine)
- **Planejamento:** [Issues](https://github.com/rafatrinity/ai-native-game-engine/issues) · [Projects](https://github.com/rafatrinity/ai-native-game-engine/projects) · [Pull Requests](https://github.com/rafatrinity/ai-native-game-engine/pulls)
- **Visão rápida:** `README.md` na branch `main`

## Licença

MIT. Veja o arquivo `LICENSE` no repositório.
