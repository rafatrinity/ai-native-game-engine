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
| `render_capture` | `render-capture.request` | `render-capture.response` | Captura headless CPU dos passes `color`/`albedo`/`normal`/`depth` (PNGs no projeto); `roughness`/`metallic`/`motion` são diagnóstico; detecta black-frame. |
| `regression_diff` | `regression-diff.request` | `regression-diff.response` | Leitura: compara PNGs baseline (golden) × candidato pelo gate visual C1 (SSIM janela/canal e pior bloco). |
| `export_build` | `export-build.request` | `export-build.response` | Export standalone linux-x64: `game.pak` determinístico + cópia do player em `output_path`; idempotente por chave. Não acopla o core a cloud/streaming (ADR 0003). |

Implementadas e expostas em `tools/list` (9): `project_validate`,
`physics_step`, `scene_get`, `entity_list`, `scene_patch`, `shader_check`,
`render_capture`, `regression_diff`, `export_build`.

Declaradas no contrato e ainda não implementadas (0): nenhuma — as 9
ferramentas do contrato v1 estão implementadas e expostas.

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
- **Lock inter-processo:** `scene_patch` e `export_build` adquirem o
  lock exclusivo `.engine.lock` na raiz do projeto (flock via std, sem
  dependência nova) cobrindo leitura→escrita, com espera limitada pelo
  deadline da chamada. Ocupado até o deadline é `SCENE_PROJECT_LOCKED`
  (`retryable: true`) sem gravar nada; symlink/FIFO/dispositivo no
  caminho do lock é recusado fail-closed. Duas instâncias do servidor
  sobre o mesmo projeto são seguras para essas escritas; o registro de
  idempotência continua por processo (repetir em outro processo um
  patch já aplicado conflita na revisão, nunca reaplica).
- **Leituras** (`project_validate`, `scene_get`, `entity_list`,
  `shader_check`, `physics_step`, `regression_diff`) não mutam o projeto
  e podem rodar em paralelo. Escritas no mesmo projeto são serializadas
  pelo servidor. `render_capture` é leitura da cena com escrita do
  artefato PNG em `artifacts/render/` (ver seção própria): não muta
  documentos IR, mas grava arquivo no projeto.
- **Determinismo:** `physics_step` exige seed explícita; `dt` é fixo por
  request, nunca variável. `render_capture` é função pura de
  cena+resolução (mesmo PNG e mesmo sha256); `seed` é aceita e não
  altera o raster estático.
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
  canônico das entidades de `engine-scene`, incluindo as
  `extensions` de cada entidade em forma canônica independente da
  ordem de chaves — fatia 13 da #157; `extensions` vazia equivale a
  ausente e o hash legado não muda; não inclui `environment` nem as
  `extensions` de nível de cena).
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
- **Diagnósticos de compilação (#10, fatia 2 restante):**
  `SHADER_COMPILE_FAILED` com diagnósticos estruturados do compilador
  expande para um diagnóstico por item em `diagnostics`, sem mudar o
  schema v1: `code` continua `SHADER_COMPILE_FAILED` em todos,
  severidade mapeada para o enum do schema (`fatal error`/`error` →
  `error`, `warning` → `warning`, `note`/`info` → `info`), `file` é o
  `shader_path` do projeto (nunca o caminho temporário do compilador),
  `line` só quando declarada (localização nunca inventada), `message`
  é a mensagem estruturada, `details` traz `column`/`compiler_code`
  quando declarados e o `raw` do item — e, no primeiro item, também
  `raw_output`/`truncated`/`omitted` da visão estruturada, com os
  tetos do parser (64 itens / 64 KiB) valendo. `suggestion` não-vazia
  e `retryable: false`. Falha sem formato reconhecível, e qualquer
  outro código, mantém um único diagnóstico com `line: null` e a
  mensagem bruta preservada, como antes.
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
  single-writer; o lock inter-processo cobre `scene_patch`/
  `export_build`, não esta leitura. Mutação concorrente do workspace
  durante uma chamada — outro
  processo trocando arquivo ou criando symlink entre a validação do
  caminho e a leitura/compilação (janela TOCTOU) — está **fora do
  modelo de ameaça**: as garantias de contenção/sem-symlink valem para
  o estado do projeto estável durante a chamada, como nas demais
  leituras. Quem roda outro processo mutando o projeto em paralelo
  assume essa janela; fechá-la para leituras exigiria lock
  compartilhado ou abertura por descritor com `openat2`, decisão de
  arquitetura própria, não desta fatia.

## Captura de render (`render_capture`, issue #91 fatia 2; debug #48)

Captura determinística dos passes `color`/`albedo`/`normal`/`depth`
sobre o raster CPU de
`engine-render` (o MCP é composition root e depende dele; a aresta
`mcp -> render` já era permitida pela política de fronteiras —
`forbidden_edges.mcp` só contém `export` — e entra sem afrouxar
fronteira alguma). Sem GPU. O schema v1 não mudou; as convenções que
ele não expressa são estas:

- **Vista derivada da câmera:** ortográfica sobre o plano XY, centrada
  na posição declarada da entidade `camera_entity` (que precisa existir
  na cena; ausência é erro de ferramenta `RENDER_CAMERA_NOT_FOUND`),
  com extensão vertical fixa de 10 metros — a largura em metros deriva
  do aspect da resolução pedida. Para corpos AABB, rotação/projeção/FOV
  não são compostos; para malhas glTF (fatia 5 da #141), o pass
  `color` usa pose/projeção reais da câmera nomeada (perspectiva com
  FOV/`near`/`far`, ortográfica com `ortho_size`). Cadeia de `parent`
  é composta como matriz afim de mundo para malha e câmera (fatia 6
  da #143, shear exato); corpos AABB seguem posições declaradas, como
  no `physics_step`. Hierarquia inválida da malha ou da câmera
  (com `parent`) é `RENDER_HIERARCHY_INVALID`, sem PNG parcial e
  sem fallback para pose local; hierarquia inválida de entidade
  sem relação com malha/câmera não reprova a captura. Entidade nomeada
  sem componente `camera` captura mesmo assim, com warning
  `RENDER_CAMERA_COMPONENT_MISSING` — nunca em silêncio. Exceção
  (fatia 15 da #161): se essa entidade tem `mesh_renderer` cujo
  asset declara câmera glTF alcançável da cena default, o pass
  `color` usa a pose/projeção dessa câmera (animação selecionada
  incluída) e o diagnóstico é `RENDER_GLTF_CAMERA_USED` (info) no
  lugar do warning; passes de debug seguem na vista AABB legada e
  o intervalo de `depth` segue o declarado sem componente. Pose
  glTF inválida (shear que impeça extrair rotação ortogonal) é
  `RENDER_INVALID_CAMERA` sem PNG parcial; escala global é ignorada
  conforme glTF 2.0 §3.10.2.
- **Luzes glTF (fatia 16 da #163):** no pass `color` com malhas,
  as luzes `KHR_lights_punctual` alcançáveis da cena default de
  cada asset somam às luzes declaradas na cena (pose entidade ×
  nós, animação selecionada, inner/outer cone do spot), com
  diagnóstico info `RENDER_GLTF_LIGHTS_USED` e contagem; sem luz
  glTF, legado byte a byte. Luz/pose inválida ou total acima de
  `MAX_MESH_LIGHTS` é `RENDER_INVALID_LIGHT` sem PNG parcial —
  nunca truncamento silencioso. Luz glTF não projeta sombra.
- **Corpos:** entidades com `rigid_body`+`shape` box/esfera/cápsula
  viram AABB pela mesma conversão do C1 (`shape_half_extents`),
  meia-extensões multiplicadas por `|scale|`; pintados estáticos →
  cinemáticos → dinâmicos, desempate por id (dinâmico sobre estático,
  como no golden do C1; cinemático usa a cor de dinâmico). Rotação não
  entra no AABB. Shape `mesh` não tem extensão conhecida: warning
  `RENDER_SHAPE_UNSUPPORTED`. `mesh_renderer` importa o glTF contido
  no projeto (path/`sha256` conferidos, dependências relativas
  contidas, symlink/escape recusados; ausente/inválido é erro
  estruturado antes de publicar) e desenha no `color` pelo raster PBR
  CPU das fatias #127–#139; com malhas, corpos ficam fora do `color`
  e passes de debug seguem AABB, ambos com diagnóstico explícito. Shape/transform inválidos são erro
  `RENDER_INVALID_ENTITY`/`RENDER_INVALID_TRANSFORM`.
- **Passes:** sem `mesh_renderer`, `color` usa o raster legado por
  ordem de pintura (estáticos → cinemáticos → dinâmicos), byte a byte
  como antes, mesmo pedido junto com debug; com malhas, `color` é o
  frame PBR das malhas. `albedo`/`normal`/`depth` usam o
  produtor CPU da #48 com depth test pela face frontal
  (`z + half_extents[2]`, câmera em `+z`): albedo é a cor base sem
  sombreamento, normal é a face frontal `(0,0,1)` codificada
  `[128,128,255]` sobre fundo preto e depth é cinza (perto claro)
  sobre o intervalo derivado da câmera,
  `depth_near_z = camera_z - near` e `depth_far_z = camera_z - far`;
  sem componente `camera`, o intervalo declarado é
  `camera_z ± 5 m`, junto do warning
  `RENDER_CAMERA_COMPONENT_MISSING`. Componente com `near`/`far`
  inválidos ou intervalo não-finito é `RENDER_INVALID_CAMERA`, sem
  captura. `roughness`/`metallic`/`motion` não têm dado no snapshot e
  retornam um diagnóstico `RENDER_PASS_NOT_SUPPORTED` por pass (com
  `details.pass`), sem imagem fingida nem descarte silencioso; os
  demais passes no mesmo pedido capturam normalmente (parcialidade
  espelhando os targets do `shader_check`). `images` segue a ordem
  pedida, sem duplicatas.
- **`frame`/`seed`/`budget`:** `frame > 0` é diagnóstico
  `RENDER_FRAME_NOT_SUPPORTED` sem captura (não há simulação nesta
  ferramenta; a captura é da cena como declarada, frame 0). `seed` é
  aceita e não altera o raster estático determinístico. `budget` é
  trivialmente atendido: custo e minutos de GPU do caminho CPU são
  zero.
- **Animação declarativa (fatia 13 da #157):** entidade com
  `mesh_renderer` e `extensions["engine:animation"] = {"index":
  <u64>, "time_seconds": <finito >= 0, opcional, default 0>}` amostra
  essa animação do asset em `time_seconds` no frame 0 (schema v1
  inalterado; é a superfície namespaced de `extensions` da
  entidade). Sem a extensão, pose de repouso legada byte a byte.
  Seleção malformada (forma, chave desconhecida, tempo
  negativo/não-finito), sem `mesh_renderer` ou com índice fora do
  asset é erro de ferramenta `RENDER_INVALID_ANIMATION` com pointer
  `/entities/<i>/extensions/engine:animation`, antes de publicar
  qualquer PNG — inclusive em pedido só de passes de debug, que
  importa o asset para conferir o índice. A animação amostrada pode
  conter canal morph `weights` (fatia 14 da #159), deformado no
  render CPU sem mudança de schema. Blend/loop/IK e frame > 0
  ficam fora.
- **Backend declarativo (fatia 19 da #169):** uma entidade com
  `extensions["engine:render"] = {"backend": "cpu" | "vulkan-pbr"}`
  seleciona o backend do pass `color` de mesh (schema v1
  inalterado). Ausente ou `"cpu"` é o raster CPU legado byte a
  byte. `"vulkan-pbr"` renderiza PBR por fragmento no Vulkan
  lavapipe (fatia 18), exige servidor compilado com a feature
  `vulkan` do `engine-mcp`, `slangc` pinado em runtime, ao menos um
  `mesh_renderer` e vista perspectiva (câmera da cena ou câmera
  glTF perspectiva com `far` e aspecto do frame); sucesso emite
  diagnóstico `RENDER_VULKAN_PBR_USED`. Seleção malformada ou em
  mais de uma entidade é `RENDER_INVALID_RENDER_BACKEND`; sem
  feature `RENDER_VULKAN_NOT_COMPILED`, sem mesh
  `RENDER_VULKAN_REQUIRES_MESH`, sem vista perspectiva
  `RENDER_VULKAN_REQUIRES_PERSPECTIVE` — todos antes de publicar
  PNG, sem fallback silencioso para CPU. Passes de debug seguem
  CPU. O player standalone honra a mesma extensão com códigos
  `EXPORT_PLAYER_*` equivalentes.
- **Artefato:** um PNG por pass produzido em
  `artifacts/render/<scene_id>-<pass>-<hash16>.png`, onde `hash16` são
  os 16 primeiros hex do sha256 dos bytes do PNG — caminho
  determinístico e endereçado por conteúdo: mesma cena+resolução ⇒
  mesmo PNG, mesmo caminho, mesmo `sha256` na resposta (com `path`
  relativo, `width`/`height`). Cada captura publica primeiro,
  atomicamente, os aliases estáveis
  `artifacts/render/<scene_id>-<pass>.png` de todos os passes
  produzidos, com os mesmos bytes (issue #97), e só depois os
  artefatos por conteúdo — é o alias que o `regression_diff` pareia
  por cena, e falha/deadline entre as publicações deixa os aliases já
  com a captura atual e artefatos ausentes, nunca alias antigo
  aprovando cena mudada. A escrita é atômica (temporário no mesmo
  diretório + `rename`), recusando symlink em qualquer componente do
  destino e alvo existente que não seja arquivo regular
  (`RENDER_ARTIFACT_PATH_UNSAFE`), com contenção revalidada
  imediatamente antes do `rename`. Artefatos contam como arquivos no
  scan do projeto (teto de 10.000), mas não como documentos IR nem no
  `ir_hash`; o endereçamento por conteúdo limita o acúmulo a capturas
  distintas.
- **`black_frame`/`render_ms`:** com frame `color` (ou, sem ele,
  `albedo`), `black_frame` é `mean_luma < 0,01` desse frame (limiar
  `min_mean_luma` do baseline do gate visual), com warning
  `RENDER_BLACK_FRAME` e o PNG gravado mesmo assim; só
  `normal`/`depth` ou nenhum frame produzido ⇒ `black_frame: true` —
  não finge sucesso. `render_ms` é o tempo total da
  captura no servidor (carga, raster, encode e escrita); varia entre
  chamadas e não entra no PNG nem no hash.
- **Limites e deadline:** resolução de até 4096 por eixo e 8.388.608
  pixels só com `color`, 2.097.152 pixels com qualquer pass de debug
  (quatro frames + buffer de profundidade + PNGs aguardando os
  aliases; cobre 1920×1080) (`RENDER_RESOLUTION_TOO_LARGE`; eixo
  zero/ausente é
  `RENDER_INVALID_RESOLUTION`), cena de até 10.000 entidades e
  trabalho de raster de até 268.435.456 pixel-corpos somando as
  varreduras de `color` e de debug quando ambas são pedidas
  (`RENDER_SCENE_TOO_LARGE`), PNG de até 36 MiB
  (`RENDER_CAPTURE_TOO_LARGE`). Projeto/cena inválidos são erro de
  ferramenta pelo mesmo caminho das leituras (`SCENE_NOT_FOUND` e os
  códigos de projeto existentes), antes de qualquer escrita. Deadline
  efetivo `min(timeout_ms, 30 s, restante da chamada)`, checado
  cooperativamente na carga, na coleta de corpos e **dentro** do
  raster e do encode via checkpoints de `engine-render`
  (`rasterize_ortho_cancellable`/`rasterize_debug_ortho_cancellable`/`encode_png_cancellable`, blocos de
  linhas/corpos e de bytes; o núcleo não lê relógio). Deadline
  vencido no meio é `INTERNAL_TIMEOUT` sem publicação parcial de
  cada arquivo (entre as publicações, vale a ordem alias → artefato
  acima). A escrita grava
  em blocos com checkpoint entre eles e imediatamente antes do
  `sync_all` e do `rename` — deadline vencido durante a escrita não
  sincroniza nem renomeia, e o temporário é removido; só `sync_all` e
  `rename` são unidades não-interrompíveis.
- **Modelo de ameaça (mutação concorrente):** o mesmo do
  `shader_check`: servidor local single-writer e esta escrita de
  artefato fora do lock inter-processo de `scene_patch`/`export_build`;
  outro processo trocando diretório/arquivo por
  symlink entre a validação do destino e o `rename` (janela TOCTOU)
  está **fora do modelo de ameaça**. As garantias de
  contenção/sem-symlink valem para o estado do projeto estável
  durante a chamada, com revalidação imediatamente antes do `rename`;
  fechá-la exigiria estender o lock a esta ferramenta ou `openat2`,
  decisão de arquitetura própria, não desta fatia.


## Diff de regressão visual (`regression_diff`, issue #91 fatia 3)

Leitura que compara PNGs baseline (golden) × candidato pelo gate
visual CPU de `engine-render` (`evaluate_windowed`, o mesmo do C1) e
devolve `passed`, `results` por teste e `diagnostics`. Não muta o
projeto. O schema v1 não mudou; as convenções que ele não expressa
são estas:

- **Refs são diretórios do projeto:** `baseline_ref` e
  `candidate_ref` são diretórios relativos dentro do projeto (não
  ref Git nem `ir_hash` nesta fatia), sem `..`, sem symlink em nenhum
  componente e com o charset de `relativePath` do IR v1
  (`REGRESSION_PATH_UNSAFE`); ref explícita inexistente ou que não é
  diretório é erro de ferramenta (`REGRESSION_REF_NOT_FOUND`/
  `REGRESSION_PATH_UNSAFE`). `candidate_ref` ausente é
  `artifacts/render` (saída do `render_capture`); esse diretório
  ainda não existir não é erro de ferramenta — é o lado candidato
  vazio, e os testes da baseline viram `error`
  `REGRESSION_CANDIDATE_MISSING`.
- **Testes são arquivos:** cada teste é `<test_id>.png` nos dois
  diretórios, sem recursão; outros arquivos são ignorados. `tests`
  ausente/vazio é a união ordenada dos stems `.png` dos dois lados;
  lista explícita preserva a ordem pedida e exige `stableId` únicos
  (`REGRESSION_INVALID_TEST_ID`). PNG com stem fora de `stableId` não
  pode virar resultado: diagnóstico de erro agregado
  `REGRESSION_TEST_ID_INVALID` (contagem e exemplos) e `passed:
  false` — nunca descarte silencioso.
- **Pareamento por cena (issue #97):** stem
  `<scene>-<pass>-<hash16>` (artefato endereçado por conteúdo do
  `render_capture`, pass em `color`/`albedo`/`normal`/`depth`)
  canonicaliza para o teste `<scene>-<pass>` quando o alias estável
  `<scene>-<pass>.png` existe num dos lados. O
  candidato comparado é sempre o alias (captura mais recente da
  cena) — sem alias no candidato, `REGRESSION_CANDIDATE_MISSING`,
  nunca fallback para o artefato por conteúdo; o baseline é o alias
  ou, sem ele, o arquivo por conteúdo nomeado. União automática
  deduplica alias + artefatos da mesma
  cena num único teste. Artefato antigo nunca aprova cena mudada: a
  mudança reprova por SSIM (`failed`), no `tests` explícito no nome
  antigo e no automático. Sem alias em nenhum lado, pareamento
  literal `<test_id>.png` (diretórios legados/genéricos).
- **Gate fixo do C1:** limiares do baseline v2
  (`min_mean_luma=0,01`, `min_ssim=0,98`,
  `min_worst_block_ssim=0,98`) aplicados a candidato × baseline;
  request não os rebaixa. O `ssim` do resultado é o `mean_ssim`
  janela/canal grampeado em `[0, 1]` (o valor bruto vai em
  `details`); pior bloco, canal, luminância média e métrica
  reprovada vão em `details` do diagnóstico do resultado
  (`REGRESSION_GATE_PASSED` info, `REGRESSION_SSIM_BELOW_THRESHOLD`
  ou `REGRESSION_BLACK_FRAME`). `lpips` e `state_hash_match` são
  omitidos: não são medidos nesta fatia e nunca são inventados.
  `budget` é trivialmente atendido: custo e minutos de GPU do
  caminho CPU são zero.
- **PNG suportado:** só o subconjunto do encoder da engine (RGBA
  8-bit, filtro 0, zlib stored — o que `render_capture` e o golden
  produzem). PNG fora dele ou corrompido é `error` do teste
  (`REGRESSION_INVALID_PNG`), não sucesso fingido; decoder PNG geral
  é fatia própria se um dia entrar.
- **Status e `passed` geral:** `passed`/`failed` pelo gate; `error`
  para arquivo ausente num lado (`REGRESSION_BASELINE_MISSING`/
  `REGRESSION_CANDIDATE_MISSING`), PNG inválido, dimensões
  divergentes (`REGRESSION_DIMENSION_MISMATCH`), symlink/não-regular
  (`REGRESSION_PATH_UNSAFE`) e limites (`REGRESSION_IMAGE_TOO_LARGE`),
  sempre com diagnóstico estável e sem `ssim` fingido. `passed`
  geral exige ao menos um teste e todos `passed`, sem diagnóstico
  de erro no topo: zero testes é `passed: false` +
  `REGRESSION_NO_TESTS` (fail-closed).
- **Limites e deadline:** até 256 testes por chamada (união ou
  lista; excesso é `REGRESSION_TOO_MANY_TESTS`, sem truncar em
  silêncio), listagem de até 10.000 entradas por diretório
  (`REGRESSION_REF_TOO_LARGE`), arquivo PNG de até 36 MiB, frame de
  até 4096 por eixo e 8.388.608 pixels (conferidos no IHDR antes do
  decode e de novo no frame decodificado) e trabalho total limitado
  **antes** de decodificar — até 268.435.456 pixels somados dos
  dois lados e 512 MiB de arquivo somados, por sondagem de
  cabeçalho/tamanho (`REGRESSION_WORK_TOO_LARGE`). Projeto inválido
  é erro de ferramenta pelo mesmo caminho das leituras, antes de
  qualquer comparação. Deadline efetivo
  `min(timeout_ms, 30 s, restante da chamada)`, checado
  cooperativamente na carga, na listagem, entre testes, na leitura
  em blocos e **dentro** do decode e do SSIM via checkpoints de
  `engine-render` (`decode_png_cancellable`/
  `evaluate_windowed_cancellable`, blocos de bytes e linhas de
  blocos; o núcleo não lê relógio). Deadline vencido no meio é
  `INTERNAL_TIMEOUT` sem resultado parcial; só a luminância média de
  um frame (limitado pelos tetos de pixels) é unidade
  não-interrompível, com checkpoint antes.
- **Modelo de ameaça (mutação concorrente):** o mesmo do
  `shader_check`/`render_capture`: servidor local single-writer, sem
  lock para esta leitura; outro processo trocando diretório/arquivo
  por symlink entre a validação do ref e a leitura (janela TOCTOU)
  está **fora do modelo de ameaça**. As garantias de
  contenção/sem-symlink valem para o estado do projeto estável
  durante a chamada; fechá-la exigiria lock inter-processo ou
  `openat2`, decisão de arquitetura própria, não desta fatia.

## Export standalone (`export_build`, issue #13)

- **Target:** só `linux-x64` nesta fatia. `windows-x64`, `macos-arm64`
  e `steamdeck` devolvem `EXPORT_TARGET_UNSUPPORTED` estruturado —
  nunca um artefato falso. O perfil (`release`/`debug`) não recompila:
  seleciona qual build do player foi fornecida, registrado em
  diagnóstico `info` (`EXPORT_PROFILE_PREBUILT_PLAYER`).
- **Pacote:** `game.pak` v1 determinístico (formato em
  `engine_ir::pak`, reexportado por `engine-export`): magic,
  manifesto JSON canônico com `path`/`size`/`sha256` por arquivo
  ordenado por path, hash do manifesto e payload concatenado — sem
  timestamps nem ordem de filesystem. Entram `project.toml`,
  `*.scene.json`, `*.physics.json`, `*.material.json` e os `.wasm`
  referenciados pelas cenas (cenas/chunks e materiais referenciados
  também são conferidos). Asset referenciado ausente é
  `EXPORT_ASSET_MISSING` nomeando o path, antes de qualquer escrita.
  Mesh/textura ficam fora desta fatia (player headless; assets de
  render são o `engine-assets` planejado).
- **Saída:** `output_path` é o executável do jogo relativo à raiz do
  projeto (cópia do player standalone `engine-player`, modo 0755) e o
  `game.pak` é gravado ao lado dele, pela escrita contida/anti-symlink
  do `render_capture`, com publicação transacional do par nas duas
  implementações: os dois destinos são validados (diretório ou
  não-regular é recusado) e os dois temporários e backups (hard link
  dos originais) são preparados antes do primeiro `rename` (pacote
  primeiro, executável por último); falha na segunda publicação —
  ou deadline entre elas, no MCP — faz rollback da primeira,
  preservando a versão anterior dos dois arquivos. A identidade
  (dev+ino, Unix) de cada destino original é registrada na
  preparação e revalidada imediatamente antes de cada `rename`
  nas duas implementações: destino substituído concorrentemente
  (antes da publicação ou entre os dois renames) aborta com
  rollback preservando o arquivo concorrente, e o original do
  lado substituído fica no backup nomeado no erro. Modificação
  in-place do mesmo inode por escritor concorrente não muda a
  identidade e está fora do modelo single-writer (sem lock
  inter-processo novo), como a janela residual entre revalidar e
  renomear. `output_path` com o mesmo caminho normalizado do
  `game.pak` ao lado (`game.pak` na raiz ou `dist/game.pak`, por
  exemplo) é recusado com `EXPORT_OUTPUT_PATH_UNSAFE` antes de
  qualquer escrita, nas duas implementações (`export_build` e
  `engine-export::export_project`). O mesmo erro recusa executável
  ou `game.pak` com o mesmo caminho normalizado de um arquivo
  empacotado do projeto (manifesto, cena ou asset referenciado) nas
  duas implementações, preservando os originais. A resposta traz
  `artifact` (path/sha256/size do executável), `build_ms` e
  diagnósticos, incluindo `EXPORT_PAK_WRITTEN` com
  sha256/tamanho/arquivos do pacote.
- **Player:** localizado por `ENGINE_PLAYER_BIN` ou como
  `engine-player` irmão do executável do servidor; ausente/vazio é
  `EXPORT_PLAYER_NOT_FOUND` acionável. O player roda fora do
  workspace, sem rede/MCP: lê o `game.pak` ao lado do executável (ou
  argumento), verifica todos os hashes (adulterado/truncado/ausente é
  erro), carrega a cena de entrada, anexa o script WASM referenciado
  por ela (no máximo um módulo distinto nesta fatia) e roda N ticks
  (`--ticks`, default 60; seed de `determinism.default_seed` ou
  `--seed`; `dt = 1/tick_rate_hz`; gravidade/substeps do
  `.physics.json` empacotado), imprimindo `state_hash` — o mesmo
  `world_state_hash` do `physics_step` para cena/seed/dt/ticks iguais.
  O frame gráfico amostra a animação selecionada por
  `extensions["engine:animation"]` (fatia 13 da #157) no tempo
  determinístico da simulação, `ticks / tick_rate_hz` — mesma
  entrada/ticks/seed ⇒ mesmo `frame_hash`; o `time_seconds`
  declarado não define o instante do frame final do player (vale
  para o `render_capture` MCP, frame 0). Seleção
  malformada/sem `mesh_renderer`/índice fora do asset é
  `EXPORT_PLAYER_INVALID_ANIMATION`, sem frame parcial.
- **Idempotência/deadline:** o registro compartilhado com o
  `scene_patch` (mesma chave+payload devolve a resposta original sem
  reexportar) e checkpoints do deadline no scan, nos assets e entre
  blocos de escrita.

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
  halt por NaN não colide com o prefixo executado. É o composto de
  execuções **sem script**; com script vale o v2 abaixo.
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
o MCP não tem caminho paralelo de script. `engine-mcp` promoveu
`engine-runtime` a dependência de produção (ADR 0010, residual da
#8); executor comum em crate próprio só se o acoplamento doer, com
ADR.

## Script no `physics_step` (residual da #8)

Cena com componente `script` executa o módulo WASM referenciado pelo
`Runtime` (`attach_script` + um `step` por tick, deadline checado
entre ticks), com os limites do ADR 0009. No máximo um módulo
distinto por cena e entry só `on_tick` — mais de um módulo ou entry
diferente é erro estruturado explícito, espelhando o player. O
módulo é lido contido na raiz do projeto (relativo `.wasm`, sem
`..`/backslash, symlink em qualquer componente recusado, teto de
16 MiB com leitura limitada); ausente é `PHYSICS_SCRIPT_NOT_FOUND`
nomeando o módulo. Trap/limite do guest é erro de ferramenta com o
código do runtime/script (`PHYSICS_SCRIPT_FAILED` etc.), sem sucesso
parcial e sem persistir nada; estado não-finito interrompe com
`nan_detected: true` sobre o último tick confirmado. A resposta
ganha `script_module`/`script_hash` (sha256 dos bytes do `.wasm`) e
o `simulation_result_hash` usa o composto `simulation-result-v2`:
campos da v1 na mesma ordem + `script` (módulo + hash do artefato,
com framing) + `inputs` canônicos (vazio nesta fatia; `inputs`
não-vazio segue `PHYSICS_UNSUPPORTED_INPUT`). Sem script, caminho,
resposta e composto v1 ficam byte a byte como estavam.

Hot-reload como experiência do agente (ADR 0012, residual final da
#8): request opcional `script_reload: {module, after_ticks}` declara
um evento determinístico dentro da chamada — anexa o módulo da cena,
executa `after_ticks`, tenta `reload_script(candidato)` preservando
mundo e região de estado declarada e executa os ticks restantes, sem
sessão escondida entre chamadas (a chamada segue pura/idempotente).
Candidato inválido mantém o módulo anterior ativo, os ticks restantes
executam com ele e a resposta traz diagnóstico
`PHYSICS_SCRIPT_RELOAD_FAILED` com código/mensagem do runtime;
halt não-finito antes do ponto declara
`script_reload_attempted: false`. A resposta ganha
`script_reload_module`/`script_reload_hash`/
`script_reload_after_ticks`/`script_reload_attempted`/
`script_reload_applied` e o composto vira `simulation-result-v3`
(campos da v2 + `script_reload` com candidato, ponto e desfecho).
Sem `script_reload`, composto v2 byte a byte como estava.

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
- Single-writer: escritas são serializadas dentro do processo e, para
  `scene_patch`/`export_build`, entre processos pelo lock
  `.engine.lock` (ver Atomicidade). A escrita exige contenção na raiz
  do projeto e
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
- `render_capture`: resolução de até 4096 por eixo e 8.388.608 pixels,
  cena de até 10.000 entidades, trabalho de raster de até 268.435.456
  pixel-corpos, PNG de até 36 MiB, artefato contido em
  `artifacts/render/` sem symlink e deadline efetivo
  `min(timeout_ms, 30 s, restante)` (ver seção própria acima).
- `regression_diff`: até 256 testes, PNG de até 36 MiB, frame de até
  4096 por eixo e 8.388.608 pixels, trabalho total de até
  268.435.456 pixels somados e 512 MiB de arquivo somados, refs
  contidos no projeto sem symlink e deadline efetivo
  `min(timeout_ms, 30 s, restante)` (ver seção própria acima).
- Log JSON por chamada de ferramenta em `stderr` (ferramenta, duração,
  ok/erro, id de correlação, sem payload); `stdout` carrega só JSON-RPC.

## Robustez do transporte e do `scene_patch` (fuzzing determinístico, fatia 3b da #72)

`crates/mcp/tests/fuzz_properties.rs` muta sementes válidas com RNG
próprio semeado (splitmix64, sem dependência nova), no mesmo desenho da
fatia 3a do parser IR: truncar, trocar byte (incl. UTF-8 inválido no
transporte), apagar/duplicar trecho, injetar token hostil e aninhamento
profundo, mais entradas degeneradas e linha acima do teto de 1 MiB.
Propriedades no CI existente, com orçamento fixo de iterações: o
transporte nunca quebra — toda saída é envelope JSON-RPC 2.0 com
`result` xor `error`, respostas nunca excedem as linhas de entrada, o
servidor segue respondendo após o lote hostil e o mesmo lote produz as
mesmas respostas; o `scene_patch` mutado (envelope completo e
`operations` com envelope íntegro, sobre fixture descartável resetada
por execução) nunca quebra — `Err` é sempre erro estruturado com a cena
em disco byte a byte intacta, `Ok` avança a revisão exatamente 1 com o
projeto resultante válido, e a mesma entrada sobre o mesmo estado
inicial produz o mesmo desfecho e os mesmos bytes finais.
libFuzzer/cargo-fuzz (toolchain nightly) não é usado.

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
| `RENDER_` | Render/captura | `RENDER_PASS_NOT_SUPPORTED`, `RENDER_CAMERA_NOT_FOUND`, `RENDER_BLACK_FRAME` |
| `REGRESSION_` | Golden/diff | `REGRESSION_SSIM_BELOW_THRESHOLD`, `REGRESSION_STATE_HASH_MISMATCH` |
| `EXPORT_` | Build standalone | `EXPORT_TARGET_UNSUPPORTED`, `EXPORT_ASSET_MISSING`, `EXPORT_PLAYER_NOT_FOUND`, `EXPORT_PAK_HASH_MISMATCH` |
| `BUDGET_` | Custo/tempo | `BUDGET_EXCEEDED` |
| `AUTH_` | Permissão | `AUTH_FORBIDDEN` |
| `INTERNAL_` | Servidor | `INTERNAL_TIMEOUT`, `INTERNAL_IDEMPOTENCY_KEY_REUSE` |

Regras: código é estável (nunca reutilizar com outro significado),
`message` explica o fato, `suggestion` traz a correção mínima acionável e
`retryable` diz se repetir a mesma request pode funcionar.
