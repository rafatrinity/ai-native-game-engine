# 06 — Pipeline de shaders Slang

Crate: `crates/shaders` (`engine-shaders`). Origem: fatia 1 da #10;
hardening das fatias 1–2 da #71 (revisão geral multi-IA, 2026-12-27);
proveniência do contrato de artefatos na fatia 3 da #49 (única
dependência interna: a crate folha `engine-artifact`); cache em disco
endereçado pela identidade e diagnósticos completos na fatia 2 da #10
(inclusive a integração dos diagnósticos estruturados à resposta do
`shader_check`, em `crates/mcp`).
A fatia 3 da #71 (isolamento de build de código gerado por IA e
autenticidade de artefatos como gate do M5) foi entregue no ADR 0011
com validador em `engine-export`; não é coberta aqui.

## Toolchain pinada

- Versão: `SLANG_VERSION` em `crates/shaders/src/lib.rs` (hoje `2026.21`).
- Tarball oficial linux-x86_64: `SLANG_TARBALL_URL`, com SHA-256 pinado
  em `SLANG_TARBALL_SHA256`. Atualizar versão/URL/hash é mudança
  explícita que invalida cache e goldens.
- Quem baixa verifica o checksum antes de extrair/usar:
  `verify_tarball_sha256`/`verify_tarball_file` no crate e
  `sha256sum --check` no job de CI. Divergência é
  `SHADER_TOOLCHAIN_CHECKSUM`, nunca aviso ignorável.
- O binário é localizado via `SLANGC` ou PATH. Ausência é
  `SHADER_TOOLCHAIN_MISSING`, falta de permissão de execução é
  `SHADER_TOOLCHAIN_NOT_EXECUTABLE` e outra falha ao executar é
  `SHADER_TOOLCHAIN_SPAWN_FAILED` — diagnósticos distintos porque a
  correção de cada um é distinta. Não há fallback silencioso para
  outra versão ou compilador.

## Identidade do executável

Conferida com cache por caminho resolvido por processo
(`verify_toolchain`), chaveado também pelo conteúdo atual e pelo hash
esperado: em cache hit o SHA-256 do arquivo é recalculado e confrontado
com o hash verificado e com `SLANGC_SHA256` quando definido — conteúdo
trocado no mesmo caminho força reverificação completa e hash esperado
divergente retorna `SHADER_TOOLCHAIN_CHECKSUM` sem executar o binário:

1. Lê o binário e calcula o SHA-256. Se `SLANGC_SHA256` estiver
   definido no ambiente, divergência retorna
   `SHADER_TOOLCHAIN_CHECKSUM` **antes** de executar qualquer coisa.
2. Roda `slangc -version` com timeout e exige a saída exatamente igual à versão pinada (após aparar as bordas; conter a pinada como substring, ex. `2026.210`, reprova);
   divergência é `SHADER_TOOLCHAIN_VERSION`.

O spawn do `slangc` (verificação e compilação) retenta por janela
curta e limitada quando o SO responde ETXTBSY (os error 26,
executável aberto para escrita — janela transitória típica de `fork`
concorrente herdando fd de escrita, #116). O deadline do retry é
**best-effort, sem garantia absoluta**: a espera planejada termina
antes do limite e o limite é reconferido antes de cada retry, mas
preempção entre a conferência e a syscall de spawn pode fazer um
retry começar depois do deadline — janela impossível de fechar em
userspace. Nesse caso o processo tardio é morto/colhido e o erro
ETXTBSY anterior é o resultado (nenhum retry tardio segue rodando
nem produz saída aceita, embora possa ter existido brevemente).
Persistindo além do teto da chamada segue diagnóstico estruturado.
Nenhum outro erro de spawn é retentado.

`verify_toolchain_at(path, expected_sha256, timeout)` faz a mesma
conferência sem cache. `compile_with_toolchain` recebe executável e teto
explícitos e não lê o ambiente (sem `SLANGC_SHA256`), mas compartilha o
cache por caminho. `compile_with_timeout` (fatia 1 da #91) é a API
mínima do consumidor MCP: toolchain do ambiente (`SLANGC`/PATH,
`SLANGC_SHA256` valendo) com teto explícito — o `shader_check` repassa
`min(timeout_ms, 30 s, restante da chamada)` sem resolver o executável
por fora. Nas duas APIs de compilação o teto é **orçamento global
único** (#92): um deadline absoluto monotônico nasce na entrada, a
conferência de identidade consome dele e a compilação recebe só o
restante recalculado — verify lento não ganha teto novo para compilar,
e orçamento esgotado antes de uma etapa é `SHADER_COMPILE_TIMEOUT`
sem executar a etapa.

## Compilação

- Cada compilação roda em diretório único `compile-<pid>-<nonce>`
  dentro de `work_dir`, criado com `create_dir` e removido ao final
  (inclusive em erro/timeout). Compilações concorrentes no mesmo
  `work_dir` não compartilham arquivos.
- Teto de tempo `COMPILE_TIMEOUT` (30 s) em `compile()`; o teto de
  `compile_with_toolchain` é parâmetro. Esse teto é o deadline de
  execução do filho, não o tempo máximo total de retorno: depois do
  estouro ainda há esperas de limpeza, cada uma com limite próprio e
  sequenciais — até 1 s confirmando a morte do grupo, até 2 s colhendo
  o filho e até 2 s por pipe —, então o retorno pode passar do teto em
  até ~7 s no pior caso (nunca sem limite). O mesmo vale para o caminho
  em que o filho sai mas um descendente segura os pipes: folgas
  limitadas, somando além do fim da execução. Em Unix o filho roda em
  grupo de processos próprio e o estouro mata o grupo inteiro
  (descendentes inclusive), retornando `SHADER_COMPILE_TIMEOUT`. O sinal
  ao grupo vai pelo utilitário `kill` em caminho absoluto (`/bin/kill`
  ou `/usr/bin/kill`, nunca pelo PATH — o workspace proíbe `unsafe` e
  `libc` não é dependência direta) e a morte do grupo é sondada com
  `kill -s 0` sob teto curto, colhendo o filho durante a espera. A sonda
  tem três estados — grupo vivo, grupo inexistente (ESRCH, "No such
  process") e inconclusiva (erro de execução, permissão ou saída
  inesperada) — e só o estado inexistente autoriza declarar a morte
  confirmada; falha do utilitário nunca é lida como morte. Se o
  utilitário faltar/falhar ou a morte não confirmar, o detalhe do
  diagnóstico declara a árvore **não confirmada** encerrada (com o
  motivo), em vez de fingir a garantia; fora de Unix só o processo
  direto é encerrado e o detalhe diz isso. Toda espera — filho e
  pipes — tem deadline.
- stdout/stderr são drenados por threads leitoras via canal, sem
  deadlock de pipe, com orçamento de 1 MiB acumulados por stream:
  excedente continua sendo drenado e descartado, com marcador de
  truncamento anexado. O teto limita duração e volume em memória.
- Saídas com tetos explícitos (#92): SPIR-V até `MAX_SPIRV_BYTES`
  (16 MiB, `SHADER_SPIRV_TOO_LARGE` acima) e JSON de reflexão até
  `MAX_REFLECTION_BYTES` (4 MiB, `SHADER_REFLECTION_TOO_LARGE` acima),
  conferidos por tamanho antes da leitura e por leitura limitada a
  teto + 1 byte — compilador que produz saída gigante é diagnóstico
  estruturado, nunca alocação sem limite nem truncamento silencioso.
- Saída: SPIR-V, `spirv_hash` (`sha256:<hex>`), bindings refletidos e
  `provenance` (ver "Proveniência" abaixo); bindings
  ordenados por slot, cada um com `kind` do Slang e `base_shape`
  (`type.baseShape` da reflexão, quando emitido — é o que distingue
  textura de storage buffer dentro do kind genérico `resource`; o
  `shader_check` mapeia kind+forma para o enum do contrato MCP e
  diagnostica o que estiver fora do mapa). `baseShape` presente mas não
  textual é `SHADER_REFLECTION_INVALID`. Falha do compilador é
  `SHADER_COMPILE_FAILED` com a saída bruta dele (ver "Diagnósticos
  completos" abaixo).

## Diagnósticos completos (#10, fatia 2 restante)

Falha de compilação (`SHADER_COMPILE_FAILED`) preserva a saída bruta do
`slangc` em `ShaderDiagnostic::message`: stderr como veio; stdout de
uma falha nunca é descartado (sozinho, é a mensagem; junto ao stderr,
é anexado rotulado `[stdout do compilador]`); sem saída alguma, a
mensagem declara isso em vez de vir vazia. O contrato não muda —
`ShaderDiagnostic` continua `code` + `message`. O `shader_check`
(`crates/mcp`) consome a visão estruturada: `SHADER_COMPILE_FAILED`
com diagnósticos reconhecidos expande para um diagnóstico MCP por
item na lista `diagnostics` da resposta, sem mudar o schema v1 —
`code` continua `SHADER_COMPILE_FAILED` em todos, severidade mapeada
para o enum do schema (`fatal error`/`error` → `error`, `warning` →
`warning`, `note`/`info` → `info`), `file` é o `shader_path` do
projeto (nunca o caminho temporário do compilador), `line` só quando
declarada, `details` com `column`/`compiler_code` quando declarados e
o `raw` do item, e o primeiro item também com
`raw_output`/`truncated`/`omitted` (bruto preservado, tetos do parser
valendo). Falha sem formato reconhecível — e qualquer outro código —
mantém um único diagnóstico MCP com `line: null` e a mensagem bruta,
como antes. Detalhe do contrato em
`docs/architecture/03-mcp-contract.md`.

A visão estruturada sai de `ShaderDiagnostic::compiler_diagnostics()`
(`Some` só para `SHADER_COMPILE_FAILED`) ou do parser público
`parse_compiler_diagnostics(raw)`, retornando `CompilerDiagnostics`
{ `diagnostics`, `raw`, `truncated`, `omitted` }. Cada
`CompilerDiagnostic` traz `severity` (`fatal error`/`error`/`warning`/
`note`/`info`), `file`/`line`/`column`/`compiler_code` quando
declarados, `message` e o `raw` da linha com continuações (snippet,
caret) anexadas. Formatos reconhecidos:

- clássico do slangc: `arquivo(linha[,coluna]): severidade [código]: mensagem`
  (código solto, ex. `error 30015:`);
- clang-like: `arquivo:linha[:coluna]: severidade [código]: mensagem`
  (código entre colchetes, ex. `error[E30015]:`);
- severidade solta sem localização (`fatal error: ...`).

Fail-closed: campo não declarado é `None` (nada inventado); linha sem
formato reconhecível, preâmbulo ou localização inválida (linha/coluna
zero ou acima de `u32`, código sem dígito) vive só em `raw`, sem virar
diagnóstico fabricado. O `file` é o caminho como emitido — na
compilação deste pipeline, o `shader.slang` materializado no diretório
único; traduzir para o caminho do projeto é papel do consumidor.
Tetos explícitos: até `MAX_COMPILER_DIAGNOSTICS` (64) diagnósticos
(excedente contado em `omitted`) e `MAX_DIAGNOSTIC_RAW_BYTES` (64 KiB)
na cópia bruta estruturada (`truncated: true` quando cortada); a
`message` continua o bruto completo, já limitado pelo orçamento de
1 MiB por stream. Warnings de compilação bem-sucedida ainda não são
expostos (`CompiledShader` inalterado) — fatia futura se houver
consumidor.

Verificação: `crates/shaders/tests/diagnostics.rs` cobre os três
formatos, continuações, saída não reconhecida/inválida preservada sem
campos inventados, tetos de contagem/bruto e a falha de compilação via
fake determinístico (stderr, só stdout, ambos e silenciosa); os testes
unitários de `crates/mcp/src/shader_check.rs` cobrem a expansão para a
resposta MCP (severidades/linhas/coluna/código, `note`/`info` →
`info`, tetos propagados, fallback sem formato e outro código sem
expansão) com compilador fake injetado.

## `#include` restrito

Só a forma `#include "..."` com caminho relativo dentro do diretório de
compilação é aceita, e o compilador recebe `-I <diretório de
compilação>`. A validação é transitiva: arquivos incluídos dentro da
raiz são percorridos recursivamente e as mesmas regras valem em cada
camada, com visitados contra ciclo e tetos de profundidade (32),
arquivos distintos (256) e bytes — 2 MiB por arquivo e 8 MiB no
agregado da travessia, lidos com `Read::take(orçamento + 1)` para
arquivo gigante ser recusado sem ser lido inteiro. Retornam
`SHADER_INCLUDE_FORBIDDEN`:

- forma `<...>` ou macro (`#include MACRO`);
- caminho absoluto, com `..`, com `\` ou com NUL;
- sintaxe malformada ou texto após o fechamento das aspas;
- alvo (ou ancestral existente) que é symlink para fora da raiz;
- travessia acima dos tetos de profundidade/arquivos/bytes acima.

`#include_next`, `#define` e demais diretivas não são include e não são
validados por esta regra. Include relativo na forma válida passa nesta
validação de forma, mas a compilação o recusa como
`SHADER_INCLUDE_UNRESOLVED` (fatia 3 da #49): a API atual não recebe
arquivos incluídos, então o include não entraria na proveniência —
compilar omitindo-o é recusado em vez de fingir identidade completa
(antes, ele falhava como `SHADER_COMPILE_FAILED` do compilador, já que
o diretório de compilação nasce vazio). `import` de módulo Slang tem a
mesma recusa (`SHADER_IMPORT_UNRESOLVED`).

## Descriptor sets: decisão

Um único descriptor set é suportado. Na reflexão, `binding.space`
ausente ou `0` é aceito (o Slang omite `space` no set 0 e o emite
quando diferente, ex.: `[[vk::binding(1, 2)]]` gera `"space": 2`);
`space != 0` retorna `SHADER_MULTIPLE_DESCRIPTOR_SETS` nomeando o
parâmetro e o set; `space` não numérico é `SHADER_REFLECTION_INVALID`.

Motivo: o consumidor atual (validação de bindings do material) só
conhece slot; expor `space` no `Binding` sem consumidor que o use
criaria contrato morto. Recusar formalmente é honesto e reversível:
quando houver consumidor multi-set, `Binding` ganha o campo em mudança
explícita de contrato.

## Códigos de diagnóstico

| Código | Significado |
| --- | --- |
| `SHADER_TOOLCHAIN_MISSING` | `slangc` não encontrado |
| `SHADER_TOOLCHAIN_NOT_EXECUTABLE` | `slangc` presente sem permissão de leitura/execução |
| `SHADER_TOOLCHAIN_SPAWN_FAILED` | outra falha ao executar o `slangc` |
| `SHADER_SPIRV_TOO_LARGE` | SPIR-V acima de `MAX_SPIRV_BYTES` (16 MiB) |
| `SHADER_REFLECTION_TOO_LARGE` | reflexão acima de `MAX_REFLECTION_BYTES` (4 MiB) |
| `SHADER_TOOLCHAIN_VERSION` | `-version` não é exatamente a versão pinada |
| `SHADER_TOOLCHAIN_CHECKSUM` | SHA-256 do tarball ou do binário divergente |
| `SHADER_INCLUDE_FORBIDDEN` | `#include` fora da raiz ou malformado |
| `SHADER_INCLUDE_UNRESOLVED` | `#include "..."` relativo: a API não recebe includes, então ele não entraria na proveniência (#49) |
| `SHADER_IMPORT_UNRESOLVED` | `import` de módulo: idem, módulo não recebido não entra na proveniência (#49) |
| `SHADER_PROVENANCE_INVALID` | entry/stage vazios ou identidade rejeitada pelo contrato #49 |
| `SHADER_COMPILE_TIMEOUT` | compilação (ou `-version`) acima do teto; detalhe diz se a árvore foi encerrada e confirmada ou não, e por quê |
| `SHADER_COMPILE_FAILED` | compilador recusou a fonte (saída bruta na mensagem; visão estruturada em `compiler_diagnostics()`) |
| `SHADER_MULTIPLE_DESCRIPTOR_SETS` | binding fora do descriptor set 0 |
| `SHADER_REFLECTION_INVALID` | JSON de reflexão inesperado |
| `SHADER_BINDING_MISMATCH` | bindings ≠ esperados pelo material |
| `SHADER_IO` | falha de leitura/escrita local |
| `SHADER_CACHE_IO` | falha ao gravar entrada do cache (reportada em `cache_store_error`, compilação continua correta) ou shader inconsistente recusado na gravação |

## Proveniência (#49, fatia 3)

Todo `CompiledShader` carrega `provenance: ArtifactProvenance`
(contrato em `docs/architecture/05-artifact-contract.md`, crate folha
`engine-artifact`), montada antes de compilar dos inputs exatos e da
toolchain já verificada: `source` = `shader.slang` + SHA-256 dos bytes
exatos da fonte, `options` = `entry`/`stage`, `target` = `spirv`,
`toolchain` = `slangc` na versão pinada com checksum SHA-256 do
executável verificado. `defines`/`includes`/`dependencies` são vazios
porque a API atual não recebe defines, includes nem artefatos upstream
— e fonte que precise de arquivo externo (`#include`/`import`) falha
estruturado em vez de omiti-lo da identidade.
`shader_provenance(source, entry, stage, &toolchain)` expõe o mesmo
construtor para computar a chave de cache antes de compilar. Mudar
fonte, entry, stage ou os bytes da toolchain muda o `artifact_hash`;
mesmos inputs reproduzem o mesmo hash.

## Cache de shaders (#10, fatia 2 parcial)

`ShaderCache` (`compile_cached`/`compile_cached_with_timeout`/
`compile_cached_with_toolchain`, espelhando as APIs de compilação)
guarda shaders compilados **em disco**, um arquivo por entrada no
diretório dado pelo chamador. Disco, e não memória: compilar é
executar um subprocesso e os consumidores (MCP, render) são processos
distintos entre chamadas — cache em memória morreria com o processo.
O custo de um hit é ler e hashear o SPIR-V (teto `MAX_SPIRV_BYTES`),
muito abaixo de spawnar o `slangc`. Esta fatia não escolhe caminho
padrão, não integra o `shader_check`/render ao cache e não faz
limpeza/evicção: o diretório é do dono do processo.

- **Chave = `artifact_hash`** da proveniência (ver acima): fonte,
  entry, stage, target e toolchain (versão pinada + checksum do
  executável verificado). A identidade da toolchain continua conferida
  em todo hit — é ela que compõe a chave —, mas o `slangc` não compila.
  Mudar qualquer componente (inclusive atualizar a toolchain) muda a
  chave e força recompilação: invalidação por construção, sem TTL.
  Entradas de identidades antigas ficam órfãs no diretório, nunca
  servidas para outra chave. Consequência honesta: sem `slangc`
  presente e verificado não há hit — a chave inclui o checksum do
  executável, e inventar a identidade sem ele violaria o contrato.
- **Formato da entrada** (`SHADER_CACHE_FORMAT_VERSION = 1`): arquivo
  `<artifact_hash hex>.shader-cache` com magic, tamanho do cabeçalho
  (u64 LE), cabeçalho JSON canônico (proveniência completa,
  `spirv_hash`, `spirv_len`, bindings, `entry_sha256`) e SPIR-V cru.
  Cabeçalho tem teto `MAX_REFLECTION_BYTES` e SPIR-V
  `MAX_SPIRV_BYTES`, conferidos antes de parse/alocação proporcional
  ao declarado. Mesmos inputs ⇒ mesmos bytes de entrada.
- **Fail-closed**: hit só após validação integral — magic/versão,
  tetos, campos exatos (desconhecido/ausente reprova), proveniência
  idêntica à pedida e validável pelo contrato #49, `spirv_hash`
  conferindo com os bytes, bindings estritos e ordenados por slot, e
  `entry_sha256` cobrindo identidade + bindings + SPIR-V. Entrada
  corrompida, rasgada, de outro shader, ilegível ou symlink no lugar
  do arquivo **nunca é servida**: conta em
  `stats().invalid_entries`, recompila e sobrescreve (auto-cura). O
  digest detecta corrupção; não autentica emissor — quem escreve no
  diretório pode forjar entrada consistente, como em qualquer cache
  local (o diretório é do dono do processo, igual ao `work_dir`).
- **Escrita atômica**: temporário único no mesmo diretório com
  `create_new` (não segue symlink plantado) + `rename` sobre o
  destino; leitor concorrente vê a entrada velha ou a nova, inteiras.
  Sem `fsync`: crash pode perder a entrada recém-gravada, e a
  validação integral recusa resíduo rasgado.
- **Falha de gravação não é silenciosa nem fatal**: a compilação
  correta é retornada com `CachedShader.cache_store_error =
  SHADER_CACHE_IO`; a próxima chamada é miss de novo. Falha de
  compilação nunca entra no cache. Estatísticas por processo:
  `hits`/`misses`/`invalid_entries` (entradas em disco não são
  contadas — diretório pode ser compartilhado/pré-existente).
- **Orçamento**: o teto continua global único — identidade, consulta
  ao cache e compilação em miss dividem o deadline; a leitura da
  entrada é I/O local com teto de bytes, conferida contra o orçamento
  antes de começar, não preemptível no meio.

Verificação: `crates/shaders/tests/cache.rs` usa o fake determinístico
contando execuções de compilação — hit (inclusive com instância nova
sobre o mesmo diretório) não recompila, mudança de fonte/entry/stage/
bytes da toolchain é miss, entrada adulterada (SPIR-V, bindings,
truncamento, bytes sobrando, magic, versão, `header_len` mentiroso,
troca entre shaders, symlink) nunca é servida e se auto-cura, falha
de compilação não cacheia e falha de gravação é reportada com o
shader correto.

## CI com Slang real

O job `shaders-real-slangc` em `.github/workflows/ci-gates.yml` lê as
constantes de `crates/shaders/src/lib.rs` (fonte única), baixa o
tarball, verifica o SHA-256, exige `bin/slangc` executável reportando a
versão pinada, registra versão e checksums no step summary e roda
`real_slangc_compiles_fixture` com `SLANGC`, `SLANGC_SHA256` e
`SLANGC_REAL_REQUIRED=1`. Qualquer etapa que falhar reprova o job; o
fake determinístico continua restrito aos testes unitários/integração
declarados. Sem `SLANGC_REAL_REQUIRED=1`, o teste real é no-op
declarado (não finge cobertura). O teste `real_slangc_same_input_bit_identical_spirv`
(`crates/shaders/tests/real_determinism.rs`, rodado pelo mesmo job)
compila a fixture duas vezes, em diretórios de trabalho distintos e
sem cache, e exige
SPIR-V bit-idêntico (bytes, `spirv_hash`, bindings e proveniência) —
é a prova em CI do critério de determinismo da #10 com a toolchain
real pinada, não com o fake.
