# Processo Scrum e Fluxo no GitHub

- **Milestones:** `M0` a `M6` (marcos estruturais definitivos).
- **Board (GitHub Project):** `Backlog` -> `Ready` -> `In Progress` -> `In Review` -> `Blocked` -> `Done`.
- **DoD:** Alinhado aos ADRs, schema/docs atualizados, validação automática verde, zero acoplamento indevido entre camadas e revisão sem blockers.

## Tracking sem duplicação

- **Tipo:** tipo nativo da issue (`Bug`/`Feature`/`Task`), aplicado pelos templates (`type:` no issue form). Sem label de tipo.
- **Status/Prioridade/Camada:** somente os campos `Status`, `Priority` (`P0`/`P1`/`P2`) e `Layer` do Project 11. Sem labels `priority:*`/`layer:*`. Camadas válidas: `architecture`, `ir`, `core`, `physics`, `scene`, `render`, `shaders`, `assets`, `audio`, `script`, `runtime`, `ai-mcp`, `cli`, `export`, `cloud`, `stream`, `ci` — exatamente uma por PR, declarada como `layer: <camada>` no bloco yaml do corpo do PR; exceção explícita: label funcional `allow-cross-layer`.
- **Labels somente funcionais:** `allow-cross-layer`, `allow-test-change` (alterar testes/`golden/` existentes), `docs-only` e `refactor-no-behavior` (dispensam teste novo).
- **Critérios de aceite:** checkboxes no corpo da issue, marcados conforme atingidos; `Done` + fechar somente com todos marcados.
- **Branch:** deletar após o merge (`delete_branch_on_merge` ativo); branches de homologação deletar manualmente.

## Gates obrigatórios na `main`

Ruleset `protect-main`: sem deleção nem force push da `main`, merge somente
via PR com a branch atualizada e os checks obrigatórios verdes:

- `policy-and-scope` — escopo declarado (`layer` + `in_scope` no bloco yaml do corpo do PR, layer validada contra as camadas conhecidas), imutabilidade de testes/`golden/`, teste novo por crate alterado, isolamento do núcleo, direção das dependências entre crates e bypasses proibidos.
- `rust-checks` — `cargo fmt --check`, `clippy -D warnings` e `cargo test` com `--locked` e a toolchain fixada em `rust-toolchain.toml`.
- `cargo-deny` — licenças, bans e fontes conforme `deny.toml`.
- `opentofu-validate` — `tofu fmt`/`validate` quando há arquivos `.tf`.
- `Anti-Regression Gate` — vínculo de issue, uma única layer declarada no bloco yaml do PR, testes/`golden/` protegidos e bypasses.

A revisão adversarial (`review`, via Gemini) roda em todo PR e reprova o
check em veredito bloqueante, mas **não** é obrigatória: cota da API não
trava merge manual. PRs do Dependabot são dispensados de escopo declarado e
vínculo de issue; os demais gates valem normalmente.
