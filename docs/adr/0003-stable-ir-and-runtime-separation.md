# ADR 0003 — IR versionado estável e separação do runtime final

- **Status:** Aceito
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
- **Camada:** `layer:ir` / `layer:runtime` / `layer:export`

## Contexto

Autoria e produto têm necessidades opostas: a autoria quer nuvem,
agentes, MCP e iteração rápida; o jogo entregue quer rodar local, sem
rede, sem custo contínuo e sem depender de serviço algum. Se os dois
se misturam, o binário final herda dependências de infraestrutura e o
formato do projeto muda a cada ferramenta nova. É preciso um contrato
estável entre os dois lados e uma fronteira mecânica que impeça a
mistura.

## Decisão

IR versionado (`schema_version`) em `engine-ir`; binário final sem
nuvem, MCP ou streaming.

- **Contrato:** o IR v1 vive em `schemas/ir/v1/` (congelado dentro da
  versão maior) e é parseado/validado/migrado por `engine-ir`
  (zero I/O, zero nuvem). `schema_version` é obrigatório em todo
  arquivo; migração é forward-only (N → N+1), downgrade nunca, e
  versão maior que a suportada é erro estruturado, não leitura
  parcial. IDs e caminhos sobrevivem à migração.
- **Separação mecânica:** a política de fronteiras
  (`architecture/crate-boundaries.json`, imposta no CI e em teste de
  arquitetura) proíbe o núcleo (`artifact`, `ir`, `core`, `physics`,
  `scene`) de conhecer nuvem/render/MCP, e `runtime`/`export` de
  depender de `mcp`. Dependências de nuvem/streaming
  (`tokio`, `reqwest`, `webrtc`, `nvenc`, SDKs de cloud etc.) são
  banidas do isolamento do núcleo.
- **Produto final:** `engine-export` empacota o projeto em `game.pak`
  determinístico (formato `.pak` v1 em `engine-ir`: manifesto
  path/size/sha256 + payload, verificação de integridade) e copia o
  player standalone (`engine-player`, sobre `engine-runtime`) como
  executável do jogo. O player lê o `.pak` ao lado do executável,
  verifica hashes, roda ticks com script WASM empacotado e não usa
  rede, MCP nem workspace. `export_build` do MCP escreve o mesmo
  `.pak` pelo formato do IR, sem depender de `engine-export`.
- A nuvem, quando existir (ADR 0008), existe só na autoria.

## Consequências

- O jogo exportado é standalone de verdade: sem servidor, sem
  streaming, sem custo contínuo — e isso é provado por fronteira de
  crates, não por promessa.
- O IR vira contrato de longo prazo: mudança incompatível custa nova
  versão maior + ADR + migração; em troca, ferramentas e agentes
  evoluem sem quebrar projetos.
- Duplicação deliberada em pontos de fronteira (ex.: formato `.pak`
  no IR porque a aresta `mcp -> export` é proibida) é preferível a
  afrouxar a fronteira.
- Qualquer recurso que só funcione com nuvem/MCP/streaming não pode
  entrar no caminho do runtime/export; se um dia for indispensável ao
  jogo, exige ADR novo que superseda este.

## Alternativas consideradas

- **Runtime acoplado à nuvem (jogo como serviço):** simplifica
  distribuição de conteúdo, mas cria custo contínuo, latência e
  dependência de servidor no produto. Rejeitado: contraria o objetivo
  de jogo nativo standalone.
- **Formato interno sem versão (evoluir livremente):** rápido no
  curto prazo, mas cada mudança quebra projetos e agentes em silêncio.
  Rejeitado: `schema_version` + schema congelado + migração são o
  preço da estabilidade.
- **Separação só por convenção/documentação:** fronteira que depende
  de disciplina erode com agentes gerando código. Rejeitado: a
  fronteira é imposta mecanicamente no CI.
