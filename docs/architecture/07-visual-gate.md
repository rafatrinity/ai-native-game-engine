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

## Golden frame do C1 (fatia 3 da #70)

Produtor de frames em CPU, sem GPU e sem dependência nova:

- `rasterize_ortho(bodies, view)`: projeção ortográfica no plano XY
  (`x` para a direita, `y` para cima, `z` ignorado), retângulo AABB por
  corpo pintado quando o centro do pixel cai dentro, ordem de entrada =
  ordem de pintura. Cores fixas: fundo `[16,24,40,255]`, dinâmico
  `[240,140,40,255]`, estático `[140,150,160,255]`. Determinístico.
- `encode_png`/`decode_png`: PNG RGBA 8-bit próprio, filtro 0, zlib com
  blocos DEFLATE stored, CRC32/Adler32 validados no decode. Determinístico
  byte a byte; o decoder cobre só o subconjunto que o encoder produz e
  reprova o resto com erro estruturado. Preço do stored: golden de
  128×96 tem 49.316 bytes.

Golden versionado: `crates/render/tests/golden/c1_caixa_no_chao.png`
(128×96, sha256
`fdc7a8b31ea5758399a0bf79e3fb1e488e90816c0aeba801c528ac860b0657f7`).
Cena: caixa dinâmica 1×1×1 repousando em y=0.5 sobre chão estático com
topo em y=0 (estado final provado na fatia 2; `engine-render` não depende
de `engine-physics`, então o teste usa o snapshot equivalente documentado).
Vista: 32 px/m, centro do mundo `[0, 0.5]`. Ambiente: CPU, sem GPU.
Tolerâncias: baseline v2 (`min_mean_luma=0.01`, `min_ssim=0.98`,
`min_worst_block_ssim=0.98`) via `evaluate_windowed`, mais igualdade byte a
byte do PNG codificado. Prova negativa no mesmo teste: caixa deslocada 1 m
e cena sem chão reprovam no gate.

### Atualizar o golden (só explícito e revisado)

Teste nunca atualiza golden. Para mudar: (1) justificar a mudança visual na
issue/PR; (2) regenerar o PNG com `rasterize_ortho` + `encode_png` sobre a
cena declarada acima (ou a nova cena, documentada aqui); (3) atualizar o
sha256 e a descrição neste arquivo no mesmo PR; (4) revisão adversarial
confere o diff visual (antes/depois) antes do merge. Golden divergindo no
CI é regressão até prova revisada em contrário.
