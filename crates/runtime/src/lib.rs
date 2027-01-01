//! Runtime headless de passo fixo sobre cenas e física determinísticas.
//!
//! Integra engine-scene, engine-physics e, opcionalmente, um script WASM
//! de engine-script (ADR 0009) cujos impulsos são aplicados ao mundo
//! candidato antes da integração. Cada chamada a Runtime::step avança
//! exatamente um tick de duração dt; não há relógio de parede,
//! acumulador de frame ou estado global.

use engine_physics::{
    build_world, sha256_prefixed, BodyId, BodyKind, BodySpec, BuildWorldError, PhysicsError, Vec3,
    World, WorldConfig,
};
use engine_scene::{BodyType, Component, Scene, Shape};
use engine_script::{ScriptHost, ScriptInstance, TickContext as ScriptTickContext};

/// Configuração de mundo aceita pelo runtime (gravidade/substeps/dt/seed).
pub use engine_physics::WorldConfig as RuntimeWorldConfig;
/// Limites de sandbox do runtime de scripts (ADR 0009).
pub use engine_script::Limits as ScriptLimits;
/// Erro estruturado retornado pelo runtime de scripts WASM.
pub use engine_script::ScriptError;
/// Versão da ABI de scripts aceita pelo runtime.
pub use engine_script::ABI_VERSION as SCRIPT_ABI_VERSION;

/// Teto de contextos de ticks confirmados retidos para rollback por replay.
///
/// Ao atingir o teto (este ou o de posições), o histórico é dobrado numa
/// base (snapshot da região declarada) e marcado como truncado: a memória
/// e o custo de replay ficam limitados, mas um rollback posterior não
/// consegue mais garantir globais/tabelas/memória fora da região e marca
/// o script como inválido em vez de continuar em silêncio (ver
/// [`Runtime::step`]). Attach/reload válido zera o histórico e o truncamento.
pub const SCRIPT_ROLLBACK_HISTORY_MAX_CONTEXTS: usize = 1024;

/// Teto de posições (corpos × ticks) retidas no histórico de rollback.
///
/// Cada posição ocupa 24 bytes mais overhead de alocação; com este teto o
/// histórico fica na ordem de 1,5 MiB de posições, qualquer que seja o
/// número de corpos. Semântica de dobra/truncamento idêntica à de
/// [`SCRIPT_ROLLBACK_HISTORY_MAX_CONTEXTS`].
pub const SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS: usize = 65_536;

/// Falhas estruturadas ao construir ou avançar um runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    /// A cena falhou na validação semântica.
    InvalidScene {
        /// Diagnósticos emitidos pela validação da cena.
        diagnostics: Vec<String>,
    },
    /// Nenhuma entidade possui componente rigid_body.
    NoBodies,
    /// O modelo físico atual não representa corpos cinemáticos.
    UnsupportedBodyType {
        /// ID estável da entidade incompatível.
        entity_id: String,
    },
    /// A construção ou simulação do mundo físico falhou.
    Physics {
        /// Descrição da falha retornada pela camada física.
        message: String,
    },
    /// A física detectou estado não finito durante o tick.
    NonFiniteState,
    /// Um hook falhou; o estado do runtime permanece no tick anterior.
    HookFailed {
        /// Fase do hook que retornou erro.
        phase: HookPhase,
        /// Índice zero-based na lista de hooks daquela fase.
        hook_index: usize,
        /// Falha estruturada produzida pelo hook.
        error: HookError,
    },
    /// Falha ao carregar, trocar ou executar o script WASM; o estado anterior é mantido.
    ScriptFailed {
        /// Falha estruturada retornada pelo runtime de scripts.
        error: ScriptError,
    },
    /// O script está inválido/envenenado: um rollback anterior não pôde
    /// garantir a restauração integral do estado do guest (falha de
    /// reinstanciação/replay ou histórico truncado pelo teto). Nenhum
    /// passo executa o guest nesse estado; só attach/reload válido (ou
    /// detach) recupera.
    ScriptInvalid {
        /// Motivo pelo qual a restauração integral não é garantida.
        reason: String,
    },
}

impl RuntimeError {
    /// Código estável para tratamento programático.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidScene { .. } => "RUNTIME_INVALID_SCENE",
            Self::NoBodies => "RUNTIME_NO_BODIES",
            Self::UnsupportedBodyType { .. } => "RUNTIME_UNSUPPORTED_BODY_TYPE",
            Self::Physics { .. } => "RUNTIME_PHYSICS_ERROR",
            Self::NonFiniteState => "RUNTIME_NON_FINITE_STATE",
            Self::HookFailed { .. } => "RUNTIME_HOOK_FAILED",
            Self::ScriptFailed { .. } => "RUNTIME_SCRIPT_FAILED",
            Self::ScriptInvalid { .. } => "RUNTIME_SCRIPT_INVALID",
        }
    }

    /// Mensagem legível da falha.
    pub fn message(&self) -> String {
        match self {
            Self::InvalidScene { diagnostics } => {
                format!("Cena inválida: {}", diagnostics.join("; "))
            }
            Self::NoBodies => "A cena não contém entidades com rigid_body.".to_owned(),
            Self::UnsupportedBodyType { entity_id } => {
                format!("Corpo '{entity_id}' é kinematic e não é suportado nesta fatia.")
            }
            Self::Physics { message } => format!("Falha na física: {message}"),
            Self::NonFiniteState => "A física detectou estado não finito.".to_owned(),
            Self::HookFailed {
                phase,
                hook_index,
                error,
            } => format!(
                "Hook {phase:?} #{hook_index} falhou ({}): {}",
                error.code, error.message
            ),
            Self::ScriptFailed { error } => format!("Falha no script: {error}"),
            Self::ScriptInvalid { reason } => format!(
                "Script inválido ({reason}); recarregue ou anexe um módulo válido para recuperar."
            ),
        }
    }
}

impl From<PhysicsError> for RuntimeError {
    fn from(error: PhysicsError) -> Self {
        Self::Physics {
            message: error.to_string(),
        }
    }
}

impl From<ScriptError> for RuntimeError {
    fn from(error: ScriptError) -> Self {
        Self::ScriptFailed { error }
    }
}

/// Fase do ciclo de vida em que um hook é executado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPhase {
    /// Antes da integração física do tick.
    PreTick,
    /// Depois da integração física, antes do commit do tick.
    PostTick,
}

/// Falha tipada retornada por um hook implementado por script/render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookError {
    /// Código estável definido pelo implementador do hook.
    pub code: String,
    /// Diagnóstico legível.
    pub message: String,
}

impl HookError {
    /// Cria um erro de hook.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Contexto imutável disponibilizado aos hooks pré-tick.
#[derive(Debug, Clone, PartialEq)]
pub struct TickContext {
    tick: u64,
    dt: f64,
    seed: u64,
    previous_state_hash: String,
}

impl TickContext {
    /// Tick que está prestes a ser executado (base 1).
    pub fn tick(&self) -> u64 {
        self.tick
    }
    /// Duração fixa do tick em segundos.
    pub fn dt(&self) -> f64 {
        self.dt
    }
    /// Seed determinística do runtime.
    pub fn seed(&self) -> u64 {
        self.seed
    }
    /// Hash do estado confirmado antes deste tick.
    pub fn previous_state_hash(&self) -> &str {
        &self.previous_state_hash
    }
}

/// Contrato de extensão para lógica de script antes da física.
/// Hooks são chamados na ordem em que foram registrados.
pub trait PreTickHook {
    /// Inspeciona o estado confirmado e pode abortar o tick.
    fn before_tick(&self, context: &TickContext) -> Result<(), HookError>;
}

/// Corpo exposto na visão somente-leitura destinada ao renderer.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderBody {
    id: String,
    position: [f64; 3],
    velocity: [f64; 3],
}

impl RenderBody {
    /// ID estável do corpo.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Posição em unidades do mundo.
    pub fn position(&self) -> [f64; 3] {
        self.position
    }
    /// Velocidade em unidades por segundo.
    pub fn velocity(&self) -> [f64; 3] {
        self.velocity
    }
}

/// Snapshot imutável do estado confirmado para consumo pelo renderer.
/// Os campos são privados e só há acessores compartilhados/por valor.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderSnapshot {
    tick: u64,
    bodies: Vec<RenderBody>,
    hash: String,
}

impl RenderSnapshot {
    /// Tick representado pelo snapshot.
    pub fn tick(&self) -> u64 {
        self.tick
    }
    /// Corpos em ordem lexicográfica de ID estável.
    pub fn bodies(&self) -> &[RenderBody] {
        &self.bodies
    }
    /// Hash SHA-256 do conteúdo canônico do snapshot.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    fn from_world(world: &World) -> Self {
        let bodies = world
            .bodies()
            .values()
            .map(|body| RenderBody {
                id: body.id().as_str().to_owned(),
                position: body.position().to_array(),
                velocity: body.velocity().to_array(),
            })
            .collect::<Vec<_>>();
        let mut canonical = format!(
            "runtime-render-snapshot-v1\ntick={}\nbodies={}\n",
            world.tick(),
            bodies.len()
        );
        for body in &bodies {
            canonical.push_str(&format!(
                "body {} {:016x} {:016x} {:016x} {:016x} {:016x} {:016x}\n",
                body.id,
                engine_core::canonical_f64_bits(body.position[0]),
                engine_core::canonical_f64_bits(body.position[1]),
                engine_core::canonical_f64_bits(body.position[2]),
                engine_core::canonical_f64_bits(body.velocity[0]),
                engine_core::canonical_f64_bits(body.velocity[1]),
                engine_core::canonical_f64_bits(body.velocity[2])
            ));
        }
        let hash = sha256_prefixed(canonical.as_bytes());
        Self {
            tick: world.tick(),
            bodies,
            hash,
        }
    }
}

/// Contrato de extensão para scripts após a integração e para render.
/// Hooks pós-tick recebem snapshot sem capacidade de mutar o runtime.
pub trait PostTickHook {
    /// Inspeciona o resultado candidato e pode abortar seu commit.
    fn after_tick(&self, snapshot: &RenderSnapshot) -> Result<(), HookError>;
}

struct AttachedScript {
    host: ScriptHost,
    instance: ScriptInstance,
    /// Bytes do módulo ativo, retidos para reinstanciar a instância e
    /// desfazer escritas do guest (memória/globais) num tick que falhar.
    wasm: Vec<u8>,
    /// Região de estado declarada restaurada no attach/reload (ou dobrada
    /// do histórico ao atingir o teto): é a base sobre a qual o replay dos
    /// ticks confirmados reconstrói o estado. `None` quando nada foi
    /// restaurado (instância nova parte do zero) ou o guest não declara
    /// região.
    base_state: Option<Vec<u8>>,
    /// Contextos dos ticks confirmados desde o attach/reload (ou desde a
    /// última dobra), na ordem.
    ///
    /// O guest é determinístico e só observa o binding (tick/posições),
    /// então reexecutar esses contextos numa instância nova — partindo de
    /// `base_state` — reconstrói o estado mutável completo (globais,
    /// tabelas, memória inteira e região declarada), não só a região,
    /// enquanto `truncated` for falso.
    ///
    /// Custo limitado pelos tetos públicos
    /// [`SCRIPT_ROLLBACK_HISTORY_MAX_CONTEXTS`] e
    /// [`SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS`]: memória
    /// O(posições retidas) e rollback O(contextos retidos) reexecuções,
    /// cada uma sob os limites de fuel/epoch do ADR 0009.
    confirmed: Vec<ScriptTickContext>,
    /// Verdadeiro depois que o histórico atingiu um teto e foi dobrado em
    /// `base_state`. A dobra preserva só a região declarada; globais,
    /// tabelas e memória fora dela não são reconstruíveis por replay a
    /// partir da base, então qualquer rollback posterior marca o script
    /// como inválido em vez de fingir restauração integral.
    truncated: bool,
    /// Motivo do envenenamento quando um rollback não garantiu restauração
    /// integral. Enquanto presente, nenhum passo executa o guest; só
    /// attach/reload válido (ou detach) limpa.
    invalid: Option<String>,
    /// Se a região declarada da instância atual pode ser copiada num
    /// attach/reload de recuperação. Falso só quando nem a restauração da
    /// região pré-tick funcionou no rollback que envenenou o script; nesse
    /// caso a recuperação descarta a região em vez de propagar estado
    /// corrompido.
    region_trustworthy: bool,
}

impl AttachedScript {
    /// Registra um tick confirmado e dobra o histórico ao atingir um teto:
    /// a região declarada atual vira a nova base, os contextos são
    /// descartados e o truncamento fica marcado (ver `truncated`).
    ///
    /// O tamanho do próximo contexto é considerado antes de incorporá-lo:
    /// se ele levaria o histórico ao teto de contextos ou de posições, a
    /// dobra acontece sem armazená-lo, então nem um contexto único maior
    /// que o orçamento é retido — nem transitoriamente. Depois de
    /// truncado, nenhum histórico volta a acumular.
    fn record_confirmed(&mut self, context: ScriptTickContext) {
        if self.truncated {
            return;
        }
        let retained_positions: usize = self
            .confirmed
            .iter()
            .map(|context| context.positions.len())
            .sum();
        if self.confirmed.len() + 1 >= SCRIPT_ROLLBACK_HISTORY_MAX_CONTEXTS
            || retained_positions.saturating_add(context.positions.len())
                >= SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS
        {
            self.base_state = self.instance.snapshot();
            self.confirmed.clear();
            self.truncated = true;
            return;
        }
        self.confirmed.push(context);
    }

    /// Restaura a instância ao estado de antes do tick que falhou,
    /// preservando o estado mutável completo dos ticks já confirmados:
    /// nova instância do mesmo módulo, região declarada restaurada da
    /// base de attach/reload e replay dos contextos confirmados
    /// (impulsos descartados).
    ///
    /// Se a restauração integral não for garantida — histórico truncado,
    /// falha de reinstanciação, da restauração da base ou do replay (este
    /// só pode falhar por limite de parede, já que os mesmos contextos
    /// executaram com sucesso) — o script é marcado inválido/envenenado:
    /// a região declarada pré-tick ainda é restaurada quando possível
    /// (para um attach/reload de recuperação copiá-la), mas nenhum passo
    /// seguinte executa o guest até attach/reload válido. Nunca há
    /// continuação silenciosa com estado parcial.
    fn rollback(&mut self, snapshot: Option<&[u8]>) {
        self.rollback_with(snapshot, |host, wasm| host.load_tick(wasm));
    }

    /// Núcleo do rollback com a reinstanciação injetável, para o teste de
    /// falha forçada de replay exercitar o mesmo caminho de produção.
    fn rollback_with(
        &mut self,
        snapshot: Option<&[u8]>,
        load: impl FnOnce(&ScriptHost, &[u8]) -> Result<ScriptInstance, ScriptError>,
    ) {
        if self.truncated {
            self.poison(
                snapshot,
                "histórico de rollback truncado pelo teto; globais fora da região declarada não são reconstruíveis"
                    .to_owned(),
            );
            return;
        }
        let restored = load(&self.host, &self.wasm).and_then(|mut fresh| {
            if let Some(state) = &self.base_state {
                fresh.restore(state)?;
            }
            for context in &self.confirmed {
                fresh.run_tick(context.clone())?;
            }
            Ok(fresh)
        });
        match restored {
            Ok(fresh) => {
                self.instance = fresh;
            }
            Err(error) => {
                self.poison(
                    snapshot,
                    format!("rollback não restaurou o estado integral do guest: {error}"),
                );
            }
        }
    }

    /// Marca o script inválido, restaurando a região pré-tick quando
    /// possível só para a recuperação via attach/reload poder copiá-la.
    fn poison(&mut self, snapshot: Option<&[u8]>, reason: String) {
        self.region_trustworthy = match snapshot {
            Some(state) => self.instance.restore(state).is_ok(),
            None => true,
        };
        self.invalid = Some(reason);
    }
}

/// Converte a forma declarada em half-extents AABB (#70) e devolve o
/// código de warning das aproximações restantes. Mesh não tem colisor.
fn shape_half_extents(shape: &Shape) -> (Option<Vec3>, &'static str) {
    match shape {
        Shape::Box { size } => (
            Some(Vec3::new(size[0] * 0.5, size[1] * 0.5, size[2] * 0.5)),
            "RUNTIME_SHAPE_AABB_APPROXIMATION: dynamic-dynamic, rotation and friction ignored",
        ),
        Shape::Sphere { radius } => (
            Some(Vec3::new(*radius, *radius, *radius)),
            "RUNTIME_SHAPE_AABB_APPROXIMATION: dynamic-dynamic, rotation and friction ignored",
        ),
        Shape::Capsule { radius, height } => (
            Some(Vec3::new(*radius, height * 0.5 + radius, *radius)),
            "RUNTIME_SHAPE_AABB_APPROXIMATION: dynamic-dynamic, rotation and friction ignored",
        ),
        Shape::Mesh { .. } => (
            None,
            "RUNTIME_SHAPE_MESH_UNSUPPORTED: mesh shape has no collider",
        ),
    }
}

/// Runtime headless determinístico com passo de simulação fixo.
pub struct Runtime {
    world: World,
    hash_history: Vec<String>,
    warnings: Vec<String>,
    pre_tick_hooks: Vec<Box<dyn PreTickHook>>,
    post_tick_hooks: Vec<Box<dyn PostTickHook>>,
    script: Option<AttachedScript>,
}

impl Runtime {
    /// Valida a cena e constrói o mundo físico usando seed e dt explícitos,
    /// com gravidade nula e um substep (default histórico).
    pub fn new(scene: Scene, seed: u64, dt: f64) -> Result<Self, RuntimeError> {
        Self::new_with_config(scene, WorldConfig::new(dt, seed))
    }

    /// Valida a cena e constrói o mundo pela montagem única de
    /// `engine-physics` (#68), respeitando gravidade e substeps da
    /// configuração — a mesma semântica do `physics_step` do MCP.
    ///
    /// Formas declaradas viram colisor AABB (box/esfera/cápsula) com
    /// colisão dinâmico×estático, como no `physics_step`; mesh não
    /// tem colisor nesta fatia e gera warning.
    pub fn new_with_config(scene: Scene, config: WorldConfig) -> Result<Self, RuntimeError> {
        let diagnostics = scene
            .validate()
            .into_iter()
            .map(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))
            .collect::<Vec<_>>();
        if !diagnostics.is_empty() {
            return Err(RuntimeError::InvalidScene { diagnostics });
        }

        let mut specs = Vec::new();
        let mut warnings = Vec::new();
        for entity in &scene.entities {
            for component in &entity.components {
                let Component::RigidBody {
                    body_type,
                    mass_kg,
                    physics_material,
                    shape,
                    collision_layer,
                } = component
                else {
                    continue;
                };
                // Forma vira AABB (#70); aproximações restantes viram
                // aviso programático, nunca descarte silencioso.
                let (half_extents, shape_warning) = shape_half_extents(shape);
                warnings.push(format!("{shape_warning}: entity '{}'", entity.id.as_str()));
                if physics_material.is_some() {
                    warnings.push(format!(
                        "RUNTIME_PHYSICS_MATERIAL_IGNORED: entity '{}'",
                        entity.id.as_str()
                    ));
                }
                if collision_layer.is_some() {
                    warnings.push(format!(
                        "RUNTIME_COLLISION_LAYER_IGNORED: entity '{}'",
                        entity.id.as_str()
                    ));
                }
                let position = entity.transform.position;
                specs.push(BodySpec {
                    id: entity.id.as_str().to_owned(),
                    position: Vec3::new(position[0], position[1], position[2]),
                    kind: match body_type {
                        BodyType::Dynamic => BodyKind::Dynamic,
                        BodyType::Static => BodyKind::Static,
                        BodyType::Kinematic => BodyKind::Kinematic,
                    },
                    mass_kg: *mass_kg,
                    half_extents,
                });
            }
        }

        let world = build_world(&config, &specs).map_err(|error| match error {
            BuildWorldError::NoBodies => RuntimeError::NoBodies,
            BuildWorldError::UnsupportedBodyType { entity_id } => {
                RuntimeError::UnsupportedBodyType { entity_id }
            }
            BuildWorldError::InvalidMass { entity_id } => RuntimeError::Physics {
                message: format!("Corpo '{entity_id}' requer mass_kg positivo e finito."),
            },
            BuildWorldError::World(source) => RuntimeError::from(source),
            BuildWorldError::Body { source, .. } => RuntimeError::from(source),
        })?;

        Ok(Self {
            world,
            hash_history: Vec::new(),
            warnings,
            pre_tick_hooks: Vec::new(),
            post_tick_hooks: Vec::new(),
            script: None,
        })
    }

    /// Gravidade configurada do mundo.
    pub fn gravity(&self) -> Vec3 {
        self.world.gravity()
    }

    /// Substeps por tick configurados.
    pub fn substeps(&self) -> u32 {
        self.world.substeps()
    }

    /// Avisos estruturados de campos do IR sem efeito nesta fatia.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Registra hook pré-tick. A ordem de registro é a ordem de execução.
    pub fn add_pre_tick_hook(&mut self, hook: impl PreTickHook + 'static) {
        self.pre_tick_hooks.push(Box::new(hook));
    }

    /// Registra hook pós-tick. A ordem de registro é a ordem de execução.
    pub fn add_post_tick_hook(&mut self, hook: impl PostTickHook + 'static) {
        self.post_tick_hooks.push(Box::new(hook));
    }

    /// Carrega e anexa um script WASM usando os limites padrão do ADR 0009
    /// (64 MiB, 10_000_000 fuel por chamada, 4 ms de epoch).
    ///
    /// Se já houver script anexado, realiza troca transacional preservando o
    /// anterior caso validação, ABI ou restauração de estado falhem. Também
    /// é o caminho de recuperação de um script inválido/envenenado.
    pub fn attach_script(&mut self, wasm: &[u8]) -> Result<(), RuntimeError> {
        self.attach_script_with_limits(wasm, ScriptLimits::default())
    }

    /// Carrega e anexa um script WASM com limites explícitos validados pelo
    /// contrato de `engine-script` (ADR 0009).
    ///
    /// Se já houver script anexado, realiza troca transacional preservando o
    /// anterior caso validação, ABI ou restauração de estado falhem.
    pub fn attach_script_with_limits(
        &mut self,
        wasm: &[u8],
        limits: ScriptLimits,
    ) -> Result<(), RuntimeError> {
        let host = ScriptHost::new(limits)?;
        let mut candidate = host.load_tick(wasm)?;
        // A região restaurada vira a base do replay; o histórico de ticks
        // confirmados zera porque o módulo (e seus globais) é novo. Um
        // script inválido/envenenado é substituído (recuperação), mas a
        // região dele só é copiada se for confiável; região corrompida é
        // descartada em vez de propagada. Em falha, nada muda — inclusive
        // o envenenamento anterior.
        let base_state = self.script.as_ref().and_then(|current| {
            if current.region_trustworthy {
                current.instance.snapshot()
            } else {
                None
            }
        });
        if let Some(state) = &base_state {
            candidate.restore(state)?;
        }
        self.script = Some(AttachedScript {
            host,
            instance: candidate,
            wasm: wasm.to_vec(),
            base_state,
            confirmed: Vec::new(),
            truncated: false,
            invalid: None,
            region_trustworthy: true,
        });
        Ok(())
    }

    /// Troca o módulo do script anexado validando imports, ABI, export
    /// `on_tick: (i32) -> i32` e estado antes da substituição.
    ///
    /// Em qualquer falha, o módulo anterior permanece ativo e intacto.
    /// Reload válido recupera um script inválido/envenenado.
    pub fn reload_script(&mut self, wasm: &[u8]) -> Result<(), RuntimeError> {
        let Some(attached) = self.script.as_mut() else {
            return Err(RuntimeError::ScriptFailed {
                error: ScriptError::InvalidState {
                    reason: "nenhum script anexado para recarregar".to_owned(),
                },
            });
        };
        // A região restaurada na troca é a base do replay posterior;
        // globais/tabelas/memória fora dela vêm do módulo novo, então o
        // histórico de ticks confirmados e o truncamento zeram. Reload
        // válido também recupera um script inválido/envenenado; se a
        // região dele não for confiável, ela é descartada em vez de
        // copiada. Em falha, nada muda — inclusive o envenenamento.
        let base_state = if attached.region_trustworthy {
            let state = attached.instance.snapshot();
            attached.host.reload_tick(&mut attached.instance, wasm)?;
            state
        } else {
            attached.instance = attached.host.load_tick(wasm)?;
            None
        };
        attached.wasm = wasm.to_vec();
        attached.base_state = base_state;
        attached.confirmed.clear();
        attached.truncated = false;
        attached.invalid = None;
        attached.region_trustworthy = true;
        Ok(())
    }

    /// Remove o script anexado, se houver.
    pub fn detach_script(&mut self) {
        self.script = None;
    }

    /// Indica se há um script WASM anexado ao runtime.
    pub fn has_script(&self) -> bool {
        self.script.is_some()
    }

    /// Cria uma visão imutável do último estado confirmado.
    pub fn render_snapshot(&self) -> RenderSnapshot {
        RenderSnapshot::from_world(&self.world)
    }

    /// Avança um tick transacionalmente e devolve o hash SHA-256 pós-tick.
    ///
    /// Ordem determinística: hooks pré-tick por ordem de registro; script
    /// WASM (se anexado) lendo as posições confirmadas pré-tick e devolvendo
    /// impulsos; impulsos aplicados ao mundo candidato na ordem emitida;
    /// uma integração física; hooks pós-tick por ordem de registro; commit.
    /// A física opera numa cópia candidata. Qualquer erro (hook, script ou
    /// física) descarta essa cópia, sem avançar tick, hash ou histórico do
    /// runtime, e restaura a instância do script ao estado pré-tick
    /// completo (reinstanciação + região base de attach/reload + replay
    /// dos ticks confirmados), de modo que repetir o tick é determinístico
    /// mesmo após ticks confirmados e nenhum efeito parcial fica
    /// silencioso. Se um rollback anterior não pôde garantir a
    /// restauração integral (falha de reinstanciação/replay ou histórico
    /// truncado pelo teto), o script está inválido e todo passo retorna
    /// [`RuntimeError::ScriptInvalid`] sem executar o guest, até
    /// attach/reload válido recuperar.
    pub fn step(&mut self) -> Result<String, RuntimeError> {
        if let Some(reason) = self
            .script
            .as_ref()
            .and_then(|script| script.invalid.clone())
        {
            return Err(RuntimeError::ScriptInvalid { reason });
        }
        let next_tick = self
            .world
            .tick()
            .checked_add(1)
            .ok_or_else(|| RuntimeError::Physics {
                message: "contador de ticks excedido".to_owned(),
            })?;
        let context = TickContext {
            tick: next_tick,
            dt: self.world.dt(),
            seed: self.world.seed(),
            previous_state_hash: self.world.state_hash(),
        };
        for (index, hook) in self.pre_tick_hooks.iter().enumerate() {
            hook.before_tick(&context)
                .map_err(|error| RuntimeError::HookFailed {
                    phase: HookPhase::PreTick,
                    hook_index: index,
                    error,
                })?;
        }

        let script_snapshot = self
            .script
            .as_ref()
            .and_then(|script| script.instance.snapshot());
        match self.step_candidate(next_tick) {
            Ok((hash, script_context)) => {
                // Só tick confirmado entra no histórico de replay.
                if let (Some(script), Some(context)) = (self.script.as_mut(), script_context) {
                    script.record_confirmed(context);
                }
                Ok(hash)
            }
            Err(error) => {
                if let Some(script) = self.script.as_mut() {
                    script.rollback(script_snapshot.as_deref());
                }
                Err(error)
            }
        }
    }

    fn step_candidate(
        &mut self,
        next_tick: u64,
    ) -> Result<(String, Option<ScriptTickContext>), RuntimeError> {
        let mut candidate = self.world.clone();
        let mut confirmed_context = None;
        if let Some(script) = self.script.as_mut() {
            let body_ids: Vec<BodyId> = candidate.bodies().keys().cloned().collect();
            let positions: Vec<[f64; 3]> = candidate
                .bodies()
                .values()
                .map(|body| body.position().to_array())
                .collect();
            let script_context = ScriptTickContext {
                tick: next_tick,
                positions,
            };
            let impulses = script.instance.run_tick(script_context.clone())?;
            confirmed_context = Some(script_context);
            for impulse in impulses {
                let body_id =
                    body_ids
                        .get(impulse.entity)
                        .ok_or_else(|| RuntimeError::Physics {
                            message: format!(
                                "índice de entidade de script fora do intervalo: {}",
                                impulse.entity
                            ),
                        })?;
                let vector = Vec3::new(impulse.vector[0], impulse.vector[1], impulse.vector[2]);
                candidate.apply_impulse(body_id, vector)?;
            }
        }
        let report = candidate.step(1)?;
        if report.nan_detected {
            return Err(RuntimeError::NonFiniteState);
        }
        let snapshot = RenderSnapshot::from_world(&candidate);
        for (index, hook) in self.post_tick_hooks.iter().enumerate() {
            hook.after_tick(&snapshot)
                .map_err(|error| RuntimeError::HookFailed {
                    phase: HookPhase::PostTick,
                    hook_index: index,
                    error,
                })?;
        }

        self.world = candidate;
        let hash = report.state_hash;
        self.hash_history.push(hash.clone());
        Ok((hash, confirmed_context))
    }

    /// Avança ticks e devolve um hash por tick na ordem de execução.
    /// ticks == 0 é uma operação vazia.
    pub fn run(&mut self, ticks: u64) -> Result<Vec<String>, RuntimeError> {
        let capacity = usize::try_from(ticks).unwrap_or(usize::MAX);
        let mut hashes = Vec::with_capacity(capacity.min(4096));
        for _ in 0..ticks {
            hashes.push(self.step()?);
        }
        Ok(hashes)
    }

    /// Bytes canônicos do mundo físico atual — a mesma serialização
    /// que alimenta [`Runtime::state_hash`], exposta para compostos de
    /// hash versionados do consumidor (ADR 0010, `simulation-result-*`
    /// do MCP) sem reimplementar a canonicalização fora da física.
    pub fn canonical_world_bytes(&self) -> Vec<u8> {
        self.world.canonical_bytes()
    }

    /// Hash do estado físico atual no formato sha256:<64 hex>.
    pub fn state_hash(&self) -> String {
        self.world.state_hash()
    }

    /// Histórico dos hashes pós-tick desde a criação do runtime.
    pub fn hash_history(&self) -> &[String] {
        &self.hash_history
    }

    /// Número de ticks já simulados.
    pub fn tick(&self) -> u64 {
        self.world.tick()
    }

    /// Passo fixo em segundos.
    pub fn dt(&self) -> f64 {
        self.world.dt()
    }

    /// Seed explícita usada pelo mundo físico.
    pub fn seed(&self) -> u64 {
        self.world.seed()
    }

    /// Quantidade de corpos rígidos montados a partir da cena.
    pub fn body_count(&self) -> usize {
        self.world.body_count()
    }
}

#[cfg(test)]
mod tests {
    use super::{RenderSnapshot, Runtime, RuntimeError, RuntimeWorldConfig};
    use engine_physics::{Body, BodyId, Vec3, World};
    use engine_scene::{BodyType, Component, Entity, EntityId, Scene, Shape, Transform};

    fn scene_with_body() -> Scene {
        let mut entity = Entity::new(EntityId::from_raw("crate"));
        entity.transform = Transform {
            position: [1.0, 2.0, 3.0],
            ..Transform::default()
        };
        entity.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: Some(2.0),
            physics_material: None,
            shape: Shape::Box {
                size: [1.0, 1.0, 1.0],
            },
            collision_layer: None,
        });
        Scene::from_entities(vec![entity])
    }

    #[test]
    fn constructor_uses_scene_bodies_seed_and_fixed_dt() {
        let runtime = Runtime::new(scene_with_body(), 42, 1.0 / 60.0);
        assert!(runtime.is_ok());
        if let Ok(runtime) = runtime {
            assert_eq!(runtime.body_count(), 1);
            assert_eq!(runtime.tick(), 0);
            assert_eq!(runtime.seed(), 42);
            assert_eq!(runtime.dt(), 1.0 / 60.0);
            assert!(runtime.state_hash().starts_with("sha256:"));
        }
    }

    #[test]
    fn config_gravity_and_substeps_are_respected() {
        // #68: runtime não ignora mais gravidade/substeps declarados.
        let config = RuntimeWorldConfig::new(1.0 / 60.0, 42)
            .with_gravity(Vec3::new(0.0, -9.81, 0.0))
            .with_substeps(4);
        let runtime = Runtime::new_with_config(scene_with_body(), config);
        assert!(runtime.is_ok());
        if let Ok(mut runtime) = runtime {
            assert_eq!(runtime.gravity(), Vec3::new(0.0, -9.81, 0.0));
            assert_eq!(runtime.substeps(), 4);
            let y_before = runtime.render_snapshot().bodies()[0].position()[1];
            assert!(runtime.step().is_ok());
            assert!(runtime.render_snapshot().bodies()[0].position()[1] < y_before);
        }
        // Default histórico preservado sem configuração.
        let default = Runtime::new(scene_with_body(), 42, 1.0 / 60.0);
        assert!(default.is_ok_and(|r| r.gravity() == Vec3::ZERO && r.substeps() == 1));
    }

    #[test]
    fn empty_scene_and_scene_without_bodies_are_errors() {
        assert_eq!(
            Runtime::new(Scene::new(), 1, 0.01).err(),
            Some(RuntimeError::NoBodies)
        );
        let scene = Scene::from_entities(vec![Entity::new(EntityId::from_raw("empty"))]);
        assert_eq!(
            Runtime::new(scene, 1, 0.01).err(),
            Some(RuntimeError::NoBodies)
        );
    }

    #[test]
    fn invalid_config_precedes_no_bodies() {
        // Herda do construtor único (B2 do PR #77): config inválida com
        // cena sem corpos é erro de física/config, não NoBodies.
        let error = Runtime::new_with_config(Scene::new(), RuntimeWorldConfig::new(0.0, 1));
        assert!(matches!(error, Err(RuntimeError::Physics { .. })));
    }

    #[test]
    fn invalid_scene_is_rejected_before_simulation() {
        let entity = Entity::new(EntityId::from_raw("bad id"));
        let error = Runtime::new(Scene::from_entities(vec![entity]), 1, 0.01);
        assert!(matches!(error, Err(RuntimeError::InvalidScene { .. })));
    }

    #[test]
    fn fixed_step_advances_one_tick_and_records_its_hash() {
        let mut runtime = Runtime::new(scene_with_body(), 7, 0.02);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            let hash = runtime.step();
            assert!(hash
                .as_ref()
                .is_ok_and(|value| value.starts_with("sha256:")));
            assert_eq!(runtime.tick(), 1);
            assert_eq!(runtime.hash_history().len(), 1);
            assert_eq!(hash.ok(), runtime.hash_history().last().cloned());
        }
    }

    #[test]
    fn run_returns_one_hash_per_tick_and_zero_is_a_noop() {
        let mut runtime = Runtime::new(scene_with_body(), 9, 0.01);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            assert_eq!(runtime.run(0).ok(), Some(Vec::new()));
            let hashes = runtime.run(5);
            assert!(hashes.as_ref().is_ok_and(|values| values.len() == 5));
            assert_eq!(runtime.tick(), 5);
            assert_eq!(runtime.hash_history().len(), 5);
        }
    }

    #[test]
    fn identical_scene_seed_and_dt_produce_identical_hash_sequences() {
        let first = Runtime::new(scene_with_body(), 1234, 1.0 / 60.0);
        let second = Runtime::new(scene_with_body(), 1234, 1.0 / 60.0);
        assert!(first.is_ok() && second.is_ok());
        if let (Ok(mut first), Ok(mut second)) = (first, second) {
            let first_hashes = first.run(12);
            let second_hashes = second.run(12);
            assert_eq!(first_hashes, second_hashes);
            assert_eq!(first.state_hash(), second.state_hash());
        }
    }

    #[test]
    fn render_snapshot_hash_canonicalizes_negative_zero() {
        // Os 6 componentes (posição e velocidade) em -0.0 vs +0.0: hash
        // semântico idêntico (#68). Mundo montado direto porque o runtime
        // zera a velocidade inicial a partir da cena.
        let snapshot_hash = |zero: f64| {
            let mut world = World::new(Vec3::ZERO, 0.02, 1, 7);
            assert!(world.is_ok());
            world.as_mut().ok().and_then(|world| {
                let body = Body::new(
                    BodyId::new("crate").ok()?,
                    Vec3::new(zero, zero, zero),
                    Vec3::new(zero, zero, zero),
                    2.0,
                )
                .ok()?;
                world.insert_body(body).ok()?;
                Some(RenderSnapshot::from_world(world).hash().to_owned())
            })
        };
        let neg = snapshot_hash(-0.0);
        let pos = snapshot_hash(0.0);
        assert!(neg.is_some());
        assert_eq!(neg, pos);
    }

    #[test]
    fn kinematic_body_is_rejected_structurally() {
        let mut entity = Entity::new(EntityId::from_raw("moving"));
        entity.components.push(Component::RigidBody {
            body_type: BodyType::Kinematic,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Sphere { radius: 1.0 },
            collision_layer: None,
        });
        let error = Runtime::new(Scene::from_entities(vec![entity]), 1, 0.01);
        assert_eq!(
            error.err(),
            Some(RuntimeError::UnsupportedBodyType {
                entity_id: "moving".to_owned()
            })
        );
    }

    #[test]
    fn runtime_error_codes_and_messages_are_stable() {
        let errors = [
            RuntimeError::InvalidScene {
                diagnostics: vec!["scene diagnostic".to_owned()],
            },
            RuntimeError::NoBodies,
            RuntimeError::UnsupportedBodyType {
                entity_id: "moving".to_owned(),
            },
            RuntimeError::Physics {
                message: "invalid dt".to_owned(),
            },
            RuntimeError::NonFiniteState,
        ];
        let codes = [
            "RUNTIME_INVALID_SCENE",
            "RUNTIME_NO_BODIES",
            "RUNTIME_UNSUPPORTED_BODY_TYPE",
            "RUNTIME_PHYSICS_ERROR",
            "RUNTIME_NON_FINITE_STATE",
        ];
        for (error, expected_code) in errors.iter().zip(codes) {
            assert_eq!(error.code(), expected_code);
            assert!(!error.message().is_empty());
        }
    }

    #[test]
    fn invalid_dt_is_converted_to_a_structured_physics_error() {
        let error = Runtime::new(scene_with_body(), 1, 0.0);
        assert!(matches!(error, Err(RuntimeError::Physics { .. })));
    }

    #[test]
    fn dynamic_body_without_mass_uses_the_mcp_default() {
        let mut entity = Entity::new(EntityId::from_raw("dynamic"));
        entity.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Sphere { radius: 1.0 },
            collision_layer: None,
        });
        let runtime = Runtime::new(Scene::from_entities(vec![entity]), 3, 0.01);
        assert!(runtime.is_ok());
    }

    #[test]
    fn static_body_has_no_mass_requirement() {
        let mut entity = Entity::new(EntityId::from_raw("wall"));
        entity.components.push(Component::RigidBody {
            body_type: BodyType::Static,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Box {
                size: [2.0, 2.0, 0.2],
            },
            collision_layer: None,
        });
        let runtime = Runtime::new(Scene::from_entities(vec![entity]), 2, 0.01);
        assert!(runtime.is_ok());
    }

    use super::{HookError, HookPhase, PostTickHook, PreTickHook, TickContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    struct RecordingPre {
        name: &'static str,
        log: Rc<RefCell<Vec<&'static str>>>,
    }
    impl PreTickHook for RecordingPre {
        fn before_tick(&self, context: &TickContext) -> Result<(), HookError> {
            assert!(context.tick() >= 1);
            self.log.borrow_mut().push(self.name);
            Ok(())
        }
    }

    struct RecordingPost {
        name: &'static str,
        log: Rc<RefCell<Vec<&'static str>>>,
    }
    impl PostTickHook for RecordingPost {
        fn after_tick(&self, snapshot: &RenderSnapshot) -> Result<(), HookError> {
            assert!(snapshot.tick() >= 1);
            assert!(snapshot.hash().starts_with("sha256:"));
            self.log.borrow_mut().push(self.name);
            Ok(())
        }
    }

    struct FailingPost;
    impl PostTickHook for FailingPost {
        fn after_tick(&self, _snapshot: &RenderSnapshot) -> Result<(), HookError> {
            Err(HookError::new(
                "SCRIPT_REJECTED",
                "intentional test failure",
            ))
        }
    }

    struct FailingPre;
    impl PreTickHook for FailingPre {
        fn before_tick(&self, _context: &TickContext) -> Result<(), HookError> {
            Err(HookError::new("SCRIPT_INVALID", "intentional pre failure"))
        }
    }

    #[test]
    fn hooks_execute_in_registration_order_around_physics() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut result = Runtime::new(scene_with_body(), 41, 0.01);
        assert!(result.is_ok());
        if let Ok(runtime) = &mut result {
            runtime.add_pre_tick_hook(RecordingPre {
                name: "pre-a",
                log: Rc::clone(&log),
            });
            runtime.add_pre_tick_hook(RecordingPre {
                name: "pre-b",
                log: Rc::clone(&log),
            });
            runtime.add_post_tick_hook(RecordingPost {
                name: "post-a",
                log: Rc::clone(&log),
            });
            runtime.add_post_tick_hook(RecordingPost {
                name: "post-b",
                log: Rc::clone(&log),
            });

            let step = runtime.step();
            assert!(step.is_ok());
            assert_eq!(&*log.borrow(), &["pre-a", "pre-b", "post-a", "post-b"]);
            assert_eq!(runtime.tick(), 1);
        }
    }

    #[test]
    fn post_hook_failure_discards_candidate_tick_and_hash_history() {
        let mut result = Runtime::new(scene_with_body(), 42, 0.01);
        assert!(result.is_ok());
        if let Ok(runtime) = &mut result {
            let hash_before = runtime.state_hash();
            runtime.add_post_tick_hook(FailingPost);

            let step = runtime.step();
            assert!(matches!(
                &step,
                Err(RuntimeError::HookFailed {
                    phase: HookPhase::PostTick,
                    hook_index: 0,
                    ..
                })
            ));
            if let Err(error) = step {
                assert_eq!(error.code(), "RUNTIME_HOOK_FAILED");
            }
            assert_eq!(runtime.tick(), 0);
            assert_eq!(runtime.state_hash(), hash_before);
            assert!(runtime.hash_history().is_empty());
        }
    }

    #[test]
    fn pre_hook_failure_aborts_before_physics() {
        let mut result = Runtime::new(scene_with_body(), 43, 0.01);
        assert!(result.is_ok());
        if let Ok(runtime) = &mut result {
            let hash_before = runtime.state_hash();
            runtime.add_pre_tick_hook(FailingPre);
            let step = runtime.step();
            assert!(matches!(
                &step,
                Err(RuntimeError::HookFailed {
                    phase: HookPhase::PreTick,
                    hook_index: 0,
                    ..
                })
            ));
            assert_eq!(runtime.tick(), 0);
            assert_eq!(runtime.state_hash(), hash_before);
        }
    }

    #[test]
    fn render_snapshot_is_read_only_stable_and_hashed() {
        let mut result = Runtime::new(scene_with_body(), 44, 0.01);
        assert!(result.is_ok());
        if let Ok(runtime) = &mut result {
            let before = runtime.render_snapshot();
            assert_eq!(before.tick(), 0);
            assert_eq!(before.bodies().len(), 1);
            assert_eq!(before.bodies()[0].id(), "crate");
            assert!(before.hash().starts_with("sha256:"));
            let old_hash = before.hash().to_owned();

            let step = runtime.step();
            assert!(step.is_ok());
            assert_eq!(before.tick(), 0);
            assert_eq!(before.hash(), old_hash);
            assert_ne!(runtime.render_snapshot().hash(), old_hash);
        }
    }

    #[test]
    fn identical_inputs_and_registered_hooks_produce_identical_hashes() {
        let first = Runtime::new(scene_with_body(), 45, 0.01);
        let second = Runtime::new(scene_with_body(), 45, 0.01);
        assert!(first.is_ok() && second.is_ok());
        if let (Ok(mut first), Ok(mut second)) = (first, second) {
            first.add_pre_tick_hook(RecordingPre {
                name: "same",
                log: Rc::new(RefCell::new(Vec::new())),
            });
            second.add_pre_tick_hook(RecordingPre {
                name: "same",
                log: Rc::new(RefCell::new(Vec::new())),
            });
            let first_hashes = first.run(8);
            let second_hashes = second.run(8);
            assert!(first_hashes.is_ok() && second_hashes.is_ok());
            assert_eq!(first_hashes, second_hashes);
            assert_eq!(
                first.render_snapshot().hash(),
                second.render_snapshot().hash()
            );
        }
    }
    #[test]
    fn hook_context_and_snapshot_accessors() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        struct Probe(Rc<RefCell<Vec<String>>>);
        impl PreTickHook for Probe {
            fn before_tick(&self, context: &TickContext) -> Result<(), HookError> {
                self.0.borrow_mut().push(format!(
                    "{} {} {} {}",
                    context.tick(),
                    context.dt(),
                    context.seed(),
                    context.previous_state_hash()
                ));
                Ok(())
            }
        }
        let runtime = Runtime::new(scene_with_body(), 45, 0.01);
        assert!(runtime.is_ok());
        if let Ok(mut runtime) = runtime {
            runtime.add_pre_tick_hook(Probe(Rc::clone(&seen)));
            assert!(runtime.step().is_ok());
            let snapshot = runtime.render_snapshot();
            assert_eq!(snapshot.tick(), 1);
            assert_eq!(snapshot.bodies().len(), 1);
            assert!(!snapshot.bodies()[0].id().is_empty());
            let _ = snapshot.bodies()[0].position();
            let _ = snapshot.bodies()[0].velocity();
            assert!(snapshot.hash().starts_with("sha256:"));
        }
        assert_eq!(seen.borrow().len(), 1);
        assert!(seen.borrow()[0].starts_with("1 0.01 45 sha256:"));
    }

    /// Guest mínimo montado em bytes: aplica impulso `(ix, 0, 0)` na
    /// entidade 0 e, se `trap`, executa `unreachable` depois do impulso.
    fn guest_impulse(ix: f64, trap: bool) -> Vec<u8> {
        fn leb(out: &mut Vec<u8>, mut value: u32) {
            loop {
                let byte = (value & 0x7f) as u8;
                value >>= 7;
                if value == 0 {
                    out.push(byte);
                    return;
                }
                out.push(byte | 0x80);
            }
        }
        fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
            out.push(id);
            leb(out, u32::try_from(body.len()).unwrap_or(0));
            out.extend_from_slice(body);
        }
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        // Tipos: 0=(i32,f64,f64,f64)->i32, 1=(i32)->i32.
        section(
            &mut out,
            1,
            &[
                2, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f,
            ],
        );
        let mut imports = vec![1, 9];
        imports.extend_from_slice(b"engine_v1");
        imports.push(13);
        imports.extend_from_slice(b"apply_impulse");
        imports.extend_from_slice(&[0x00, 0]);
        section(&mut out, 2, &imports);
        section(&mut out, 3, &[1, 1]);
        let mut exports = vec![1, 7];
        exports.extend_from_slice(b"on_tick");
        exports.extend_from_slice(&[0x00, 1]);
        section(&mut out, 7, &exports);
        let mut code = vec![0x41, 0x00, 0x44];
        code.extend_from_slice(&ix.to_le_bytes());
        code.push(0x44);
        code.extend_from_slice(&0.0f64.to_le_bytes());
        code.push(0x44);
        code.extend_from_slice(&0.0f64.to_le_bytes());
        code.extend_from_slice(&[0x10, 0x00, 0x1a]); // call apply_impulse; drop
        if trap {
            code.push(0x00); // unreachable
        }
        code.extend_from_slice(&[0x41, 0x00]);
        let mut body = vec![1];
        leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
        body.push(0);
        body.extend_from_slice(&code);
        body.push(0x0b);
        section(&mut out, 10, &body);
        out
    }

    #[test]
    fn forced_replay_failure_poisons_script_until_valid_reload() {
        // B1: replay do rollback falhando (aqui forçado injetando uma
        // instância que trapa no tick confirmado) não pode deixar o guest
        // corrompido executando em silêncio: passos seguintes retornam
        // ScriptInvalid sem avançar tick nem executar o guest, reload
        // inválido mantém o envenenamento e reload válido recupera.
        let wasm = guest_impulse(10.0, false);
        let trap_wasm = guest_impulse(10.0, true);
        let mut runtime = Runtime::new(scene_with_body(), 51, 0.1);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            assert!(runtime.attach_script(&wasm).is_ok());
            assert!(runtime.step().is_ok()); // tick 1 confirmado, dv = 5
            assert_eq!(runtime.tick(), 1);
            let velocity = runtime.render_snapshot().bodies()[0].velocity();
            assert_eq!(velocity, [5.0, 0.0, 0.0]);

            if let Some(script) = runtime.script.as_mut() {
                // Snapshot incompatível força também a falha da restauração
                // da região: ela fica marcada não confiável e o reload de
                // recuperação precisa descartá-la, não copiá-la.
                script.rollback_with(Some(&[0_u8; 4]), |host, _wasm| host.load_tick(&trap_wasm));
                assert!(script.invalid.is_some());
                assert!(!script.region_trustworthy);
            }

            for _ in 0..2 {
                let step = runtime.step();
                assert!(matches!(&step, Err(RuntimeError::ScriptInvalid { .. })));
                if let Err(error) = &step {
                    assert_eq!(error.code(), "RUNTIME_SCRIPT_INVALID");
                }
                assert_eq!(runtime.tick(), 1);
                assert_eq!(runtime.hash_history().len(), 1);
                assert_eq!(runtime.render_snapshot().bodies()[0].velocity(), velocity);
            }

            // Reload inválido não limpa o envenenamento.
            assert!(runtime.reload_script(b"not wasm").is_err());
            assert!(matches!(
                runtime.step(),
                Err(RuntimeError::ScriptInvalid { .. })
            ));

            // Reload válido recupera e o script volta a aplicar impulso.
            assert!(runtime.reload_script(&wasm).is_ok());
            assert!(runtime.step().is_ok());
            assert_eq!(runtime.tick(), 2);
            assert_eq!(
                runtime.render_snapshot().bodies()[0].velocity(),
                [10.0, 0.0, 0.0]
            );
        }
    }

    #[test]
    fn forced_reinstantiation_failure_poisons_script_until_valid_attach() {
        // B1, ramo da reinstanciação: load do rollback falhando também
        // envenena; attach válido recupera.
        let wasm = guest_impulse(10.0, false);
        let mut runtime = Runtime::new(scene_with_body(), 52, 0.1);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            assert!(runtime.attach_script(&wasm).is_ok());
            assert!(runtime.step().is_ok());

            if let Some(script) = runtime.script.as_mut() {
                let snapshot = script.instance.snapshot();
                script.rollback_with(snapshot.as_deref(), |_host, _wasm| {
                    Err(engine_script::ScriptError::HostInit {
                        reason: "falha forçada de teste".to_owned(),
                    })
                });
                assert!(script.invalid.is_some());
            }

            assert!(matches!(
                runtime.step(),
                Err(RuntimeError::ScriptInvalid { .. })
            ));
            assert_eq!(runtime.tick(), 1);

            assert!(runtime.attach_script(&wasm).is_ok());
            assert!(runtime.step().is_ok());
            assert_eq!(runtime.tick(), 2);
            assert_eq!(
                runtime.render_snapshot().bodies()[0].velocity(),
                [10.0, 0.0, 0.0]
            );
        }
    }

    #[test]
    fn history_positions_cap_folds_and_marks_truncated() {
        // B2, teto por posições: um único contexto com posições no teto já
        // dobra o histórico (base = região atual) e marca truncado, sem
        // depender do número de contextos.
        let wasm = guest_impulse(10.0, false);
        let mut runtime = Runtime::new(scene_with_body(), 53, 0.1);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            assert!(runtime.attach_script(&wasm).is_ok());
            if let Some(script) = runtime.script.as_mut() {
                script.record_confirmed(engine_script::TickContext {
                    tick: 1,
                    positions: vec![[0.0; 3]; super::SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS],
                });
                assert!(script.truncated);
                assert!(script.confirmed.is_empty());
            }
        }
    }

    #[test]
    fn oversized_context_is_never_retained_and_history_stays_within_caps() {
        // Um único contexto maior que o teto de posições não pode ser
        // incorporado ao histórico nem transitoriamente: a dobra acontece
        // sem armazená-lo, e depois de truncado nada mais acumula.
        let wasm = guest_impulse(10.0, false);
        let mut runtime = Runtime::new(scene_with_body(), 54, 0.1);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            assert!(runtime.attach_script(&wasm).is_ok());
            if let Some(script) = runtime.script.as_mut() {
                // Quase no teto: retido, sem truncar, dentro dos tetos.
                script.record_confirmed(engine_script::TickContext {
                    tick: 1,
                    positions: vec![[0.0; 3]; super::SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS - 1],
                });
                assert!(!script.truncated);
                assert_eq!(script.confirmed.len(), 1);
                assert!(
                    script
                        .confirmed
                        .iter()
                        .map(|context| context.positions.len())
                        .sum::<usize>()
                        <= super::SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS
                );

                // O próximo contexto estouraria o orçamento somado ao
                // retido: dobra sem armazená-lo.
                script.record_confirmed(engine_script::TickContext {
                    tick: 2,
                    positions: vec![[0.0; 3]; 2],
                });
                assert!(script.truncated);
                assert!(script.confirmed.is_empty());

                // Depois de truncado, nenhum histórico volta a acumular.
                script.record_confirmed(engine_script::TickContext {
                    tick: 3,
                    positions: vec![[0.0; 3]],
                });
                assert!(script.truncated);
                assert!(script.confirmed.is_empty());
            }
        }

        // Contexto único maior que o teto, partindo de histórico vazio:
        // nunca retido (nem a alocação do vetor de contextos cresce).
        let mut runtime = Runtime::new(scene_with_body(), 55, 0.1);
        assert!(runtime.is_ok());
        if let Ok(runtime) = &mut runtime {
            assert!(runtime.attach_script(&wasm).is_ok());
            if let Some(script) = runtime.script.as_mut() {
                script.record_confirmed(engine_script::TickContext {
                    tick: 1,
                    positions: vec![[0.0; 3]; super::SCRIPT_ROLLBACK_HISTORY_MAX_POSITIONS + 1],
                });
                assert!(script.truncated);
                assert!(script.confirmed.is_empty());
                assert_eq!(script.confirmed.capacity(), 0);
            }
        }
    }
}
