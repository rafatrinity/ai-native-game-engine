//! Runtime headless de passo fixo sobre cenas e física determinísticas.
//!
//! A fatia 1 integra somente engine-scene e engine-physics. Cada chamada
//! a Runtime::step avança exatamente um tick de duração dt; não há
//! relógio de parede, acumulador de frame ou estado global.

use engine_physics::{Body, BodyId, PhysicsError, Vec3, World};
use engine_scene::{BodyType, Component, Scene};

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

/// Runtime headless determinístico com passo de simulação fixo.
#[derive(Debug, Clone, PartialEq)]
pub struct Runtime {
    world: World,
    hash_history: Vec<String>,
    warnings: Vec<String>,
}

impl Runtime {
    /// Valida a cena e constrói o mundo físico usando seed e dt explícitos.
    /// Posição e massa seguem a montagem de physics_step do MCP.
    ///
    /// engine-physics representa corpos como pontos: formas declaradas no IR
    /// ainda não alteram a integração física, como ocorre em physics_step.
    pub fn new(scene: Scene, seed: u64, dt: f64) -> Result<Self, RuntimeError> {
        let diagnostics = scene
            .validate()
            .into_iter()
            .map(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))
            .collect::<Vec<_>>();
        if !diagnostics.is_empty() {
            return Err(RuntimeError::InvalidScene { diagnostics });
        }

        // physics_step usa gravidade nula e um substep por tick sem config.
        let mut world = World::new(Vec3::ZERO, dt, 1, seed)?;
        let mut body_count = 0_usize;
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

                if *body_type == BodyType::Kinematic {
                    return Err(RuntimeError::UnsupportedBodyType {
                        entity_id: entity.id.as_str().to_owned(),
                    });
                }

                let inverse_mass = match body_type {
                    BodyType::Static => 0.0,
                    BodyType::Dynamic => {
                        let mass = mass_kg.unwrap_or(1.0);
                        if !mass.is_finite() || mass <= 0.0 {
                            return Err(RuntimeError::Physics {
                                message: format!(
                                    "Corpo '{}' requer mass_kg positivo e finito.",
                                    entity.id.as_str()
                                ),
                            });
                        }
                        1.0 / mass
                    }
                    BodyType::Kinematic => {
                        return Err(RuntimeError::UnsupportedBodyType {
                            entity_id: entity.id.as_str().to_owned(),
                        });
                    }
                };

                // engine-physics simula pontos: campos declarados sem
                // efeito nesta fatia viram aviso programatico, nunca
                // descarte silencioso.
                warnings.push(format!(
                    "RUNTIME_SHAPE_POINT_APPROXIMATION: entity '{}' shape {:?} simulated as point",
                    entity.id.as_str(),
                    std::mem::discriminant(shape)
                ));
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
                let body = Body::from_inv_mass(
                    BodyId::new(entity.id.as_str())?,
                    Vec3::new(position[0], position[1], position[2]),
                    Vec3::ZERO,
                    inverse_mass,
                )?;
                world.insert_body(body)?;
                body_count += 1;
            }
        }

        if body_count == 0 {
            return Err(RuntimeError::NoBodies);
        }

        Ok(Self {
            world,
            hash_history: Vec::new(),
            warnings,
        })
    }

    /// Avisos estruturados de campos do IR sem efeito nesta fatia.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Avança exatamente um tick fixo e devolve o hash SHA-256 pós-tick.
    pub fn step(&mut self) -> Result<String, RuntimeError> {
        let report = self.world.step(1)?;
        if report.nan_detected {
            return Err(RuntimeError::NonFiniteState);
        }
        let hash = report.state_hash;
        self.hash_history.push(hash.clone());
        Ok(hash)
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
    use super::{Runtime, RuntimeError};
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
}
