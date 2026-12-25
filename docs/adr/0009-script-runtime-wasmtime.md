# ADR 0009 — Runtime de Scripts Sandboxed em WASM (`wasmtime`)

- **Status:** Aceito
- **Data:** 2026-12-24
- **Supersedes:** ADR 0005 (`docs/adr/0005-script-runtime-isolation-wasm.md`)
- **Camada:** `layer:script` (crate futura: `crates/engine-script`, M2 `#8`)

## Contexto
O ADR 0005 definiu o core em Rust com gameplay isolado e hot-reload, mas manteve em aberto WASM (`wasmtime`), Luau ou Rhai. Para evitar retrabalho no M1/M2 e garantir evolução monotônica por agentes de IA, o runtime precisa ser congelado antes da criação do workspace.

## Decisão
Adotar **WebAssembly (WASM) executado via `wasmtime`** como runtime único de gameplay sandboxed (`logic/*`), com compilação de módulos a partir de Rust (e ABI documentada para futuras linguagens) e runtime embarcado sem dependência de nuvem no executável nativo (ADR 0003).

## Comparativo Objetivo

| Critério | WASM (`wasmtime`) | Luau | Rhai |
| --- | --- | --- | --- |
| **Determinismo** | Alto (canonicalização de `NaN`, sem clock/RNG do SO) | Médio (disciplina extra em tabelas e math) | Médio/alto (Rust puro, menos garantias de baixo nível) |
| **Sandbox** | Muito alto (memória linear rígida, fuel/epoch, *deny-by-default*) | Alto (VM com limites no host) | Médio (menos maduro contra uso adversarial) |
| **Hot-reload** | Sub-segundo na troca de instância; exige build `.wasm` prévio | Muito rápido (bytecode direto) | Muito rápido (interpretação direta) |
| **Cross-compile / nativo** | Bom em desktop; runtime maior (alvos sem JIT exigem AOT/interpretador) | C++ exige toolchain extra | Excelente (Rust puro, binário menor) |
| **Autoria por IA** | Muito alto (tipagem estática pega erros antes do runtime) | Alto (sintaxe familiar, tipagem gradual permissiva) | Baixo/médio (menos exemplos de treino, dinâmico) |

## Limites Iniciais do Sandbox (Valores de Contrato)
Valores iniciais configuráveis futuramente via `project.toml`, sem quebrar a interface do runtime (calibrados em M2 `#8`):
- **Memória linear máxima:** `64 MiB` por módulo carregado.
- **CPU por tick:** orçamento inicial de `10_000_000` unidades de *fuel* por tick, com interrupção de segurança por *epoch* (teto inicial de `4 ms` em execução headless/CI). Excesso aborta o tick com erro estruturado em vez de travar o worker.
- **Capabilities (*deny-by-default*):** bloqueados filesystem, rede, threads, clock real (`SystemTime`) e RNG não semeado. Toda entrada temporal/aleatória vem da engine (`fixed_dt`, `seed`).
- **Determinismo numérico:** canonicalização de `NaN` habilitada na engine WASM; operações de host expostas devem preservar ordem determinística (ADR 0007).
- **Syscalls/host imports:** apenas funções versionadas explicitamente registradas pelo host (`engine-script`); qualquer import desconhecido impede o carregamento.

## Contrato de Hot-Reload e Rollback
1. O módulo anterior permanece ativo durante a compilação e validação do novo `.wasm`.
2. A substituição só ocorre após validar assinatura/versão da ABI, imports permitidos e inicialização usando snapshot serializado do estado fora do módulo.
3. Se compilação, validação ou inicialização falharem (ou estourarem *fuel*/memória), o estado e a instância anteriores são mantidos intactos (rollback imediato) e um erro estruturado acionável é devolvido.

## Consequências e Trade-offs
- **Prós:** erros tipados antes do runtime (menos retrabalho de IA), isolamento forte para código gerado por IA, paridade com exportação desktop sem nuvem.
- **Custos / riscos:** etapa de compilação `.rs -> .wasm` no hot-reload (mitigada com módulos pequenos e cache de build em M2 `#8`) e tamanho de binário maior que Rhai. Alvos móveis sem JIT exigirão estratégia AOT ou interpretador em milestone futuro.
