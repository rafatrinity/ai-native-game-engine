# Gate visual (engine-render)

Regression gates visuais CPU: black-frame, NaN e SSIM. Nível de CI da
evidência do gate: **CPU** (`CiTier::Cpu` na `Evidence`). O nível
lavapipe (`CiTier::Lavapipe`) ganhou produtor na fatia 1 da #11 (backend
Vulkan headless, abaixo); GPU física continua nível declarado sem
produtor.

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

## Backend Vulkan headless em lavapipe (fatia 1 da #11)

Estado atual: `crates/render/src/vulkan.rs`, atrás da feature `vulkan`
(desligada por padrão — build e cobertura padrão não puxam wgpu).
`render_bodies_vulkan(bodies, view, vertex_spirv, fragment_spirv)`
renderiza o mesmo snapshot do raster CPU (mesma projeção ortográfica XY,
cores, fundo e ordem de pintura, sem depth) numa textura `Rgba8Unorm`
offscreen via wgpu/Vulkan e lê o frame de volta. Alvo futuro continua
sendo RT/PBR e GPU física; esta fatia é só o raster mínimo que prova a
cadeia Slang → SPIR-V → Vulkan → frame → gate.

- **Adapter fallback forçado** (`force_fallback_adapter`): o produtor é o
  driver de software (lavapipe/Mesa), não a GPU da máquina. Sem adapter
  fallback, erro estruturado `VulkanError::NoFallbackAdapter` — nunca
  fallback silencioso para GPU física. Forçar fallback não basta como
  prova: o `adapter.get_info()` do adapter efetivamente selecionado é
  validado antes de `request_device`/renderização (backend Vulkan,
  `device_type` CPU, nome/driver contendo `lavapipe` ou `llvmpipe` — o
  Mesa reporta o device como `llvmpipe (LLVM ...)`); divergência é
  `VulkanError::UnexpectedAdapter` nomeando o adapter recebido, sem
  frame. O teste lavapipe assevera essa identidade.
- **Shaders**: fontes de referência em `REFERENCE_VERTEX_SLANG`/
  `REFERENCE_FRAGMENT_SLANG` (posição NDC + cor por vértice), compiladas
  pelo pipeline Slang pinado de `engine-shaders`, entry `main`, stages
  `vertex`/`fragment` separados. O SPIR-V entra no wgpu pelo caminho
  validado (`ShaderSource::SpirV`/Naga), sem `unsafe`.
- **Determinismo por driver**: mesma entrada no mesmo driver produz PNG
  byte a byte igual (cobrado no teste, duas renderizações). Entre
  drivers/versões de Mesa a igualdade de bytes **não** é prometida —
  por isso a comparação com o raster CPU é pelo gate SSIM (médio e pior
  bloco `>= 0.98`, baseline v2), não por hash dourado. Hash de PNG
  lavapipe é evidência de uma execução, não baseline.
- **Prova**: `crates/render/tests/vulkan_lavapipe.rs`, só com
  `VULKAN_LAVAPIPE_REQUIRED=1` (padrão `SLANGC_REAL_REQUIRED`; sem o env
  é no-op declarado, sem a feature o arquivo sai da compilação). Cena:
  chão estático `[0,-0.5,0]`/`[5,0.5,0.5]` + caixa dinâmica
  `[1,0.5,0]`/`[0.5,0.5,0.5]`, vista do golden C1 (128×96, 32 px/m,
  centro `[0,0.5]`). Job `vulkan-lavapipe` do CI instala
  `mesa-vulkan-drivers` + slangc pinado (mesmo padrão do job
  `shaders-real-slangc`) e publica device/driver no summary; o job ainda
  não é required no ruleset (decisão do dono).
- **Limites**: até 4096 px/eixo, 4096×4096 pixels, 1.000.000 de corpos;
  entrada inválida reprova com erro estruturado antes de tocar no
  driver, com as mesmas regras de vista/corpo do raster CPU.

## Render graph Color+Depth (fatia 2 da #11)

`render_graph_vulkan(bodies, PerspectiveView, vs, fs)` executa o graph
declarado `default_render_graph()` (ou o de
`render_graph_vulkan_with_passes`): pass `color_depth`
(`GraphOperation::ColorDepth`) escreve Color+Depth com depth test
(`Less`, Depth32Float), pass `readback` (`GraphOperation::Readback`) lê
Color+Depth e copia os dois para staging. O executor consome a ordem
topológica de `validate_render_graph` e despacha pela operação declarada
de cada pass — declarar `readback` antes de `color_depth` executa igual
(provado byte a byte no lavapipe); não há pipeline hardcoded divergente
das declarações, e declaração incompatível com a operação reprova no
planner. Política desta fatia: **single-writer por recurso** (múltiplos
escritores de Color/Depth = `InvalidGraph`; composição sequencial é
fatia futura), além de ciclo, leitura sem escritor e nome duplicado.
Caixas 3D sob perspectiva (projeção na CPU, divide incluído; corpo
cruzando o plano near — canto atrás, demais à frente — é erro
estruturado `InvalidBody`, sem clipping de triângulo nesta fatia),
sombreamento fixo por face. Oclusão é do depth buffer: ordem de entrada
não muda o frame (provado byte a byte no teste lavapipe, com frame de
depth em cinza, perto claro; mesma caixa a duas distâncias produz cinza
intermediário distinto e coerente com a fórmula perspectiva).
RT/PBR/glTF continuam alvo futuro.

## Passes de debug albedo/normal/depth/heatmap (fatia 3 da #11)

`render_debug_graph_vulkan(bodies, PerspectiveView, vs, fs)` executa o
graph declarado `debug_render_graph()` (ou o de
`render_debug_graph_vulkan_with_passes`) sobre o mesmo planner da
fatia 2 (ordem topológica, single-writer por recurso — agora também
Albedo/Normal/Heatmap —, coerência operação/declaração; cada executor
rejeita as operações do outro). Três passes:

- `debug_mrt` (`GraphOperation::DebugMrt`): um único render pass MRT
  escreve Color+Albedo+Normal (três targets `Rgba8Unorm`,
  `SV_Target0/1/2` no fragment Slang de debug) com depth test em Depth.
  Albedo é a cor base do corpo **sem** o sombreamento fixo por face da
  cor; normal é a normal de face em espaço de mundo codificada
  `RGB=(n*0.5+0.5)*255`. Fundos: color/albedo `BACKGROUND_RGBA`,
  normal preto. Oclusão por depth vale para os três targets (ordem de
  entrada não muda frame algum, provado byte a byte no lavapipe).
- `heatmap` (`GraphOperation::Heatmap`): lê Depth e escreve Heatmap
  **na CPU** — copia o depth para staging, lê de volta e aplica a
  paleta pura `depth_heatmap_rgba` (perto vermelho, longe azul, fundo
  preto; paradas azul→ciano→verde→amarelo→vermelho em `t=1-depth`).
  Não é pass GPU nem shader, e a declaração diz isso; um heatmap em
  shader é fatia futura se houver necessidade.
- `debug_readback` (`GraphOperation::DebugReadback`): copia
  Color+Albedo+Normal+Depth para staging. Heatmap não entra na cópia:
  já é frame CPU. O depth volta como cinza (perto claro), mesma
  conversão da fatia 2.

`DebugFrames { color, albedo, normal, depth, heatmap }`, todos RGBA8 no
tamanho da vista. Vértices de debug (`build_debug_vertices`, fronteira
testável sem driver) carregam posição NDC, cor sombreada, albedo e
normal de face; shaders compilados pelo pipeline Slang pinado
(`compile_debug_shaders`). Prova: `crates/render/tests/vulkan_debug_lavapipe.rs`
— planner/paleta/vértices sem driver sempre (com a feature); lavapipe
gated por `VULKAN_LAVAPIPE_REQUIRED=1` como os demais, no mesmo job
`vulkan-lavapipe` do CI: pixel central da face frontal com albedo exato
e normal +Z, fundos por frame, heatmap perto mais quente que longe,
ordem declarada invertida executando igual e determinismo byte a byte
dos cinco frames. RT/PBR/glTF e GPU física continuam alvo futuro;
nível de evidência continua lavapipe (nível 2).

## Malhas glTF no Vulkan (fatia 17 da #165)

`render_meshes_vulkan(draws, MeshPerspectiveView, lights, vs, fs)`
(feature `vulkan`) rasteriza malhas glTF importadas no lavapipe com
depth test `Depth32Float`. A geometria é resolvida pela fronteira
compartilhada com o raster CPU (`build_mesh_vertices_perspective`):
hierarquia/nós, morph, skinning/animação, culling/clipping near/far,
materiais/texturas/normal map amostrados e luzes/sombras CPU entram
na cor **por vértice**, interpolada pelo rasterizador; opacos/mask
escrevem depth, blend ordenado testa sem escrever. Shaders são os do
graph (posição NDC xyz + cor, `compile_graph_shaders`). Limites
declarados: não é PBR por fragmento em shader (fatia futura), mask
abaixo do cutoff descarta o triângulo inteiro (o CPU decide por
pixel) e o frame não promete igualdade byte a byte com o CPU — a
comparação entre drivers segue por SSIM, determinismo é cobrado no
mesmo driver. Entrada/SPIR-V inválidos e tetos Vulkan reprovam com
`VulkanError` estruturado antes do driver, sem fallback para CPU ou
GPU física. Prova: `crates/render/tests/vulkan_mesh_lavapipe.rs`
(vértices/erros sem driver sempre com a feature; lavapipe gated por
`VULKAN_LAVAPIPE_REQUIRED=1` no mesmo job: quad importado pelo
importer real, centro não-fundo, oclusão independente de ordem,
determinismo byte a byte). Player/MCP seguem no raster CPU nesta
fatia.

## PBR por fragmento no Vulkan (fatia 18 da #167)

`render_meshes_vulkan_pbr(draws, MeshPerspectiveView, lights, vs, fs)`
(feature `vulkan`, shaders próprios via `compile_mesh_pbr_shaders`)
sombreia malhas glTF **por fragmento** no lavapipe, sem alterar o
caminho por vértice acima nem o raster CPU/player/MCP. A fronteira
compartilhada é `build_mesh_pbr_scene_perspective` (testável sem
driver): mesma resolução — hierarquia/nós, morph, skinning/animação,
culling/clipping near/far, materiais resolvidos, luzes e shadow maps
CPU 256² — emitindo vértices crus (NDC + W homogêneo = profundidade positiva,
posição/normal/tangente em espaço de câmera, UV0); o W é restaurado
no clip-space para interpolação perspectiva correta de todos os varyings.
Materiais/texturas por slot, batches em ordem
de emissão e luzes/sombras para upload. O fragment shader replica o
contrato do `shade` CPU: fatores × texturas
baseColor/metallicRoughness/normal/occlusion/emissive com UV
interpolado (sRGB só baseColor/emissive, via formato da textura),
normal map com tangente/handedness, ambiente+emissivo, luzes
directional/point/spot com atenuação/cone, GGX simplificado, sombras
directional/spot amostrando o shadow map CPU (storage buffer por
texel, com validação de índice de camada e limite linear antes da leitura), codificação gama do frame CPU, mask decidindo por fragmento
com `discard` (a limitação da fatia 17 não vale neste caminho) e
blend com alpha composto source-over sem escrever depth. Um único
descriptor set (regra do pipeline Slang): cena, luzes, sombras,
material e os cinco slots textura+sampler; bind group por batch.
Limites declarados: shadow map continua gerado na CPU (não na GPU),
sem mipmaps/anisotropia (sampler do glTF, mipmap nearest), frame sem
igualdade byte a byte com o CPU — determinismo cobrado no mesmo
driver, comparação entre drivers por SSIM. Entrada/SPIR-V/textura
inválidos ou acima dos tetos (`MAX_MESH_PBR_TEXTURE_PIXELS`,
`MAX_MESH_PBR_TEXTURE_DIMENSION`) reprovam estruturado antes do
driver; adapter fallback validado; sem fallback silencioso para
CPU/por-vértice/GPU física. Prova: cena preparada em
`crates/render/tests/mesh_pbr.rs` (tier padrão) e
`crates/render/tests/vulkan_mesh_lavapipe.rs` (erros antes do driver
sempre com a feature; lavapipe gated no mesmo job: textura amostrada
por fragmento em regiões distintas do mesmo quad, mask recortando
parte do quad, determinismo byte a byte).

## Player/MCP opt-in no Vulkan PBR (fatia 19 da #169)

Player standalone e `render_capture` do MCP ligam o caminho acima
por declaração na cena: uma entidade com
`extensions["engine:render"] = {"backend": "vulkan-pbr"}` (parser
fail-closed em `engine-scene`, sem mudar schema IR/MCP v1). Ausente
ou `"cpu"` mantém o raster CPU legado byte a byte nos dois.
`"vulkan-pbr"` exige feature `vulkan` do crate consumidor
(`engine-export`/`engine-mcp` repassam `engine-render/vulkan`),
`slangc` pinado em runtime para compilar os shaders PBR, vista
perspectiva compatível e (no MCP) ao menos um `mesh_renderer`;
pedido sem feature/vista/mesh reprova com código estável próprio
antes de qualquer frame/PNG, nunca com fallback CPU silencioso.
Sucesso é sinalizado (warning do player, diagnóstico
`RENDER_VULKAN_PBR_USED` do MCP); debug passes do MCP seguem CPU.
Provas e2e gated no job lavapipe existente (player `.pak` e
`render_capture`, frame não-fundo e determinístico no mesmo
driver); seleção/erro sem feature rodam no tier padrão. SPIR-V
embutido e troca do default ficam fora.

## Passes de debug no tier CPU (fatia da #48)

`rasterize_debug_ortho(bodies, CpuDebugView)` produz
`CpuDebugFrames { color, albedo, normal, depth }` do mesmo snapshot
ortográfico do gate, sem GPU e sem a feature `vulkan` — o tier CPU
não precisa do backend lavapipe só para diagnosticar. Convenções
declaradas, espelhando o graph Vulkan onde a semântica coincide:

- Oclusão por **depth test da face frontal** (`z + half_extents[2]`,
  câmera em `+z`), não pela ordem de pintura do `rasterize_ortho`:
  permutar a entrada não muda frame algum; empate exato de `z`
  frontal fica com o último corpo (determinístico).
- `color` e `albedo` coincidem byte a byte: o raster CPU não
  sombreia, então a cor é o albedo. Fundo `BACKGROUND_RGBA`.
- `normal` é a normal da face frontal `(0, 0, 1)` codificada
  `[128, 128, 255]`, fundo preto.
- `depth` é cinza (perto claro, fundo preto) sobre o intervalo
  declarado em `CpuDebugView` (`depth_near_z > depth_far_z`, ambos
  finitos; fora do intervalo grampa na codificação, o depth test usa
  o `z` real). Intervalo inválido reprova `InvalidView`.
- Variante `_cancellable` com o mesmo checkpoint cooperativo do
  raster; sem cancelamento, saída byte a byte igual.

Prova: `crates/render/tests/cpu_debug_passes.rs` (codificação
albedo/normal/depth, oclusão independente de ordem, empate, grampo
fora do intervalo, cena vazia, intervalo/corpo/vista inválidos
fail-closed, cancelamento e determinismo). Nível de evidência: CPU.

Limite honesto: é o AABB ortográfico do gate, não geometria real —
normal é sempre a da face frontal e roughness/metallic/motion não
têm produtor (sem dado no snapshot). Estes passes estão ligados ao
`render_capture` do MCP (fatia da #48): `color` continua no raster
legado por ordem de pintura, albedo/normal/depth vêm deste produtor,
cada pass publica alias estável + artefato por conteúdo em
`artifacts/render/<scene>-<pass>[-<hash16>].png`, o intervalo de
depth deriva de `near`/`far` da câmera e o teto com debug é
2.097.152 pixels. **LPIPS continua fora**: a issue o
condiciona a modelo pinado e nenhum peso/rede está pinado neste
repo; nenhuma métrica é fingida no lugar.
