# Contrato MCP v1 — Ferramentas e Erros Estruturados

Contrato congelado das ferramentas que agentes usam para operar a engine
(issue #3). Os payloads são JSON Schema (Draft 2020-12) em `schemas/mcp/v1/`,
com fixtures válidas/inválidas validadas no CI pelo job `schema-fixtures`.
IDs, caminhos e hashes seguem o IR v1 (`schemas/ir/v1/`,
`docs/architecture/01-ir-and-schemas.md`) — nenhum schema paralelo.

Toda request carrega `contract_version: 1`. Mudança incompatível exige nova
versão maior + ADR, como no IR.

## Ferramentas

| Ferramenta | Request | Response | Natureza |
| :--- | :--- | :--- | :--- |
| `project_validate` | `project-validate.request` | `project-validate.response` | Leitura: valida schemas + regras semânticas, devolve `revision`/`ir_hash` atuais. |
| `scene_get` | `scene-get.request` | `scene-get.response` | Leitura: devolve a cena validada (entidades ordenadas por id, transform com defaults, componentes, environment/extensions), revisão global e hashes. |
| `entity_list` | `entity-list.request` | `entity-list.response` | Leitura: resume as entidades da cena validada (id, nome, parent e tipos de componentes presentes), revisão global e hashes. |
| `scene_patch` | `scene-patch.request` | `scene-patch.response` | Escrita atômica com controle otimista e idempotência. |
| `shader_check` | `shader-check.request` | `shader-check.response` | Leitura: compila Slang para os targets e devolve bindings/hashes. |
| `physics_step` | `physics-step.request` | `physics-step.response` | Simulação determinística headless: `seed` + `dt` fixo + `ticks`, devolve `world_state_hash`/`simulation_result_hash` (e `state_hash` deprecated). |
| `render_capture` | `render-capture.request` | `render-capture.response` | Render headless com passes de debug; detecta black-frame. |
| `regression_diff` | `regression-diff.request` | `regression-diff.response` | Compara baseline (golden) × candidato: SSIM/LPIPS e state hash. |
| `export_build` | `export-build.request` | `export-build.response` | Build do binário nativo standalone; idempotente por chave. Não acopla o core a cloud/streaming (ADR 0003). |

Implementadas e expostas em `tools/list` (6): `project_validate`,
`physics_step`, `scene_get`, `entity_list`, `scene_patch`, `shader_check`.

Declaradas no contrato e ainda não implementadas (3), fora de `tools/list` e com erro
estruturado ao chamar: `render_capture`, `regression_diff`, `export_build`.

## Atomicidade, idempotência e concorrência

- **`scene_patch` é tudo-ou-nada:** todas as `operations` aplicam sobre a
  revisão esperada ou nenhuma aplica. Falha de validação não grava arquivo.
- **Controle otimista:** `base_ir_hash` (hash dos bytes dos documentos IR
  do projeto) e `expected_revision` (revisão global do projeto) são
  obrigatórios. A revisão global persiste em `.engine-state.json`
  (`{"revision": <u64>}`) na raiz do projeto, fora do IR e do `ir_hash`; a
  leitura usa `max(estado, max(extensions["engine:revision"] das cenas))` e a
  escrita atualiza primeiro a cena e depois `.engine-state.json` via
  temp+rename. Divergência retorna `SCENE_REVISION_CONFLICT`
  (`retryable: true`) sem aplicar nada — o agente relê e reaplica.
- **Idempotência:** `scene_patch` e `export_build` exigem
  `idempotency_key`. Repetir a mesma chave com o mesmo payload devolve o
  resultado original sem reaplicar; mesma chave com payload diferente é
  `INTERNAL_IDEMPOTENCY_KEY_REUSE` (`retryable: false`).
- **Leituras** (`project_validate`, `scene_get`, `entity_list`,
  `shader_check`, `physics_step`, `render_capture`, `regression_diff`)
  não mutam o projeto e podem rodar em paralelo. Escritas no mesmo
  projeto são serializadas pelo servidor.
- **Determinismo:** `physics_step` e `render_capture` exigem seed explícita
  quando há simulação/amostragem; `dt` é fixo por request, nunca variável.
- **Orçamento e timeout:** requests caras aceitam `budget`
  (`max_cost_usd`, `max_gpu_minutes`) e `timeout_ms`. Estourar orçamento é
  `BUDGET_EXCEEDED` antes de gastar; timeout é `INTERNAL_TIMEOUT`
  (`retryable: true` para leituras, `false` para escritas sem chave
  confirmada).

## Leitura de cena (`scene_get`/`entity_list`, issue #69 fatia 1)

As duas ferramentas carregam e validam o projeto pelo mesmo caminho das
demais (scan com os tetos da #67, deadline cooperativo e diagnóstico de
erro do projeto devolvido como erro estruturado antes da leitura). Cena
não declarada no manifesto ou documento ausente é `SCENE_NOT_FOUND`.
Entidades saem ordenadas por id, independente da ordem no arquivo.

- **`scene_get`** devolve a cena completa: `scene_id`, `scene_name`,
  `scene_path`, `environment`, entidades com transform (defaults do IR
  v1 materializados) e componentes como declarados, `extensions`,
  diagnósticos não-erro, `revision` global, `ir_hash` (identidade de
  bytes do projeto, ADR 0010) e `scene_revision_hash` (hash semântico
  canônico das entidades de `engine-scene`; não inclui `environment`
  nem `extensions`).
- **`entity_list`** devolve o mesmo cabeçalho de revisão/hashes e um
  resumo por entidade: `entity_id`, `name` quando declarado, `parent`
  e `component_types` únicos ordenados alfabeticamente.
- **Limites de payload, sem truncamento silencioso:** `scene_get`
  aceita até 1.000 entidades e `entity_list` até 10.000; a resposta
  JSON serializada de qualquer uma aceita até 1 MiB. Acima de qualquer
  teto, a chamada falha com `SCENE_RESPONSE_TOO_LARGE` — o agente usa
  `entity_list` para o resumo ou divide a cena. Não há paginação nesta
  fatia.

## Compilação de shader (`shader_check`, issue #91 fatia 1)

Leitura que compila um `.slang` do projeto para SPIR-V pelo pipeline
pinado de `engine-shaders` (o MCP é composition root e depende dele; o
núcleo continua sem conhecer shaders) e devolve `valid`, `bindings`,
`compiled_hashes.spirv` e `diagnostics`. O schema v1 não mudou; as
convenções que ele não expressa são estas, registradas na #91:

- **Entry/stage fixos:** entry point `main`, stage `fragment` (único
  suportado hoje). Shader sem esse entry falha como diagnóstico de
  compilação.
- **`defines` não-vazios** retornam `valid: false` +
  `SHADER_DEFINES_UNSUPPORTED`, sem compilar — nunca ignorados em
  silêncio (compilaria um shader diferente do pedido). `defines: {}` é
  aceito.
- **Targets:** `spirv` compila; `dxil`/`msl` retornam um diagnóstico
  `SHADER_TARGET_UNSUPPORTED` por target (com `details.target`). Só
  targets não suportados ⇒ `valid: false` sem compilar; `spirv` + não
  suportado ⇒ compila (hash/bindings presentes) mas `valid: false`,
  porque nem todo target pedido foi produzido.
- **Bindings:** `set: 0` sempre (descriptor set único, decisão da #71) e
  `binding` é o slot refletido. O kind do Slang mapeia para o enum do
  schema: `constantBuffer` → `uniform_buffer`, `samplerState` →
  `sampler`, `resource` pela forma refletida (`baseShape` de textura →
  `texture`; `structuredBuffer`/`byteAddressBuffer` → `storage_buffer`;
  `accelerationStructure` → `acceleration_structure`). Kind/forma fora
  do mapa é `SHADER_BINDING_KIND_UNSUPPORTED` com `valid: false` e o
  binding omitido — kind nunca é inventado.
- **Erro de ferramenta × diagnóstico:** projeto inválido e caminho
  inseguro/inexistente são erro estruturado da chamada
  (`SHADER_PATH_UNSAFE`/`SHADER_NOT_FOUND` e os códigos de projeto
  existentes); conteúdo, toolchain, defines e targets são diagnósticos
  na resposta com `valid: false` — inclusive toolchain ausente
  (`SHADER_TOOLCHAIN_MISSING`), fonte acima do teto de 2 MiB
  (`SHADER_SOURCE_TOO_LARGE`) e fonte não-UTF-8
  (`SHADER_SOURCE_INVALID`).
- **`#include`:** a compilação roda isolada em diretório temporário;
  includes de arquivos do projeto não são copiados nesta fatia e falham
  como diagnóstico de compilação/include proibido do pipeline — shader
  autocontido é o caso suportado.
- **Segurança e deadline:** `shader_path` relativo dentro do projeto,
  sem `..` e sem symlink em nenhum componente; compilação em diretório
  temporário único fora do projeto (leitura não muta o projeto),
  removido ao final; deadline da compilação =
  `min(timeout_ms, 30 s, restante da chamada)`, repassado a
  `compile_with_timeout` como orçamento global único (conferência de
  identidade e compilação dividem o mesmo deadline absoluto; a
  compilação recebe só o restante) com identidade da toolchain
  conferida (`SLANGC`/PATH, `SLANGC_SHA256` quando definido). Saídas
  do compilador têm tetos próprios (SPIR-V 16 MiB, reflexão 4 MiB)
  com diagnóstico estruturado acima deles.
- **Modelo de ameaça (mutação concorrente):** o servidor local é
  single-writer sem lock entre processos (ver limites do servidor
  local). Mutação concorrente do workspace durante uma chamada — outro
  processo trocando arquivo ou criando symlink entre a validação do
  caminho e a leitura/compilação (janela TOCTOU) — está **fora do
  modelo de ameaça**: as garantias de contenção/sem-symlink valem para
  o estado do projeto estável durante a chamada, como nas demais
  leituras e na escrita do `scene_patch`. Quem roda outro processo
  mutando o projeto em paralelo assume essa janela; fechá-la exigiria
  lock inter-processo ou abertura por descritor com `openat2`, decisão
  de arquitetura própria, não desta fatia.

## Construção única de mundo (issue #68, fatia 2)

`physics_step` (MCP) e `engine-runtime` montam o mundo pela mesma
função, `engine_physics::build_world`, a partir de uma entrada comum
(`WorldConfig` + `BodySpec`): gravidade e substeps vêm do documento
`.physics.json` no MCP e da configuração explícita
(`Runtime::new_with_config`) no runtime; sem declaração, o default
histórico é gravidade nula e um substep. Massa dinâmica default de
1 kg, corpo estático com massa inversa zero, cinemático como erro
estruturado e velocidade inicial zero valem nos dois caminhos, com
paridade de posições e hash provada tick a tick em teste. O MCP não
depende de `engine-runtime` em produção (só em teste de paridade).

## Hashes do `physics_step` (ADR 0010, issue #68 fatia 3)

- **`world_state_hash`**: hash interno do mundo físico, idêntico ao
  `Runtime::state_hash`. É o hash de paridade pública MCP × runtime.
- **`simulation_result_hash`**: composto versionado
  (`simulation-result-v1`) da execução, com framing por campo (tag +
  comprimento u64 BE + payload): mundo canônico + `ir_hash` + cena +
  rotações canônicas + parâmetros (`seed`, `dt`, ticks solicitado e
  simulado, substeps, gravidade). Identifica a execução inteira; um
  halt por NaN não colide com o prefixo executado. É pré-script:
  script/inputs no C0 exigem `simulation-result-v2` com identidade
  do artefato e inputs no composto (ADR 0010).
- **`state_hash`** (**deprecated**, `"deprecated": true` no schema):
  fórmula histórica preservada — o valor só muda para entradas com
  `-0.0`/NaN, pela canonicalização das fatias anteriores da #68 —
  mantido só para compatibilidade. Código novo usa os dois
  campos acima; remoção só em versão maior futura, com ADR próprio.
- **`ir_hash`**: hash de bytes/snapshot exato dos arquivos do projeto,
  sem canonicalização — reformatação e `-0.0` textual mudam o valor.
  Identidade de bytes, não identidade semântica.

Canonicalização de `-0.0`/NaN e rotação em bits canônicos foram
classificadas como correção de bug dentro da v1. Os campos novos são
incompatíveis para consumidores estritos do schema v1 fechado
(`additionalProperties: false`): a quebra é assumida dentro da v1
porque o projeto é pré-1.0, sem consumidores externos conhecidos, o
único consumidor é o agente do dono e schema e servidor evoluem
juntos neste repositório; qualquer consumidor externo futuro exige
negociação de versão antes. Não há MCP v2 por causa da #68.
Simulação com script roda pelo mesmo
motor de passo do runtime (construtor único + hooks determinísticos);
o MCP não tem caminho paralelo de script. Topologia do C0 (ADR
0010): `engine-mcp` promove `engine-runtime` — hoje só
dev-dependency do teste de paridade — a dependência de produção;
executor comum em crate próprio só se o acoplamento doer, com ADR.

## Limites do servidor local (hardening, issue #67)

Sem mudar os schemas v1, o servidor stdio impõe tetos com erro estruturado:

- Linha JSON-RPC de até 1 MiB; acima, erro `-32600` com
  `data.code = INTERNAL_REQUEST_TOO_LARGE` e o servidor segue servindo.
- `physics_step` de até 100_000 ticks por chamada
  (`PHYSICS_INVALID_TICKS` acima disso).
- Scan de projeto de até 10_000 arquivos e 64 MiB somados de documentos
  (`IR_PROJECT_TOO_LARGE` acima disso).
- Deadline por chamada: `timeout_ms` da request ou teto interno de 30 s,
  checado cooperativamente no scan, no despacho e a cada tick; estourar
  cancela o trabalho com `INTERNAL_TIMEOUT`, não só a resposta.
- Idempotência de `scene_patch`: teto de 1_024 entradas (evicção da mais
  antiga) e TTL de 1 h desde a aplicação. A janela de retry segura é o
  TTL; depois de expirar/evictar, a chave pode ser reusada como nova.
- Single-writer: escritas são serializadas dentro do processo; não há
  lock entre processos. A escrita exige contenção na raiz do projeto e
  recusa symlink em qualquer componente do caminho
  (`SCENE_WRITE_PATH_UNSAFE`).
- Leituras de cena: `scene_get` até 1.000 entidades, `entity_list`
  até 10.000 e resposta serializada até 1 MiB nas duas
  (`SCENE_RESPONSE_TOO_LARGE` acima disso, sem truncar).
- Shape declarado vira colisor AABB (box/esfera/cápsula) com colisão
  mínima dinâmico×estático (#70): menor penetração, restituição 0,
  anti-tunneling por segmento; dinâmico×dinâmico, rotação e atrito
  ignorados, e shape mesh sem colisor — tudo declarado em warnings
  estruturados (`PHYSICS_SHAPE_AABB_APPROXIMATION`,
  `PHYSICS_SHAPE_MESH_UNSUPPORTED`), nunca descarte silencioso.
  Material físico e camada de colisão seguem sem efeito, também com
  warning.
- `shader_check`: fonte `.slang` de até 2 MiB, caminho contido no
  projeto sem symlink, deadline de compilação
  `min(timeout_ms, 30 s, restante)` (ver seção própria acima).
- Log JSON por chamada de ferramenta em `stderr` (ferramenta, duração,
  ok/erro, id de correlação, sem payload); `stdout` carrega só JSON-RPC.

## Erros estruturados

Toda falha e todo diagnóstico usam `schemas/mcp/v1/error.schema.json`:
`code`, `severity`, `file`, `line`, `json_pointer`, `message`, `suggestion`,
`retryable` (e `details` opcional). `file`/`line`/`json_pointer` são
`null` quando não se aplicam — nunca omitidos.

Namespaces de código (prefixo obrigatório):

| Namespace | Significado | Exemplos |
| :--- | :--- | :--- |
| `IR_` | Schema/semântica do IR | `IR_SCHEMA_VIOLATION`, `IR_UNSUPPORTED_VERSION`, `IR_DUPLICATE_ID`, `IR_UNRESOLVED_REFERENCE` |
| `SCENE_` | Patch e concorrência de cena | `SCENE_REVISION_CONFLICT`, `SCENE_ENTITY_NOT_FOUND`, `SCENE_INVALID_OPERATION` |
| `SHADER_` | Compilação/reflexão Slang | `SHADER_COMPILE_ERROR`, `SHADER_BINDING_MISMATCH` |
| `PHYSICS_` | Simulação | `PHYSICS_NAN_DETECTED`, `PHYSICS_INVALID_DT` |
| `RENDER_` | Render/captura | `RENDER_BLACK_FRAME`, `RENDER_DEVICE_LOST` |
| `REGRESSION_` | Golden/diff | `REGRESSION_SSIM_BELOW_THRESHOLD`, `REGRESSION_STATE_HASH_MISMATCH` |
| `EXPORT_` | Build standalone | `EXPORT_TARGET_UNSUPPORTED`, `EXPORT_LINK_ERROR` |
| `BUDGET_` | Custo/tempo | `BUDGET_EXCEEDED` |
| `AUTH_` | Permissão | `AUTH_FORBIDDEN` |
| `INTERNAL_` | Servidor | `INTERNAL_TIMEOUT`, `INTERNAL_IDEMPOTENCY_KEY_REUSE` |

Regras: código é estável (nunca reutilizar com outro significado),
`message` explica o fato, `suggestion` traz a correção mínima acionável e
`retryable` diz se repetir a mesma request pode funcionar.
