//! Corpo pontual com posição, velocidade linear e massa inversa.

use crate::error::PhysicsError;
use crate::id::BodyId;
use crate::math::Vec3;

/// Corpo simulável no mundo físico determinístico. Sem `half_extents`
/// é um ponto (sem colisão); com, é um AABB alinhado aos eixos —
/// rotação não participa da colisão mínima do C1 (#70).
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    id: BodyId,
    position: Vec3,
    velocity: Vec3,
    inv_mass: f64,
    half_extents: Option<Vec3>,
}

/// Teto de half-extent que mantém somas de dois colisores e faces
/// representáveis sem overflow.
const MAX_HALF_EXTENT: f64 = f64::MAX / 8.0;

/// Valida half-extents de colisor AABB: finitos, `>= 0.0` e abaixo do
/// teto anti-overflow. Zero é válido (colisor degenerado num eixo).
pub fn validate_half_extents(half_extents: Vec3) -> Result<Vec3, PhysicsError> {
    let valid = half_extents
        .to_array()
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0 && *v <= MAX_HALF_EXTENT);
    if valid {
        Ok(half_extents)
    } else {
        Err(PhysicsError::InvalidHalfExtents {
            half_extents: half_extents.to_array(),
        })
    }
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
            half_extents: None,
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
            half_extents: None,
        }
    }

    /// Define (ou remove) o colisor AABB do corpo, validando os
    /// half-extents. Fora do estado canônico/hash: forma é entrada de
    /// simulação, não estado — o hash já muda via posição/velocidade.
    pub fn with_half_extents(mut self, half_extents: Option<Vec3>) -> Result<Self, PhysicsError> {
        self.half_extents = half_extents.map(validate_half_extents).transpose()?;
        Ok(self)
    }

    /// Half-extents do colisor AABB, quando declarado.
    pub fn half_extents(&self) -> Option<Vec3> {
        self.half_extents
    }

    /// É dinâmico (massa inversa positiva)?
    pub(crate) fn is_dynamic(&self) -> bool {
        self.inv_mass > 0.0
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

    /// Resolve colisão AABB contra colisores estáticos `(centro,
    /// half_extents)` em ordem determinística, após a integração do
    /// substep. `previous` é a posição pré-integração, usada só para
    /// anti-tunneling: segmento que atravessa o AABB expandido sem
    /// terminar sobreposto é grampeado no ponto de entrada.
    ///
    /// Sobreposição resolve pelo eixo de menor penetração (empate:
    /// menor índice de eixo), correção posicional exata para a face e
    /// velocidade para dentro zerada (restituição 0, sem atrito).
    /// Passadas repetidas (teto fixo) tratam canto de múltiplos
    /// estáticos sem depender de ordem de inserção.
    pub(crate) fn resolve_static_aabb(&mut self, previous: Vec3, statics: &[(Vec3, Vec3)]) {
        let Some(half) = self.half_extents else {
            return;
        };
        if !self.is_dynamic() {
            return;
        }
        for pass in 0..4 {
            let mut moved = false;
            for &(center, static_half) in statics {
                let combined = [
                    static_half.x + half.x,
                    static_half.y + half.y,
                    static_half.z + half.z,
                ];
                let delta = [
                    self.position.x - center.x,
                    self.position.y - center.y,
                    self.position.z - center.z,
                ];
                let overlap = [
                    combined[0] - delta[0].abs(),
                    combined[1] - delta[1].abs(),
                    combined[2] - delta[2].abs(),
                ];
                if overlap.iter().all(|v| *v > 0.0) {
                    let axis = (0..3)
                        .min_by(|&a, &b| overlap[a].total_cmp(&overlap[b]))
                        .unwrap_or(0);
                    // Centro coincidente no eixo: empurra para o lado
                    // positivo, deterministicamente.
                    let sign = if delta[axis] >= 0.0 { 1.0 } else { -1.0 };
                    let mut position = self.position.to_array();
                    position[axis] = center.to_array()[axis] + sign * combined[axis];
                    self.position = Vec3::new(position[0], position[1], position[2]);
                    let mut velocity = self.velocity.to_array();
                    if velocity[axis] * sign < 0.0 {
                        velocity[axis] = 0.0;
                        self.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
                    }
                    moved = true;
                } else if pass == 0 {
                    moved |= self.clamp_tunneling(previous, center, combined);
                }
            }
            if !moved {
                break;
            }
        }
    }

    /// Anti-tunneling por segmento (slab method) contra o AABB do
    /// estático expandido pelos half-extents deste corpo. Age se o
    /// segmento `previous -> posição` entra na caixa vindo de fora, ou
    /// se parte de contato na fronteira em direção ao interior (corpo
    /// em repouso com impulso forte para dentro atravessaria sem a
    /// resolução discreta ver sobreposição no fim do segmento).
    /// Penetração inicial estrita continua com a resolução discreta;
    /// contato deslizando ou afastando não grampeia.
    fn clamp_tunneling(&mut self, previous: Vec3, center: Vec3, combined: [f64; 3]) -> bool {
        let start = previous.to_array();
        let end = self.position.to_array();
        let center = center.to_array();
        // Fronteira com tolerância: a face gravada pela resolução
        // discreta (`centro ± combined`) pode diferir de `combined`
        // por arredondamento ao recomputar o delta.
        let eps = |axis: usize| 1e-9 * combined[axis].max(1.0);
        if (0..3).all(|axis| (start[axis] - center[axis]).abs() <= combined[axis] + eps(axis)) {
            return self.clamp_boundary_contact(start, end, center, combined);
        }
        let mut t_enter = 0.0_f64;
        let mut t_exit = 1.0_f64;
        let mut enter_axis = 0_usize;
        for axis in 0..3 {
            let direction = end[axis] - start[axis];
            let low = center[axis] - combined[axis];
            let high = center[axis] + combined[axis];
            if direction == 0.0 {
                if start[axis] < low || start[axis] > high {
                    return false;
                }
                continue;
            }
            let mut t1 = (low - start[axis]) / direction;
            let mut t2 = (high - start[axis]) / direction;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            if t1 > t_enter {
                t_enter = t1;
                enter_axis = axis;
            }
            t_exit = t_exit.min(t2);
            if t_enter > t_exit {
                return false;
            }
        }
        if !(0.0..=1.0).contains(&t_enter) {
            return false;
        }
        let mut position = [0.0; 3];
        for axis in 0..3 {
            position[axis] = start[axis] + (end[axis] - start[axis]) * t_enter;
        }
        // Face exata no eixo de entrada, sem erro de interpolação.
        let sign = if start[enter_axis] >= center[enter_axis] {
            1.0
        } else {
            -1.0
        };
        position[enter_axis] = center[enter_axis] + sign * combined[enter_axis];
        self.position = Vec3::new(position[0], position[1], position[2]);
        let mut velocity = self.velocity.to_array();
        if velocity[enter_axis] * sign < 0.0 {
            velocity[enter_axis] = 0.0;
            self.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        }
        true
    }

    /// Contato inicial na fronteira da caixa expandida. Só grampeia
    /// se o segmento realmente entra no interior: eixo de contato com
    /// movimento para dentro tem a coordenada grampeada na face e a
    /// velocidade normal zerada, preservando o movimento tangencial.
    /// Deslizar sobre a face, afastar-se ou sair pela quina (para
    /// fora num eixo de contato e para dentro em outro) nunca entra
    /// no interior e não é grampeado. Penetração inicial estrita
    /// (nenhum eixo na fronteira) é da resolução discreta.
    fn clamp_boundary_contact(
        &mut self,
        start: [f64; 3],
        end: [f64; 3],
        center: [f64; 3],
        combined: [f64; 3],
    ) -> bool {
        let eps = |axis: usize| 1e-9 * combined[axis].max(1.0);
        let contact = [0, 1, 2]
            .map(|axis| ((start[axis] - center[axis]).abs() - combined[axis]).abs() <= eps(axis));
        if !contact.iter().any(|c| *c) {
            return false;
        }
        // Intervalo do segmento estritamente dentro da caixa (slab):
        // vazio significa deslizar, afastar ou só tocar a quina.
        let mut t_lo = 0.0_f64;
        let mut t_hi = 1.0_f64;
        for axis in 0..3 {
            let direction = end[axis] - start[axis];
            if direction == 0.0 {
                // Sobre a face sem movimento no eixo, o segmento fica
                // no plano da face e nunca entra no interior deste
                // estático (cair ao longo da lateral/quina). Canto de
                // dois estáticos é resolvido por estático: o chão
                // grampeia y, a parede não interfere.
                if contact[axis] {
                    return false;
                }
                continue;
            }
            let low = center[axis] - combined[axis];
            let high = center[axis] + combined[axis];
            let mut t1 = (low - start[axis]) / direction;
            let mut t2 = (high - start[axis]) / direction;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_lo = t_lo.max(t1);
            t_hi = t_hi.min(t2);
            if t_lo >= t_hi {
                return false;
            }
        }
        let mut position = end;
        let mut velocity = self.velocity.to_array();
        let mut clamped = false;
        for axis in 0..3 {
            if !contact[axis] {
                continue;
            }
            let direction = end[axis] - start[axis];
            // Lado da face; caixa degenerada (combined 0) não tem
            // lado: qualquer travessia é para dentro do plano.
            let sign = if combined[axis] == 0.0 {
                if direction > 0.0 {
                    -1.0
                } else {
                    1.0
                }
            } else if start[axis] >= center[axis] {
                1.0
            } else {
                -1.0
            };
            if direction * sign < 0.0 {
                position[axis] = center[axis] + sign * combined[axis];
                if velocity[axis] * sign < 0.0 {
                    velocity[axis] = 0.0;
                }
                clamped = true;
            }
        }
        if clamped {
            self.position = Vec3::new(position[0], position[1], position[2]);
            self.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        }
        clamped
    }

    /// Integra um substep usando Euler semi-implícito (simplético).
    pub(crate) fn integrate_substep(&mut self, gravity: Vec3, sub_dt: f64) {
        if self.inv_mass > 0.0 {
            self.velocity = self.velocity + gravity.scale(sub_dt);
            self.position = self.position + self.velocity.scale(sub_dt);
        }
    }
}
