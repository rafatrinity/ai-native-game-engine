## Issue vinculada
Refs #

## Escopo declarado (usado pelo CI)
```yaml
# Camada pura (ex. ci), igual ao campo Layer do Project 11. Sem label de
# camada: tracking sem duplicacao (tipo nativo + campos do Project 11).
layer: ci
in_scope:
  - "crates/example/**"
```

## Evidência de validação
- [ ] Testes novos/atualizados cobrindo o DoD da issue (ou label `docs-only` / `refactor-no-behavior`).
- [ ] Em caso de `Bug` (tipo nativo), teste que falha antes da correção e passa depois.
- [ ] Nenhum teste existente ou `golden/` alterado sem label `allow-test-change`.
- [ ] Documentação (`docs/` / `docs/adr/`) atualizada caso contrato público tenha mudado.
- [ ] Critérios de aceite da issue marcados conforme atingidos (`Done` + fechar só com todos marcados).
- [ ] Branch deletada após o merge (`delete_branch_on_merge`; homologação deletar manualmente).
