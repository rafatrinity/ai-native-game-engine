# AGENTS.md — Regras Inegociáveis de Desenvolvimento

Este repositório é desenvolvido com IA para IA. Velocidade nunca justifica regressão.

## 1. Hierarquia de Verdade
1. ADRs aceitos em `docs/adr/`
2. Contratos/schemas públicos e testes de arquitetura
3. Testes automatizados e baselines (`tests/golden/` e `**/golden/`)
4. Código na branch padrão (`main`)
5. Comentários e histórico de chat (nunca sobrepõem os itens acima)

## 2. Regras Anti-Retrocesso (Violação = PR Rejeitado)
- **Um PR = Uma Issue = Uma Camada** (campo `Layer` do Project 11, declarada como `layer: <camada>` no bloco yaml do PR). Proibido refatoração oportunista, renomeação ou limpeza fora do escopo da issue.
- **Nunca reverta um ADR em silêncio.** Se precisar contrariar um ADR, proponha antes um novo ADR (`Supersedes`) em PR separado.
- **Testes existentes são imutáveis.** Proibido deletar, comentar, pular (`skip`/`xfail`/`ignore`) ou afrouxar asserções sem label `allow-test-change` e aprovação humana explícita.
- **Bug exige prova dupla.** Toda issue `Bug` exige teste que falha antes da correção e passa depois.
- **Zero stubs enganosos.** Não entregue placeholders, mocks permanentes, `TODO` críticos ou fallbacks silenciosos fingindo completude.
- **Catraca de qualidade:** zero novos warnings, zero queda de cobertura, zero quebra de determinismo (golden hashes) e zero regressão na exportação nativa independente da nuvem.

## 3. Fronteiras de Domínio
- O núcleo da engine (física determinística, scene graph, shaders/PBR e contratos de agente) nunca importa nuvem, streaming (NVENC/WebRTC) ou infraestrutura.
- Infraestrutura OpenTofu fica confinada aos módulos (`compute`, `gpu_worker`, `storage_s3`) e exige validação estática antes do merge.
- Mudanças em interface pública, contrato de agente ou arquitetura atualizam `docs/` no mesmo PR.

## 4. Ciclo Obrigatório e Entrega
1. Ler `AGENTS.md`, ADRs, contratos da camada e a issue completa.
2. Criar contrato/teste que falha primeiro (Red).
3. Implementar o mínimo dentro do escopo (Green). Problemas paralelos viram novas issues.
4. Adicionar/endurecer a catraca e atualizar `docs/` se aplicável.
5. Passar por revisão adversarial (*maker-checker*) em sessão limpa de outro agente (`issue + ADRs + git diff`).
6. Passar verde no `Anti-Regression Gate` e nos demais checks do GitHub Actions.

Toda entrega/PR informa: issue vinculada (`Closes`/`Fixes`/`Refs #N`) + bloco yaml com `layer: <camada>` e `in_scope`, lista de arquivos com justificativa, comandos/saídas reais de teste e riscos/issues abertas.

## 5. Tracking sem Duplicação (Regra Permanente)

- **Uma fonte por dado:** tipo da issue = tipo nativo (`Bug`/`Feature`/`Task`); `Status`, `Priority` e `Layer` = campos do Project 11; milestone e assignee nos campos próprios. Labels somente funcionais: `allow-cross-layer`, `allow-test-change`, `docs-only`, `refactor-no-behavior`. Proibido recriar labels `type:*`, `priority:*` ou `layer:*`.
- **Critérios de aceite em checkboxes** no corpo da issue, marcados conforme forem atingidos (não só no fim).
- **`Done` + fechar a issue somente com todos os critérios marcados.** Critério não atingido = issue aberta, mesmo com PR mergeado.
- **Deletar a branch após o merge** (`delete_branch_on_merge` ativo no repo); branches de homologação, que não passam por merge, deletar manualmente ao encerrar o uso.
