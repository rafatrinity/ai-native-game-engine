# Gate visual (engine-render)

Regression gates visuais CPU: black-frame, NaN e SSIM. Nível de CI da
evidência: **CPU** (`CiTier::Cpu` na `Evidence`); lavapipe/GPU são níveis
declarados, ainda sem produtor.

## SSIM por janela e canal (fatia 1 da #70)

O SSIM global sobre luminância aprovava troca de cor equiluminante e objeto
pequeno removido. O cálculo atual é por bloco de 8×8 (`SSIM_BLOCK`, bordas
menores) e por canal RGBA, alpha incluído, constantes clássicas
K1=0.01/K2=0.03 sobre faixa dinâmica 1.

**Contrato da média: não ponderada por área.** `mean_ssim` é a média
simples dos valores bloco×canal e `channel_ssim` a média simples dos
blocos do canal — bloco de borda com menos pixels pesa igual a bloco
cheio. É a definição contra a qual os baselines foram calibrados;
ponderar por área mudaria a métrica e exigiria baseline novo revisado.

- `ssim_windowed(a, b) -> SsimReport`: média bloco×canal (não ponderada),
  pior bloco×canal com origem e canal, SSIM médio por canal, número de
  blocos.
- `ssim(a, b)`: média do relatório (assinatura histórica mantida).
- `evaluate(frame, baseline, Thresholds) -> Evidence`: limiares v1; o pior
  bloco herda `min_ssim` e reprova com métrica `ssim_worst_block`.
  `Evidence` mantém a forma histórica (`ci_tier`, `mean_luma`, `ssim`).
- `evaluate_windowed(frame, baseline, GateThresholds) -> WindowedEvidence`:
  limiar próprio `min_worst_block_ssim` (baseline v2, `parse_baseline_v2`)
  e evidência detalhada em struct separada (pior bloco, canal, por canal).
- Frames são validados well-formed com `checked_mul` nas dimensões antes de
  ler pixels: resto de buffer, buffer curto ou overflow de dimensão reprova
  com métrica `dimension`, sem panic e sem descartar bytes.

## Baselines versionados

`crates/render/tests/golden/cpu_smoke_baseline.txt` (v1) e
`cpu_smoke_baseline_v2.txt` (v2, com `version=2` e `min_worst_block_ssim`).
Nunca atualizados automaticamente; mudança de limiar exige revisão explícita.

Limiares são **fail-closed** nos dois formatos e na construção direta:
valor não-finito (`inf`/`-inf`/`NaN`) ou fora de `[0, 1]` reprova —
no parse com métrica `baseline`, em `evaluate`/`evaluate_windowed` com
`metric` igual ao nome do limiar inválido, antes de qualquer métrica.
Chave duplicada no baseline também reprova: a última ocorrência nunca
sobrescreve a anterior.

Limiares v2 atuais: `min_mean_luma=0.01`, `min_ssim=0.98`,
`min_worst_block_ssim=0.98`, `ci_tier=CPU`.

## Provas negativas

`crates/render/tests/visual_gate.rs`: troca equiluminante vermelho→verde
reprova por canal; objeto 8×8 removido de frame 64×64 aprova na média
(>0.98) e reprova no pior bloco; mudança só de alpha reprova; dimensões
`u32::MAX×u32::MAX` rejeitadas sem panic; frame idêntico aprova com
evidência completa; limiar `-inf`/`inf`/negativo/`>1`/`NaN` reprova no
baseline v1/v2 e construído direto em `evaluate`/`evaluate_windowed`;
chave duplicada no baseline reprova; construção literal histórica de
`Evidence` continua compilando.
