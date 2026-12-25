# Política de Segurança

## Reportar uma vulnerabilidade

Use o **private vulnerability reporting** do GitHub deste repositório
(aba *Security* → *Report a vulnerability*). Não abra issue pública com
detalhes de vulnerabilidade, credenciais ou dados sensíveis.

## Escopo e estado atual

O projeto está em fase de arquitetura e contratos: workspace Rust com crates
ainda sem código de produção, workflows de CI e documentação. Relatos sobre
os workflows (`.github/workflows/`), os gates de CI e a configuração do
repositório são bem-vindos pelo canal privado acima.

## Práticas do repositório

- Secret scanning e push protection ativos.
- Dependabot (alertas, security updates e PRs semanais de atualização).
- Code scanning (CodeQL) para Actions e Rust.
- Actions de terceiros fixadas por SHA; secrets apenas via GitHub Secrets.
