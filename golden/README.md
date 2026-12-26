# Golden Files

Arquivos de referência imutáveis. Alterações aqui exigem a label explícita `allow-test-change` no PR.

## Golden hashes — schemas IR v1 e MCP v1

O arquivo `ir-mcp-schemas.sha256` congela os hashes SHA-256 de todos os schemas e fixtures
sob `schemas/ir/v1/` e `schemas/mcp/v1/`. Esses artefatos são contratos versionados entre
a engine e seus consumidores; uma mudança acidental não deve alterar esses contratos em silêncio.

### Verificação no CI

O workflow `golden-hashes` roda em pull requests e em pushes para `main`, executando:

```sh
python3 .github/scripts/golden_hash_gate.py
```

O modo padrão compara a árvore atual com o baseline. O CI falha e identifica arquivos alterados,
arquivos novos sem entrada no baseline ou caminhos registrados que desapareceram. O workflow
nunca regenera o baseline automaticamente.

### Atualização intencional do baseline

Quando uma mudança de schema/fixture for deliberada e aprovada (por exemplo, como parte de uma
ADR ou migração), regenere o baseline manualmente:

```sh
python3 .github/scripts/golden_hash_gate.py --update
git diff -- golden/ir-mcp-schemas.sha256
```

A atualização exige revisão humana de todo o diff do baseline junto com a mudança contratual.
Como `golden/` é protegido, alterações em golden existente também exigem a label
`allow-test-change` no PR. Não use `--update` no CI.
