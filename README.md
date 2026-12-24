# AI-Native Cloud Game Engine (Projeto Conceitual)

> **Status:** Fase de concepção e arquitetura (sem código e sem issues por enquanto).

Uma game engine própria de alta fidelidade gráfica (**ray tracing, física, shaders e texturas procedurais**), projetada desde o primeiro dia para ser **operada por agentes de IA** na nuvem — permitindo que o usuário dirija o desenvolvimento pelo navegador (inclusive no celular) e exporte **jogos nativos de qualidade AAA** para download local.

---

## 1. Visão do Produto

Resolver dois problemas ao mesmo tempo:
1. **Desenvolvimento leve e remoto:** Criar e dirigir um jogo pesado sem precisar de um PC gamer ou de engines instaladas localmente. O usuário guia os agentes de IA por uma interface web leve (celular ou desktop).
2. **Distribuição nativa e sem ping:** O jogo final não depende de nuvem para ser jogado. Ele é compilado e baixado como um executável normal (PC/console), com resposta instantânea e latência zero.

O streaming de vídeo na nuvem ("videogame virtual") entra como um **recurso opcional de preview e testes** durante o desenvolvimento, não como obrigação para o jogador final.

---

## 2. Por que uma Engine Própria (AI-Native)?

Engines tradicionais como a Unreal Engine 5 foram desenhadas para humanos usando mouse, teclado e workstations pesadas:
- Dependem de arquivos binários (`.uasset`, `.umap`) que agentes de IA não conseguem ler, editar ou versionar com `git diff`.
- Possuem ciclos lentos de compilação (C++) e interfaces feitas para cliques manuais.

**Nossa abordagem (Caminho B — Motor Próprio):**
- **Text-first e declarativa:** Cenas, materiais, física, shaders e lógica vivem em arquivos legíveis (JSON/TOML/texto puro), com validação estrita por schema.
- **Hot-reload instantâneo:** Alterações feitas pela IA em luzes, shaders ou física refletem em milissegundos, sem recompilar o projeto inteiro.
- **API de ferramentas nativa (MCP / Function Calling):** Toda ação da engine nasce como um comando estruturado com feedback de diagnóstico (logs físicos, erros de compilação e vistas de debug como Albedo, Normal, Depth e Heatmap).

---

## 3. Arquitetura de 3 Camadas

1. **Client (Interface Web Mobile-First)**
   - Roda leve no navegador do celular ou computador.
   - Chat para guiar os agentes de IA, acompanhamento de progresso (prints e clipes curtos) e player de vídeo **WebRTC** opcional para testar o jogo em tempo real.

2. **Control Plane (Servidor Intermediário)**
   - Camada leve e barata para gerenciar usuários, fila de tarefas dos agentes, versionamento em Git dos projetos e orquestração das máquinas.
   - **Scale-to-zero:** Liga os workers de GPU apenas sob demanda (quando o agente está construindo/renderizando ou durante um preview) e desliga quando ocioso.

3. **Data Plane (Worker GPU na Nuvem)**
   - Instância com GPU dedicada (RT Cores) rodando a engine própria + agente de IA.
   - Responsável por **Ray Tracing / Path Tracing**, simulação física, geração de texturas PBR e compilação de shaders em runtime.
   - **Encoding por hardware (NVENC):** Envia o framebuffer direto da VRAM via **WebRTC** para o navegador quando o modo preview está ativo.

---

## 4. Pipeline: Nuvem → Executável Nativo

O projeto separa estritamente o **Ambiente de Criação (Nuvem/IA)** do **Runtime (Executável do Jogo)**:

1. **Desenvolvimento:** Agentes de IA editam o estado declarativo na nuvem; o usuário acompanha e testa pelo celular.
2. **Build / Export:** Um worker de empacotamento compila shaders para bytecode nativo (SPIR-V/DXIL), comprime texturas para formatos de GPU (ex: BC7/KTX2/ASTC), empacota assets (`.pak`) e gera o binário final.
3. **Jogo Local:** O usuário baixa e instala normalmente (`.exe`, Linux, etc.) e roda no próprio hardware com latência zero — sem gerar custo contínuo de servidor.

---

## 5. Pilha Tecnológica Direcional (em aberto para detalhamento)

- **Core da Engine:** Rust (rigor do compilador ajuda agentes de IA a evitarem erros de memória e concorrência) ou C++20.
- **Renderização & Ray Tracing:** Vulkan (`VK_KHR_ray_tracing_pipeline`) com denoiser em tempo real.
- **Física:** Rapier3D ou Jolt Physics (suporte a simulação *headless* determinística para testes automáticos da IA).
- **Shaders & Materiais:** WGSL/GLSL compilados em runtime + texturas PBR procedurais (grafos em JSON) e/ou generativas.
- **Transporte de Vídeo (Preview):** NVENC + WebRTC DataChannel.
- **Protocolo dos Agentes:** MCP (Model Context Protocol) / gRPC.

---

## 6. Roadmap Conceitual

- **Fase 1 — Núcleo + Streaming:** Renderizador mínimo *headless* (Rust + Vulkan) enviando frames via NVENC + WebRTC para o navegador.
- **Fase 2 — Camada AI-First:** Estado declarativo (`scene.json`), hot-reload de shaders e exposição das primeiras ferramentas via MCP.
- **Fase 3 — Física + Ray Tracing:** Integração de física determinística e pipeline de ray tracing com vistas de debug para agentes multimodais.
- **Fase 4 — Exportação Nativa:** Pipeline de build que transforma o projeto declarativo em executável instalável independente da nuvem.
- **Fase 5 — Orquestração Web:** Control plane com fila de prompts, snapshots em Git e gerenciamento de GPUs sob demanda.
