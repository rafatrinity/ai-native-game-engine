#!/data/data/com.termux/files/usr/bin/bash
set -euo pipefail

OWNER="rafatrinity"
REPO="ai-native-game-engine"
FULL_REPO="${OWNER}/${REPO}"
PROJECT_TITLE="AI-Native Cloud Game Engine — Roadmap M0–M6"
PROJECT_SHORT_DESC="Motor de jogos próprio (ray tracing, física determinística, Slang/IR único e PBR/glTF) operado por agentes de IA na nuvem com exportação nativa standalone."

for cmd in gh jq; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "ERRO: '$cmd' não encontrado. No Termux execute: pkg install -y gh jq"
    exit 1
  fi
done

if ! gh auth status >/dev/null 2>&1; then
  echo "ERRO: gh não autenticado. Execute: gh auth login -s repo,project"
  exit 1
fi

echo "==> [1/7] Atualizando descrição do repositório ${FULL_REPO}..."
gh repo edit "$FULL_REPO" \
  --description "AI-Native Cloud Game Engine: motor de jogos em Rust (IR v1, Slang, Vulkan RT, física determinística) com MCP na nuvem e exportação nativa standalone." \
  || echo "AVISO: falha ao atualizar descrição do repo."

echo "==> [2/7] Verificando/criando GitHub Project v2..."
OWNER_ID=$(gh api graphql -f query='query($login:String!){user(login:$login){id}}' -f login="$OWNER" --jq '.data.user.id')

EXISTING_PROJECT_JSON=$(gh api graphql \
  -f query='query($login:String!){user(login:$login){projectsV2(first:50){nodes{id number title url}}}}' \
  -f login="$OWNER" \
  --jq ".data.user.projectsV2.nodes[] | select(.title == \"${PROJECT_TITLE}\")" || true)

if [ -n "$EXISTING_PROJECT_JSON" ]; then
  PROJECT_ID=$(echo "$EXISTING_PROJECT_JSON" | jq -r '.id')
  PROJECT_NUMBER=$(echo "$EXISTING_PROJECT_JSON" | jq -r '.number')
  PROJECT_URL=$(echo "$EXISTING_PROJECT_JSON" | jq -r '.url')
  echo "    Project existente encontrado: #${PROJECT_NUMBER} (${PROJECT_URL})"
else
  CREATED_PROJECT_JSON=$(gh api graphql \
    -f query='mutation($ownerId:ID!,$title:String!){createProjectV2(input:{ownerId:$ownerId,title:$title}){projectV2{id number url}}}' \
    -f ownerId="$OWNER_ID" \
    -f title="$PROJECT_TITLE" \
    --jq '.data.createProjectV2.projectV2')
  PROJECT_ID=$(echo "$CREATED_PROJECT_JSON" | jq -r '.id')
  PROJECT_NUMBER=$(echo "$CREATED_PROJECT_JSON" | jq -r '.number')
  PROJECT_URL=$(echo "$CREATED_PROJECT_JSON" | jq -r '.url')
  echo "    Project criado: #${PROJECT_NUMBER} (${PROJECT_URL})"
fi

REPO_ID=$(gh api graphql -f query='query($o:String!,$r:String!){repository(owner:$o,name:$r){id}}' -f o="$OWNER" -f r="$REPO" --jq '.data.repository.id')
gh api graphql \
  -f query='mutation($projectId:ID!,$repoId:ID!){linkProjectV2ToRepository(input:{projectId:$projectId,repositoryId:$repoId}){repository{id}}}' \
  -f projectId="$PROJECT_ID" \
  -f repoId="$REPO_ID" >/dev/null 2>&1 || true

PROJECT_README=$(cat <<EOF
# AI-Native Cloud Game Engine — Roadmap (M0–M6)

Encapsula os 7 milestones estruturais (\`M0\` a \`M6\`) do repositório \`${FULL_REPO}\`.

## Marcos
- **M0:** Governança, Arquitetura e Contratos (IR v1 e ADRs)
- **M1:** Fundação do Motor e Simulação Headless Determinística
- **M2:** Interface Nativa de IA (MCP, Hot-Reload e Gates de Regressão)
- **M3:** Pipeline Gráfico AAA (Slang, Vulkan RT e Assets PBR/glTF)
- **M4:** Exportador Nativo Multiplataforma
- **M5:** Orquestração Cloud Scale-to-Zero e Web Mobile-First
- **M6:** Streaming Interativo (NVENC + WebRTC) e Escala

## Fluxo (Status)
\`Backlog\` → \`Ready\` → \`In Progress\` → \`In Review\` → \`Blocked\` → \`Done\`

## Classificação
- **Issue Type nativo:** \`Task\`, \`Feature\`, \`Bug\`
- **Labels:** \`layer:*\` (fronteiras de crate/camada) + \`priority:p0|p1|p2\`
EOF
)

gh api graphql \
  -f query='mutation($id:ID!,$short:String!,$readme:String!){updateProjectV2(input:{projectId:$id,shortDescription:$short,readme:$readme}){projectV2{id}}}' \
  -f id="$PROJECT_ID" \
  -f short="$PROJECT_SHORT_DESC" \
  -f readme="$PROJECT_README" >/dev/null

echo "==> [3/7] Configurando campos do Project v2 (Status, Priority, Layer)..."
FIELDS_JSON=$(gh api graphql \
  -f query='query($id:ID!){node(id:$id){... on ProjectV2{fields(first:50){nodes{... on ProjectV2SingleSelectField{id name options{id name}}}}}}}' \
  -f id="$PROJECT_ID")

STATUS_FIELD_ID=$(echo "$FIELDS_JSON" | jq -r '.data.node.fields.nodes[] | select(.name == "Status") | .id // empty')
if [ -n "$STATUS_FIELD_ID" ]; then
  gh api graphql -f query='
    mutation($fieldId:ID!){
      updateProjectV2Field(input:{
        fieldId:$fieldId,
        singleSelectOptions:[
          {name:"Backlog",color:GRAY,description:"Planejado, ainda não priorizado"},
          {name:"Ready",color:BLUE,description:"Pronto para iniciar"},
          {name:"In Progress",color:YELLOW,description:"Em execução"},
          {name:"In Review",color:PURPLE,description:"Em revisão / validação CI"},
          {name:"Blocked",color:RED,description:"Bloqueado por dependência/ADR"},
          {name:"Done",color:GREEN,description:"Concluído conforme DoD"}
        ]
      }){projectV2Field{... on ProjectV2SingleSelectField{id}}}
    }' -f fieldId="$STATUS_FIELD_ID" >/dev/null || echo "    AVISO: ajuste manual das opções de Status pode ser necessário."
fi

create_select_field_if_missing() {
  local name="$1"
  local options_graphql="$2"
  local existing_id
  existing_id=$(echo "$FIELDS_JSON" | jq -r ".data.node.fields.nodes[] | select(.name == \"${name}\") | .id // empty")
  if [ -z "$existing_id" ]; then
    gh api graphql -f query="
      mutation(\$projectId:ID!){
        createProjectV2Field(input:{
          projectId:\$projectId,
          dataType:SINGLE_SELECT,
          name:\"${name}\",
          singleSelectOptions:[${options_graphql}]
        }){projectV2Field{... on ProjectV2SingleSelectField{id}}}
      }" -f projectId="$PROJECT_ID" >/dev/null
  fi
}

create_select_field_if_missing "Priority" \
  '{name:"P0",color:RED,description:"Fundação crítica"},{name:"P1",color:ORANGE,description:"Alta prioridade"},{name:"P2",color:GRAY,description:"Evolução planejada"}'

create_select_field_if_missing "Layer" \
  '{name:"ir",color:GREEN,description:"engine-ir"},{name:"core",color:GREEN,description:"engine-core / engine-physics"},{name:"script",color:GREEN,description:"engine-script"},{name:"cli",color:PURPLE,description:"engine-cli"},{name:"ai-mcp",color:BLUE,description:"engine-mcp"},{name:"ci",color:YELLOW,description:"CI e regression gates"},{name:"shaders",color:ORANGE,description:"engine-shaders"},{name:"render",color:RED,description:"engine-render"},{name:"assets",color:PINK,description:"engine-assets"},{name:"audio",color:BLUE,description:"engine-audio"},{name:"export",color:PURPLE,description:"engine-export"},{name:"cloud",color:YELLOW,description:"Control plane e Web"},{name:"stream",color:BLUE,description:"engine-stream"}'

FIELDS_JSON=$(gh api graphql \
  -f query='query($id:ID!){node(id:$id){... on ProjectV2{fields(first:50){nodes{... on ProjectV2SingleSelectField{id name options{id name}}}}}}}' \
  -f id="$PROJECT_ID")

get_field_id() {
  echo "$FIELDS_JSON" | jq -r ".data.node.fields.nodes[] | select(.name == \"$1\") | .id // empty"
}
get_option_id() {
  echo "$FIELDS_JSON" | jq -r ".data.node.fields.nodes[] | select(.name == \"$1\") | .options[] | select(.name == \"$2\") | .id // empty"
}

STATUS_FIELD_ID=$(get_field_id "Status")
STATUS_BACKLOG_ID=$(get_option_id "Status" "Backlog")
PRIORITY_FIELD_ID=$(get_field_id "Priority")
LAYER_FIELD_ID=$(get_field_id "Layer")

echo "==> [4/7] Limpando labels antigas/duplicadas e recriando layer:* / priority:*..."
OLD_LABELS=(
  "accessibility"
  "bug"
  "documentation"
  "duplicate"
  "enhancement"
  "good first issue"
  "help wanted"
  "invalid"
  "question"
  "wontfix"
  "type:adr"
  "type:epic"
  "type:infra"
  "type:task"
)
for lbl in "${OLD_LABELS[@]}"; do
  gh label delete "$lbl" --repo "$FULL_REPO" --yes >/dev/null 2>&1 || true
done

upsert_label() {
  gh label create "$1" --repo "$FULL_REPO" --color "$2" --description "$3" --force >/dev/null
}

upsert_label "layer:ir"      "0e8a16" "IR v1, schemas e migracoes (engine-ir)"
upsert_label "layer:core"    "c2e0c6" "ECS, core e fisica (engine-core, engine-physics)"
upsert_label "layer:script"  "2ea44f" "Runtime sandboxed e hot-reload (engine-script)"
upsert_label "layer:cli"     "5319e7" "CLI headless unica (engine-cli)"
upsert_label "layer:ai-mcp"  "bfd4f2" "MCP, gRPC e agentes (engine-mcp)"
upsert_label "layer:ci"      "fbca04" "CI/CD, regression gates e governanca"
upsert_label "layer:shaders" "e99695" "Slang, SPIR-V/DXIL/MSL e reflexao (engine-shaders)"
upsert_label "layer:render"  "d93f0b" "Vulkan RT, render graph e denoiser (engine-render)"
upsert_label "layer:assets"  "f9d0c4" "glTF 2.0, KTX2/BC7 e .pak (engine-assets)"
upsert_label "layer:audio"   "006b75" "Audio espacial 3D (engine-audio)"
upsert_label "layer:export"  "d4c5f9" "Exportador nativo standalone (engine-export)"
upsert_label "layer:cloud"   "fef2c0" "Control plane, budget guard e Web Mobile-First"
upsert_label "layer:stream"  "1d76db" "NVENC + WebRTC opcional (engine-stream)"
upsert_label "priority:p0"   "b60205" "Fundacao critica"
upsert_label "priority:p1"   "d93f0b" "Alta prioridade"
upsert_label "priority:p2"   "6e7781" "Evolucao planejada"

echo "==> [5/7] Carregando Issue Types nativos do repositório..."
ISSUE_TYPES_JSON=$(gh api graphql \
  -f query='query($o:String!,$r:String!){repository(owner:$o,name:$r){issueTypes(first:20){nodes{id name}}}}' \
  -f o="$OWNER" \
  -f r="$REPO")

get_issue_type_id() {
  echo "$ISSUE_TYPES_JSON" | jq -r ".data.repository.issueTypes.nodes[] | select((.name | ascii_downcase) == (\"$1\" | ascii_downcase)) | .id // empty" | head -n1
}

TYPE_TASK_ID=$(get_issue_type_id "Task")
TYPE_FEATURE_ID=$(get_issue_type_id "Feature")
TYPE_BUG_ID=$(get_issue_type_id "Bug")

echo "    Issue Type IDs -> Task=${TYPE_TASK_ID:-N/A} | Feature=${TYPE_FEATURE_ID:-N/A} | Bug=${TYPE_BUG_ID:-N/A}"

set_issue_type() {
  local issue_num="$1"
  local type_name="$2"
  local type_id=""
  case "$type_name" in
    Task)    type_id="$TYPE_TASK_ID" ;;
    Feature) type_id="$TYPE_FEATURE_ID" ;;
    Bug)     type_id="$TYPE_BUG_ID" ;;
  esac
  if [ -z "$type_id" ]; then
    echo "    AVISO: Issue Type '${type_name}' não encontrado para #${issue_num}."
    return 0
  fi
  local issue_node_id
  issue_node_id=$(gh api graphql \
    -f query='query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){issue(number:$n){id}}}' \
    -f o="$OWNER" -f r="$REPO" -F n="$issue_num" --jq '.data.repository.issue.id')
  gh api graphql \
    -f query='mutation($issueId:ID!,$typeId:ID!){updateIssueIssueType(input:{issueId:$issueId,issueTypeId:$typeId}){issue{number issueType{name}}}}' \
    -f issueId="$issue_node_id" \
    -f typeId="$type_id" >/dev/null
}

add_issue_to_project() {
  local issue_num="$1"
  local prio_opt="$2"
  local layer_opt="$3"
  local issue_node_id item_id opt_id

  issue_node_id=$(gh api graphql \
    -f query='query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){issue(number:$n){id}}}' \
    -f o="$OWNER" -f r="$REPO" -F n="$issue_num" --jq '.data.repository.issue.id')

  item_id=$(gh api graphql \
    -f query='mutation($projectId:ID!,$contentId:ID!){addProjectV2ItemById(input:{projectId:$projectId,contentId:$contentId}){item{id}}}' \
    -f projectId="$PROJECT_ID" \
    -f contentId="$issue_node_id" \
    --jq '.data.addProjectV2ItemById.item.id')

  if [ -n "$STATUS_FIELD_ID" ] && [ -n "$STATUS_BACKLOG_ID" ]; then
    gh api graphql \
      -f query='mutation($p:ID!,$i:ID!,$f:ID!,$v:String!){updateProjectV2ItemFieldValue(input:{projectId:$p,itemId:$i,fieldId:$f,value:{singleSelectOptionId:$v}}){projectV2Item{id}}}' \
      -f p="$PROJECT_ID" -f i="$item_id" -f f="$STATUS_FIELD_ID" -f v="$STATUS_BACKLOG_ID" >/dev/null
  fi

  opt_id=$(get_option_id "Priority" "$prio_opt")
  if [ -n "$PRIORITY_FIELD_ID" ] && [ -n "$opt_id" ]; then
    gh api graphql \
      -f query='mutation($p:ID!,$i:ID!,$f:ID!,$v:String!){updateProjectV2ItemFieldValue(input:{projectId:$p,itemId:$i,fieldId:$f,value:{singleSelectOptionId:$v}}){projectV2Item{id}}}' \
      -f p="$PROJECT_ID" -f i="$item_id" -f f="$PRIORITY_FIELD_ID" -f v="$opt_id" >/dev/null
  fi

  opt_id=$(get_option_id "Layer" "$layer_opt")
  if [ -n "$LAYER_FIELD_ID" ] && [ -n "$opt_id" ]; then
    gh api graphql \
      -f query='mutation($p:ID!,$i:ID!,$f:ID!,$v:String!){updateProjectV2ItemFieldValue(input:{projectId:$p,itemId:$i,fieldId:$f,value:{singleSelectOptionId:$v}}){projectV2Item{id}}}' \
      -f p="$PROJECT_ID" -f i="$item_id" -f f="$LAYER_FIELD_ID" -f v="$opt_id" >/dev/null
  fi
}

update_existing_issue() {
  local num="$1"
  local title="$2"
  local issue_type="$3"
  local labels_csv="$4"
  local prio_opt="$5"
  local layer_opt="$6"
  local body="$7"

  echo "    -> Atualizando #${num} (${issue_type})..."
  gh issue edit "$num" --repo "$FULL_REPO" --title "$title" --body "$body" >/dev/null

  local current_labels
  current_labels=$(gh issue view "$num" --repo "$FULL_REPO" --json labels --jq '[.labels[].name] | join(",")')
  if [ -n "$current_labels" ]; then
    gh issue edit "$num" --repo "$FULL_REPO" --remove-label "$current_labels" >/dev/null
  fi
  gh issue edit "$num" --repo "$FULL_REPO" --add-label "$labels_csv" >/dev/null

  set_issue_type "$num" "$issue_type"
  add_issue_to_project "$num" "$prio_opt" "$layer_opt"
}

create_issue_if_missing() {
  local title="$1"
  local milestone="$2"
  local issue_type="$3"
  local labels_csv="$4"
  local prio_opt="$5"
  local layer_opt="$6"
  local body="$7"

  local existing_num
  existing_num=$(gh issue list --repo "$FULL_REPO" --state all --limit 100 --json number,title --jq ".[] | select(.title == \"${title}\") | .number" | head -n1)
  if [ -n "$existing_num" ]; then
    echo "    -> Já existe #${existing_num}: ${title}"
    update_existing_issue "$existing_num" "$title" "$issue_type" "$labels_csv" "$prio_opt" "$layer_opt" "$body"
    return 0
  fi

  echo "    -> Criando nova issue: ${title} (${issue_type})..."
  local url new_num
  url=$(gh issue create --repo "$FULL_REPO" --title "$title" --body "$body" --milestone "$milestone" --label "$labels_csv")
  new_num=$(basename "$url")
  set_issue_type "$new_num" "$issue_type"
  add_issue_to_project "$new_num" "$prio_opt" "$layer_opt"
}

echo "==> [6/7] Editando as 17 issues existentes..."

update_existing_issue 1 "[M0] Especificar e congelar JSON Schemas do IR v1" "Feature" "layer:ir,priority:p0" "P0" "ir" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-ir\`
**Referências:** \`docs/architecture/01-ir-and-schemas.md\`, ADR 0001, ADR 0003

## Objetivo
Definir e congelar os JSON Schemas do IR v1 com \`schema_version\`, IDs estáveis, suporte a múltiplas cenas/chunks por manifesto e migração automática.

## Critérios de aceite
- [ ] Schemas para \`project.toml\`, \`*.scene.json\`, \`*.material.json\`, \`*.physics.json\` e \`tests/*.json\`.
- [ ] Estratégia de versionamento e migração automática documentada.
- [ ] Exemplos válidos/inválidos versionados para testes do parser."

update_existing_issue 2 "[M0] Consolidar ADR 0005 (runtime de scripts sandboxed: WASM vs Luau/Rhai)" "Task" "layer:script,priority:p0" "P0" "script" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-script\`
**Referências:** \`docs/adr/0005-script-runtime-isolation-wasm.md\`

## Objetivo
Remover a ambiguidade do ADR 0005 (que está Aceito, mas ainda lista WASM \`wasmtime\` ou Luau/Rhai) e registrar a decisão definitiva.

## Critérios de aceite
- [ ] Comparativo objetivo de determinismo, sandbox, hot-reload sub-segundo e cross-compilation.
- [ ] ADR 0005 atualizado com engine escolhida, limites de memória/CPU e consequências."

update_existing_issue 3 "[M0] Definir contrato das ferramentas MCP e erros estruturados" "Task" "layer:ai-mcp,priority:p0" "P0" "ai-mcp" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-mcp\`
**Referências:** \`docs/architecture/01-ir-and-schemas.md\`

## Objetivo
Especificar payloads de entrada/saída e códigos de erro JSON acionáveis para: \`project_validate\`, \`scene_patch\`, \`shader_check\`, \`physics_step\`, \`render_capture\`, \`regression_diff\` e \`export_build\`.

## Critérios de aceite
- [ ] Contrato de cada ferramenta documentado com exemplos de request/response.
- [ ] Comandos definidos como atômicos e idempotentes.
- [ ] Esquema padrão de erros estruturados (código, arquivo, linha/path, sugestão)."

update_existing_issue 4 "[M1] Criar workspace Rust modular com fronteiras definitivas" "Feature" "layer:core,priority:p0" "P0" "core" \
"**Project:** ${PROJECT_URL}
**Crates alvo:** \`crates/engine-*\` (12 crates de \`docs/architecture/00-overview.md\`)
**Referências:** ADR 0003, \`docs/architecture/00-overview.md\`

## Objetivo
Estruturar o workspace Rust com fronteiras definitivas e feature flags isolando \`engine-mcp\` e \`engine-stream\` do binário de runtime final.

## Critérios de aceite
- [ ] \`Cargo.toml\` raiz e crates base criados sem acoplamento cíclico.
- [ ] Build standalone possível com \`engine-mcp\` e \`engine-stream\` desabilitados.
- [ ] Verificação \`cargo check --workspace\` passando."

update_existing_issue 5 "[M1] Implementar validacao deterministica e migracoes em engine-ir" "Task" "layer:ir,priority:p0" "P0" "ir" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-ir\`
**Referências:** ADR 0001, ADR 0003

## Objetivo
Implementar parser, validador contra os JSON Schemas do IR v1, migrações de \`schema_version\` e erros JSON acionáveis.

## Critérios de aceite
- [ ] Leitura e validação determinística de projetos multi-cena/chunk.
- [ ] Diagnósticos JSON estruturados para campos inválidos ou ausentes.
- [ ] Testes unitários cobrindo migração e casos de erro."

update_existing_issue 6 "[M1] Implementar simulacao headless deterministica em engine-physics" "Task" "layer:core,priority:p0" "P0" "core" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-physics\`
**Referências:** ADR de física (M0), \`docs/architecture/02-future-scale-and-readiness.md\`

## Objetivo
Implementar simulação headless determinística com fixed-timestep, seed explícita, estado serializável e detecção de \`NaN\`.

## Critérios de aceite
- [ ] Execução repetível com mesma seed produzindo estado idêntico.
- [ ] Serialização/desserialização de snapshot para replay/rollback.
- [ ] Detecção explícita de \`NaN\`/divergência numérica em testes headless."

update_existing_issue 7 "[M2] Implementar servidor MCP/gRPC nativo (engine-mcp)" "Feature" "layer:ai-mcp,priority:p0" "P0" "ai-mcp" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-mcp\`
**Referências:** \`docs/architecture/01-ir-and-schemas.md\`, #3

## Objetivo
Implementar o servidor MCP/gRPC com comandos atômicos e idempotentes expondo diagnósticos estruturados para agentes de IA.

## Critérios de aceite
- [ ] Ferramentas base do contrato (#3) registradas e validadas.
- [ ] Logs JSON estruturados e isolamento via feature flag.
- [ ] Testes de integração cobrindo idempotência e tratamento de erro."

update_existing_issue 8 "[M2] Integrar runtime de scripts sandboxed com hot-reload" "Task" "layer:script,priority:p1" "P1" "script" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-script\`
**Referências:** ADR 0005, #2

## Objetivo
Integrar o runtime de scripts sandboxed com limites de memória/CPU e hot-reload sub-segundo sem reiniciar o motor.

## Critérios de aceite
- [ ] Sandbox aplicado com limites configuráveis de memória e tempo de execução.
- [ ] Hot-reload preservando estado serializável da cena.
- [ ] Testes automatizados de falha isolada (panic/timeout não derruba o core)."

update_existing_issue 9 "[M2] Implementar regression gates automaticos" "Task" "layer:ci,priority:p1" "P1" "ci" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** CI / \`crates/engine-cli\` (integrando física e render)
**Referências:** ADR 0007

## Objetivo
Automatizar smoke tests headless pré-merge cobrindo física, detecção de \`NaN\`, black-frame e diff visual (SSIM/LPIPS).

## Critérios de aceite
- [ ] Workflow de CI executa \`project_validate\` e smoke tests headless.
- [ ] Detecção automática de \`NaN\` e black-frame.
- [ ] Relatório de diff visual SSIM/LPIPS com thresholds configuráveis."

update_existing_issue 10 "[M3] Pipeline de shaders Slang com reflexao automatica" "Feature" "layer:shaders,priority:p0" "P0" "shaders" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-shaders\`
**Referências:** ADR 0004, ADR 0006

## Objetivo
Compilar fonte única Slang para SPIR-V/DXIL/MSL em CPU worker com reflexão automática validando bindings de materiais.

## Critérios de aceite
- [ ] Compilação reprodutível para SPIR-V, DXIL e MSL.
- [ ] Reflexão automática comparada com \`*.material.json\`.
- [ ] Erros de binding/shader reportados em formato estruturado."

update_existing_issue 11 "[M3] Backend Vulkan com Render Graph, Ray Tracing e passes de debug" "Feature" "layer:render,priority:p0" "P0" "render" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-render\`
**Referências:** ADR 0002, ADR 0004

## Objetivo
Implementar backend Vulkan isolado com Render Graph, \`VK_KHR_ray_tracing_pipeline\`, denoiser, path tracer e passes de debug.

## Critérios de aceite
- [ ] Passes: final, albedo, normal, depth e heatmap exportáveis em PNG headless.
- [ ] Path tracer de referência para validação visual.
- [ ] Render graph documentado e testável sem acoplamento ao IR."

update_existing_issue 12 "[M3] Ingestao de assets PBR externos (glTF 2.0, KTX2/BC7)" "Task" "layer:assets,priority:p1" "P1" "assets" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-assets\`
**Referências:** ADR 0006, \`docs/architecture/02-future-scale-and-readiness.md\`

## Objetivo
Ingerir assets PBR externos (glTF 2.0 e texturas KTX2/BC7) com cache endereçado por hash em CPU worker.

## Critérios de aceite
- [ ] Importação glTF 2.0 canônica (malhas, materiais PBR, rigs/animações).
- [ ] Cache endereçado por hash evitando reprocessamento redundante.
- [ ] Validação de metadados de textura e compressão KTX2/BC7."

update_existing_issue 13 "[M4] Pipeline de exportacao nativa standalone (.pak + executavel)" "Feature" "layer:export,priority:p0" "P0" "export" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-export\`
**Referências:** ADR 0003, ADR 0006

## Objetivo
Pipeline headless de exportação nativa via CPU Build Worker gerando binário standalone sem dependência de nuvem, MCP ou streaming.

## Critérios de aceite
- [ ] Feature flags removem \`engine-mcp\` e \`engine-stream\` do binário final.
- [ ] Integração de shaders (SPIR-V/DXIL) e assets (\`.pak\`) no artefato de build.
- [ ] Execução local validada sem acesso à rede."

update_existing_issue 14 "[M5] Control Plane scale-to-zero com budget guard" "Feature" "layer:cloud,priority:p1" "P1" "cloud" \
"**Project:** ${PROJECT_URL}
**Camada alvo:** Control Plane / Git Ops
**Referências:** ADR 0006, ADR 0007

## Objetivo
Implementar API leve com fila de jobs idempotente, idle timeout de 3–5 min, separação CPU Build vs GPU Render e teto de custo por sessão.

## Critérios de aceite
- [ ] Scale-to-zero automático após 3–5 min de inatividade.
- [ ] Budget guard encerrando jobs acima do teto configurado.
- [ ] Git mantido como fonte única da verdade para estado do projeto."

update_existing_issue 15 "[M5] Interface Web Mobile-First para direcao e revisao assincrona" "Task" "layer:cloud,priority:p1" "P1" "cloud" \
"**Project:** ${PROJECT_URL}
**Camada alvo:** Client Web Mobile-First
**Referências:** ADR 0002, \`docs/architecture/00-overview.md\`

## Objetivo
Construir interface web leve mobile-first para chat/orquestração dos agentes, visualização de snapshots, passes de debug e clipes MP4 no celular.

## Critérios de aceite
- [ ] Revisão assíncrona fluida de PNGs, passes de debug e MP4 em telas pequenas.
- [ ] Disparo de comandos e acompanhamento de status de jobs na fila.
- [ ] Exibição de custo/tempo por sessão vindo do Control Plane."

update_existing_issue 16 "[M6] Modulo plugavel NVENC + WebRTC (engine-stream)" "Feature" "layer:stream,priority:p2" "P2" "stream" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-stream\`
**Referências:** ADR 0002, ADR 0003

## Objetivo
Implementar módulo opcional e plugável de streaming interativo com encoding NVENC direto da VRAM e WebRTC DataChannel.

## Critérios de aceite
- [ ] Isolado por feature flag e ausente no binário final exportado.
- [ ] Encoding NVENC direto da VRAM sem cópia CPU desnecessária.
- [ ] Conexão opcional no player web mobile-first."

update_existing_issue 17 "[M6] Prontidao de escala: streaming de chunks/LODs e observabilidade GPU" "Feature" "layer:render,layer:core,priority:p2" "P2" "render" \
"**Project:** ${PROJECT_URL}
**Crates alvo:** \`crates/engine-core\`, \`crates/engine-assets\`, \`crates/engine-render\`
**Referências:** \`docs/architecture/02-future-scale-and-readiness.md\`

## Objetivo
Garantir prontidão de escala para mundos grandes com streaming assíncrono de chunks/LODs e observabilidade GPU (frame-time por passe e VRAM).
*(Escopo de \`engine-audio\` separado em issue dedicada.)*

## Critérios de aceite
- [ ] Carregamento/descarregamento assíncrono de chunks por manifesto.
- [ ] Métricas JSON de frame-time por passe e uso de VRAM por commit.
- [ ] Suporte base a LODs em malhas glTF 2.0."

echo "==> [7/7] Criando issues faltantes (M0, M1, M4, M6)..."

create_issue_if_missing \
  "[M0] Criar ADR 0008: escolha do motor de fisica (Rapier3D vs Jolt)" \
  "M0 - Governanca, Arquitetura e Contratos (IR v1 e ADRs)" \
  "Task" "layer:core,priority:p0" "P0" "core" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-physics\`
**Referências:** #2, #6, \`docs/adr/\`

## Objetivo
Criar o \`docs/adr/0008-physics-engine-selection.md\` (ausente atualmente em \`docs/adr/\`) definindo a escolha entre Rapier3D e Jolt.

## Critérios de aceite
- [ ] Avaliação de determinismo cross-platform, serialização de estado, performance e integração Rust.
- [ ] Decisão registrada com status Aceito e consequências arquiteturais."

create_issue_if_missing \
  "[M0] Configurar governanca GitHub (Project v2, templates e CI base)" \
  "M0 - Governanca, Arquitetura e Contratos (IR v1 e ADRs)" \
  "Task" "layer:ci,priority:p0" "P0" "ci" \
"**Project:** ${PROJECT_URL}
**Referências:** \`docs/process/scrum-and-github-workflow.md\`

## Objetivo
Alinhar \`docs/process/scrum-and-github-workflow.md\` ao uso de Issue Types nativos (\`Task\`, \`Feature\`, \`Bug\`), configurar templates de issue/PR e CI inicial.

## Critérios de aceite
- [ ] \`docs/process/scrum-and-github-workflow.md\` atualizado sem labels \`type:*\`.
- [ ] Templates em \`.github/ISSUE_TEMPLATE/\` e \`PULL_REQUEST_TEMPLATE.md\`.
- [ ] Workflow base de validação em \`.github/workflows/\`."

create_issue_if_missing \
  "[M1] Implementar CLI headless unica (engine-cli)" \
  "M1 - Fundacao do Motor e Simulacao Headless Deterministica" \
  "Feature" "layer:cli,priority:p0" "P0" "cli" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-cli\`
**Referências:** \`docs/architecture/00-overview.md\`

## Objetivo
Implementar ponto de entrada headless único (\`engine-cli\`) usado por CI, agentes e humanos para validar IR, rodar física, renderizar e exportar.

## Critérios de aceite
- [ ] Subcomandos base com saída JSON estruturada (\`--json\`).
- [ ] Códigos de saída consistentes para automação em CI.
- [ ] Integração inicial com \`engine-ir\` e \`engine-physics\`."

create_issue_if_missing \
  "[M4] Empacotamento .pak e cross-compile Linux/Windows (CPU Build Worker)" \
  "M4 - Exportador Nativo Multiplataforma" \
  "Task" "layer:export,layer:assets,priority:p0" "P0" "export" \
"**Project:** ${PROJECT_URL}
**Crates alvo:** \`crates/engine-export\`, \`crates/engine-assets\`
**Referências:** ADR 0003, ADR 0006, #13

## Objetivo
Validar geração determinística de pacotes \`.pak\` e cross-compile para Linux e Windows em CPU Build Worker.

## Critérios de aceite
- [ ] Geração reprodutível de \`.pak\` com assets comprimidos (KTX2/BC7).
- [ ] Pipeline CPU gerando binários Linux e Windows verificáveis.
- [ ] Artefatos assinados/com checksum para distribuição."

create_issue_if_missing \
  "[M6] Implementar interface de audio espacial (engine-audio)" \
  "M6 - Streaming Interativo (NVENC + WebRTC) e Escala" \
  "Task" "layer:audio,priority:p2" "P2" "audio" \
"**Project:** ${PROJECT_URL}
**Crate alvo:** \`crates/engine-audio\`
**Referências:** \`docs/architecture/00-overview.md\`, \`docs/architecture/02-future-scale-and-readiness.md\`

## Objetivo
Implementar interface limpa de áudio espacial 3D (e oclusão básica) desacoplada do restante do motor.

## Critérios de aceite
- [ ] Contrato de áudio espacial definido no IR e exposto em \`engine-audio\`.
- [ ] Backend stub/headless funcional para testes sem dispositivo de som.
- [ ] Documentação de integração futura para runtime nativo."

echo ""
echo "=============================================================================="
echo "CONCLUÍDO!"
echo "Project v2: ${PROJECT_URL} (#${PROJECT_NUMBER})"
echo "Issues atualizadas: #1 a #17"
echo "Issues novas garantidas: M0 (ADR física + Governança/CI), M1 (engine-cli), M4 (.pak/cross-compile), M6 (engine-audio)"
echo "Lembrete: atualize docs/process/scrum-and-github-workflow.md para remover type:* das labels."
echo "=============================================================================="
