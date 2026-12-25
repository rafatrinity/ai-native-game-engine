# IR v1 e Contratos de Dados

## Estrutura de um Projeto

- `project.toml`: metadados, `schema_version`, targets de export e orçamento.
- `scenes/*.scene.json`: árvore de entidades, transforms, câmeras, luzes e volumes.
- `materials/*.material.json`: parâmetros PBR, texturas e grafo procedural.
- `shaders/*.slang`: fonte única de shaders com reflexão automática de bindings.
- `physics/*.physics.json`: materiais físicos, colisores, constraints e gravidade.
- `logic/*`: gameplay isolado em módulo WASM sandboxed (`wasmtime`, hot-reload; ADR 0009).
- `assets/models/*.gltf`: malhas, rigs e animações.
- `assets/textures/*` e `assets/audio/*`: fontes de mídia.
- `tests/cameras/*.json` e `tests/scenarios/*.json`: regressão visual e física.

## Contrato MCP Base

`project_validate`, `scene_patch`, `shader_check`, `physics_step`, `render_capture`, `regression_diff`, `export_build`.
