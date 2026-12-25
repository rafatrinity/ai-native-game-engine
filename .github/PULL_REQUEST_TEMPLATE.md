## Issue vinculada e camada
- Issue: <!-- Closes #N / Fixes #N / Refs #N -->
- Camada (`layer:*`): <!-- Exatamente uma label layer:* no PR -->

## Arquivos modificados (com justificativa)
- `caminho/do/arquivo`: motivo vinculado à issue

## Evidência real de testes
```text
Cole os comandos executados e um resumo real das saídas.
```

## Checklist Anti-Retrocesso (`AGENTS.md`)
- [ ] Uma issue e uma camada (`layer:*`).
- [ ] Nenhum teste/`golden/` removido, pulado ou afrouxado (ou label `allow-test-change`).
- [ ] Se `Bug`, teste falha antes e passa depois.
- [ ] Zero stubs enganosos, `TODO` críticos ou bypasses silenciosos.
- [ ] Nenhum ADR aceito contrariado sem novo ADR (`Supersedes`).
- [ ] Núcleo da engine desacoplado de nuvem/streaming; `docs/` atualizado se aplicável.
- [ ] Revisão adversarial (*maker-checker*) em sessão limpa de outro agente.
