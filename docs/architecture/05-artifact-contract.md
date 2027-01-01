# Contrato de identidade e proveniência de artefatos

Status: contrato v1 (issue #49). A fatia 1 definiu identidade, manifesto e validação; a fatia 1 da #12 (`engine-assets`) foi o primeiro consumidor (identidade completa como chave do cache de importação glTF, manifesto em cada resultado — ver [08-assets-gltf.md](08-assets-gltf.md)); builds adotaram na fatia 2 da #49 (export standalone persiste a proveniência ao lado do artefato, em `artifact-provenance.json`, e a expõe no `ExportReport` — ver "Adoção por builds"). A fatia 3 da #49 extraiu o contrato de `engine-core` para a crate folha `engine-artifact` (`crates/artifact`, sem mudar encoding nem hash v1; `engine-core` reexporta os mesmos tipos por compatibilidade) e shaders adotaram: cada `CompiledShader` carrega a proveniência validável da compilação (ver "Adoção por shaders"). `engine-assets` e `engine-export` passaram a depender diretamente de `engine-artifact`.

## Identidade

A identidade é o conjunto completo de entradas capazes de alterar os bytes ou a semântica do artefato:

| Campo | Conteúdo obrigatório | Regra canônica |
|---|---|---|
| `source` | caminho relativo e SHA-256 dos bytes da fonte | caminho normalizado do projeto |
| `includes` | caminhos e SHA-256 de todos os includes transitivos relevantes | ordenados por caminho; caminhos únicos |
| `defines` | nomes e valores dos defines efetivos | mapa ordenado por chave |
| `toolchain` | nome, versão exata e checksum SHA-256 da distribuição/executável | os três campos são obrigatórios |
| `target` | target triple ou identificador estável equivalente | string não vazia |
| `options` | todas as opções que possam afetar o resultado | mapa ordenado por chave |
| `dependencies` | nome estável e hash de cada dependência relevante | ordenadas por nome; nomes únicos |

Hashes de arquivos, toolchain e dependências usam o formato `sha256:` seguido por 64 dígitos hexadecimais minúsculos. Caminhos são relativos, usam `/`, não podem conter barras invertidas, `:`, segmentos vazios, `.` ou `..`, nem começar por `/`. Os nomes e valores são comparados exatamente como fornecidos; o produtor deve resolver aliases e normalizar caminhos antes de construir a identidade.

Não se deve omitir uma opção ou dependência só porque ela parece constante em uma máquina: se puder alterar o resultado entre builds, pertence à identidade. Variáveis ambientais, flags implícitas e versões de ferramentas auxiliares devem ser materializadas em `options`, `toolchain` ou `dependencies`.

## Hash canônico

`ArtifactIdentity::hash()` valida a identidade e calcula SHA-256 sobre JSON UTF-8 compacto. O envelope inclui o domínio `engine-artifact-identity-v1` e `identity_version = 1`, evitando colisões semânticas com outros usos do mesmo JSON.

Antes da serialização:
- includes são ordenados por caminho;
- dependências são ordenadas por nome;
- defines e options são `BTreeMap` e, portanto, ordenados por chave;
- duplicatas de caminho de include e de nome de dependência são rejeitadas.

A ordem de includes, defines e dependências não altera o hash. Alterar qualquer valor de qualquer campo altera o documento canônico e, portanto, o hash SHA-256 (desconsiderada a possibilidade criptograficamente desprezível de colisão). O resultado público é `sha256:<64 lowercase hex>`.

O formato JSON é uma codificação interna versionada do contrato Rust; não se deve recriar o hash em outra linguagem por serialização JSON genérica sem reproduzir exatamente o envelope, a ordem dos campos e as regras de normalização. Uma mudança incompatível exige nova versão de identidade.

## Manifesto de proveniência

Cada artefato publicado deve carregar um `ArtifactProvenance` serializável contendo:
- `identity_version`;
- a identidade completa, incluindo hashes dos inputs, toolchain, target, options e dependências;
- `artifact_hash`, calculado a partir da identidade completa.

O consumidor deve validar o manifesto antes de aceitar ou reutilizar o artefato. Ausência de campo obrigatório, versão desconhecida, digest inválido, caminho inválido, duplicatas ou divergência entre `artifact_hash` e a identidade são erros estruturados; nunca devem ser tratados como cache hit nem substituídos por defaults. A validação não prova a autenticidade do emissor: assinatura/atestado de origem e política de confiança ficam fora desta fatia.

## Invalidação

O hash é a chave de identidade. Se qualquer componente relevante mudar, o hash muda e o artefato anterior deixa de corresponder à identidade solicitada. Se a identidade for igual, a decisão de reutilizar ainda depende da validação integral da proveniência e da integridade dos bytes armazenados, responsabilidade da implementação de cache na fatia 2.

## API de referência

Implementação: `crates/artifact/src/lib.rs` (crate folha `engine-artifact`, fatia 3 da #49; extraído de `crates/core/src/artifact.rs` sem mudar encoding/hash v1 — o golden hash da fatia 1 continua congelando a codificação. `engine-core` reexporta os mesmos tipos em `engine_core::artifact::*` e na raiz, por compatibilidade).

- `ArtifactIdentity::validate()`: valida completude e restrições canônicas.
- `ArtifactIdentity::hash()`: retorna a chave SHA-256 canônica.
- `ArtifactProvenance::new(identity)`: cria manifesto somente para identidade válida.
- `ArtifactProvenance::from_json(bytes)`: desserializa e valida, convertendo falhas de parsing em erro estruturado.
- `ArtifactProvenance::validate()`: rejeita versão, identidade ou hash inconsistentes.

Códigos de erro estáveis incluem `ARTIFACT_INCOMPLETE_PROVENANCE`, `ARTIFACT_INVALID_MANIFEST`, `ARTIFACT_INVALID_DIGEST`, `ARTIFACT_INVALID_PATH`, `ARTIFACT_DUPLICATE_INCLUDE`, `ARTIFACT_DUPLICATE_DEPENDENCY`, `ARTIFACT_UNSUPPORTED_IDENTITY_VERSION` e `ARTIFACT_PROVENANCE_HASH_MISMATCH`.

## Verificações

`cargo test -p engine-artifact` cobre (testes movidos de `engine-core` na fatia 3, sem mudança semântica):
- mudança independente dos componentes de identidade;
- golden hash estático para congelar a codificação canônica v1;
- invariância à ordem de includes e defines;
- invariância à ordem de dependências e rejeição de duplicatas;
- round-trip de serialização do manifesto;
- rejeição de checksum ausente, digest malformado, caminho inseguro e hash adulterado.

## Adoção por builds (fatia 2 da #49)

O export standalone (`crates/export/src/build.rs`, aresta `export -> artifact` permitida; até a fatia 3 era `export -> core`, quando o contrato morava no core) monta a proveniência do artefato executável + `game.pak` a partir do conjunto empacotado exato (sem reler o disco), **persiste o manifesto ao lado do artefato publicado** em `artifact-provenance.json` (JSON de `ArtifactProvenance`, relido pelo consumidor com `ArtifactProvenance::from_json`) e também o expõe em `ExportReport::provenance`/`provenance_path`. Os três arquivos são publicados no mesmo trio transacional (temporários+backups, rollback de todos em qualquer falha): não existe artefato novo com manifesto velho nem manifesto novo sobre artefato velho. Identidade adotada:

| Campo | Valor no build |
|---|---|
| `source` | `project.toml` + SHA-256 do manifesto empacotado |
| `includes` | demais arquivos empacotados (cenas, materiais, física, assets referenciados), path + SHA-256 do conteúdo empacotado |
| `defines` | vazio — o export não tem pré-processador nem defines efetivos |
| `toolchain` | o próprio exporter: nome/versão do crate `engine-export` e checksum SHA-256 do executável do processo que exportou |
| `target` | `standalone-player` (identificador estável equivalente) |
| `options` | `pak_format=engine-pak`, `pak_version` (versão do formato `.pak`), `pak_name=game.pak`, `player_name=engine-player` e `player_content_sha256` = SHA-256 dos bytes do player copiados verbatim |
| `dependencies` | vazio — ver semântica formal abaixo |

Decisões de honestidade (nada inventado):

- **Semântica formal de `dependencies[].artifact_hash`:** é o hash de identidade (`ArtifactProvenance::artifact_hash`) de uma dependência que tem manifesto de proveniência próprio. O player é copiado verbatim, não produzido pelo exporter, não carrega manifesto próprio e a versão dele é desconhecida — logo ele **não** tem `artifact_hash` de identidade para declarar, e colocar o SHA-256 cru dos bytes dele nesse campo confundiria digest de conteúdo com hash de identidade. Por isso `dependencies` é vazio no build e o digest de conteúdo do player é materializado em `options.player_content_sha256` (com `options.player_name=engine-player` nomeando o papel, sem versão declarada). Trocar o binário do player (inclusive de plataforma) muda esse digest e, portanto, o `artifact_hash` do artefato. Quando o player passar a carregar manifesto próprio, ele migra para `dependencies` com o `artifact_hash` real dele.
- O triple real do player também é desconhecido (o binário é opaco para o exporter), então `target` é o identificador estável do modo de export, não um triple presumido do host.
- Build diferente do exporter, mesmo com a mesma versão do crate, muda o checksum da toolchain e, portanto, o `artifact_hash`. Executável do exporter ilegível ou identidade inválida recusa o export antes de qualquer escrita (`EXPORT_PROVENANCE_INVALID`/I/O estruturado) — artefato sem proveniência completa não é publicado.
- Caminho/nome de saída não entra na identidade: não altera os bytes nem a semântica do par.

O `export_build` do MCP não consome esta adoção: a aresta `mcp -> export` é proibida pela política de fronteiras e o MCP empacota pelo formato compartilhado de `engine-ir::pak`; dar proveniência ao caminho do MCP é fatia própria, se/quando decidida.

Verificação: `cargo test -p engine-export` cobre proveniência validável cobrindo cada input (inclusive checksum conferido contra os bytes do executável do processo), manifesto persistido ao lado do artefato e relido/validado via `from_json` (adulterado no disco é rejeitado), trio transacional (manifesto diretório recusa preservando os anteriores; falha forçada no terceiro rename restaura os três), `dependencies` vazio com o player em `options.player_content_sha256`, mudança de manifesto/documento/asset/player mudando o `artifact_hash`, renomear a saída não mudando, e falhas estruturadas sem proveniência inventada.

## Adoção por shaders (fatia 3 da #49)

O pipeline Slang (`crates/shaders`, única dependência interna `engine-artifact` — a aresta `shaders -> core` continua proibida) monta a proveniência antes de compilar, dos inputs exatos e da toolchain já verificada, e a expõe em `CompiledShader::provenance`. `engine_shaders::shader_provenance(source, entry, stage, &toolchain)` é o mesmo construtor, público para o consumidor computar a chave de cache antes de compilar. Identidade adotada:

| Campo | Valor no shader |
|---|---|
| `source` | `shader.slang` (arquivo materializado no diretório de compilação; a API recebe o texto, sem caminho de projeto) + SHA-256 dos bytes exatos da fonte |
| `includes` | vazio — a API atual não recebe arquivos incluídos (ver honestidade abaixo) |
| `defines` | vazio — nenhum `-D` é passado ao slangc; `#define` no texto já está coberto pelo hash da fonte |
| `toolchain` | `slangc`, versão pinada (`SLANG_VERSION`, conferida na saída de `-version`) e checksum SHA-256 do executável verificado (confrontado com `SLANGC_SHA256` quando definido) |
| `target` | `spirv` (o `-target` efetivamente passado) |
| `options` | `entry` e `stage` exatos; defaults do compilador são os da toolchain pinada e checksummada |
| `dependencies` | vazio — nenhum artefato upstream com manifesto próprio participa da compilação |

Decisões de honestidade (nada inventado):

- Fonte com `#include "..."` relativo ou `import` de módulo **falha** (`SHADER_INCLUDE_UNRESOLVED`/`SHADER_IMPORT_UNRESOLVED`) em vez de compilar omitindo o arquivo externo da identidade: a API atual compila só o texto da fonte num diretório único vazio e não recebe includes/módulos, então não há conteúdo honesto para declarar em `includes`. Forma proibida de include continua `SHADER_INCLUDE_FORBIDDEN`. Quando a API passar a receber includes, eles entram em `includes` com path + SHA-256 e a recusa sai.
- Entry/stage vazios são `SHADER_PROVENANCE_INVALID` antes de executar o compilador; identidade rejeitada pelo contrato também — nunca SPIR-V sem proveniência completa.
- O caminho/nome lógico do shader no projeto não entra na identidade (a API não o recebe): mesmo texto + entry/stage + toolchain ⇒ mesmo `artifact_hash`, que é a semântica de chave de cache por conteúdo.

Verificação: `cargo test -p engine-shaders` cobre identidade exata e validação (inclusive manifesto adulterado rejeitado), hash mudando com fonte/entry/stage/bytes da toolchain e estável para os mesmos inputs, recusa de include/import não resolvido e entry vazio, e compilação com o fake slangc existente carregando proveniência cujo checksum confere com o executável verificado.

## Limites

Assets (fatia 1 da #12), builds (fatia 2 da #49) e shaders (fatia 3 da #49) consomem o contrato. O `export_build` do MCP segue sem proveniência (fronteira `mcp -> export` e `mcp -> artifact` proibidas; fatia própria se decidida), e cache de shaders consumindo a identidade como chave é trabalho do pipeline (#10), não deste contrato.
