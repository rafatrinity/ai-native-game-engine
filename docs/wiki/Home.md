# AI-Native Cloud Game Engine

Motor de jogos próprio de alta fidelidade gráfica (ray tracing, física
determinística, shaders via IR único e assets PBR/glTF), projetado para ser
operado por agentes de IA na nuvem, dirigido por interface web leve e capaz
de exportar jogos nativos standalone sem dependência de streaming no produto
final.

> Status: fase de arquitetura e contratos. Workspace Rust com fronteiras
> entre crates, gates mecânicos de CI e ADRs; sem código de produção até o
> congelamento dos schemas e contratos base.

## Documentação

- [[Visão geral da arquitetura|architecture-00-overview]]
- [[IR e schemas|architecture-01-ir-and-schemas]]
- [[Escala futura e prontidão|architecture-02-future-scale-and-readiness]]
- [[Processo Scrum e fluxo no GitHub|process-scrum-and-github-workflow]]

Os ADRs ficam em `docs/adr/` no repositório e são espelhados nesta wiki com
o prefixo `adr-`.

## Princípios

1. **Base definitiva (sem retrabalho):** fronteiras entre IR declarativo,
   core, scripts, build workers e GPU workers nascem isoladas e versionadas.
2. **Text-first e declarativa:** cenas, materiais, física e metadados em
   JSON/TOML validados por schema e versionados em Git.
3. **Criação vs. runtime:** a nuvem existe apenas na autoria; o jogo
   exportado roda localmente, sem custo contínuo de servidor.
4. **Loop AI-native verificável:** ferramentas estruturadas (MCP/gRPC),
   telemetria determinística e regression gates mecânicos no CI.

## Licença

MIT. Veja o arquivo `LICENSE` no repositório.
