# ADR 0002 — Revisão assíncrona headless antes de streaming WebRTC

- **Status:** Aceito
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
- **Camada:** `layer:render` / futura `layer:stream`

## Contexto

O loop AI-native precisa que agentes e o dono vejam o resultado visual
do que foi gerado. Streaming interativo (NVENC + WebRTC) exige GPU com
encoder, infraestrutura de rede, sinalização e custo contínuo — tudo
antes de provar que o loop básico de autoria funciona. A revisão do
trabalho de um agente, porém, é naturalmente assíncrona: ele produz,
o dono revisa depois, inclusive pelo celular.

## Decisão

Loop AI-native validado com PNG/MP4 headless; `engine-stream`
(NVENC + WebRTC) é módulo plugável posterior.

Estado real hoje (2027-01-01), para não confundir decisão com entrega:

- **Entregue:** captura headless em CPU. `render_capture` (MCP v1)
  produz PNGs dos passes `color`/`albedo`/`normal`/`depth` no projeto
  e detecta black-frame; `regression_diff` compara contra baseline
  (SSIM por janela/canal, ADR 0007). O raster ortográfico
  determinístico e o PNG próprio de `engine-render` geram o golden
  frame do C1 sem GPU. Há ainda backend Vulkan headless em lavapipe
  atrás da feature `vulkan` (desligada por padrão, fatia 1 da #11),
  que prova a cadeia Slang → SPIR-V → Vulkan → frame → gate sem GPU
  física.
- **Não entregue:** MP4/vídeo, NVENC, WebRTC e o crate
  `engine-stream` não existem no workspace; são módulo planejado
  (M6, `docs/architecture/00-overview.md`), fora do runtime final.
  Nenhuma dependência de streaming pode entrar no núcleo — a política
  de fronteiras (`architecture/crate-boundaries.json`) bane
  `webrtc`/`nvenc` das crates do núcleo.

Quando o streaming chegar, ele é canal de **revisão** na autoria,
nunca requisito do jogo exportado (ADR 0003): o produto final roda
local, sem streaming e sem custo contínuo de servidor.

## Consequências

- O loop de autoria funciona hoje em CPU/CI, sem GPU nem nuvem paga:
  agente captura, gate compara, dono revisa PNG e evidência.
- Sem vídeo nem interação em tempo real por enquanto: movimento é
  julgado por simulação determinística (hashes, cenários) e frames,
  não por assistir ao jogo rodando. Limitação assumida até o M6.
- A fronteira já está reservada: `engine-stream` futuro consome
  frames do render; nada no núcleo, no runtime ou no export pode
  passar a depender dele.

## Alternativas consideradas

- **WebRTC desde o início:** feedback interativo imediato, mas exige
  GPU/NVENC, rede e custo antes de validar o loop; inverte a ordem de
  risco. Rejeitado para esta fase, mantido como módulo posterior.
- **Editor gráfico local como revisão:** exige máquina e presença do
  dono, quebra o fluxo assíncrono/mobile e o trabalho de agentes em
  CI. Rejeitado como caminho principal.
- **Só métricas, sem imagem:** hashes provam determinismo, não
  aparência; regressão visual (cor, objeto sumido) passaria. Rejeitado:
  PNG + gate visual são parte do contrato (ADR 0007).
