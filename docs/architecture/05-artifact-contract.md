# Contrato de identidade e proveniência de artefatos

Status: contrato v1 (issue #49, fatia 1). Este documento define a identidade consumida futuramente pelos produtores e caches de shaders, assets e builds. A fatia 1 da #12 (`engine-assets`) é o primeiro consumidor: a identidade completa é a chave do cache de importação glTF e cada resultado carrega o manifesto de proveniência (ver [08-assets-gltf.md](08-assets-gltf.md)). Shaders (#10) e builds (#13) ainda não adotaram.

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

Implementação: `crates/core/src/artifact.rs`.

- `ArtifactIdentity::validate()`: valida completude e restrições canônicas.
- `ArtifactIdentity::hash()`: retorna a chave SHA-256 canônica.
- `ArtifactProvenance::new(identity)`: cria manifesto somente para identidade válida.
- `ArtifactProvenance::from_json(bytes)`: desserializa e valida, convertendo falhas de parsing em erro estruturado.
- `ArtifactProvenance::validate()`: rejeita versão, identidade ou hash inconsistentes.

Códigos de erro estáveis incluem `ARTIFACT_INCOMPLETE_PROVENANCE`, `ARTIFACT_INVALID_MANIFEST`, `ARTIFACT_INVALID_DIGEST`, `ARTIFACT_INVALID_PATH`, `ARTIFACT_DUPLICATE_INCLUDE`, `ARTIFACT_DUPLICATE_DEPENDENCY`, `ARTIFACT_UNSUPPORTED_IDENTITY_VERSION` e `ARTIFACT_PROVENANCE_HASH_MISMATCH`.

## Verificações

`cargo test -p engine-core` cobre:
- mudança independente dos componentes de identidade;
- golden hash estático para congelar a codificação canônica v1;
- invariância à ordem de includes e defines;
- invariância à ordem de dependências e rejeição de duplicatas;
- round-trip de serialização do manifesto;
- rejeição de checksum ausente, digest malformado, caminho inseguro e hash adulterado.

## Limites desta fatia

Esta fatia estabelece apenas o contrato de identidade, manifesto, validação e seus testes. A adoção começou na fatia 1 da #12 (cache de assets); #10/#13 seguem sem consumir.
