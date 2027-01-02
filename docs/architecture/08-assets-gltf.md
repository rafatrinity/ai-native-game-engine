# Ingestão de assets — glTF 2.0 + KTX2 (fatias 1–2 da issue #12)

Status: fatias 1 (glTF) e 2 (KTX2) implementadas em `crates/assets`
(`engine-assets`).

## Decisão: crate nova, não módulo

`engine-assets` nasce como crate própria (como já reservado no overview e
na descrição da label `layer:assets`), e não como módulo de `scene` ou
`render`, porque:

- a decodificação de assets externos é a fronteira que vai concentrar
  dependências pesadas e código de parsing de formato não confiável
  (KTX2/transcodificação na fatia 2, decodificadores de imagem depois);
  isolá-la mantém `scene` (domínio determinístico) e `render` sem essas
  dependências;
- consumidores futuros são vários (render, runtime, MCP, export) e nenhum
  deles deve arrastar os outros para importar um asset;
- a política de fronteiras (`architecture/crate-boundaries.json`) passa a
  impor mecanicamente: `assets` só depende de `ir` e `core`; núcleo
  (`ir`/`core`/`physics`/`scene`), `script` e `shaders` não dependem de
  `assets`; `render`/`runtime`/`mcp`/`export` podem consumir (aresta
  permitida, ainda não usada nesta fatia).

## Escopo da fatia 1

Importação glTF 2.0 simples, zero I/O — bytes entram em memória e
dependências externas (`.bin`, imagens) são resolvidas por um callback do
chamador (`DependencyResolver`), que decide de onde vêm (disco, `.pak`,
rede de autoria). O crate nunca toca disco ou rede.

- Contêineres: `.gltf` (JSON) e `.glb` (chunks JSON + BIN).
- Geometria: primitivas triangulares (`mode` 4 ou ausente) com `POSITION`
  (VEC3 float, `min`/`max` obrigatórios e conferidos), `NORMAL` (VEC3
  float ou byte/short `normalized`) e `TEXCOORD_0` (VEC2 float ou
  ubyte/ushort `normalized`) opcionais, índices ubyte/ushort/uint nunca
  `normalized` ou sequência implícita. Combinação fora disso reprova.
  Accessors interleaved (`byteStride`) e sem `bufferView` (zeros) são
  lidos conforme a especificação.
- Materiais PBR metallic-roughness básicos: fatores de cor base,
  metálico, rugosidade e emissivo (defaults do glTF materializados),
  `alphaMode`/`alphaCutoff`, `doubleSided` e referências de textura dos
  cinco slots (índice validado; imagem **não** é decodificada nesta fatia).
- Validação de referências do documento inteiro — buffers, bufferViews,
  accessors, primitivas, materiais/texturas/imagens/samplers, cenas/nós
  (inclui ciclo de hierarquia), skins e animações — coletando **todos** os
  diagnósticos, ordenados deterministicamente, no formato estruturado do
  `engine-ir` (`code`, `severity`, `file`, `json_pointer`, `message`,
  `suggestion`, `retryable`). Referência quebrada reprova; nada é
  ignorado em silêncio.
- Fora do escopo, com diagnóstico explícito (`ASSET_UNSUPPORTED_*`) em vez
  de fallback: `extensionsRequired`, primitivas não triangulares, accessors
  sparse, versões diferentes de 2.0. Skinning/animação importados na
  fatia 12 da #155 (`IMPORTER_VERSION` 7): `JOINTS_0`/`WEIGHTS_0`,
  `skins[]` com inverse bind (finita, não-singular, determinante > 0)
  e `animations[]` STEP/LINEAR/CUBICSPLINE
  (translation/rotation/scale). Morph targets na fatia 14 da #159
  (`IMPORTER_VERSION` 8): `primitives[].targets[]` com deltas
  `POSITION`/`NORMAL`/`TANGENT` VEC3 float (tangente morph é delta
  xyz; handedness vem da base), mesma contagem de vértices, finitos,
  mesmo conjunto de atributos em todos os targets da primitiva,
  `NORMAL`/`TANGENT` morph exigindo o atributo base, mesmo número de
  targets em todas as primitivas da mesh e teto explícito
  `MAX_MORPH_TARGETS` = 64 por primitiva — atributo desconhecido
  (UV/cor inclusos), divergência ou excesso reprovam fail-closed.
  Pesos default `meshes[].weights` (zeros sem declaração,
  materializados) e override `nodes[].weights`, finitos e na
  contagem de targets; nó com `weights` sem mesh morph reprova.
  Canal `weights`: sampler SCALAR float com targets × keyframes
  valores (3× em CUBICSPLINE), STEP/LINEAR/CUBICSPLINE, alvo é nó com
  mesh morph (nó com `matrix` pode animar pesos; só TRS bloqueia),
  duplicidade `(node, path)` proibida e sampler compartilhado só
  entre canais do mesmo tipo/contagem. Câmeras na fatia 15 da #161
  (`IMPORTER_VERSION` 9): `cameras[]` perspectiva (`yfov` em
  `(0, π)`, `znear > 0`, `aspectRatio > 0` e `zfar > znear`
  opcionais) e ortográfica (`xmag`/`ymag` positivos e finitos,
  `znear >= 0`, `zfar > znear`), objeto correspondente
  obrigatório e o outro proibido, campo desconhecido ou
  `extensions` não-vazia reprovam fail-closed com
  `ASSET_INVALID_CAMERA` e pointer exato; `nodes[].camera`
  materializa em `Node::camera`. Luzes na fatia 16 da #163
  (`IMPORTER_VERSION` 10): `extensions.KHR_lights_punctual.lights[]`
  directional/point/spot fail-closed (`color` RGB linear
  não-negativo default branco, `intensity >= 0` default 1,
  `range > 0` só point/spot, `spot.innerConeAngle`/
  `outerConeAngle` com `0 <= inner < outer <= π/2`, defaults
  `0`/`π/4`), campo/tipo/faixa inválidos com
  `ASSET_INVALID_LIGHT` e pointer exato;
  `nodes[].extensions.KHR_lights_punctual.light` materializa em
  `Node::light`, `extensionsUsed` deve declarar o uso (e uso sem
  declaração ou declaração sem uso reprova) e
  `extensionsRequired` com `KHR_lights_punctual` passa a ser
  suportado — outras extensões requeridas seguem reprovando. Materiais
  na fatia 20 da #171 (`IMPORTER_VERSION` 11):
  `KHR_materials_emissive_strength` (`emissiveStrength` finito
  >= 0, default 1, multiplica emissivo) e `KHR_materials_unlit`
  (sem iluminação: só base color), fail-closed com
  `ASSET_INVALID_MATERIAL` e pointer exato, declaração em
  `extensionsUsed` obrigatória nos dois sentidos e
  `extensionsRequired` com as duas suportado; CPU e Vulkan PBR
  com a mesma semântica. IOR/specular na fatia 21 da #173
  (`IMPORTER_VERSION` 12): `KHR_materials_ior` (`ior` finito
  >= 0, default 1.5, 0 = F0=1) e `KHR_materials_specular`
  (`specularFactor` [0,1] default 1, `specularColorFactor` RGB
  linear >= 0 default branco, texturas A/RGB multiplicando),
  exclusão de ior e specular com unlit/specular-glossiness,
  declaração nos dois sentidos e `extensionsRequired` suportado;
  CPU/Vulkan calculam o F0 dielétrico
  `min(((ior-1)/(ior+1))²·specularColor,1)·specular` e F90
  `specular`, misturados ao metal pelo metallic, com a base difusa
  pesada por `1 - max(F_dielétrico)` (`fresnel_mix`, conservação
  de energia). Clearcoat na fatia 22 da #175
  (`IMPORTER_VERSION` 13): `KHR_materials_clearcoat`
  (`clearcoatFactor`/`clearcoatRoughnessFactor` em [0,1] default 0,
  texturas R/G multiplicando, `clearcoatNormalTexture` linear com
  `scale`), exclusão com unlit/specular-glossiness, declaração nos
  dois sentidos e `extensionsRequired` suportado; CPU/Vulkan somam
  a camada GGX própria (IOR fixo 1.5, F0=0.04) pesada por
  `clearcoat·F` com a base pesada por `1 - clearcoat·F`
  (`fresnel_coat`); clearcoat 0 é o legado. Sheen na fatia 23
  da #177 (`IMPORTER_VERSION` 14): `KHR_materials_sheen`
  (`sheenColorFactor` RGB linear [0,1] default preto,
  `sheenColorTexture` RGB sRGB, `sheenRoughnessFactor` [0,1]
  default 0, `sheenRoughnessTexture` canal A, fatores × texturas),
  exclusão com unlit/specular-glossiness, declaração nos dois
  sentidos e `extensionsRequired` suportado; CPU/Vulkan somam a
  camada Charlie (visibilidade Ashikhmin-Premoze declarada) sobre
  a base e sob o clearcoat, com albedo-scaling simplificado só
  VdotN (`1 - max(sheenColor)·(1-NdotV)`, E aproximado declarado);
  cor sheen zero é o legado. Transmission/volume na fatia 24
  da #179 (`IMPORTER_VERSION` 15): `KHR_materials_transmission`
  (`transmissionFactor` [0,1] default 0, `transmissionTexture`
  canal R linear) e `KHR_materials_volume` (`thicknessFactor`
  finito >= 0 default 0, `thicknessTexture` canal G linear,
  `attenuationDistance` finito > 0 default infinito,
  `attenuationColor` RGB linear [0,1] default branco), exclusão
  com unlit/specular-glossiness, declaração nos dois sentidos e
  `extensionsRequired` suportado; CPU/Vulkan substituem a parcela
  difusa dielétrica pela transmissão (difuso × `1-transmission`) e,
  sem framebuffer de transmissão/refração nesta fatia, aproximam o
  BTDF de forma declarada por luz de trás (wrap) tingida por
  baseColor e atenuada pelo volume Beer-Lambert
  `exp(-thickness·(-ln(attenuationColor)/attenuationDistance))`
  por canal; transmission 0 é o legado. Anisotropy/iridescence
  na fatia 25 da #181 (`IMPORTER_VERSION` 16):
  `KHR_materials_anisotropy` (`anisotropyStrength` [0,1] default
  0, `anisotropyRotation` finito em radianos default 0,
  `anisotropyTexture` linear RG direção tangente `*2-1` e B força
  multiplicando strength) e `KHR_materials_iridescence`
  (`iridescenceFactor` [0,1] default 0, `iridescenceTexture`
  canal R linear, `iridescenceIor` finito >= 1 default 1.3,
  `iridescenceThicknessMinimum`/`Maximum` finitos >= 0 defaults
  100/400 nm com `maximum >= minimum` fail-closed declarado,
  `iridescenceThicknessTexture` canal G linear interpolando
  mínimo..máximo; sem textura vale o máximo), exclusão com
  unlit/specular-glossiness, declaração nos dois sentidos e
  `extensionsRequired` suportado; CPU/Vulkan calculam GGX
  anisotrópico declarado (`alphaT = alpha·(1+strength)`,
  `alphaB = alpha·(1-0.9·strength)`, `alpha = roughness²`;
  tangente geométrica ortogonalizada ou frame derivado declarado
  do eixo menos alinhado à normal; direção da textura rotacionada
  por `anisotropyRotation`) e thin-film Fresnel aproximado
  declarado (interferência por espessura/IOR/ângulo, lambda RGB
  650/550/450 nm, tingindo o F0 especular dielétrico misturado
  por factor; IOR efetivo clampado a [1,10] e espessura efetiva
  a 10000 nm por estabilidade numérica f32, declarado);
  strength/factor 0 é o legado byte a byte. Slots
  GPU do PBR por fragmento sobem de 14 para 17 (bindings 5–38),
  acima do default wgpu/WebGPU de 16 sampled textures/samplers
  por stage: o limite é pedido explicitamente ao adapter e
  adapter insuficiente reprova estruturado, sem fallback.
  Diffuse transmission na fatia 26 da #183 (`IMPORTER_VERSION`
  17): `KHR_materials_diffuse_transmission`
  (`diffuseTransmissionFactor` [0,1] default 0,
  `diffuseTransmissionTexture` canal A linear multiplicando o
  factor, `diffuseTransmissionColorFactor` RGB linear [0,1]
  default branco, `diffuseTransmissionColorTexture` RGB sRGB
  multiplicando a cor), exclusão com unlit/specular-glossiness,
  declaração nos dois sentidos e `extensionsRequired`
  suportado; CPU/Vulkan calculam o BTDF Lambertiano declarado
  de luz de trás `max(dot(-N,L),0)` tingido só pela
  diffuseTransmissionColor (sem multiplicar por baseColor,
  decisão declarada da fatia), difuso frontal reduzido por
  `(1-factor)`, peso transmitido
  `factor·(1-metallic)·(1-transmission)` (metálico e transmissão
  especular reduzem a parcela difusa, sem dupla contagem),
  ambiente difuso reduzido pelo mesmo peso e atenuação
  volumétrica Beer-Lambert também aplicada à luz difusa
  transmitida; factor 0 é o legado byte a byte. Slots GPU do
  PBR por fragmento sobem de 17 para 19 (bindings 5–42),
  uniform do material de 64 para 72 floats, com o limite de
  sampled textures/samplers pedido ao adapter (19).
  Dispersion na fatia 27 da #185 (`IMPORTER_VERSION` 18):
  dependência normativa de `KHR_materials_volume` validada no
  mesmo material (inclusive quando `dispersion=0`); a presença
  da extensão de volume é preservada separadamente da espessura,
  pois `thicknessFactor=0` continua sendo um volume válido.
  `KHR_materials_dispersion` (`dispersion` finito >= 0, default
  0, sem textura; 20/número de Abbe), exclusão com
  unlit/specular-glossiness, declaração nos dois sentidos e
  `extensionsRequired` suportado; CPU/Vulkan calculam a
  aproximação declarada sem framebuffer de refração: IOR por
  canal `[max(nd-δ,1), nd, nd+δ]` com `δ=(nd-1)·dispersion/40`
  (dispersão efetiva clampada a [0,20], `nd` clampado a [1,10]
  só para a derivação, declarados), efeito só com transmissão
  especular ativa e `ior > 1` (fora disso, legado exato), F0
  dielétrico por canal e peso do BTDF de transmissão por canal
  `clamp((ior_canal-1)/(nd-1),0,2)` — separação angular como
  redistribuição de energia entre canais, sem separação
  espacial (limite declarado); transmissão difusa não modulada;
  dispersion 0 é o legado byte a byte. Sem slot GPU novo (19
  slots/bindings 5–42 e uniform de 72 floats inalterados;
  dispersion no pad `transmissionParams.z`). Specular-glossiness
  na fatia 28 da #187 (`IMPORTER_VERSION` 19):
  `KHR_materials_pbrSpecularGlossiness` (`diffuseFactor` RGBA
  linear [0,1] default branco, `diffuseTexture` sRGB RGBA,
  `specularFactor` RGB linear [0,1] default branco,
  `glossinessFactor` [0,1] default 1,
  `specularGlossinessTexture` RGB sRGB = specular e A linear =
  glossiness), com flag de presença preservada (o workflow muda
  mesmo com todos os defaults; campo SG não-default sem a flag
  em asset direto reprova), exclusão com unlit e com
  ior/specular/clearcoat/sheen/transmission/volume/anisotropy/
  iridescence/diffuse_transmission/dispersion no importador e
  em asset direto, declaração nos dois sentidos e
  `extensionsRequired` suportado; emissive/emissive_strength/
  normal/occlusion/alphaMode coexistem e o fallback
  `pbrMetallicRoughness` coexistindo não reprova — com SG ativo
  baseColor/metallic/roughness são ignorados no shading (o
  workflow SG substitui o metallic-roughness, sem conversão
  SG->MR no importador). CPU/Vulkan calculam a mesma semântica
  declarada: difuso = `diffuseFactor` × `diffuseTexture` (alpha
  do diffuse no alpha final, inclusive mask/blend), F0 =
  `specularFactor` × `specularGlossinessTexture.rgb`, roughness
  = `1 - glossinessFactor × textura.a` (clamp [0.05,1]
  existente), metallic efetivo 0 com o difuso pesado por
  `1 - max(F)` e F90 = 1 (conservação declarada, análogo ao
  `fresnel_mix`); sem SG, legado byte a byte. Slots GPU do PBR
  por fragmento sobem de 19 para 21 (bindings 5–46), uniform do
  material de 72 para 80 floats, com o limite de sampled
  textures/samplers pedido ao adapter (21).
- Tetos defensivos: fonte ≤ 64 MiB, dependências resolvidas (buffers +
  imagens) ≤ 256 MiB cobrados incrementalmente durante a resolução, sem
  nenhuma alocação acima do orçamento restante — buffer cujo
  `byteLength` declarado já estoura o restante nem é resolvido; data URI
  cujo payload decodificaria acima do restante é recusada pelo tamanho
  do payload, antes de decodificar; chunk BIN maior que o restante não é
  copiado; o `DependencyResolver` recebe o restante como limite e nunca
  deve materializar mais que `limite + 1` bytes (sentinela de estouro).
  Após o teto, nenhuma dependência seguinte é resolvida. Accessor ≤
  16.777.216 elementos.
- URIs externas: só relativas, sem esquema/`..`/barra invertida,
  percent-decodificadas antes de chegar ao resolver. Data URIs base64 são
  decodificadas; buffers declaram `byteLength` conferido contra os bytes
  resolvidos (padding além de `byteLength` é descartado).

## Hash e cache (contrato #49)

Dois endereços, com papéis distintos:

- `content_hash`: SHA-256 só do conteúdo (bytes da fonte + URI/hash/tamanho
  de cada dependência externa, ordenadas). Mesmo conteúdo ⇒ mesmo
  `content_hash`, independente de caminho, toolchain e target.
- `provenance.artifact_hash`: identidade completa do contrato de artefatos
  ([05-artifact-contract.md](05-artifact-contract.md)) — fonte (caminho +
  hash), includes externos, toolchain do importador (nome, versão e
  checksum materializados por quem compõe o processo; o crate não inventa
  proveniência), target e opções (`importer`, `importer_version`,
  `gltf_version`). É a chave do `AssetCache` em memória.

Mudar qualquer componente da identidade muda a chave e força reimportação
(invalidação por construção, sem TTL). Num hit, a fonte ainda é parseada e
as dependências resolvidas/hasheadas para computar a identidade — é isso
que prova que o conteúdo é o mesmo —, mas validação e decodificação de
geometria/materiais são reutilizadas. Antes de servir um hit, a
proveniência armazenada é revalidada; entrada inconsistente é descartada
e reimportada, nunca servida.

## Verificações

`cargo test -p engine-assets` cobre: importação de geometria + material
PBR com proveniência válida; mesmo conteúdo ⇒ mesmo hash e cache hit
(provado por estatísticas do cache), conteúdo igual em outro caminho com
`content_hash` igual e `artifact_hash` diferente, dependência alterada
invalidando; buffer externo `.bin` e contêiner `.glb`; referências
quebradas com pointers exatos; versão/extensão/modo/sparse/fatores fora de
faixa/ciclo/sem geometria rejeitados com código estruturado; índice fora
dos vértices e URI com `..` rejeitados (URI inválida nunca chega ao
resolver).

## KTX2 (fatia 2)

`crates/assets/src/ktx2.rs` valida o contêiner (identificador, header,
índice de níveis, DFD, faixas sem sobreposição, tamanho esperado dos
níveis nos formatos conhecidos) e distingue três coisas que não se
confundem:

1. **Armazenamento**: Basis ETC1S/UASTC (`vkFormat = 0`, modelo no DFD)
   ou `VkFormat` concreto (ex.: BC7 transcodificado no build).
2. **Supercompressão**: BasisLZ (só ETC1S, com dados globais),
   Zstandard ou ZLIB sobre os níveis — camada de transporte.
3. **Suporte real do dispositivo**: `DeviceTextureSupport` é declarado
   pelo chamador a partir da consulta à API gráfica. BC7 não é
   universal; `Ktx2Texture::plan` escolhe BC7 → ASTC 4×4 → ETC2 RGBA →
   RGBA8 (`VK_FORMAT_R8G8B8A8_UNORM/SRGB` = 37/43; fallback só com
   opt-in explícito — 44/50 são BGRA8, canais trocados, e só sobem
   direto com suporte BGRA8 declarado) e reprova com
   `ASSET_KTX2_DEVICE_UNSUPPORTED` quando nenhum alvo serve. `VkFormat`
   armazenado sem suporte no dispositivo também reprova, e `VkFormat`
   fora da tabela de suporte conhecida reprova fail-closed — nunca
   finge suporte nem cai em fallback silencioso. A transferência do
   DFD só aceita linear (1) e sRGB (2): HDR (PQ/HLG) e demais curvas
   reprovam com `ASSET_KTX2_UNSUPPORTED_TRANSFER` em vez de virar
   linear/UNORM em silêncio, e `VkFormat` conhecido incoerente com o
   DFD (`_SRGB` × linear ou UNORM/SNORM/float × sRGB) reprova com
   `ASSET_KTX2_TRANSFER_MISMATCH`. Dimensões seguem a tabela de tipos
   da especificação: `pixelHeight = 0` (1D) é proibido em formato
   block-compressed, incluindo Basis ETC1S/UASTC, altura 0 com
   profundidade > 0 é combinação inválida, `pixelDepth > 0` é
   proibido em formato depth/stencil e `levelCount = 0` (gerar mips)
   é proibido em qualquer block-compressed — tudo com
   `ASSET_KTX2_INVALID_DIMENSIONS`. Offsets seguem os alinhamentos da
   especificação: DFD, KVD e dados de nível em múltiplo de 4, SGD em
   múltiplo de 8 — desalinhado reprova no código da seção
   (`INVALID_DFD`/`INVALID_METADATA`/`INVALID_LEVEL`/
   `INVALID_GLOBAL_DATA`).

Imagens glTF declaradas KTX2 (`mimeType: image/ktx2` ou URI `.ktx2`)
são validadas na resolução — via URI, data URI ou `bufferView`
(embutida, ex.: GLB) — e expostas em
`ImportedAsset::ktx2_textures`, endereçadas pelo SHA-256 do conteúdo
(mesmo conteúdo ⇒ mesmo hash); KTX2 inválido reprova a importação com
diagnóstico no pointer da imagem.

Decode Basis-free na fatia 29 da #189 (`IMPORTER_VERSION` 20): KTX2
concreto RGBA8/BGRA8 (`VkFormat` 37/43/44/50), supercompressão None e
2D (`height > 0`, `depth = 0`, `faces = 1`, `layerCount = 0` (não-array) decodifica; arrays (`layerCount > 0`) seguem
o nível base para `DecodedImage` RGBA8 no importador
(`Ktx2Texture::decode_rgba8`, fail-closed sem panic, hash/tamanhos/
offsets conferidos com `checked`; BGRA troca os canais R/B; bytes
sRGB/linear preservados como PNG/JPEG — o renderer converte por slot),
com os mesmos tetos de PNG/JPEG cobrados antes de alocar/copiar
(`MAX_IMAGE_PIXELS` por imagem e budget somado do asset; acima do teto
reprova `ASSET_INVALID_IMAGE` no pointer da imagem, nunca `Unsupported`
silencioso para formato decodificável). O contêiner continua exposto em
`ktx2_textures` com o plano intacto. Basis ETC1S/UASTC, `VkFormat`
comprimido/desconhecido, supercompressão Zstd/Zlib/BasisLZ e
cubemap/array/3D/1D seguem `TextureImage::Unsupported` `image/ktx2`
explícito. Sem dependência nova; schema IR/MCP intacto.

Limite honesto: a transcodificação Basis em si (ETC1S/UASTC →
BC7/ASTC/ETC2/RGBA8) continua exigindo o decodificador Basis Universal,
que não é dependência deste crate. O `TranscodePlan` é o contrato
determinístico (alvo, variante sRGB, flags de
transcodificação/supercompressão) que o consumidor executa com o
decodificador da plataforma.

## Limites e próximos passos
- Consumo (fatia 1 da #127): o `mesh_renderer` da cena referencia o
  glTF por path (+ `sha256` opcional conferido pelo player); export e
  MCP empacotam mesh + dependências externas declaradas
  (`declared_dependency_paths`, relativas ao mesh, sem escapar do
  projeto) e o player importa do `.pak` e renderiza PBR por fatores e texturas PNG amostradas (fatia 2 da #135: baseColor/metallicRoughness/emissive/occlusion com UV0, nearest/bilinear e wrap do sampler — `magFilter`/`minFilter` pelo footprint UV por pixel (sem mipmaps: minificação amostra o nível base), baseColor/emissive convertidos sRGB→linear por texel antes de interpolar; PNG de qualquer variante (grayscale, grayscale-alpha, RGB, indexed, RGBA) e JPEG (baseline/progressive, grayscale/YCbCr/CMYK; fatia 10 da #151, `zune-jpeg` puro Rust MIT/Apache-2.0/Zlib sem features SIMD, saída determinística cross-arch) normalizados para RGBA8 no `engine-assets` com tetos de pixels conferidos no header antes de alocar (por imagem e budget somado do asset; inválido/acima do teto reprova fail-closed com `ASSET_INVALID_IMAGE`, altura DNL e codificação aritmética SOF9/10 inclusos), KTX2 concreto RGBA8/BGRA8 2D sem supercompressão decodificado para RGBA8 na fatia 29 da #189 (mesmos tetos/budget, BGRA com canais trocados, sRGB/linear preservados), KTX2 Basis/comprimido/supercomprimido gera warning explícito; normal mapping tangente-espaço na fatia 3 da #137: atributo TANGENT somente FLOAT VEC4 — quantizado exige `KHR_mesh_quantization`, não suportada — validado (handedness w exatamente ±1, na importação e no renderer), TBN com handedness e scale (backface `doubleSided`: normal invertida, handedness original mantido), RGB linear, sem TANGENT/UV0 warning + normal geométrica)
  no tier CPU (`engine-render::render_meshes_ortho` e, para câmera
  perspectiva da cena, `render_meshes_perspective` — fatia 4 da #139:
  FOV vertical/`near`/`far` reais, clipping near/far com atributos
  interpolados no corte, interpolação perspective-correct de
  UV/normal/tangente e depth `1/d`; FOV ausente usa default declarado
  de 60°), reportando
  `frame_hash` e PNG via `--frame`. Normais sob escala não-uniforme
  usam a inversa-transposta (`R·S⁻¹`) e a pose da câmera da cena
  (posição + orientação) gira o mundo para o espaço de câmera
  (`MeshView`). Basis decodificado,
  mipmaps são fatia seguinte.
  Render no MCP: fatia 5 da #141 — `render_capture color` importa o
  glTF contido no projeto e desenha o mesmo frame PBR (debug segue
  AABB com diagnóstico). Hierarquia: fatia 6 da #143 — player e MCP
  compõem a cadeia de `parent` como matriz afim 3x4 de mundo
  (`engine-scene::AffineTransform`, shear exato sem decomposição TRS;
  normal pela inversa-transposta, tangente como direção, câmera pela
  pose de mundo); ciclo/pai ausente/transform inválido falha
  estruturado sem frame parcial. Luzes: fatia 7 da #145 — cena com
  luzes directional/point/spot usa cor/intensidade/pose de mundo
  (emissão no `-z` local; point/spot atenuam `1/(1+d²)` e por
  `range`, spot pelo cone `angle_deg` default 45°); sem luz, a luz
  fixa declarada preserva o frame anterior. Sombras: fatia 11 da
  #153 — shadow map CPU 256² determinístico para direcional
  (ortográfico nos bounds) e spot (perspectivo pelo cone), bias
  contra acne, casters opacos/mask (blend não projeta, alpha do
  mask não recorta o depth; culling unilateral de casters de costas
  para a luz, independente de `double_sided`); point com `cast_shadow` gera warning
  explícito (cube map fora da fatia). Nós: fatia 8 da #147 —
  `nodes[]`/`scenes[]` importados (TRS ou `matrix` column-major,
  pai único, ciclo/transform inválido reprova, `IMPORTER_VERSION` 5; JPEG decodificado na fatia 10 da #151, `IMPORTER_VERSION` 6);
  render compõe entidade × cadeia de nós e desenha só meshes
  alcançáveis da cena default (repetidas se referenciadas 2x);
  sem nós, legado desenha todas as meshes. Skinning/animação: fatia
  12 da #155 — render CPU mistura matrizes de junta (pose dos nós ×
  inverse bind) por vértice (posição/normal/tangente); `MeshDraw`
  seleciona animação+tempo opcionalmente (slerp p/ rotação, Hermite
  p/ cubic spline, clamp nas pontas; quaternion validado/normalizado
  também no clamp e no STEP, inverse bind e matriz de junta
  fail-closed). Seleção declarativa: fatia 13 da #157 — entidade com
  `mesh_renderer` declara
  `extensions["engine:animation"] = {"index": <u64>, "time_seconds":
  <finito >= 0, opcional, default 0>}` na superfície namespaced já
  prevista do IR v1 (schema IR/MCP v1 inalterado; chave
  desconhecida/tipo inválido reprova fail-closed). Sem a extensão,
  pose de repouso legada byte a byte. O `render_capture` MCP
  (frame 0) amostra em `time_seconds`; o player standalone amostra
  no tempo determinístico da simulação (`ticks / tick_rate_hz`) —
  `time_seconds` **não** define o instante do frame final do player.
  Seleção malformada, sem `mesh_renderer` ou com índice fora do
  asset é erro estruturado (`RENDER_INVALID_ANIMATION` com pointer
  da entidade no MCP, `EXPORT_PLAYER_INVALID_ANIMATION` no player),
  sem PNG/frame parcial nem fallback silencioso. `engine-scene`
  preserva as `extensions` da entidade e as inclui no
  `revision_hash` canônico (ordem de chaves não altera o hash;
  vazia equivale a ausente, hash legado intacto). Morph: fatia 14 da
  #159 — render CPU aplica `base + Σ peso_i × delta_i` em
  posição/normal/tangente em espaço local, antes de
  skinning/transform, com normal/tangente renormalizadas e
  handedness base preservada; sombras herdam dos triângulos
  deformados. Sem animação valem os pesos default (override do nó
  sobre o default da mesh; legado sem nós usa o default da mesh);
  com animação selecionada, o canal `weights` amostrado substitui
  os dois — player e MCP herdam pela seleção `engine:animation`
  existente, sem mudança de schema IR/MCP v1. Sem morph ou com
  pesos todos zero, frame legado byte a byte. Asset construído
  direto inválido (targets/pesos divergentes, não-finitos, acima do
  teto, canal `weights` incompatível ou duplicado) reprova no
  render sem panic. Fora da fatia: blend, loop/playback state,
  morph de UV/cor, `JOINTS_1`, IK, frame MCP > 0. Câmeras: fatia
  15 da #161 — o render CPU resolve a primeira câmera alcançável
  da cena default (DFS determinística raízes/filhos) compondo
  entidade × cadeia de nós e pose animada da seleção
  `engine:animation`; perspectiva honra `aspectRatio` declarado
  (ou o do frame) e `zfar` opcional (ausente = sem clipping
  distante), ortográfica exige `xmag`/`ymag` positivos e
  clipping near/far. Conforme glTF 2.0 §3.10.2, a escala
  global do nó da câmera é ignorada ao derivar a matriz de
  visualização; posição e orientação são preservadas sem escalar
  FOV, `xmag`/`ymag` ou planos. Shear na base global continua
  reprovado quando impede extrair uma rotação ortogonal. Player sem câmera de cena
  usa a primeira câmera glTF alcançável entre os `mesh_renderer`
  (com câmera de cena, legado intacto); MCP `render_capture` com
  `camera_entity` sem componente `camera` mas com `mesh_renderer`
  de asset com câmera alcançável usa essa câmera no `color` com
  diagnóstico `RENDER_GLTF_CAMERA_USED` (debug AABB legado).
  Asset direto inválido reprova sem panic; sem câmera glTF,
  legado byte a byte. Fora da fatia: seleção explícita de câmera,
  múltiplas câmeras/viewports. Luzes: fatia 16 da #163 — o render
  CPU resolve todas as luzes alcançáveis da cena default (DFS
  determinística raízes/filhos) compondo entidade × cadeia de nós
  e pose animada; direção é o `-Z` local, posição point/spot é a
  origem de mundo, escala herdada não altera direção normalizada,
  range, intensidade ou cone, inner/outer cone honrados no
  falloff do spot e shear/reflexão em directional/spot reprova
  sem fallback. Player e MCP somam as luzes glTF alcançáveis de
  cada draw às luzes declaradas na cena (warning no player,
  diagnóstico `RENDER_GLTF_LIGHTS_USED` no MCP), sem mudar schema
  IR/MCP v1; teto total `MAX_MESH_LIGHTS` fail-closed, sem
  truncar em silêncio. Luz glTF não projeta sombra (a extensão
  não tem `cast_shadow`). Sem luz glTF alcançável, legado byte a
  byte. Fora da fatia: sombras para luz glTF, seleção/filtro de
  luzes por extensão, IBL/environment.
  Frame CPU limitado a `MAX_MESH_PIXELS` (8_388_608) com
  `checked_mul` antes de alocar frame+depth.
- Cache persistente em disco (sobreviver ao processo) não é desta fatia;
  o formato de identidade já é o do contrato #49, então persistir é
  armazenar `ImportedAsset` + proveniência sob o `artifact_hash`.
