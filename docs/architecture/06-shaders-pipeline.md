# 06 — Pipeline de shaders Slang

Crate: `crates/shaders` (`engine-shaders`). Origem: fatia 1 da #10;
hardening das fatias 1–2 da #71 (revisão geral multi-IA, 2026-12-27).
A fatia 3 da #71 (isolamento de build de código gerado por IA e
autenticidade de artefatos como gate do M5) fica para depois do C0 e
não é coberta aqui.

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
  `SHADER_TOOLCHAIN_MISSING`; não há fallback silencioso para outra
  versão ou compilador.

## Identidade do executável

Conferida uma vez por caminho resolvido por processo (cache em
`verify_toolchain`; trocar `SLANGC` para outro caminho verifica de novo,
trocar o conteúdo no mesmo caminho não reverifica):

1. Lê o binário e calcula o SHA-256. Se `SLANGC_SHA256` estiver
   definido no ambiente, divergência retorna
   `SHADER_TOOLCHAIN_CHECKSUM` **antes** de executar qualquer coisa.
2. Roda `slangc -version` com timeout e exige a versão pinada na saída;
   divergência é `SHADER_TOOLCHAIN_VERSION`.

`verify_toolchain_at(path, expected_sha256, timeout)` faz a mesma
conferência sem cache. `compile_with_toolchain` recebe executável e teto
explícitos e não lê o ambiente (sem `SLANGC_SHA256`), mas compartilha o
cache por caminho.

## Compilação

- Cada compilação roda em diretório único `compile-<pid>-<nonce>`
  dentro de `work_dir`, criado com `create_dir` e removido ao final
  (inclusive em erro/timeout). Compilações concorrentes no mesmo
  `work_dir` não compartilham arquivos.
- Teto de tempo `COMPILE_TIMEOUT` (30 s) em `compile()`; o teto de
  `compile_with_toolchain` é parâmetro. Estouro mata o processo filho e
  retorna `SHADER_COMPILE_TIMEOUT`. stdout/stderr são drenados por
  threads leitoras, sem deadlock de pipe.
- Saída: SPIR-V, `spirv_hash` (`sha256:<hex>`) e bindings refletidos
  ordenados por slot. Falha do compilador é `SHADER_COMPILE_FAILED` com
  o stderr dele.

## `#include` restrito

Só a forma `#include "..."` com caminho relativo dentro do diretório de
compilação é aceita, e o compilador recebe `-I <diretório de
compilação>`. Retornam `SHADER_INCLUDE_FORBIDDEN`:

- forma `<...>` ou macro (`#include MACRO`);
- caminho absoluto, com `..`, com `\` ou com NUL;
- sintaxe malformada ou texto após o fechamento das aspas;
- alvo (ou ancestral existente) que é symlink para fora da raiz.

`#include_next`, `#define` e demais diretivas não são include e não são
validados por esta regra. Include relativo inexistente dentro da raiz
passa na validação e falha como `SHADER_COMPILE_FAILED` do compilador.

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
| `SHADER_TOOLCHAIN_MISSING` | `slangc` não encontrado/não executável |
| `SHADER_TOOLCHAIN_VERSION` | `-version` não contém a versão pinada |
| `SHADER_TOOLCHAIN_CHECKSUM` | SHA-256 do tarball ou do binário divergente |
| `SHADER_INCLUDE_FORBIDDEN` | `#include` fora da raiz ou malformado |
| `SHADER_COMPILE_TIMEOUT` | compilação (ou `-version`) acima do teto |
| `SHADER_COMPILE_FAILED` | compilador recusou a fonte (stderr na mensagem) |
| `SHADER_MULTIPLE_DESCRIPTOR_SETS` | binding fora do descriptor set 0 |
| `SHADER_REFLECTION_INVALID` | JSON de reflexão inesperado |
| `SHADER_BINDING_MISMATCH` | bindings ≠ esperados pelo material |
| `SHADER_IO` | falha de leitura/escrita local |

## CI com Slang real

O job `shaders-real-slangc` em `.github/workflows/ci-gates.yml` lê as
constantes de `crates/shaders/src/lib.rs` (fonte única), baixa o
tarball, verifica o SHA-256, exige `bin/slangc` executável reportando a
versão pinada, registra versão e checksums no step summary e roda
`real_slangc_compiles_fixture` com `SLANGC`, `SLANGC_SHA256` e
`SLANGC_REAL_REQUIRED=1`. Qualquer etapa que falhar reprova o job; o
fake determinístico continua restrito aos testes unitários/integração
declarados. Sem `SLANGC_REAL_REQUIRED=1`, o teste real é no-op
declarado (não finge cobertura).
