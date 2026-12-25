## Issue vinculada
Closes #

## Escopo declarado (usado pelo CI)
```yaml
# Troque pela layer:* real do PR: precisa bater com a label do PR (o CI valida).
layer: layer:architecture
in_scope:
  - "crates/example/**"
```

## Evidência de validação
- [ ] Testes novos/atualizados cobrindo o DoD da issue (ou label `docs-only` / `refactor-no-behavior`).
- [ ] Em caso de `Bug`, teste que falha antes da correção e passa depois.
- [ ] Nenhum teste existente ou `golden/` alterado sem label `allow-test-change`.
- [ ] Documentação (`docs/` / `docs/adr/`) atualizada caso contrato público tenha mudado.
