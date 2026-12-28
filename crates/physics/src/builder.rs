//! Construtor único de mundo (#68, fatia 2).
//!
//! Runtime e MCP montavam o mesmo mundo por caminhos separados e
//! divergiam: o MCP lia gravidade/substeps do documento de física e o
//! runtime usava zero/1 fixos. Este módulo é o único ponto de montagem:
//! quem chama traduz sua entrada (cena tipada no runtime, documentos
//! JSON no MCP) para [`BodySpec`] + [`WorldConfig`] e recebe o [`World`]
//! com a mesma semântica nos dois caminhos. Mora em `engine-physics`
//! por ser a camada comum mais baixa: nenhum dos dois consumidores
//! precisa depender do outro para montar o mundo.

use crate::body::Body;
use crate::error::PhysicsError;
use crate::id::BodyId;
use crate::math::Vec3;
use crate::world::World;

/// Configuração de simulação do mundo. `dt` e `seed` são explícitos;
/// gravidade nula e um substep são o default histórico dos dois
/// caminhos quando nenhum documento/configuração os declara.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldConfig {
    /// Gravidade em m/s².
    pub gravity: Vec3,
    /// Substeps por tick (`1..=64`, validado na construção).
    pub substeps: u32,
    /// Passo fixo em segundos.
    pub dt: f64,
    /// Seed determinística.
    pub seed: u64,
}

impl WorldConfig {
    /// Configuração com gravidade nula e um substep (default histórico).
    pub fn new(dt: f64, seed: u64) -> Self {
        Self {
            gravity: Vec3::ZERO,
            substeps: 1,
            dt,
            seed,
        }
    }

    /// Define a gravidade declarada (documento de física ou chamador).
    pub fn with_gravity(mut self, gravity: Vec3) -> Self {
        self.gravity = gravity;
        self
    }

    /// Define os substeps declarados (documento de física ou chamador).
    pub fn with_substeps(mut self, substeps: u32) -> Self {
        self.substeps = substeps;
        self
    }

    /// Valida gravidade, `dt` e substeps sem montar corpos. A `seed`
    /// aceita qualquer `u64`. Consumidores que coletam corpos depois
    /// da configuração (MCP v1) usam isto para manter
    /// `PHYSICS_INVALID_WORLD` antes de erros de corpo/rotação, sem
    /// duplicar a construção nem a regra de validação.
    pub fn validate(&self) -> Result<(), BuildWorldError> {
        World::validate_config(self.gravity, self.dt, self.substeps).map_err(BuildWorldError::World)
    }
}

/// Tipo de corpo declarado no IR, na forma comum aos dois caminhos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    /// Corpo dinâmico: massa declarada ou default de 1 kg.
    Dynamic,
    /// Corpo estático: massa inversa zero, massa declarada ignorada.
    Static,
    /// Corpo cinemático: ainda não representável pelo [`World`].
    Kinematic,
}

/// Descrição comum de um corpo a montar. Velocidade inicial é sempre
/// zero nesta fatia, como nos dois caminhos históricos.
#[derive(Debug, Clone, PartialEq)]
pub struct BodySpec {
    /// ID estável da entidade.
    pub id: String,
    /// Posição inicial em unidades do mundo.
    pub position: Vec3,
    /// Tipo declarado.
    pub kind: BodyKind,
    /// Massa declarada em kg, quando presente.
    pub mass_kg: Option<f64>,
    /// Half-extents do colisor AABB convertido da forma declarada
    /// (#70); `None` é ponto/mesh sem colisor.
    pub half_extents: Option<Vec3>,
}

/// Falhas estruturadas da montagem única. Cada consumidor mapeia para
/// seu código público sem mudar o contrato existente.
#[derive(Debug, Clone, PartialEq)]
pub enum BuildWorldError {
    /// Nenhum corpo foi declarado.
    NoBodies,
    /// Corpo cinemático não representável nesta fatia.
    UnsupportedBodyType {
        /// ID da entidade incompatível.
        entity_id: String,
    },
    /// Massa dinâmica ausente de valor positivo finito.
    InvalidMass {
        /// ID da entidade com massa inválida.
        entity_id: String,
    },
    /// Configuração do mundo inválida (gravidade/dt/substeps).
    World(PhysicsError),
    /// Corpo inválido (ID, posição ou duplicado).
    Body {
        /// ID declarado do corpo.
        entity_id: String,
        /// Falha da camada física.
        source: PhysicsError,
    },
}

impl std::fmt::Display for BuildWorldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBodies => write!(f, "nenhum corpo declarado"),
            Self::UnsupportedBodyType { entity_id } => {
                write!(f, "corpo '{entity_id}' é kinematic e não é suportado")
            }
            Self::InvalidMass { entity_id } => {
                write!(f, "corpo '{entity_id}' requer mass_kg positivo e finito")
            }
            Self::World(error) => write!(f, "{error}"),
            Self::Body { entity_id, source } => write!(f, "corpo '{entity_id}': {source}"),
        }
    }
}

impl std::error::Error for BuildWorldError {}

/// Valida os metadados do corpo (tipo e massa) e devolve a massa
/// inversa: dinâmico com massa default de 1 kg, estático com massa
/// inversa zero (massa declarada ignorada), cinemático como erro
/// estruturado. Separada da montagem para consumidores que coletam
/// corpos de documentos (MCP v1) manterem a precedência histórica —
/// tipo/massa antes da transformação da mesma entidade — reusando a
/// mesma regra, sem duplicá-la.
pub fn validate_body_metadata(
    entity_id: &str,
    kind: BodyKind,
    mass_kg: Option<f64>,
) -> Result<f64, BuildWorldError> {
    match kind {
        BodyKind::Kinematic => Err(BuildWorldError::UnsupportedBodyType {
            entity_id: entity_id.to_owned(),
        }),
        BodyKind::Static => Ok(0.0),
        BodyKind::Dynamic => {
            let mass = mass_kg.unwrap_or(1.0);
            if !mass.is_finite() || mass <= 0.0 {
                return Err(BuildWorldError::InvalidMass {
                    entity_id: entity_id.to_owned(),
                });
            }
            Ok(1.0 / mass)
        }
    }
}

/// Monta o mundo pela única semântica compartilhada: massa dinâmica
/// default de 1 kg, estático com massa inversa zero, cinemático como
/// erro estruturado, velocidade inicial zero e corpos ordenados por ID
/// (`BTreeMap` do [`World`]). A configuração é validada primeiro:
/// config inválida sem corpos é erro de config, não [`BuildWorldError::NoBodies`].
pub fn build_world(config: &WorldConfig, bodies: &[BodySpec]) -> Result<World, BuildWorldError> {
    config.validate()?;
    if bodies.is_empty() {
        return Err(BuildWorldError::NoBodies);
    }
    let mut world = World::new(config.gravity, config.dt, config.substeps, config.seed)
        .map_err(BuildWorldError::World)?;
    for spec in bodies {
        let inverse_mass = validate_body_metadata(&spec.id, spec.kind, spec.mass_kg)?;
        let body = BodyId::new(&spec.id)
            .and_then(|id| Body::from_inv_mass(id, spec.position, Vec3::ZERO, inverse_mass))
            .and_then(|body| body.with_half_extents(spec.half_extents))
            .map_err(|source| BuildWorldError::Body {
                entity_id: spec.id.clone(),
                source,
            })?;
        world
            .insert_body(body)
            .map_err(|source| BuildWorldError::Body {
                entity_id: spec.id.clone(),
                source,
            })?;
    }
    Ok(world)
}

#[cfg(test)]
mod tests {
    use super::{build_world, BodyKind, BodySpec, BuildWorldError, WorldConfig};
    use crate::math::Vec3;

    fn spec(id: &str, kind: BodyKind, mass_kg: Option<f64>) -> BodySpec {
        BodySpec {
            id: id.to_owned(),
            position: Vec3::new(0.0, 1.0, 0.0),
            kind,
            mass_kg,
            half_extents: None,
        }
    }

    #[test]
    fn default_config_is_zero_gravity_one_substep() {
        let config = WorldConfig::new(0.01, 7);
        assert_eq!(config.gravity, Vec3::ZERO);
        assert_eq!(config.substeps, 1);
        let world = build_world(&config, &[spec("hero", BodyKind::Dynamic, None)]);
        assert!(world.is_ok());
        if let Ok(world) = world {
            assert_eq!(world.gravity(), Vec3::ZERO);
            assert_eq!(world.substeps(), 1);
            assert_eq!(world.body_count(), 1);
        }
    }

    #[test]
    fn gravity_and_substeps_come_from_config() {
        let config = WorldConfig::new(1.0 / 60.0, 7)
            .with_gravity(Vec3::new(0.0, -9.81, 0.0))
            .with_substeps(4);
        let world = build_world(&config, &[spec("hero", BodyKind::Dynamic, Some(2.0))]);
        assert!(world.is_ok());
        if let Ok(mut world) = world {
            assert_eq!(world.gravity(), Vec3::new(0.0, -9.81, 0.0));
            assert_eq!(world.substeps(), 4);
            assert!(world.step(1).is_ok());
            let body = world.bodies().values().next();
            assert!(body.is_some_and(|body| body.position().y < 1.0));
        }
    }

    #[test]
    fn invalid_config_precedes_no_bodies() {
        // B2 do PR #77: config inválida + sem corpos é erro de config,
        // não NoBodies — a validação da config abre a montagem.
        assert!(matches!(
            build_world(&WorldConfig::new(0.0, 1), &[]),
            Err(BuildWorldError::World(_))
        ));
        assert!(matches!(
            build_world(&WorldConfig::new(0.01, 1).with_substeps(0), &[]),
            Err(BuildWorldError::World(_))
        ));
    }

    #[test]
    fn structured_errors_for_each_invalid_input() {
        let config = WorldConfig::new(0.01, 1);
        assert_eq!(
            build_world(&config, &[]).err(),
            Some(BuildWorldError::NoBodies)
        );
        assert!(matches!(
            build_world(&config, &[spec("moving", BodyKind::Kinematic, None)]),
            Err(BuildWorldError::UnsupportedBodyType { .. })
        ));
        assert!(matches!(
            build_world(&config, &[spec("hero", BodyKind::Dynamic, Some(0.0))]),
            Err(BuildWorldError::InvalidMass { .. })
        ));
        assert!(matches!(
            build_world(&config, &[spec("hero", BodyKind::Dynamic, Some(f64::NAN))]),
            Err(BuildWorldError::InvalidMass { .. })
        ));
        // Estático ignora massa declarada, como nos caminhos históricos.
        assert!(build_world(&config, &[spec("wall", BodyKind::Static, Some(-1.0))]).is_ok());
        // Duplicado e config inválida são erros estruturados, sem panic.
        assert!(matches!(
            build_world(
                &config,
                &[
                    spec("hero", BodyKind::Dynamic, None),
                    spec("hero", BodyKind::Dynamic, None)
                ]
            ),
            Err(BuildWorldError::Body { .. })
        ));
        assert!(matches!(
            build_world(
                &WorldConfig::new(0.0, 1),
                &[spec("hero", BodyKind::Dynamic, None)]
            ),
            Err(BuildWorldError::World(_))
        ));
        for error in [
            BuildWorldError::NoBodies,
            BuildWorldError::UnsupportedBodyType {
                entity_id: "moving".to_owned(),
            },
        ] {
            assert!(!error.to_string().is_empty());
        }
    }
}
