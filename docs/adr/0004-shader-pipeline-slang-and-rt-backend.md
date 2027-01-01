# ADR 0004 — Pipeline de shaders Slang como fonte única e backend RT isolado

- **Status:** Aceito
- **Expandido em:** 2027-01-01 (issue #72), sem mudar a decisão original
- **Camada:** `layer:shaders` / `layer:render`

## Contexto

Shaders escritos à mão em várias linguagens (GLSL/HLSL/MSL) divergem
entre plataformas e são difíceis de validar por agentes: binding
errado só aparece em runtime, na GPU do usuário. A engine precisa de
uma fonte única, compilação reproduzível, reflexão automática de
bindings para conferir o contrato com o material/cena, e um caminho
para ray tracing sem contaminar o núcleo determinístico em CPU.

## Decisão

Slang como fonte única (SPIR-V/DXIL/MSL) com reflexão; Vulkan RT
isolado em `engine-render`.

Estado real hoje (2027-01-01):

- **Fonte única:** shaders são `shaders/*.slang`, referenciados pelo
  material do IR com defines/parâmetros. Não há fonte GLSL/HLSL/MSL
  paralela no repositório.
- **Pipeline pinado:** `engine-shaders` compila com toolchain Slang
  de versão pinada (`SLANG_VERSION`), tarball com SHA-256 verificado
  antes do uso, identidade do executável conferida (hash e versão
  exata), timeout com orçamento global único, tetos de saída
  (SPIR-V/reflexão), cache em disco endereçado pela identidade e
  proveniência do contrato de artefatos (#49) em cada
  `CompiledShader`. Sem fallback silencioso para outra versão ou
  compilador; ausência/divergência é diagnóstico estruturado.
  Detalhe em `docs/architecture/06-shaders-pipeline.md`.
- **Target entregue: só SPIR-V.** O pipeline compila hoje apenas para
  `spirv` (consumido pelo backend Vulkan headless em lavapipe atrás
  da feature `vulkan` de `engine-render`, fatia 1 da #11, e validado
  pelo `shader_check` do MCP). DXIL e MSL são capacidade do Slang
  prevista nesta decisão, **ainda não entregues** — nenhum target
  além de SPIR-V é gerado ou testado hoje.
- **Reflexão:** bindings refletidos e ordenados por slot, com
  `kind`/`base_shape`, são a base da validação de contrato
  (`shader_check` mapeia para o enum do MCP e diagnostica o que está
  fora do mapa).
- **RT isolado e futuro:** ray/path tracing Vulkan RT é alvo futuro
  confinado a `engine-render`; hoje não há RT, denoiser nem GPU
  física — o gate visual roda em CPU e o Vulkan entregue é raster
  mínimo em driver de software. Nenhuma crate do núcleo, `runtime`,
  `export` ou `script` pode depender de `engine-shaders` (política de
  fronteiras); as exceções são `render` (feature `vulkan`) e `mcp`
  (composition root do `shader_check`).

## Consequências

- Um shader, uma fonte, um compilador pinado: compilação reproduzível
  e cacheável por hash, com erro estruturado que o agente corrige.
- Trocar a versão do Slang é mudança explícita que invalida cache e
  goldens — nunca atualização silenciosa.
- Enquanto só SPIR-V existe, plataformas sem Vulkan não têm caminho
  de shader entregue; DXIL/MSL entram como fatias próprias, com
  testes, sem mudar a fonte.
- RT, quando chegar, não pode vazar para o núcleo determinístico:
  física/hashes continuam CPU e bit-a-bit; render GPU é classe de
  tolerância (SSIM), não de igualdade de bytes
  (`docs/architecture/04-determinism-policy.md`).

## Alternativas consideradas

- **GLSL + SPIR-V direto (glslang):** maduro no Vulkan, mas fonte
  única só para um ecossistema; DXIL/MSL exigiriam tradução ou fonte
  paralela. Rejeitado em favor do Slang multi-target.
- **HLSL + DXC:** forte em DXIL/SPIR-V, mais fraco como fonte única
  para MSL e reflexão uniforme. Rejeitado.
- **WGSL/wgpu como linguagem de autoria:** portável na web, mas limita
  o teto gráfico (RT) que é objetivo da engine. Rejeitado como fonte;
  wgpu é usado hoje só como transporte Vulkan headless.
- **Shaders gerados por código Rust (ex.: rust-gpu):** tipagem
  atraente, mas ecossistema imaturo para RT/PBR AAA. Rejeitado nesta
  fase.
