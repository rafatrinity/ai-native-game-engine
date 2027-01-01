# ADR 0006 — CPU para build, GPU sob demanda só para render

- **Status:** Aceito
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
- **Camada:** `layer:cloud` / `layer:ci` (execução); fronteira vale para
  todas as camadas

## Contexto

GPU com RT Cores é o recurso caro e escasso da arquitetura alvo;
compilação, validação de schema, compressão de textura e testes são
trabalho de CPU. Se tudo roda no mesmo worker com GPU, paga-se GPU
para compilar Rust e validar JSON — e o custo contínuo inviabiliza o
loop de agentes. A separação precisa nascer na arquitetura, porque
retrofitar fronteira de custo depois que os jobs se misturam é
retrabalho.

## Decisão

Compilação e compressão em CPU/CI; GPU sob demanda apenas para
ray/path tracing, vídeo e WebRTC.

Estado real hoje (2027-01-01), sem confundir decisão com entrega:

- **Entregue, tudo em CPU:** o workspace inteiro compila e testa em
  CI CPU; o gate visual é CPU (`CiTier::Cpu`), com backend Vulkan em
  driver de software (lavapipe) atrás de feature para provar a cadeia
  de shaders sem GPU física. Slang compila em CPU no CI com toolchain
  pinada. Nenhum job atual exige GPU.
- **Não entregue:** workers cloud de build/render, GPU sob demanda,
  ray/path tracing, vídeo/NVENC e WebRTC não existem. A hospedagem
  alvo está decidida no ADR 0008 (GCP Cloud Run CPU/GPU, Cloudflare,
  OpenTofu), mas `infra/opentofu/` hoje só tem os módulos confinados
  (`compute`, `gpu_worker`, `storage_s3`) como estrutura/README, sem
  infraestrutura provisionada nem worker rodando. O nível de CI
  "GPU física" é declarado sem produtor.
- **Contrato de orçamento já no IR:** `project.toml` aceita `budget`
  (`max_build_cost_usd`, `max_gpu_minutes_per_job`,
  `job_timeout_seconds`) — o teto por job existe como dado validado
  antes de existir quem o cobre (ver ADR 0007).

Regra permanente: job novo nasce em CPU; só entra em GPU se o
trabalho for intrinsecamente de GPU (RT, vídeo, streaming) e com
teto de custo/tempo declarado. GPU nunca é caminho obrigatório para
validar correção — gates de merge rodam em CPU.

## Consequências

- Custo atual de autoria ≈ custo de CI CPU; o loop de agentes não
  depende de quota de GPU nem de nuvem paga para provar correção.
- Quando a GPU chegar (M5/M6), ela entra como worker de render
  plugável atrás da mesma fronteira, com scale-to-zero e teto por
  job — sem redesenhar build, IR ou gates.
- Previews RT de alta fidelidade ficam para depois: hoje a evidência
  visual é raster CPU/lavapipe + SSIM, suficiente para regressão, não
  para julgar qualidade final de iluminação.
- Build de código gerado em worker cloud, quando existir, herda o
  contrato do ADR 0011 (template fechado, isolamento forte, gate de
  proveniência) — a separação CPU/GPU não substitui esse isolamento.

## Alternativas consideradas

- **Worker único com GPU para tudo:** simples de operar no início,
  mas paga GPU ociosa em compilação/validação e mistura custo com
  correção. Rejeitado.
- **GPU local do dono como worker:** sem custo de nuvem, mas acopla o
  loop à máquina e à disponibilidade dele e quebra o fluxo
  assíncrono/mobile. Rejeitado como caminho principal.
- **Só CPU para sempre (sem RT):** custo mínimo, mas abandona o alvo
  gráfico (ray/path tracing) que justifica a engine. Rejeitado: GPU
  é adiada e confinada, não cancelada.
