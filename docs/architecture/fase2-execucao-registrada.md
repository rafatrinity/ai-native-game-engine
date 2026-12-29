# Fase 2 — execução registrada com agente só-MCP (8 tools)

Registro da issue #95 (Fase 2 do plano da #89), executado em
2026-12-29 sobre a baseline `4c4f48e` (main após o merge do PR #94,
Fase 1 fechada com 8/9 tools).

Agente: Muse, executado como subagente dirigido pelo orquestrador
do projeto — não é um agente externo independente. O setup do fixture
foi feito pelo próprio agente fora do MCP; depois do setup, validar,
ler, alterar, simular, compilar shader, capturar e diferir foi só por
tools MCP.

A transcrição bruta completa (entrada, saída e stderr exatos) está em
`fase2-execucao-registrada-evidencia.md`, neste mesmo diretório. Este
documento é o resumo; a evidência auditável é aquele arquivo. O mesmo
loop é provado no CI por `crates/mcp/tests/fase2_loop.rs`.

## Método

- Binário real `engine-mcp` (build debug) dirigido por stdio JSON-RPC
  2.0: `initialize`, `notifications/initialized`, `tools/list` e
  `tools/call` em sequência dependente (o argumento seguinte vem da
  resposta anterior, como um agente).
- Setup (fora do MCP, documentado): projeto de referência com
  `project.toml`, `scenes/main.scene.json` (`main_camera`, `ground`
  estático, `hero` dinâmico em `[0, 2, 0]`), `world.physics.json`
  (gravidade `[0, -9.81, 0]`, substeps 4), `shaders/hero.slang`,
  fake `slangc` determinístico via `SLANGC` (a prova com a toolchain
  real é o job de CI `shaders-real-slangc`) e cópia da baseline
  versionada
  `crates/mcp/tests/fixtures/fase2/golden/main_hall-color-919318157848538f.png`
  para `golden/` do projeto.
- Depois do setup, nenhuma leitura/escrita do projeto fora do MCP:
  `base_ir_hash`/`expected_revision` vieram de `scene_get`, o nome do
  artefato e o hash vieram de `render_capture`.

## Transcrição resumida

| # | Chamada | Resultado |
|---|---|---|
| 1 | `initialize` | `protocolVersion 2024-11-05`, servidor `ai-native-game-engine` |
| 2 | `tools/list` | 8 tools: `project_validate`, `physics_step`, `scene_get`, `entity_list`, `scene_patch`, `shader_check`, `render_capture`, `regression_diff` (sem `export_build`) |
| 3 | `project_validate` | `valid: true`, 1 cena, 3 entidades, revisão 0, `ir_hash sha256:6ca0f97f17b404b38731c9ec8549801af9fe0e9641a1ed0f08b199914d98965f` |
| 4 | `entity_list` (`main_hall`) | `ground`, `hero`, `main_camera` |
| 5 | `scene_get` (`main_hall`) | revisão 0, hero em `[0.0, 2.0, 0.0]`, mesmo `ir_hash` |
| 6 | `scene_patch` (hero → `[1.0, 2.0, 0.0]`) | `applied: true`, `new_revision: 1`, `new_ir_hash sha256:e4f1c36bf09217620a15b4e7d1afa27752ba36ba98db7aece35eafbeb5e382e5` |
| 7 | `scene_get` | revisão 1, hero em `[1.0, 2.0, 0.0]` |
| 8–9 | `physics_step` ×2 (seed 99, dt 1/60, 60 ticks) | `ticks_simulated: 60`, `nan_detected: false`, hero repousa em `[1.0, 0.5, 0.0]`, mesmo `world_state_hash sha256:43701402174a73bccd4fd2d95055776f075d5975ef390467bf23053f15ee5aaf` nas duas |
| 10 | `shader_check` (`shaders/hero.slang`, spirv) | `valid: true`, bindings `uniform_buffer`/`texture`/`sampler`, `compiled_hashes.spirv sha256:37204d318aa69816d8699121eb1949d6f07e0f1649a06811cbec6d646228582c` (fake determinístico) |
| 11–12 | `render_capture` ×2 (128×96, color) | mesmo artefato `artifacts/render/main_hall-color-919318157848538f.png`, `sha256:919318157848538ff5aea8f05bdce97bbd95ef9cf04a7495d0d8ee390147d296`, `black_frame: false`; hash confere com os bytes e com a baseline versionada |
| 13 | `regression_diff` (`baseline_ref: golden`) | `passed: true`, SSIM 1.0, pior bloco 1.0 |
| 14 | `scene_get` + `scene_patch` (hero → `[-2.0, 2.0, 0.0]`) | `applied: true`, `new_revision: 2` |
| 15 | `render_capture` | artefato novo `artifacts/render/main_hall-color-bdfb14504200a82d.png`, `sha256:bdfb14504200a82d2641fd8733015c714c0f33a29d00f4e438c7a3c39d9cafca` |
| 16 | `regression_diff` (`baseline_ref: golden`, união) | `passed: false`: artefato antigo `passed` (SSIM 1.0) + captura nova `error` `REGRESSION_BASELINE_MISSING` |
| 17 | `regression_diff` (`tests: [main_hall-color-919318157848538f]`) | `passed: true` — aprova o artefato antigo mesmo com a cena mudada (atrito 1) |

O log em stderr registrou uma linha JSON por `tools/call`
(`mcp_tool_call`, `ok: true`), sem payload; stdout carregou só
JSON-RPC.

## Atritos encontrados

Nada travou o loop idêntico→baseline, mas o passo "mudei a cena, o
gate visual reprova com métrica?" não fecha só pelo MCP:

1. **Nome do artefato × nome do teste (principal).** A captura é
   endereçada por conteúdo (`<scene>-color-<hash16>.png`) e o
   `regression_diff` casa por `<test_id>.png` nos dois diretórios.
   Captura de cena mudada tem nome novo: na união ela vira
   `REGRESSION_BASELINE_MISSING` (sem SSIM da mudança) e o artefato
   antigo continua em `artifacts/render/` aprovando contra a
   baseline; com `tests` explícito no nome antigo, o gate aprova
   (`passed: true`) mesmo com a cena mudada — falso verde se o agente
   reusar o `test_id` da captura anterior. Não há tool para limpar
   artefatos nem para capturar com nome estável: fechar o loop exige
   filesystem fora do MCP (apagar `artifacts/render/` ou copiar/
   renomear PNGs). Correção é decisão de contrato (nome estável de
   captura, limpeza de artefatos ou `candidate_ref` por captura) —
   registrada na #95, fora do escopo desta fase.
2. **Atritos do C0 persistem.** `scene_id`, `dt`, `seed` e
   `idempotency_key` vêm de fora do MCP: nenhuma tool lista cenas,
   não há dt canônico descobrível e a convenção da chave não é
   anunciada. Não travaram porque o agente fez o setup.
3. **`shader_check` válido exige toolchain fora do MCP.** Sem
   `slangc` no ambiente, a resposta honesta é `valid: false` +
   `SHADER_TOOLCHAIN_MISSING`; aqui usou-se fake determinístico via
   `SLANGC` (setup), como na fatia 1 da #91. O agente não descobre
   nem instala a toolchain pelo MCP.
4. **Baseline entra por cópia fora do MCP.** A baseline versionada
   precisou ser copiada para `golden/` do projeto no setup; não há
   tool para promover uma captura a baseline.

## Veredito da fase

O loop vertical das 8 tools funciona ponta a ponta só pelo MCP para
construir, simular, compilar (com toolchain presente), capturar e
aprovar contra baseline idêntica, com determinismo provado por
repetição. O que falta para o gate visual ser significativo sobre
cena mudada é o atrito 1 — decisão de contrato para fase própria,
não contorno silencioso nesta.
