# Catraca de cobertura

A catraca acompanha a cobertura de **linhas** do workspace e de cada crate que já
possui linhas instrumentadas. O CI compara o relatório do `cargo-llvm-cov` com
`baseline.json`; uma queda superior a **0,10 ponto percentual (pp)** reprova o
gate. Um crate que passa a ter linhas precisa entrar explicitamente no baseline,
e um crate esperado que desaparece do relatório também reprova.

O baseline inicial registra os pisos medidos na base da implementação: workspace
76,9%, `engine-ir` 73,3% e `engine-physics` 81,9%. Os valores são percentuais
de linhas, não de branches ou funções.

## Execução local

Com a toolchain definida em `rust-toolchain.toml`:

```sh
rustup toolchain install 1.101.0 --profile minimal --component llvm-tools-preview
cargo install cargo-llvm-cov --version 0.9.4 --locked
cargo llvm-cov --workspace --locked --json --summary-only --output-path coverage-report.json
python3 .github/scripts/coverage_ratchet.py --report coverage-report.json
```

## Atualização intencional do baseline

Só atualize após uma mudança deliberada de cobertura, revisão do diff e confirmação
de que nenhum piso está sendo reduzido:

```sh
cargo llvm-cov --workspace --locked --json --summary-only --output-path coverage-report.json
python3 .github/scripts/coverage_ratchet.py --report coverage-report.json --update
git diff -- coverage/baseline.json
```

O modo `--update` só aceita valores iguais ou superiores aos pisos atuais e se
recusa a executar quando `CI=true`. Não use essa opção em workflows. Crates novos
com linhas podem ser adicionados pelo update, mas crates já presentes no baseline
não podem desaparecer durante a atualização.

## Comportamento do CI

O workflow `.github/workflows/coverage.yml` executa em Pull Requests e em pushes
para `main`. Ele instala `cargo-llvm-cov` na versão fixa 0.9.4, gera o JSON e
executa a verificação padrão (sem `--update`). Queda acima da tolerância, crate
novo sem baseline ou crate esperado ausente produzem falha; o CI nunca altera o
baseline.
