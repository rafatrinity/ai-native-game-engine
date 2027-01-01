# ADR 0005 — Core em Rust e gameplay em runtime sandboxed com hot-reload

- **Status:** Substituído pelo ADR 0009 (`docs/adr/0009-script-runtime-wasmtime.md`)
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
  nem reabrir a escolha que o ADR 0009 fechou
- **Camada:** `layer:script`

## Contexto

Gameplay é o código que agentes geram com mais frequência e o que mais
muda durante a autoria. Se ele roda dentro do processo da engine com
os mesmos privilégios, um script gerado pode travar o worker, ler o
filesystem, usar relógio/RNG do SO e quebrar o determinismo — e cada
iteração exige recompilar/reiniciar a engine. O core (física
determinística, scene graph, contratos) precisa de desempenho e
garantias; o gameplay precisa de isolamento e iteração rápida.

## Decisão

Core em Rust e gameplay em runtime sandboxed com hot-reload (WASM
`wasmtime` ou Luau/Rhai).

Este ADR fixou a **fronteira** (core nativo × gameplay isolado), mas
deixou o runtime em aberto entre três candidatos. A escolha foi
fechada depois pelo **ADR 0009**: WebAssembly executado via
`wasmtime`, com limites de sandbox (memória, fuel/epoch,
capabilities deny-by-default), determinismo numérico e contrato de
hot-reload com rollback. Luau e Rhai foram rejeitados lá, com
comparativo objetivo — este ADR não deve ser usado para reabri-los.

Estado real hoje (2027-01-01):

- `engine-script` existe e está integrado ao `engine-runtime`
  (binding `engine_v1`: tick/posições/impulsos; tick transacional com
  rollback por reinstanciação + replay de ticks confirmados). O
  sandbox roda sem WASI, com features mínimas do `wasmtime` pinado.
- A issue #8 (runtime de scripts WASM com hot-reload) **continua
  aberta**: há implementação integrada e testada, mas o escopo
  completo da issue não foi declarado entregue. Não tratar este ADR
  nem o 0009 como prova de fechamento da #8.
- O módulo `.wasm` é binário referenciado pelo IR (`logic/*.wasm`) e
  empacotado no export; o runtime final o executa sem nuvem
  (ADR 0003). Compilar código gerado fora da máquina do dono é outra
  fronteira, tratada no ADR 0011 (build executa código nativo; o
  sandbox de runtime não protege o build).

## Consequências

- Código de gameplay gerado por IA roda isolado: falha, estouro de
  fuel/memória ou import desconhecido vira erro estruturado e
  rollback, não crash da engine nem estado corrompido.
- Hot-reload troca a instância só após validar o candidato; o estado
  anterior sobrevive a uma troca ruim (contrato detalhado no ADR 0009
  e no comportamento transacional do runtime).
- Custo: uma etapa de compilação `.rs -> .wasm` na iteração e uma ABI
  versionada para manter; gameplay não tem acesso direto a internos
  da engine, só aos host imports registrados.
- Qualquer capability nova para scripts (arquivo, rede, clock) exige
  decisão explícita e ADR — o padrão é deny-by-default.

## Alternativas consideradas

- **Gameplay em Rust dentro do processo (sem sandbox):** desempenho
  máximo, mas código gerado com privilégio total, sem hot-reload real
  e sem isolamento de falha. Rejeitado.
- **Luau / Rhai:** candidatos legítimos à época deste ADR (hot-reload
  mais rápido, binário menor); rejeitados no ADR 0009 por
  determinismo, força do sandbox e tipagem estática para autoria por
  IA. Registro aqui só como histórico da decisão original.
- **Processo separado por script (IPC):** isolamento forte, mas
  latência e complexidade de sincronização determinística por tick.
  Rejeitado em favor do sandbox em processo.
