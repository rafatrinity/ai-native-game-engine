# C0 — execução registrada com agente só-MCP

Registro da fatia 3 da issue #69, executado em 2026-12-28 sobre a
baseline `40dce87` (fatias 1 e 2 mergeadas).

Agente: Muse, executado como subagente dirigido pelo orquestrador
do projeto — não é um agente externo independente. O setup do
fixture foi feito pelo próprio agente fora do MCP; depois do setup,
ler/alterar/simular foi só por tools MCP.

A transcrição bruta completa (entrada, saída e stderr exatos,
comando, build/versão e hashes sem truncamento) está em
`c0-execucao-registrada-evidencia.md`, neste mesmo diretório. Este
documento é o resumo; a evidência auditável é aquele arquivo.

## Método

- Binário real `engine-mcp` (build debug) dirigido por stdio JSON-RPC
  2.0: `initialize`, `notifications/initialized`, `tools/list` e
  `tools/call`.
- Setup (fora do MCP, documentado): criação do fixture temporário
  `.c0-registered-run/` com `project.toml`, `scenes/main.scene.json`
  (hero dinâmico de 2 kg em `[0, 2, 0]`, wall estática em `[3, 0, 0]`)
  e `world.physics.json` (gravidade `[0, -9.81, 0]`, substeps 4),
  removido ao fim.
- Depois do setup, nenhuma leitura/escrita de arquivo do projeto fora
  do MCP: ler, alterar e simular foram só chamadas de tool. Os valores
  de `base_ir_hash` e `expected_revision` vieram da resposta de
  `scene_get`, não do filesystem.

## Transcrição resumida

| # | Chamada | Resultado |
|---|---|---|
| 1 | `initialize` | `protocolVersion 2024-11-05`, servidor `ai-native-game-engine` |
| 2 | `tools/list` | `project_validate`, `physics_step`, `scene_get`, `entity_list`, `scene_patch` |
| 3 | `entity_list` (`main_hall`) | `hero` e `wall`, ambos `rigid_body`, revisão 0, `ir_hash sha256:9d901a7196364e73baf918f3ecb49106fce1bd2ae99c409664c4025336cf0c2a` |
| 4 | `scene_get` (`main_hall`) | revisão 0, hero em `[0.0, 2.0, 0.0]`, mesmo `ir_hash` |
| 5 | `scene_patch` (`set_transform` hero → `[1.0, 2.0, 0.0]`, `expected_revision 0`) | `applied: true`, `new_revision: 1`, `changed_files: ["scenes/main.scene.json"]`, `new_ir_hash sha256:0b1474fffcdec6733cef26a05e5f5abd2e6d8f23e5428371d9093c37294c20aa` |
| 6 | `scene_get` (`main_hall`) | revisão 1, hero em `[1.0, 2.0, 0.0]` |
| 7 | `physics_step` (seed 99, dt 1/60, 30 ticks) | `ticks_simulated: 30`, `nan_detected: false`, hero em `[1.0, 0.7635312499999976, 0.0]`, wall em `[3.0, 0.0, 0.0]` |

Hashes da simulação (ADR 0010):

- `world_state_hash`: `sha256:94fae536186fa977beec89a48fa58b944c236aead997dc0b9984a64e829db128`
- `simulation_result_hash`: `sha256:a3e7b9bf4be1b5ddbeb19d7de8d291a2318ca84589b94ff32eb6bd5f10fd79e9`
- `state_hash` (deprecated): `sha256:514830058f25b4d8db25ec18693e563c44df671e567d2e9c531a61cf4f2840cc`

O log em stderr registrou uma linha JSON por chamada
(`mcp_tool_call`, `correlation_id srv-1` a `srv-5`, `ok: true`), sem
payload; stdout carregou só JSON-RPC. Os warnings
`PHYSICS_SHAPE_POINT_APPROXIMATION` explicaram que shape ainda é
simulado como ponto até a colisão mínima do C1.

O mesmo loop é provado no CI por `crates/mcp/tests/c0_loop.rs`,
incluindo igualdade de posições e `world_state_hash` com o `Runtime`
construído a partir dos mesmos arquivos do fixture (cena patchada em
disco + `.physics.json`), o impulso de script determinístico com
trap atômico e o loop inteiro atravessando o transporte real
(spawn do binário `engine-mcp`, JSON-RPC stdio).

## Onde o agente trava / ambiguidades

Nada travou a execução, mas três pontos exigiram conhecimento de fora
do MCP:

1. **`scene_id` vem de fora.** Nenhuma tool lista as cenas do projeto;
   o agente precisou saber `main_hall` do setup. Sem isso, não há como
   descobrir por onde começar só pelo MCP.
2. **`dt` e `seed` são escolha do agente.** O `tick_rate_hz` do
   manifesto e gravidade/substeps do `.physics.json` não são legíveis
   por tool, então não existe dt canônico descobrível; dois agentes
   podem simular o mesmo projeto com dt diferente sem nenhum sinal.
3. **`idempotency_key` é inventada pelo agente.** Funciona, mas a
   convenção de unicidade/escopo não é descoberta pela tool; reusar a
   chave com operações diferentes depende de o agente lembrar o que já
   enviou.

## Script: fora do MCP nesta fatia

A exposição de script ao MCP fica para issue própria:
`simulation-result-v2` (identidade do artefato compilado + inputs
canônicos) e `engine-runtime` promovido a dependência de produção do
MCP, conforme o ADR 0010. O C0 prova script no runtime (impulso
observável, determinístico, trap sem efeito parcial), não pelo MCP.
