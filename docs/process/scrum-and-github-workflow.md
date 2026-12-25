# Processo Scrum e Fluxo no GitHub

- **Milestones:** `M0` a `M6` (marcos estruturais definitivos).
- **Board (GitHub Project):** `Backlog` -> `Ready` -> `In Progress` -> `In Review` -> `Blocked` -> `Done`.
- **DoD:** Alinhado aos ADRs, schema/docs atualizados, validação automática verde, zero acoplamento indevido entre camadas e revisão sem blockers.

## Labels

- **Tipo:** `type:bug`, `type:feature`, `type:task` (aplicadas pelos templates de issue).
- **Camada (exatamente uma por PR):** `layer:architecture`, `layer:ir`, `layer:core`, `layer:physics`, `layer:scene`, `layer:render`, `layer:shaders`, `layer:assets`, `layer:audio`, `layer:script`, `layer:runtime`, `layer:ai-mcp`, `layer:cli`, `layer:export`, `layer:cloud`, `layer:stream`, `layer:ci`. Exceção explícita: `allow-cross-layer`.
- **Prioridade:** `priority:p0`, `priority:p1`, `priority:p2`.
- **Exceções explícitas (revisão humana):** `allow-test-change` (alterar testes/`golden/` existentes), `docs-only` e `refactor-no-behavior` (dispensam teste novo).

## Gates obrigatórios na `main`

Ruleset `protect-main`: sem deleção nem force push da `main`, merge somente
via PR com a branch atualizada e os checks obrigatórios verdes:

- `policy-and-scope` — escopo declarado (`layer` + `in_scope` no corpo do PR, validado contra a label), imutabilidade de testes/`golden/`, teste novo por crate alterado, isolamento do núcleo, direção das dependências entre crates e bypasses proibidos.
- `rust-checks` — `cargo fmt --check`, `clippy -D warnings` e `cargo test` com `--locked` e a toolchain fixada em `rust-toolchain.toml`.
- `cargo-deny` — licenças, bans e fontes conforme `deny.toml`.
- `opentofu-validate` — `tofu fmt`/`validate` quando há arquivos `.tf`.
- `Anti-Regression Gate` — vínculo de issue, uma única `layer:*`, testes/`golden/` protegidos e bypasses.

A revisão adversarial (`review`, via Gemini) roda em todo PR e reprova o
check em veredito bloqueante, mas **não** é obrigatória: cota da API não
trava merge manual. PRs do Dependabot são dispensados de escopo declarado e
vínculo de issue; os demais gates valem normalmente.
