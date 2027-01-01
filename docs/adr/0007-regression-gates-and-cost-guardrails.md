# ADR 0007 — Gates de regressão pré-merge e guardrails de custo

- **Status:** Aceito
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
- **Camada:** `layer:ci`

## Contexto

Código gerado por agentes muda rápido e em volume; revisão humana não
escala para conferir cada diff linha a linha. Sem gates mecânicos,
regressão visual, quebra de determinismo e custo descontrolado de job
só aparecem tarde. Os gates precisam provar o que parecem provar:
gate que aprova tudo, baseline que se atualiza sozinho ou timeout
ausente são piores que nenhum gate, porque geram confiança falsa.

## Decisão

Smoke tests headless (física, NaN, black-frame, SSIM/LPIPS)
pré-merge; timeouts e teto de custo por job.

Estado real hoje (2027-01-01):

- **Gates de merge (ruleset `protect-main`, 8 checks required):**
  `policy-and-scope` (fronteiras de crates com fonte única em
  `architecture/crate-boundaries.json`, regras mecânicas do
  `AGENTS.md`, fatos de docs validados), `rust-checks`,
  `opentofu-validate`, `Anti-Regression Gate`, `cargo-deny`,
  `schema-fixtures`, `golden-hashes` (schemas/fixtures IR/MCP
  congelados) e `coverage` (catraca: queda > 0,10 pp reprova, pisos
  só sobem). Revisão adversarial é consultiva com estados explícitos
  `passed`/`failed`/`not_run` — não executada nunca aparece como
  aprovada. O workflow ARM64 prova determinismo cross-arch contra a
  fixture x86_64, mas ainda não é required (decisão do dono, #50).
- **Smoke/gates de domínio:** física determinística com golden hashes
  e paridade MCP×runtime tick a tick (ADR 0010); halt estruturado em
  NaN em vez de propagação silenciosa; gate visual CPU com
  black-frame, NaN e SSIM por janela 8×8 e canal RGBA (média e pior
  bloco, baseline v2 versionado, limiares fail-closed, nunca
  atualizados automaticamente — ver
  `docs/architecture/07-visual-gate.md`); golden PNG do C1 com
  igualdade byte a byte; fuzzing determinístico do parser IR e do
  JSON-RPC/`scene_patch` (fatias 3a/3b da #72).
- **LPIPS não entregue:** citado na decisão original e previsto no
  schema de câmera de teste, mas fora até haver modelo pinado no
  repositório (#48); `regression_diff` não emite `lpips` hoje. SSIM é
  a métrica perceptual vigente — não declarar LPIPS como gate atual.
- **Timeouts reais hoje:** tetos por operação onde há risco de trava
  (compilação Slang com orçamento global único e kill de grupo de
  processos, fuel/epoch do sandbox WASM, `timeout-minutes` nos
  workflows de cobertura/ARM64/adversarial). **Teto de custo por job
  de nuvem não existe ainda**, porque não há worker cloud: o que há é
  o contrato `budget` no IR (`max_build_cost_usd`,
  `max_gpu_minutes_per_job`, `job_timeout_seconds`) aguardando o
  budget guard do ADR 0008. Não declarar guardrail de custo como
  operante antes do M5.

Regras permanentes: baseline/golden nunca se atualiza sozinho (mudança
explícita, justificada e revisada no mesmo PR); teste existente não é
deletado/afrouxado sem label e aprovação humana (`AGENTS.md`); gate
novo nasce com prova negativa (entrada ruim reprova), não só com o
caminho feliz.

## Consequências

- Regressão de determinismo, schema, fronteira, cobertura ou imagem
  reprova antes do merge, com evidência nomeando a métrica/operação
  divergente — o agente corrige a partir do relatório, não de palpite.
- Custo de CI é o preço do loop: gates em CPU (ADR 0006) mantêm esse
  custo baixo e sem GPU; orçamento de iterações de fuzz é fixo para
  não virar flake de tempo.
- Limites honestos ficam registrados: LPIPS, GPU física e teto de
  custo cloud são futuros; enquanto não existirem, nenhum relatório
  pode citá-los como cobertura atual.

## Alternativas consideradas

- **Revisão humana como único gate:** qualidade alta por diff, mas
  não escala com agentes e não prova determinismo/visual. Rejeitado
  como único mecanismo; revisão cruzada continua obrigatória no
  processo, acima dos gates.
- **Baselines auto-atualizáveis (aprovar o novo normal):** elimina
  atrito e também elimina o gate — regressão vira baseline. Rejeitado:
  atualização é explícita e revisada.
- **Só testes unitários, sem golden/visual:** rápido, mas não pega
  divergência de hash, troca de cor equiluminante nem objeto sumido.
  Rejeitado: golden + SSIM por janela/canal são parte do contrato.
- **LPIPS já, com modelo externo não pinado:** métrica perceptual
  melhor, mas resultado depende de modelo/versão fora do repositório
  e quebra reprodutibilidade. Adiado até modelo pinado (#48).
