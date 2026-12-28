# Gate visual (engine-render)

Regression gates visuais CPU: black-frame, NaN e SSIM. Nível de CI da
evidência: **CPU** (`CiTier::Cpu` na `Evidence`); lavapipe/GPU são níveis
declarados, ainda sem produtor.

## SSIM por janela e canal (fatia 1 da #70)

O SSIM global sobre luminância aprovava troca de cor equiluminante e objeto
pequeno removido. O cálculo atual é por bloco de 8×8 (`SSIM_BLOCK`, bordas
menores) e por canal RGBA, alpha incluído, constantes clássicas
K1=0.01/K2=0.03 sobre faixa dinâmica 1.

- `ssim_windowed(a, b) -> SsimReport`: média bloco×canal, pior bloco×canal
  com origem e canal, SSIM médio por canal, número de blocos.
- `ssim(a, b)`: média do relatório (assinatura histórica mantida).
- `evaluate(frame, baseline, Thresholds)`: limiares v1; o pior bloco herda
  `min_ssim` e reprova com métrica `ssim_worst_block`.
- `evaluate_windowed(frame, baseline, GateThresholds)`: limiar próprio
  `min_worst_block_ssim` (baseline v2, `parse_baseline_v2`).
- Frames são validados well-formed com `checked_mul` nas dimensões antes de
  ler pixels: resto de buffer, buffer curto ou overflow de dimensão reprova
  com métrica `dimension`, sem panic e sem descartar bytes.

## Baselines versionados

`crates/render/tests/golden/cpu_smoke_baseline.txt` (v1) e
`cpu_smoke_baseline_v2.txt` (v2, com `version=2` e `min_worst_block_ssim`).
Nunca atualizados automaticamente; mudança de limiar exige revisão explícita.

Limiares v2 atuais: `min_mean_luma=0.01`, `min_ssim=0.98`,
`min_worst_block_ssim=0.98`, `ci_tier=CPU`.

## Provas negativas

`crates/render/tests/visual_gate.rs`: troca equiluminante vermelho→verde
reprova por canal; objeto 8×8 removido de frame 64×64 aprova na média
(>0.98) e reprova no pior bloco; mudança só de alpha reprova; dimensões
`u32::MAX×u32::MAX` rejeitadas sem panic; frame idêntico aprova com
evidência completa.
