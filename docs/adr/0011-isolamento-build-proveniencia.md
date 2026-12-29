# ADR 0011 — Isolamento de build de código gerado e gate de proveniência

- **Status:** Aceito
- **Data:** 2026-12-28
- **Camada:** `layer:export` (issue #71, fatia 3)

## Contexto

A revisão geral multi-IA (2026-12-27) registrou dois riscos que só
aparecem quando o motor passar a compilar código gerado por IA fora da
máquina do dono (worker cloud, M5):

1. **Build executa código nativo.** `build.rs` e proc-macros rodam com
   os privilégios do processo de build, fora do sandbox WASM do script
   (ADR 0005/0009). Um crate gerado — ou uma dependência dele — com
   script de build é execução arbitrária no worker: rede, segredos do
   ambiente, escrita fora do diretório do job. O sandbox do runtime
   não protege o build; são fronteiras diferentes.
2. **Hash identifica, não autentica.** Os hashes do ADR 0010 provam
   que dois artefatos são iguais, não quem produziu um artefato nem
   que ele veio da fonte declarada. Aceitar artefato só pelo hash é
   aceitar qualquer binário que alguém consiga plantar com o hash
   esperado registrado depois do fato.

As fatias 1–2 da #71 fecharam o Slang real no CI com checksum e
identidade de toolchain. Falta o contrato do build gerado e do
artefato aceito, provado localmente onde der, antes de existir worker
cloud para violar o contrato.

## Decisão

### Template fechado de crate gerado

Código gerado só compila a partir de um template fechado, validado
antes do build por `engine-export::validate_generated_crate`
(`crates/export/src/generated_crate.rs`), sem dependência nova e
fail-closed em entrada ambígua:

- Sem `build.rs` (arquivo, chave `build` ou `[build-dependencies]`).
- Sem proc-macro (`[lib] proc-macro` ou declaração na dependência).
- Dependências **só vendorizadas** em `vendor/<nome>`, com `Cargo.lock`
  no template: nada de registry, git, `path` fora de `vendor/` ou
  escape com `..`. Vendorizar é o que torna a inspeção possível sem
  rede e o build reproduzível a partir dos bytes declarados.
- Sem `[patch]`, sem `links`, sem `.cargo/config.toml`, sem
  `[workspace]`, sem `[target.*]`, `publish = false` explícito,
  `crate-type` só `lib`/`rlib`, seções e chaves fora da lista fechada
  reprovam nomeando a regra.
- Manifesto fora do subconjunto TOML suportado pelo parser mínimo
  reprova como malformado; nunca é interpretado "mais ou menos".

Limite honesto do validador local: o manifesto do crate gerado não
prova que uma dependência vendorizada não é proc-macro por dentro. O
worker do M5 valida **cada** manifesto em `vendor/` com o mesmo
validador antes do build; o template fechado é o que garante que essa
árvore é finita, local e inspecionável.

### Isolamento exigido do build (M5)

O validador reduz a superfície; não substitui isolamento. O build de
código gerado no worker cloud exige, como pré-requisito do M5:

- Sandbox de kernel forte: **gVisor ou microVM** (container comum não
  basta para código não confiável que executa no build).
- **Sem rede** durante o build (dependências já vendorizadas; nada a
  baixar) e **sem segredos** no ambiente (nenhuma credencial de
  nuvem, token ou chave acessível ao processo de build).
- Limites duros de **tempo, memória e CPU** por job, com kill do
  sandbox inteiro ao estourar — não só do processo filho.
- **Filesystem descartável** por job: entrada somente-leitura com os
  bytes validados, saída só pelo canal de artefato declarado, nada
  persiste entre jobs.
- Toolchain pinada com checksum, como o Slang das fatias 1–2 da #71:
  identidade da ferramenta registrada junto do artefato.

Enquanto o M5 não existe, nenhum build de código gerado roda fora da
máquina do dono; este ADR é o contrato que o worker terá de provar,
não uma descrição de infraestrutura existente.

### Gate de autenticidade/proveniência

Artefato só é aceito (publicado, servido para revisão, embutido em
export) quando os quatro vínculos estiverem provados:

1. **Identidade do produtor:** qual worker/identidade produziu, com
   credencial própria do worker — nunca a credencial pessoal do dono.
2. **Integridade:** hash do artefato confere com o hash registrado no
   momento da produção.
3. **Vínculo fonte → artefato:** registro de proveniência ligando os
   bytes de entrada (fonte gerada + `vendor/` + lock), a toolchain
   pinada e os parâmetros do build ao hash de saída. Rebuild da mesma
   entrada no mesmo isolamento deve reproduzir o mesmo artefato ou a
   divergência é defeito investigado, não aceita em silêncio.
4. **Assinatura e verificação:** o produtor assina o registro de
   proveniência; quem aceita o artefato verifica a assinatura e os
   vínculos 1–3 **antes** de aceitar. Hash sem assinatura, ou
   assinatura de produtor desconhecido, reprova.

A escolha do mecanismo de assinatura (ex.: Sigstore/cosign, chave
própria do worker em KMS) é decisão do M5, com ADR próprio se mudar
este contrato; o que fica decidido aqui é que o gate existe, é
pré-requisito e não é opcional nem posterior ao primeiro artefato.

## Consequências

- O template fechado restringe o que o agente pode gerar: sem
  proc-macro de terceiros, sem crate de registry direto, sem build
  script. É o preço de compilar código gerado sem executar código
  arbitrário não inspecionado; ampliar o template exige ADR novo.
- Vendorizar dependências aumenta o tamanho do projeto gerado e exige
  processo de atualização revisada de `vendor/` + lock; em troca, o
  build é offline, reproduzível e auditável byte a byte.
- O validador local já reprova hoje, em teste, cada violação nomeando
  a regra (`crates/export/tests/generated_crate_template.rs`); o M5
  herda o mesmo validador em vez de reimplementar o contrato no
  worker.
- Nenhum artefato cloud é aceito antes do gate de proveniência
  operante. Se o M5 atrasar, atrasa o artefato — não o gate.
