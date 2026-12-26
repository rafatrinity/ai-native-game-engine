//! Corpo pontual com posição, velocidade linear e massa inversa.

use crate::error::PhysicsError;
use crate::id::BodyId;
use crate::math::Vec3;

/// Corpo pontual simulável no mundo físico determinístico.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    id: BodyId,
    position: Vec3,
    velocity: Vec3,
    inv_mass: f64,
}

impl Body {
    /// Cria um corpo dinâmico validando valores finitos e `mass > 0.0`
    /// com massa inversa finita.
    pub fn new(
        id: BodyId,
        position: Vec3,
        velocity: Vec3,
        mass: f64,
    ) -> Result<Self, PhysicsError> {
        if !mass.is_finite() || mass <= 0.0 {
            return Err(PhysicsError::InvalidMass { mass });
        }
        let inv_mass = 1.0 / mass;
        if !inv_mass.is_finite() {
            return Err(PhysicsError::InvalidMass { mass });
        }
        Self::from_inv_mass(id, position, velocity, inv_mass)
    }

    /// Cria um corpo diretamente a partir da massa inversa (`>= 0.0` e finita).
    ///
    /// Um valor `inv_mass == 0.0` representa um corpo estático.
    pub fn from_inv_mass(
        id: BodyId,
        position: Vec3,
        velocity: Vec3,
        inv_mass: f64,
    ) -> Result<Self, PhysicsError> {
        if !position.is_finite() {
            return Err(PhysicsError::NonFiniteVector {
                field: "position",
                value: position.to_array(),
            });
        }
        if !velocity.is_finite() {
            return Err(PhysicsError::NonFiniteVector {
                field: "velocity",
                value: velocity.to_array(),
            });
        }
        if !inv_mass.is_finite() || inv_mass < 0.0 {
            return Err(PhysicsError::InvalidInverseMass { inv_mass });
        }
        Ok(Self {
            id,
            position,
            velocity,
            inv_mass,
        })
    }

    /// Constrói um corpo a partir do estado canônico já verificado externamente.
    pub(crate) fn from_raw_parts(
        id: BodyId,
        position: Vec3,
        velocity: Vec3,
        inv_mass: f64,
    ) -> Self {
        Self {
            id,
            position,
            velocity,
            inv_mass,
        }
    }

    /// Retorna o identificador estável do corpo.
    pub fn id(&self) -> &BodyId {
        &self.id
    }

    /// Retorna a posição atual em metros.
    pub fn position(&self) -> Vec3 {
        self.position
    }

    /// Retorna a velocidade linear atual em m/s.
    pub fn velocity(&self) -> Vec3 {
        self.velocity
    }

    /// Retorna a massa inversa (`1/kg`, ou `0.0` para estático).
    pub fn inv_mass(&self) -> f64 {
        self.inv_mass
    }

    /// Aplica um impulso linear instantâneo ao corpo (validando componentes finitas).
    pub fn apply_impulse(&mut self, impulse: Vec3) -> Result<(), PhysicsError> {
        if !impulse.is_finite() {
            return Err(PhysicsError::NonFiniteVector {
                field: "impulse",
                value: impulse.to_array(),
            });
        }
        if self.inv_mass > 0.0 {
            // Transacional: overflow não muta a velocidade.
            let candidate = self.velocity + impulse.scale(self.inv_mass);
            if !candidate.is_finite() {
                return Err(PhysicsError::NonFiniteVector {
                    field: "velocity",
                    value: candidate.to_array(),
                });
            }
            self.velocity = candidate;
        }
        Ok(())
    }

    /// Integra um substep usando Euler semi-implícito (simplético).
    pub(crate) fn integrate_substep(&mut self, gravity: Vec3, sub_dt: f64) {
        if self.inv_mass > 0.0 {
            self.velocity = self.velocity + gravity.scale(sub_dt);
            self.position = self.position + self.velocity.scale(sub_dt);
        }
    }
}
