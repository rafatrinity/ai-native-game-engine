# ADR 0008: Hospedagem em nuvem no GCP com arquitetura agnóstica e OpenTofu

* **Status:** Aceito
* **Data:** 2026-12-24
* **Contexto:** Autoria na nuvem do AI-Native Cloud Game Engine (Rust, IR v1, Slang, Vulkan RT, MCP/gRPC), separando CPU Build de GPU Render com exportação final standalone.

## Decisão

Adotar **Google Cloud (Cloud Run)** como provedor principal de computação (CPU e GPU sob demanda), **Cloudflare (Pages + R2)** para frontend web mobile e storage S3-compatível, e **OpenTofu** (MPL 2.0, compatível com HCL/Terraform) como camada de IaC.

A escolha pelo GCP aproveita o conhecimento da equipe e o ambiente já configurado com credenciais e OIDC (Workload Identity Federation) no GitHub Actions.

## Arquitetura e Prevenção de Lock-in

1. **Contêineres OCI/Docker padrão:** API MCP/gRPC, Build Workers (CPU) e Render Workers (GPU Vulkan RT) não dependem de APIs proprietárias de runtime.
2. **Storage S3-compatível:** Assets PBR/glTF e artefatos de build acessados via contrato S3 (variáveis `S3_ENDPOINT`, `S3_BUCKET`, `S3_ACCESS_KEY`, `S3_SECRET_KEY`).
3. **OpenTofu modular:** Módulos isolados (`compute`, `gpu_worker`, `storage_s3`) para permitir troca de provedor alterando apenas variáveis e implementação do módulo.
4. **CI/CD sem chaves estáticas:** Deploy automatizado via GitHub Actions + OIDC/Workload Identity Federation.

## Custos e Limites de Referência (dez/2026)

* **Cloud Run (CPU):** Free tier mensal de 2M requisições, 180.000 vCPU-s e 360.000 GiB-s (base `us-central1`). Excedente request-based: US$ 0,000024/vCPU-s, US$ 0,0000025/GiB-s e US$ 0,40/1M reqs.
* **Cloud Run (GPU NVIDIA L4 24 GB, RT Cores):** US$ 0,0001867/s (~US$ 0,67/h) sem redundância zonal, escala a zero. **Atenção:** indisponível em `southamerica-east1` (São Paulo); usar `us-central1` ou `us-east4`.
* **Cloud Run (GPU alternativa):** NVIDIA RTX PRO 6000 Blackwell (96 GB) a US$ 0,00036522/s (~US$ 1,31/h) sem redundância zonal.
* **Cloud Build / Artifact Registry / Secret Manager:** 2.500 build-min/mês, 0,5 GB e 6 versões grátis.
* **Cloudflare R2:** 10 GB-mês grátis, 1M ops Classe A, 10M ops Classe B e egress US$ 0. Excedente Standard: US$ 0,0185/GB-mês a partir de 01/01/2027 para novas assinaturas.
* **Cloudflare Pages:** Hospedagem estática da UI web mobile sem custo de tráfego.

## Consequências

* **Positivas:** Custo mensal US$ 0 em períodos sem GPU; escala automática conforme demanda; portabilidade preservada para AWS, Fly.io + RunPod ou Oracle Cloud.
* **Trade-offs:** Latência maior no worker de GPU por rodar em região dos EUA (`us-central1` / `us-east4`), aceitável por se tratar de previews/renderização assíncrona na fase de autoria.
