//! Erros estruturados do runtime de scripts.

use std::fmt;

/// Falha ao configurar o host, carregar um módulo ou executar um script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptError {
    /// Limites fora do contrato do sandbox.
    InvalidLimits {
        /// Motivo da rejeição.
        reason: String,
    },
    /// A engine WASM ou o timer de epoch não puderam ser criados.
    HostInit {
        /// Motivo da falha.
        reason: String,
    },
    /// Bytes que não formam um módulo WASM aceito pela configuração.
    InvalidModule {
        /// Diagnóstico do validador ou compilador.
        reason: String,
    },
    /// Import ausente da allowlist.
    ForbiddenImport {
        /// Namespace do import.
        module: String,
        /// Nome do import.
        name: String,
    },
    /// Import da allowlist declarado com tipo ou assinatura divergente.
    ImportMismatch {
        /// Namespace do import.
        module: String,
        /// Nome do import.
        name: String,
    },
    /// Memória linear acima do teto.
    MemoryLimit {
        /// Teto em bytes.
        limit_bytes: usize,
        /// Tamanho solicitado em bytes.
        requested_bytes: usize,
    },
    /// Tabela acima do teto de elementos.
    TableLimit {
        /// Teto de elementos.
        limit: usize,
        /// Quantidade solicitada.
        requested: usize,
    },
    /// Orçamento de fuel esgotado.
    FuelExhausted {
        /// Fuel concedido à execução.
        limit: u64,
    },
    /// Execução interrompida por epoch (tempo de parede).
    Deadline {
        /// Prazo configurado em milissegundos.
        timeout_ms: u64,
    },
    /// Trap do guest (`unreachable`, acesso fora dos limites etc.).
    Trap {
        /// Descrição do trap.
        reason: String,
    },
    /// Export inexistente ou com assinatura diferente de `(i32) -> i32`.
    MissingExport {
        /// Nome solicitado.
        name: String,
    },
    /// Declaração de região de estado inválida.
    InvalidState {
        /// Motivo da rejeição.
        reason: String,
    },
    /// Snapshot incompatível com a região de estado de destino.
    StateMismatch {
        /// Tamanho do snapshot em bytes.
        snapshot_bytes: usize,
        /// Tamanho da região de destino; `None` se não houver região.
        region_bytes: Option<usize>,
    },
    /// Falha de instanciação que não é trap nem violação de limite.
    Instantiation {
        /// Motivo da falha.
        reason: String,
    },
}

impl ScriptError {
    /// Código estável, próprio para consumo por ferramentas.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidLimits { .. } => "script.invalid_limits",
            Self::HostInit { .. } => "script.host_init",
            Self::InvalidModule { .. } => "script.invalid_module",
            Self::ForbiddenImport { .. } => "script.forbidden_import",
            Self::ImportMismatch { .. } => "script.import_mismatch",
            Self::MemoryLimit { .. } => "script.memory_limit",
            Self::TableLimit { .. } => "script.table_limit",
            Self::FuelExhausted { .. } => "script.fuel_exhausted",
            Self::Deadline { .. } => "script.deadline",
            Self::Trap { .. } => "script.trap",
            Self::MissingExport { .. } => "script.missing_export",
            Self::InvalidState { .. } => "script.invalid_state",
            Self::StateMismatch { .. } => "script.state_mismatch",
            Self::Instantiation { .. } => "script.instantiation",
        }
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] ", self.code())?;
        match self {
            Self::InvalidLimits { reason } => write!(f, "limites inválidos: {reason}"),
            Self::HostInit { reason } => write!(f, "falha ao criar o host: {reason}"),
            Self::InvalidModule { reason } => write!(f, "módulo inválido: {reason}"),
            Self::ForbiddenImport { module, name } => {
                write!(f, "import proibido '{module}'.'{name}': fora da allowlist")
            }
            Self::ImportMismatch { module, name } => {
                write!(f, "import '{module}'.'{name}' com assinatura divergente")
            }
            Self::MemoryLimit {
                limit_bytes,
                requested_bytes,
            } => write!(
                f,
                "memória solicitada ({requested_bytes} bytes) excede o teto ({limit_bytes} bytes)"
            ),
            Self::TableLimit { limit, requested } => write!(
                f,
                "tabela solicitada ({requested} elementos) excede o teto ({limit})"
            ),
            Self::FuelExhausted { limit } => write!(f, "fuel esgotado (orçamento {limit})"),
            Self::Deadline { timeout_ms } => {
                write!(f, "execução interrompida após o prazo de {timeout_ms} ms")
            }
            Self::Trap { reason } => write!(f, "trap do script: {reason}"),
            Self::MissingExport { name } => {
                write!(f, "export '{name}' ausente ou diferente de (i32) -> i32")
            }
            Self::InvalidState { reason } => write!(f, "estado inválido: {reason}"),
            Self::StateMismatch {
                snapshot_bytes,
                region_bytes,
            } => {
                write!(f, "snapshot de {snapshot_bytes} bytes incompatível: ")?;
                match region_bytes {
                    Some(bytes) => write!(f, "região de {bytes} bytes"),
                    None => write!(f, "módulo sem região de estado"),
                }
            }
            Self::Instantiation { reason } => write!(f, "falha ao instanciar: {reason}"),
        }
    }
}

impl std::error::Error for ScriptError {}
