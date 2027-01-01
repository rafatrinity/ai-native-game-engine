# ADR 0012 — Hot-reload como evento determinístico do `physics_step`

- **Status:** Aceito
- **Data:** 2027-01-01
- **Camada:** `layer:ai-mcp` (issue #8, residual final)

## Contexto

O script da cena já executa pelo MCP no mesmo motor de passo do
runtime (ADR 0010, PR #122), mas o agente não tinha como
pré-visualizar a troca de módulo no meio de uma simulação: cada
chamada anexava o módulo do zero, sem preservar mundo nem a região
de estado declarada, e sem observar o rollback transacional quando o
candidato é inválido. Era o residual final da issue #8
("hot-reload como experiência do agente").

As alternativas de desenho eram:

1. **Sessão escondida no servidor MCP** (runtime vivo entre chamadas,
   chaveado por sessão): preserva mundo/estado entre chamadas, mas
   quebra a pureza/idempotência do `physics_step`, exige TTL/evicção,
   vínculo sessão×projeto/cena/config e semântica de reset — estado
   implícito que o hash de execução não enxerga.
2. **Evento explícito dentro da chamada**: a request declara o
   candidato e o ponto da troca; a execução inteira continua função
   pura dos inputs, reproduzível e hasheável.

## Decisão

`physics_step` ganha request opcional
`script_reload: {module, after_ticks}`:

- Só é válido em cena com componente `script`; `after_ticks` entre 0
  e `ticks` inclusive. O candidato é lido com as mesmas regras de
  contenção/teto do módulo da cena (relativo `.wasm`, sem
  `..`/backslash/symlink, teto de 16 MiB); leitura insegura/ausente é
  erro de ferramenta antes de simular.
- Sequência única pelo `Runtime`: anexa o módulo da cena, executa
  `after_ticks`, chama `reload_script(candidato)` — preservando
  mundo e região de estado declarada; globais fora da região
  recomeçam, como no contrato existente do `engine-script` — e
  executa os ticks restantes. Deadline é checado antes/depois do
  reload e entre ticks.
- Candidato inválido (ABI/imports/região incompatível etc.) **não**
  derruba a simulação: o rollback transacional do runtime mantém o
  módulo anterior ativo, os ticks restantes executam com ele e a
  resposta traz diagnóstico estruturado
  `PHYSICS_SCRIPT_RELOAD_FAILED` preservando código/mensagem do
  runtime. Trap/limite durante tick continua erro de ferramenta sem
  sucesso parcial.
- Halt não-finito antes do ponto de reload: a troca não é tentada e
  a resposta declara `script_reload_attempted: false`, sem fingir
  aplicação.
- Resposta ganha, só neste caminho, `script_reload_module`,
  `script_reload_hash`, `script_reload_after_ticks`,
  `script_reload_attempted` e `script_reload_applied`. Sem
  `script_reload`, request/resposta e composto v2 ficam byte a byte
  como estavam; sem script, v1 intacta. A adição em schema fechado
  segue a estratégia pré-1.0 do ADR 0010 (schema, servidor e baseline
  golden evoluem juntos neste repositório).

### Hash: composto `simulation-result-v3`

Conforme o ADR 0010 ("qualquer mudança futura de composição de hash
exige novo cabeçalho de versão no composto e registro em ADR"), a
execução com `script_reload` usa cabeçalho novo,
`simulation-result-v3`: os campos da v2 na mesma ordem e framing,
mais o campo `script_reload` com framing interno (`module`, `hash`,
`after_ticks` u64 BE, `attempted` e `applied` como byte 0/1). Sem
isso, candidato/ponto/desfecho diferentes com o mesmo mundo final
colidiriam no hash de execução — inclusive a tentativa recusada, cuja
identidade é parte do resultado que o agente observou.

Alternativas rejeitadas:

- **Sessão entre chamadas** (acima): estado implícito fora do hash,
  retry não idempotente e superfície nova de TTL/concorrência sem
  consumidor que precise de mundo vivo entre chamadas. Se um dia
  houver, é decisão própria com ADR, não extensão silenciosa desta.
- **Reload que falha = erro de ferramenta**: esconderia justamente a
  propriedade que o agente quer observar (o anterior continua e o
  mundo final é o dele) e obrigaria uma segunda chamada para saber o
  resultado sem reload.
- **Estender a v2 com campo opcional**: duas execuções com/sem reload
  compartilhariam cabeçalho com composições diferentes; o ADR 0010
  exige cabeçalho novo.

## Consequências

- O agente pré-visualiza hot-reload de forma determinística e
  idempotente: mesma request, mesma resposta e mesmo
  `simulation_result_hash`, com paridade provada contra o `Runtime`
  direto na mesma sequência.
- O residual "hot-reload como experiência do agente" da #8 fecha sem
  sessão, sem persistência e sem caminho paralelo de script no MCP.
- Mundo vivo entre chamadas (sessão) continua não entregue e não é
  prometido; quem precisar dele propõe ADR próprio.
