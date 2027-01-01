# ADR 0001 — Engine AI-native text-first: estado em arquivos legíveis validados por schema

- **Status:** Aceito
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
- **Camada:** transversal (`layer:ci` na issue; vale para todas as camadas)

## Contexto

A engine é desenvolvida e operada por agentes de IA, com revisão humana
assíncrona. O estado do projeto (cenas, materiais, física, manifesto)
precisa ser legível, diffável e validável por máquina sem abrir um
editor gráfico: um agente que só enxerga binários opacos não consegue
revisar, corrigir nem provar o que mudou. Ao mesmo tempo, texto livre
sem contrato vira deriva silenciosa entre agentes.

## Decisão

Estado em arquivos legíveis validados por schema e versionados em Git.

- O projeto é texto: `project.toml` (manifesto), `scenes/*.scene.json`,
  `materials/*.material.json`, `physics/*.physics.json`,
  `tests/cameras/*.json`, `tests/scenarios/*.json` e fontes
  `shaders/*.slang` (ver `docs/architecture/01-ir-and-schemas.md`).
- Todo arquivo do IR carrega `schema_version` e é validado contra os
  JSON Schemas congelados de `schemas/ir/v1/` (Draft 2020-12), com
  `additionalProperties: false`: campo desconhecido é erro, extensões
  só dentro de `extensions` com chaves namespaced.
- Validação semântica além do schema (IDs únicos, referências que
  resolvem, quaternion normalizado etc.) é do `engine-ir`
  (`validate_project`, zero I/O), com diagnósticos estruturados no
  formato do erro MCP v1 — o agente corrige a partir do diagnóstico,
  não de uma mensagem livre.
- Git é a fonte da verdade e o histórico: diff de cena é diff de texto
  revisável; hashes (`ir_hash`, ADR 0010) identificam bytes exatos.
- Binários só onde o formato é o contrato: `logic/*.wasm` (gameplay
  sandboxed, ADR 0009), assets referenciados por caminho relativo e
  opcionalmente `sha256`, e o `.pak` determinístico do export
  (ADR 0003). Nenhum deles é editado à mão nem substitui o texto como
  fonte.

## Consequências

- Agentes leem, propõem patches (`scene_patch`) e provam mudanças com
  diff + validação, sem editor gráfico no loop; revisão humana é
  leitura de diff.
- Schema congelado dentro da versão maior: aceitar/rejeitar algo novo
  exige nova versão maior + ADR (ver ADR 0003); fixtures válidas e
  inválidas são validadas no CI (`schema-fixtures`) e o parser é
  fuzzado deterministicamente (fatias 3a/3b da #72).
- Custo: texto é mais verboso e menos compacto que binário, e toda
  evolução de formato paga o preço de migração forward-only. Aceito:
  legibilidade e validação valem mais que tamanho nesta fase.
- Qualquer estado novo do projeto nasce como arquivo de texto com
  schema ou como referência hashada a um binário — nunca como estado
  opaco só dentro de uma ferramenta.

## Alternativas consideradas

- **Formato binário proprietário (cena serializada):** compacto e
  rápido de carregar, mas opaco para agentes e revisão; diff e merge
  impossíveis sem ferramenta própria. Rejeitado como fonte da verdade
  (o `.pak` de export é derivado, não fonte).
- **Banco de dados / serviço como fonte da verdade:** consulta rica,
  mas acopla autoria a infraestrutura, quebra o trabalho offline/local
  e o histórico em Git. Rejeitado; Git + arquivos bastam no escopo
  atual.
- **Texto livre sem schema (JSON/TOML solto):** flexível, mas cada
  agente inventa campos e a deriva só aparece em runtime. Rejeitado:
  schema fechado com erro estruturado é o que torna o texto confiável.
