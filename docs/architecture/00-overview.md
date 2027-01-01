# Arquitetura Alvo — Visão Geral

## Camadas

1. **Client (Web Mobile-First):** Chat/orquestração dos agentes, revisão assíncrona (PNG/MP4/passes de debug) e player WebRTC opcional.
2. **Control Plane:** API leve, fila de jobs, Git como fonte da verdade, scale-to-zero e budget guard.
3. **Data Plane:**
   - **CPU Build Workers:** schemas, compilação Rust/WASM, Slang, KTX2/BC7 e `.pak`.
   - **GPU Render Workers:** RT Cores, ray/path tracing + denoiser, NVENC + WebRTC opcional.

```mermaid
flowchart TB
    subgraph Client ["1. Client — Web Mobile-First"]
        UI["Interface Web Leve<br/>(Desktop / Celular)"]
        REVIEW["Revisão Assíncrona<br/>PNG / MP4 / Passes de Debug"]
        PLAYER["Player WebRTC (opcional)"]
    end

    subgraph Control ["2. Control Plane"]
        API["API Leve + Fila de Jobs"]
        BUDGET["Budget Guard<br/>Scale-to-Zero"]
        GIT[("Git — Fonte da Verdade<br/>IR v1 + Schemas + ADRs")]
    end

    subgraph Data ["3. Data Plane"]
        AI["Agentes de IA<br/>MCP / gRPC (engine-mcp)"]
        CPU["CPU Build Workers<br/>Schemas, Rust/WASM, Slang,<br/>KTX2/BC7, .pak"]
        GPU["GPU Render Workers<br/>RT Cores, Ray/Path Tracing<br/>+ Denoiser, NVENC"]
    end

    subgraph Local ["Produto Final — Local"]
        BIN["Jogo Nativo Standalone<br/>engine-runtime + engine-export<br/>Latência zero • Sem streaming"]
    end

    UI --> API
    API --> BUDGET
    API <--> GIT
    API --> AI
    AI <--> GIT
    GIT --> CPU
    GIT --> GPU
    CPU --> BIN
    GPU -. "Telemetria e Regression Gates<br/>(Albedo, Normal, Depth, Heatmap)" .-> AI
    GPU -.-> REVIEW
    GPU -.-> PLAYER
    REVIEW --> UI
```

Regra permanente: a nuvem existe só na **autoria**. O jogo exportado roda
localmente, sem streaming e sem custo contínuo de servidor; streaming
(NVENC/WebRTC) é módulo opcional de revisão, fora do runtime final.

## Fronteiras Permanentes (Crates)

Workspace Rust atual — 12 crates. A seta `A --> B` significa **A depende de
B**. A direção das dependências é imposta mecanicamente pelo gate
`policy-and-scope` no CI: o núcleo (`artifact`, `ir`, `core`, `physics`, `scene`) não
conhece nuvem, renderização nem MCP, e `runtime`/`export` não dependem de
MCP — é o que garante o jogo final standalone.

```mermaid
flowchart TB
    subgraph Fundacao ["Fundação — zero I/O, zero nuvem"]
        ARTIFACT["engine-artifact<br/>crates/artifact<br/>Contrato folha de identidade/proveniência #49"]
        IR["engine-ir<br/>crates/ir<br/>Parser, validador e migrações do IR v1 ✓"]
        CORE["engine-core<br/>crates/core<br/>Tipos base, matemática determinística, RNG"]
    end

    subgraph Dominio ["Domínio determinístico"]
        PHYSICS["engine-physics<br/>crates/physics<br/>Física headless determinística"]
        SCENE["engine-scene<br/>crates/scene<br/>Scene graph e componentes declarativos"]
    end

    subgraph Apresentacao ["Apresentação"]
        RENDER["engine-render<br/>crates/render<br/>Gate visual CPU, raster, PNG e Vulkan lavapipe (feature)"]
        SHADERS["engine-shaders<br/>crates/shaders<br/>Slang pinado, checksum e reflexão"]
        ASSETS["engine-assets<br/>crates/assets<br/>glTF 2.0, PBR básico, cache por hash"]
    end

    subgraph Entrega ["Entrega"]
        RUNTIME["engine-runtime<br/>crates/runtime<br/>Runtime nativo standalone"]
        MCP["engine-mcp<br/>crates/mcp<br/>Servidor MCP stdio p/ agentes"]
        SCRIPT["engine-script<br/>crates/script<br/>Sandbox WASM Wasmtime"]
        EXPORT["engine-export<br/>crates/export<br/>Empacotamento standalone"]
    end

    CORE --> ARTIFACT
    PHYSICS --> CORE
    PHYSICS --> IR
    SCENE --> CORE
    SCENE --> IR
    RENDER --> CORE
    RENDER --> IR
    RENDER --> SCENE
    RENDER --> SHADERS
    RENDER --> ASSETS
    SHADERS --> ARTIFACT
    RUNTIME --> CORE
    RUNTIME --> PHYSICS
    RUNTIME --> SCENE
    RUNTIME --> SCRIPT
    MCP --> CORE
    MCP --> IR
    MCP --> PHYSICS
    MCP --> SCENE
    MCP --> SHADERS
    MCP --> RENDER
    MCP --> RUNTIME
    MCP --> ASSETS
    EXPORT --> ARTIFACT
    EXPORT --> IR
    EXPORT --> PHYSICS
    EXPORT --> RUNTIME
    EXPORT --> SCENE
    EXPORT --> ASSETS
    EXPORT --> RENDER
    ASSETS --> ARTIFACT
    ASSETS --> IR
```

Estado: as 12 crates têm implementação e testes. C0 fechado (#69): loop
vertical só-MCP com leitura de cena, patch, simulação com paridade
MCP×runtime e script WASM no runtime. C1 fechado (#70): colisão mínima
dinâmico×estático, gate visual por janela/canal e golden PNG em CPU.
Contrato MCP v1 com 9 ferramentas declaradas e 9 implementadas
(`project_validate`, `physics_step`, `scene_get`, `entity_list`,
`scene_patch`, `shader_check`, `render_capture`, `regression_diff`,
`export_build`) e nenhuma declarada sem implementação; ADRs 0001–0012.

A política de fronteiras entre crates (arestas proibidas e isolamento do
núcleo) tem fonte única em `architecture/crate-boundaries.json`, lida pelo
teste de arquitetura Rust e pelo verificador Python do CI
(`.github/scripts/architecture_policy.py`); editar um caminho sem o outro
é impossível sem editar o mesmo arquivo (issue #72).

Exceções explícitas dessa política: `shaders` é alvo proibido para
`ir`, `core`, `physics`, `scene`, `runtime`, `export` e `script` —
nenhum deles pode depender de `engine-shaders` (issue #88). Duas
exceções: `render`, que depende de `engine-shaders` atrás da feature
`vulkan` (desligada por padrão) desde a fatia 1 da #11 — o backend
Vulkan headless consome o SPIR-V produzido pelo pipeline Slang; sem a
feature, o gate visual continua só CPU —, e `mcp`,
composition root das ferramentas, que depende de `engine-shaders` desde
a fatia 1 da #91 para o `shader_check` compilar Slang pelo pipeline
pinado. As exceções vivem aqui, e não como comentário no JSON (que não
aceita comentários nem tem campo de notas/exceções no schema validado):
na política, elas são a ausência deliberada de `shaders` nos
`forbidden_edges` de `render` e de `mcp`. A aresta `mcp -> render`
(fatia 2 da #91, `render_capture` sobre o raster CPU) também já era
permitida pela política vigente e entra sem afrouxar fronteira alguma.
Desde a fatia 1 da #127, `render -> assets`, `export -> assets`,
`export -> render` e `mcp -> assets` também são arestas permitidas
consumidas (integração vertical glTF→PBR→player); núcleo, `runtime`
e `script` continuam sem conhecer renderização/MCP.

`engine-artifact` (fatia 3 da #49) é crate folha: não depende de nenhum
crate interno e está sob o isolamento do núcleo (`core_crates`). Só
`core` (reexportação de compatibilidade do contrato que morava nele),
`shaders`, `assets` e `export` podem depender dele; `ir`, `physics`,
`scene`, `render`, `runtime`, `mcp` e `script` são proibidos. É o que
permite ao pipeline de shaders adotar a proveniência do contrato #49
sem a aresta proibida `shaders -> core`: `shaders` depende só de
`engine-artifact` entre os crates internos.

### Módulos planejados (ainda fora do workspace)

```mermaid
flowchart LR
    subgraph Planejados ["Planejados — fronteiras reservadas"]
        AUDIO["engine-audio<br/>Áudio espacial — M6"]
        STREAM["engine-stream<br/>NVENC + WebRTC opcional<br/>(fora do runtime final) — M6"]
        CLI["engine-cli<br/>Entrada headless única<br/>(CI, agentes e humanos) — M1"]
    end

    classDef planned stroke-dasharray: 5 5
    class SHADERS,AUDIO,STREAM,CLI planned
```

- `crates/artifact` (`engine-artifact`): contrato folha de identidade e proveniência de artefatos gerados (issue #49) — hash canônico v1 e manifesto validável, sem dependência de outros crates da engine; consumido por `core` (reexportação de compatibilidade), `shaders`, `assets` e `export`. Ver [05-artifact-contract.md](05-artifact-contract.md).
- `crates/ir` (`engine-ir`): parser, validador e migrações do IR (sem GPU, zero I/O) e o formato `.pak` v1 determinístico do jogo exportado (manifesto path/size/sha256 + payload, writer/reader puros com verificação de integridade; mora no IR por ser contrato e porque a aresta `mcp -> export` é proibida). ✓ implementado
- `crates/core` (`engine-core`): tipos base, matemática determinística e RNG com seed explícita; reexporta o contrato de artefatos de `engine-artifact` por compatibilidade (`engine_core::artifact::*` e tipos na raiz).
- `crates/physics` (`engine-physics`): física headless determinística, isolada de nuvem e renderização; colisão mínima dinâmico×estático AABB (#70), forma fora do hash canônico.
- `crates/scene` (`engine-scene`): scene graph e componentes declarativos.
- `crates/render` (`engine-render`): gate visual CPU (SSIM por janela/canal, baseline v2), rasterização ortográfica determinística e PNG próprio para golden frame (#70); backend Vulkan headless offscreen atrás da feature `vulkan` (adapter fallback/lavapipe, SPIR-V Slang pinado, fatia 1 da #11). Raster CPU de malhas glTF com PBR por fatores e texturas PNG amostradas (`render_meshes_ortho`, fatias 1–2 da #127/#135) é o consumidor gráfico do `engine-assets` no tier CPU. Vulkan RT/PBR GPU e GPU física são alvo futuro.
- `crates/shaders` (`engine-shaders`): pipeline Slang com toolchain pinada e checksum verificado, compilação com timeout/include restrito, reflexão de bindings e proveniência validável do contrato #49 em cada `CompiledShader` (fatia 3 da #49; única dependência interna é `engine-artifact`); Slang real exercitado no CI (#71). Ver [06-shaders-pipeline.md](06-shaders-pipeline.md).
- `crates/runtime` (`engine-runtime`): runtime nativo standalone, sem dependência de nuvem/MCP; script WASM opcional via `engine-script`, impulsos aplicados ao mundo candidato antes da integração, tick transacional (falha de hook/script/física descarta o candidato e restaura a instância do script por reinstanciação + replay dos ticks confirmados, com histórico limitado por teto de contextos/posições; rollback sem restauração integral garantida — falha de replay ou histórico truncado — marca o script inválido com erro explícito até attach/reload válido, nunca continuação silenciosa).
- `crates/mcp` (`engine-mcp`): servidor MCP stdio local para autoria por agentes; 9 ferramentas implementadas de 9 declaradas no contrato v1, composition root que depende de `engine-shaders` para o `shader_check`, de `engine-render` para o `render_capture`/`regression_diff` (#91) e de `engine-runtime` para o script da cena no `physics_step` (ADR 0010, residual da #8), sem depender de `engine-export` em produção — o `export_build` escreve o `.pak` pelo formato de `engine-ir` e copia o player standalone localizado por `ENGINE_PLAYER_BIN` ou irmão do executável.
- `crates/export` (`engine-export`): pipeline IR → binário nativo standalone — empacota o projeto (`project.toml`, cenas/física/materiais, `.wasm` e meshes glTF referenciados com suas dependências declaradas; asset ausente é falha) em `game.pak` determinístico e copia o player como executável do jogo; o binário `engine-player` lê o `game.pak` ao lado do executável, verifica hashes, roda ticks do runtime (com script WASM empacotado), renderiza o frame gráfico da cena (glTF/PBR CPU, fatia 1 da #127) e imprime `state_hash`/`frame_hash` (`--frame out.png` grava o PNG), sem rede/MCP/workspace. Também o validador local do template de crate gerado por IA (`validate_generated_crate`, ADR 0011) — sem `build.rs`/proc-macro, dependências só vendorizadas, sem `[patch]`/`links`, fail-closed. É pré-requisito do M5: nenhum build de código gerado roda em worker cloud sem esse template validado, isolamento forte (gVisor/microVM, sem rede/segredos, limites duros, FS descartável) e o gate de autenticidade/proveniência (identidade do produtor, integridade, vínculo fonte→artefato, assinatura verificada antes de aceitar; hash sozinho identifica, não autentica).
- `crates/script` (`engine-script`): sandbox WASM (Wasmtime, ADR 0009) com binding `engine_v1` (tick/posições/impulsos) integrado ao `engine-runtime` (fatia 2 da #69). Ver [README](../../crates/script/README.md).
- `crates/assets` (`engine-assets`): ingestão de assets — fatia 1 da #12 importa glTF 2.0 simples (`.gltf`/`.glb`: geometria triangular + materiais PBR metallic-roughness básicos), valida referências do documento inteiro com diagnósticos estruturados e endereça por conteúdo com cache SHA-256 pela identidade do contrato #49; zero I/O (dependências externas entram por resolver do chamador). KTX2 (fatia 2 da #12) valida o contêiner e planeja a transcodificação por suporte real do dispositivo (BC7 não universal), sem decodificador Basis no crate. Ver [08-assets-gltf.md](08-assets-gltf.md).
- Planejados: `engine-audio` (áudio espacial), `engine-stream` (NVENC + WebRTC opcional) e `engine-cli` (entrada headless única).
