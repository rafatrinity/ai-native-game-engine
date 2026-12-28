//! Erros estruturados e diagnósticos de estabilidade numérica.

use std::fmt;

/// Diagnóstico estruturado emitido quando um estado não-finito (`NaN` ou infinito)
/// é detectado durante a simulação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NanDiagnostic {
    /// Código estável do diagnóstico.
    pub code: String,
    /// Tick em que o valor não-finito foi detectado.
    pub tick: u64,
    /// ID estável do corpo afetado.
    pub body_id: String,
    /// Campo afetado (ex.: `position.y`, `velocity.x`).
    pub field: String,
    /// Mensagem descritiva do fato.
    pub message: String,
}

/// Erro estruturado retornado pelas operações de construção, validação,
/// simulação e serialização de `engine-physics`.
#[derive(Debug, Clone, PartialEq)]
pub enum PhysicsError {
    /// ID de corpo fora do padrão IR v1 `^[a-z][a-z0-9_-]{0,63}$`.
    InvalidId {
        /// Valor rejeitado.
        id: String,
    },
    /// Passo de tempo `dt` inválido (deve ser finito e estritamente maior que zero).
    InvalidDt {
        /// Valor rejeitado.
        dt: f64,
    },
    /// Quantidade de substeps fora do intervalo `1..=64`.
    InvalidSubsteps {
        /// Valor rejeitado.
        substeps: u32,
    },
    /// Quantidade de ticks inválida (deve ser `>= 1`).
    InvalidTicks {
        /// Valor rejeitado.
        ticks: u64,
    },
    /// Gravidade contendo componente não-finita.
    InvalidGravity {
        /// Vetor rejeitado.
        gravity: [f64; 3],
    },
    /// Vetor contendo componente não-finita.
    NonFiniteVector {
        /// Nome do campo validado.
        field: &'static str,
        /// Vetor rejeitado.
        value: [f64; 3],
    },
    /// Massa inválida (deve ser finita, maior que zero e produzir massa inversa finita).
    InvalidMass {
        /// Valor rejeitado.
        mass: f64,
    },
    /// Massa inversa inválida (deve ser finita e `>= 0.0`).
    InvalidInverseMass {
        /// Valor rejeitado.
        inv_mass: f64,
    },
    /// Half-extents de colisor AABB inválidos (finitos, `>= 0.0` e sem
    /// overflow ao somar dois colisores).
    InvalidHalfExtents {
        /// Vetor rejeitado.
        half_extents: [f64; 3],
    },
    /// Magnitude de impulso inválida (deve ser finita e `>= 0.0`).
    InvalidMagnitude {
        /// Valor rejeitado.
        magnitude: f64,
    },
    /// Tentativa de inserir um corpo com ID já existente no mundo.
    DuplicateBody {
        /// ID duplicado.
        id: String,
    },
    /// Corpo referenciado não foi encontrado no mundo.
    BodyNotFound {
        /// ID ausente.
        id: String,
    },
    /// A simulação está interrompida por detecção prévia de estado não-finito.
    SimulationHalted {
        /// Tick em que a simulação foi interrompida.
        tick: u64,
    },
    /// Overflow do contador de ticks ao tentar avançar a simulação.
    TickOverflow {
        /// Tick atual do mundo.
        tick: u64,
        /// Quantidade de ticks solicitada.
        requested: u64,
    },
    /// Falha ao desserializar o estado canônico.
    InvalidState {
        /// Motivo da rejeição.
        reason: String,
    },
}

impl fmt::Display for PhysicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId { id } => {
                write!(f, "id inválido '{id}': esperado ^[a-z][a-z0-9_-]{{0,63}}$")
            }
            Self::InvalidDt { dt } => {
                write!(f, "dt inválido ({dt}): deve ser finito e > 0")
            }
            Self::InvalidSubsteps { substeps } => {
                write!(f, "substeps inválido ({substeps}): deve estar em 1..=64")
            }
            Self::InvalidTicks { ticks } => {
                write!(f, "ticks inválido ({ticks}): deve ser >= 1")
            }
            Self::InvalidGravity { gravity } => {
                write!(
                    f,
                    "gravidade inválida ({gravity:?}): componentes devem ser finitas"
                )
            }
            Self::NonFiniteVector { field, value } => {
                write!(f, "campo '{field}' contém valor não-finito ({value:?})")
            }
            Self::InvalidMass { mass } => {
                write!(
                    f,
                    "massa inválida ({mass}): deve ser finita, > 0 e com inverso finito"
                )
            }
            Self::InvalidInverseMass { inv_mass } => {
                write!(
                    f,
                    "massa inversa inválida ({inv_mass}): deve ser finita e >= 0"
                )
            }
            Self::InvalidHalfExtents { half_extents } => {
                write!(
                    f,
                    "half_extents inválidos ({half_extents:?}): componentes devem ser finitas e >= 0"
                )
            }
            Self::InvalidMagnitude { magnitude } => {
                write!(
                    f,
                    "magnitude inválida ({magnitude}): deve ser finita e >= 0"
                )
            }
            Self::TickOverflow { tick, requested } => {
                write!(
                    f,
                    "overflow do contador de ticks: tick atual {tick} + {requested} solicitado(s) excede u64::MAX"
                )
            }
            Self::DuplicateBody { id } => {
                write!(f, "corpo com id '{id}' já existe no mundo")
            }
            Self::BodyNotFound { id } => {
                write!(f, "corpo com id '{id}' não encontrado no mundo")
            }
            Self::SimulationHalted { tick } => {
                write!(
                    f,
                    "simulação interrompida após estado não-finito no tick {tick}"
                )
            }
            Self::InvalidState { reason } => {
                write!(f, "estado canônico inválido: {reason}")
            }
        }
    }
}

impl std::error::Error for PhysicsError {}
