//! Identificador estável de corpo compatível com o contrato IR v1.

use std::fmt;

use crate::error::PhysicsError;

/// Tamanho máximo permitido para um identificador estável no IR v1.
pub const MAX_BODY_ID_LEN: usize = 64;

/// ID estável de corpo físico, validado contra `^[a-z][a-z0-9_-]{0,63}$`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BodyId(String);

impl BodyId {
    /// Cria um novo [`BodyId`] validado contra o padrão do IR v1.
    pub fn new(raw: &str) -> Result<Self, PhysicsError> {
        if !is_valid_stable_id(raw) {
            return Err(PhysicsError::InvalidId {
                id: raw.to_string(),
            });
        }
        Ok(Self(raw.to_string()))
    }

    /// Retorna a representação textual do identificador.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BodyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Verifica se `value` casa exatamente com `^[a-z][a-z0-9_-]{0,63}$`.
pub fn is_valid_stable_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if bytes.len() > MAX_BODY_ID_LEN || !first.is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .skip(1)
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}
