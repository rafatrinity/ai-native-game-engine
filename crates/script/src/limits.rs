//! Limites de contrato do sandbox (ADR 0009).

use crate::ScriptError;

/// Teto absoluto de memória linear por módulo: 64 MiB.
pub const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// Teto de elementos por tabela (tabelas também consomem memória do host).
pub const MAX_TABLE_ELEMENTS: usize = 10_000;

/// Orçamentos aplicados a cada instância e a cada execução.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Memória linear máxima em bytes, de 1 a [`MAX_MEMORY_BYTES`].
    pub max_memory_bytes: usize,
    /// Fuel concedido à instanciação e a cada chamada.
    pub fuel_per_call: u64,
    /// Prazo de parede, em milissegundos, para instanciação e cada chamada.
    pub timeout_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_memory_bytes: MAX_MEMORY_BYTES,
            fuel_per_call: 10_000_000,
            timeout_ms: 4,
        }
    }
}

impl Limits {
    pub(crate) fn validate(&self) -> Result<(), ScriptError> {
        let reason = if self.max_memory_bytes == 0 {
            "max_memory_bytes deve ser maior que zero"
        } else if self.max_memory_bytes > MAX_MEMORY_BYTES {
            "max_memory_bytes excede 64 MiB"
        } else if self.fuel_per_call == 0 {
            "fuel_per_call deve ser maior que zero"
        } else if self.timeout_ms == 0 {
            "timeout_ms deve ser maior que zero"
        } else {
            return Ok(());
        };
        Err(ScriptError::InvalidLimits {
            reason: reason.to_owned(),
        })
    }
}
