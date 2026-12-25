# AGENTS.md — Regras Inegociáveis de Desenvolvimento

Este repositório é desenvolvido com IA para IA. Velocidade nunca justifica regressão.

## 1. Hierarquia de Verdade
1. ADRs aceitos em `docs/adr/`
2. Contratos/schemas públicos e testes de arquitetura
3. Testes automatizados e baselines (`tests/golden/` e `**/golden/`)
4. Código na branch padrão (`main`)
5. Comentários e histórico de chat (nunca sobrepõem os itens acima)

## 2. Regras Anti-Retrocesso (Violação = PR Rejeitado)
- **Um PR = Uma Issue = Uma Camada (`layer:*`).** Proibido refatoração oportunista, renomeação ou limpeza fora do escopo da issue.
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
1. Ler `AGENTS.md`, ADRs, contratos `layer:*` e a issue completa.
2. Criar contrato/teste que falha primeiro (Red).
3. Implementar o mínimo dentro do escopo (Green). Problemas paralelos viram novas issues.
4. Adicionar/endurecer a catraca e atualizar `docs/` se aplicável.
5. Passar por revisão adversarial (*maker-checker*) em sessão limpa de outro agente (`issue + ADRs + git diff`).
6. Passar verde no `Anti-Regression Gate` e nos demais checks do GitHub Actions.

Toda entrega/PR informa: issue vinculada (`Closes`/`Fixes`/`Refs #N`) + `layer:*`, lista de arquivos com justificativa, comandos/saídas reais de teste e riscos/issues abertas.
