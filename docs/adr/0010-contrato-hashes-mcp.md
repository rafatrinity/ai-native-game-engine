# ADR 0010 — Contrato de hashes do MCP e simulação com script

- **Status:** Aceito
- **Data:** 2026-12-28
- **Camada:** `layer:ai-mcp` (issue #68, fatia 3)

## Contexto

A revisão geral multi-IA (2026-12-27) encontrou que MCP e runtime
simulavam mundos diferentes e que os hashes públicos não tinham
significado único: o `state_hash` do `physics_step` compunha estado
físico, hash de bytes do projeto, cena e rotações em texto JSON,
enquanto o `state_hash` do runtime era só o hash interno do mundo.
As fatias 1–2 da issue #68 corrigiram a canonicalização numérica
(`engine-core::canonical`, `-0.0` ≡ `+0.0` e NaN canônico em hashes
semânticos) e unificaram a construção do mundo
(`engine_physics::build_world`, paridade tick a tick provada). Falta
classificar as quebras, separar os hashes por significado e decidir
como a simulação com script entra sem quebrar a paridade (pré-requisito
do C0, issue #69).

## Decisão

### Classificação das quebras

- **Correção de bug dentro da v1:** canonicalização de `-0.0`/NaN e
  rotação em bits canônicos big-endian. O hash semântico estava errado
  (valores semanticamente iguais geravam hashes diferentes); corrigir
  não exige nova versão de contrato. Valores absolutos de
  `revision_hash`, snapshot e `state_hash` mudam apenas para entradas
  com `-0.0`/NaN.
- **Incompatível para consumidores estritos do schema v1:**
  `world_state_hash` e `simulation_result_hash` são campos novos e
  obrigatórios na resposta do `physics_step`. Nenhum campo existente
  muda de nome, tipo ou valor, mas o schema v1 é fechado
  (`additionalProperties: false`): um consumidor que valide a resposta
  contra o schema v1 anterior rejeita os campos novos, e um que exija
  os campos novos rejeita respostas antigas. Não é, portanto, uma
  "adição compatível" sem ressalva — é uma quebra para consumidores
  estritos, assumida deliberadamente dentro da v1 pela estratégia
  abaixo.
- **Estratégia da quebra:** o projeto é pré-1.0, sem consumidores
  externos conhecidos; o único consumidor é o agente do dono, e schema
  e servidor evoluem juntos no mesmo repositório (schema, fixture e
  baseline golden de schemas atualizados no mesmo PR, com revisão
  humana do diff). Não há v2 do contrato MCP por causa desta issue.
  Qualquer consumidor externo futuro exige negociação de versão do
  contrato antes de depender destes campos — a partir daí, adição de
  campo em schema fechado volta a exigir nova versão maior.

### Hashes

- **`world_state_hash`** (novo): hash interno do mundo físico, idêntico
  ao `Runtime::state_hash`. É o hash de paridade pública entre MCP e
  runtime: mesmo fixture, mesmos parâmetros, mesmo valor tick a tick.
- **`simulation_result_hash`** (novo): identifica a execução inteira,
  não só o mundo final. Composição versionada
  (`simulation-result-v1`), nesta ordem: cabeçalho de versão e os
  campos `world` (bytes canônicos do mundo), `ir_hash`, `scene_id`,
  `rotations` (rotações canônicas) e `parameters` (`seed` u64 BE,
  `dt` em bits canônicos BE, ticks simulados u64 BE, substeps u32 BE,
  gravidade em bits canônicos BE por componente). Cada campo entra com
  framing inequívoco — tag ASCII, byte `0x00`, comprimento do payload
  em u64 big-endian e o payload — para nenhuma fronteira entre campos
  variáveis poder deslocar e colidir. Muda com seed/ticks/dt/
  substeps/gravidade/cena/rotação e é estável entre repetições
  idênticas.
- **`state_hash`** (deprecated): mantido com a composição histórica
  exata (mundo canônico + `ir_hash` + cena + rotações canônicas) e
  valor inalterado. Não renomear em silêncio nem mudar a composição;
  código novo usa `world_state_hash` ou `simulation_result_hash`.
  Remoção só em versão maior futura, com ADR próprio.
- **`ir_hash`**: hash de bytes/snapshot exato dos arquivos do projeto
  em ordem determinística de caminho. Não canonicaliza: reformatação,
  espaçamento e `-0.0` textual mudam o valor. É identidade de bytes,
  não identidade semântica; `canonical_ir_hash` só será criado quando
  houver consumidor real.

### Simulação com script sem quebrar a paridade

A simulação com script roda pelo mesmo caminho do runtime: construtor
único de mundo e hooks determinísticos de passo, com seed, `dt` e
substeps idênticos e os hashes acima. O MCP não ganha um caminho
paralelo de script: quando o C0 expuser simulação com script ao
agente, ela chama o mesmo motor de passo do runtime. Assim, o
resultado que o agente vê pelo MCP é o resultado que o runtime
produz, e a paridade provada nas fatias 1–2 continua valendo com
script ligado.

Alternativas rejeitadas:

- **Caminho de script próprio no MCP** (interpretar script no servidor
  MCP com semântica própria): recria exatamente a divergência que a
  #68 fechou; dois motores de passo divergem em gravidade, ordem e
  hash.
- **Renomear `state_hash` para o novo significado:** quebra silenciosa
  de contrato; consumidores comparariam valores de significados
  diferentes sem erro.
- **Remover `state_hash` já na v1:** quebra incompatível sem ganho; a
  deprecação com valor preservado dá caminho de migração.
- **MCP v2 só para os hashes:** a quebra para consumidores estritos é
  real, mas sem consumidores externos e com schema e servidor no mesmo
  repositório, uma v2 agora só criaria duas versões para manter; a
  negociação de versão fica exigida quando houver consumidor externo.

## Consequências

- Agentes e testes passam a comparar paridade pelo
  `world_state_hash` e reprodutibilidade de execução pelo
  `simulation_result_hash`; `state_hash` fica só para compatibilidade.
- O C0 (#69) pode expor simulação com script reutilizando o motor de
  passo do runtime, sem nova semântica de hash.
- Qualquer mudança futura de composição de hash exige novo cabeçalho
  de versão no composto e registro em ADR; nenhuma semântica de hash
  muda em silêncio.
