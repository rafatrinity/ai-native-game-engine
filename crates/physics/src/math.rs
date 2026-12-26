//! Vetor tridimensional right-handed Y-up em metros.

/// Vetor 3D de precisão dupla `[x, y, z]` em sistema right-handed Y-up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3 {
    /// Componente X em metros.
    pub x: f64,
    /// Componente Y em metros (eixo vertical superior).
    pub y: f64,
    /// Componente Z em metros.
    pub z: f64,
}

impl Vec3 {
    /// Vetor nulo `[0.0, 0.0, 0.0]`.
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Constrói um vetor a partir de suas três componentes.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    /// Converte o vetor para array `[x, y, z]`.
    pub const fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    /// Retorna `true` se todas as componentes forem finitas.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Escala o vetor por um fator escalar.
    pub fn scale(self, factor: f64) -> Self {
        Self {
            x: self.x * factor,
            y: self.y * factor,
            z: self.z * factor,
        }
    }
}

impl core::ops::Add for Vec3 {
    type Output = Self;

    /// Soma componente a componente.
    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }
}
