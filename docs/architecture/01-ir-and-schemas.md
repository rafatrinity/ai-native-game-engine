# IR v1 e Contratos de Dados

O IR (representação intermediária) é a fonte da verdade textual do projeto:
arquivos legíveis, validados por JSON Schema (Draft 2020-12), versionados em
Git (ADR 0001, ADR 0003). Os schemas congelados do v1 vivem em
`schemas/ir/v1/`; as fixtures em `schemas/ir/v1/fixtures/{valid,invalid}/`
são validadas no CI pelo job `schema-fixtures`
(`schemas/validate_fixtures.py`).

## Estrutura de um Projeto

| Arquivo | Schema | Conteúdo |
| :--- | :--- | :--- |
| `project.toml` | `schemas/ir/v1/project.schema.json` | Metadados, `schema_version`, cenas/chunks do manifesto, determinismo, targets de export e orçamento. O schema valida a representação JSON do TOML parseado. |
| `scenes/*.scene.json` | `schemas/ir/v1/scene.schema.json` | Árvore de entidades, transforms, câmeras, luzes, corpos rígidos, áudio e scripts WASM. |
| `materials/*.material.json` | `schemas/ir/v1/material.schema.json` | Parâmetros PBR, texturas e shader Slang com defines/parâmetros. |
| `physics/*.physics.json` | `schemas/ir/v1/physics.schema.json` | Gravidade, tick, materiais físicos, camadas de colisão e constraints. |
| `tests/cameras/*.json` | `schemas/ir/v1/test-camera.schema.json` | Regressão visual: câmera, resolução, passes de debug e golden com SSIM/LPIPS. |
| `tests/scenarios/*.json` | `schemas/ir/v1/test-scenario.schema.json` | Regressão determinística: seed, ticks, inputs e asserções (state hash, posição, NaN, black-frame). |
| `shaders/*.slang` | — (fonte) | Fonte única de shaders com reflexão automática de bindings. |
| `logic/*.wasm` | — (binário) | Gameplay isolado em módulo WASM sandboxed (`wasmtime`, hot-reload; ADR 0009). |
| `assets/models/*.gltf`, `assets/textures/*`, `assets/audio/*` | — (assets) | Malhas, rigs, animações e mídia; referenciados por caminho relativo e, opcionalmente, `sha256`. |

Definições compartilhadas (IDs, vetores, cores, caminhos, transform,
extensões) vivem em `schemas/ir/v1/common.schema.json`.

## Convenções do v1

- **Unidades e eixos:** metros, sistema right-handed com Y para cima;
  rotação em quaternion `[x, y, z, w]` normalizado; ângulos só onde o nome
  diz (`fov_deg`, `angle_deg`).
- **IDs estáveis:** `^[a-z][a-z0-9_-]{0,63}$`, únicos no seu escopo e
  imutáveis depois de publicados. Renomear ID é migração, não edição.
- **Caminhos:** sempre relativos à raiz do projeto, sem `..` e sem barra
  inicial.
- **Campo desconhecido é erro** (`additionalProperties: false` em tudo).
  Extensões só dentro de `extensions`, com chaves namespaced
  (`vendor:feature`).
- **Múltiplas cenas/chunks:** o manifesto (`project.toml`) lista cenas e,
  opcionalmente, chunks com `bounds` por cena — nunca um `scene.json`
  único para o mundo todo.
- **Determinismo:** tick fixo (`determinism.tick_rate_hz`), seed explícita
  onde há simulação/teste, nenhum relógio de parede no IR.

## Versionamento e migração

- `schema_version` é o inteiro da versão maior (v1 = `1`) e é obrigatório
  em todo arquivo do IR.
- Dentro de uma versão maior, o schema congelado **não muda**: correção de
  schema que aceita algo antes rejeitado (ou o contrário) exige nova versão
  maior + ADR.
- Migração é **forward-only**: `engine-ir` migra N → N+1 automaticamente e
  nunca faz downgrade. Arquivo com `schema_version` maior que o suportado é
  erro estruturado, não tentativa de leitura parcial.
- IDs e caminhos referenciados sobrevivem à migração; se um ID precisar
  mudar, a migração registra o mapa antigo → novo.

## Validação semântica (além do schema)

JSON Schema não expressa tudo. O validador (`engine-ir`, implementado no M1: `validate_project`, zero I/O, diagnósticos no formato do erro MCP v1) também impõe:

- IDs únicos por escopo (entidades na cena, materiais, camadas, cenas/chunks
  no manifesto) e `entry_scene` existente.
- `parent` existente, sem ciclos; câmera `main` única por cena.
- Referências resolvem: material, `physics_material`, `collision_layer`,
  `collides_with`, constraints (`body_a`/`body_b`), assets e scripts.
- Quaternion normalizado, `near < far`, `bounds.min <= bounds.max`,
  `default_target` dentro de `targets`.

## Contrato MCP Base

`project_validate`, `scene_patch`, `shader_check`, `physics_step`,
`render_capture`, `regression_diff`, `export_build` — contratos congelados
em `schemas/mcp/v1/` e documentados em
`docs/architecture/03-mcp-contract.md` (issue #3).

## Robustez do parser (fuzzing determinístico, fatia 3a da #72)

`crates/ir/tests/fuzz_properties.rs` muta as fixtures válidas congeladas
dos 6 tipos de documento com RNG próprio semeado (splitmix64, sem
dependência nova): truncar, trocar byte, apagar/duplicar trecho, injetar
token hostil (`1e999`, `NaN` textual, escape inválido, `schema_version`
extrema) e aninhamento profundo, mais entradas degeneradas. Propriedades
por iteração, no CI existente: nunca panic; `Err` sempre com diagnóstico
estruturado; mesmo resultado em duas execuções; `Ok` implica validação
limpa. Orçamento fixo de iterações por tipo — subir é decisão revisada.
JSON-RPC/`scene_patch` têm o mesmo tratamento na fatia 3b
(`crates/mcp/tests/fuzz_properties.rs`, ver
`03-mcp-contract.md`); libFuzzer (nightly) não é usado.
