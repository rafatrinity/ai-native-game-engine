//! Mundo de simulação headless determinística com passo fixo e serialização canônica.

use std::collections::BTreeMap;
use std::fmt::Write;

use engine_core::canonical_f64_bits;

use crate::body::Body;
use crate::error::{NanDiagnostic, PhysicsError};
use crate::id::BodyId;
use crate::math::Vec3;
use crate::rng::DeterministicRng;
use crate::sha256::sha256_prefixed;

/// Número mínimo de substeps por tick (contrato IR v1).
pub const MIN_SUBSTEPS: u32 = 1;
/// Número máximo de substeps por tick (contrato IR v1).
pub const MAX_SUBSTEPS: u32 = 64;

const STATE_HEADER: &str = "engine-physics-state-v1";
const NAN_CODE: &str = "PHYSICS_NON_FINITE_STATE";

/// Relatório retornado após executar uma chamada de [`World::step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    /// Hash SHA-256 canônico do estado no formato `sha256:<64 hex minúsculos>`.
    pub state_hash: String,
    /// Quantidade de ticks efetivamente executados nesta chamada.
    pub ticks_simulated: u64,
    /// Indica se algum estado não-finito (`NaN` ou infinito) foi detectado.
    pub nan_detected: bool,
    /// Diagnósticos estruturados emitidos durante a execução.
    pub diagnostics: Vec<NanDiagnostic>,
}

/// Mundo físico determinístico com corpos pontuais ordenados por [`BodyId`].
#[derive(Debug, Clone, PartialEq)]
pub struct World {
    gravity: Vec3,
    dt: f64,
    substeps: u32,
    seed: u64,
    rng: DeterministicRng,
    tick: u64,
    halted: bool,
    bodies: BTreeMap<BodyId, Body>,
}

impl World {
    /// Cria um novo mundo validando gravidade finita, `dt > 0` finito e
    /// `substeps` no intervalo `1..=64`, com `seed` explícita obrigatória.
    pub fn new(gravity: Vec3, dt: f64, substeps: u32, seed: u64) -> Result<Self, PhysicsError> {
        Self::validate_config(gravity, dt, substeps)?;
        Ok(Self {
            gravity,
            dt,
            substeps,
            seed,
            rng: DeterministicRng::new(seed),
            tick: 0,
            halted: false,
            bodies: BTreeMap::new(),
        })
    }

    /// Valida gravidade, `dt` e substeps sem construir um mundo. É a
    /// mesma validação aplicada por [`World::new`], separada para quem
    /// precisa preservar a precedência histórica de erros antes de
    /// coletar corpos (MCP v1).
    pub(crate) fn validate_config(
        gravity: Vec3,
        dt: f64,
        substeps: u32,
    ) -> Result<(), PhysicsError> {
        if !gravity.is_finite() {
            return Err(PhysicsError::InvalidGravity {
                gravity: gravity.to_array(),
            });
        }
        if !dt.is_finite() || dt <= 0.0 {
            return Err(PhysicsError::InvalidDt { dt });
        }
        if !(MIN_SUBSTEPS..=MAX_SUBSTEPS).contains(&substeps) {
            return Err(PhysicsError::InvalidSubsteps { substeps });
        }
        // dt subnormal dividido pelos substeps pode underflow para 0.0,
        // o que simularia sem avançar fisicamente e sem diagnóstico.
        let sub_dt = dt / f64::from(substeps);
        if !sub_dt.is_finite() || sub_dt <= 0.0 {
            return Err(PhysicsError::InvalidDt { dt });
        }
        Ok(())
    }

    /// Insere um corpo no mundo. Rejeita IDs duplicados com [`PhysicsError::DuplicateBody`].
    pub fn insert_body(&mut self, body: Body) -> Result<(), PhysicsError> {
        let id = body.id().clone();
        if self.bodies.contains_key(&id) {
            return Err(PhysicsError::DuplicateBody {
                id: id.as_str().to_string(),
            });
        }
        self.bodies.insert(id, body);
        Ok(())
    }

    /// Consulta um corpo pelo seu ID estável.
    pub fn get_body(&self, id: &BodyId) -> Option<&Body> {
        self.bodies.get(id)
    }

    /// Retorna o mapa ordenado de corpos do mundo.
    pub fn bodies(&self) -> &BTreeMap<BodyId, Body> {
        &self.bodies
    }

    /// Retorna a quantidade de corpos presentes no mundo.
    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Retorna o vetor gravidade configurado em m/s².
    pub fn gravity(&self) -> Vec3 {
        self.gravity
    }

    /// Retorna o passo fixo `dt` configurado em segundos.
    pub fn dt(&self) -> f64 {
        self.dt
    }

    /// Retorna o número de substeps por tick.
    pub fn substeps(&self) -> u32 {
        self.substeps
    }

    /// Retorna a seed explícita inicial do mundo.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Retorna referência ao gerador determinístico do mundo.
    pub fn rng(&self) -> &DeterministicRng {
        &self.rng
    }

    /// Retorna o contador atual de ticks simulados.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Indica se a simulação foi interrompida por detecção de estado não-finito.
    pub fn is_halted(&self) -> bool {
        self.halted
    }

    /// Aplica um impulso linear instantâneo a um corpo existente.
    ///
    /// A operação é transacional: valores não-finitos ou overflow de
    /// velocidade retornam erro sem alterar o corpo.
    pub fn apply_impulse(&mut self, body_id: &BodyId, impulse: Vec3) -> Result<(), PhysicsError> {
        if self.halted {
            return Err(PhysicsError::SimulationHalted { tick: self.tick });
        }
        match self.bodies.get_mut(body_id) {
            Some(body) => body.apply_impulse(impulse),
            None => Err(PhysicsError::BodyNotFound {
                id: body_id.as_str().to_string(),
            }),
        }
    }

    /// Aplica um impulso pseudoaleatório derivado da seed a um corpo existente.
    ///
    /// Cada componente do impulso é sorteada em `[-max_magnitude, max_magnitude)`.
    pub fn apply_seeded_impulse(
        &mut self,
        body_id: &BodyId,
        max_magnitude: f64,
    ) -> Result<(), PhysicsError> {
        if self.halted {
            return Err(PhysicsError::SimulationHalted { tick: self.tick });
        }
        if !max_magnitude.is_finite() || max_magnitude < 0.0 {
            return Err(PhysicsError::InvalidMagnitude {
                magnitude: max_magnitude,
            });
        }
        let (velocity, inv_mass) = {
            let body = self
                .bodies
                .get(body_id)
                .ok_or_else(|| PhysicsError::BodyNotFound {
                    id: body_id.as_str().to_string(),
                })?;
            (body.velocity(), body.inv_mass())
        };
        let rng_state_before = self.rng.state();
        let impulse = Vec3::new(
            self.rng.next_f64_signed() * max_magnitude,
            self.rng.next_f64_signed() * max_magnitude,
            self.rng.next_f64_signed() * max_magnitude,
        );
        // Overflow detectado antes de mutar: nem o corpo nem o RNG avancam.
        let candidate = velocity + impulse.scale(inv_mass);
        if !candidate.is_finite() {
            self.rng = DeterministicRng::from_state(rng_state_before);
            return Err(PhysicsError::NonFiniteVector {
                field: "velocity",
                value: candidate.to_array(),
            });
        }
        match self.bodies.get_mut(body_id) {
            Some(body) => body.apply_impulse(impulse),
            None => Err(PhysicsError::BodyNotFound {
                id: body_id.as_str().to_string(),
            }),
        }
    }

    /// Avança a simulação em até `ticks` passos fixos usando Euler semi-implícito.
    ///
    /// Se qualquer posição ou velocidade ficar não-finita após um tick, a
    /// simulação é interrompida imediatamente (`is_halted() == true`),
    /// `ticks_simulated` contabiliza até o tick em que a falha ocorreu, e o
    /// [`StepReport`] retorna `nan_detected: true` com diagnósticos estruturados.
    pub fn step(&mut self, ticks: u64) -> Result<StepReport, PhysicsError> {
        if ticks == 0 {
            return Err(PhysicsError::InvalidTicks { ticks });
        }

        if self.halted {
            let diagnostics = self.collect_non_finite_diagnostics();
            return Ok(StepReport {
                state_hash: self.state_hash(),
                ticks_simulated: 0,
                nan_detected: true,
                diagnostics,
            });
        }

        if self.tick.checked_add(ticks).is_none() {
            return Err(PhysicsError::TickOverflow {
                tick: self.tick,
                requested: ticks,
            });
        }

        let sub_dt = self.dt / f64::from(self.substeps);
        let mut ticks_simulated = 0_u64;

        // Colisores estáticos em ordem determinística (BTreeMap por
        // ID). Sem nenhum, o caminho é o histórico bit a bit: golden
        // de queda livre não muda com a colisão mínima (#70).
        let statics: Vec<(Vec3, Vec3)> = self
            .bodies
            .values()
            .filter(|body| !body.is_dynamic())
            .filter_map(|body| body.half_extents().map(|half| (body.position(), half)))
            .collect();

        for _ in 0..ticks {
            for _ in 0..self.substeps {
                if statics.is_empty() {
                    for body in self.bodies.values_mut() {
                        body.integrate_substep(self.gravity, sub_dt);
                    }
                } else {
                    // Posição pré-integração dos dinâmicos com forma,
                    // para o anti-tunneling por segmento.
                    let previous: Vec<(BodyId, Vec3)> = self
                        .bodies
                        .values()
                        .filter(|body| body.is_dynamic() && body.half_extents().is_some())
                        .map(|body| (body.id().clone(), body.position()))
                        .collect();
                    for body in self.bodies.values_mut() {
                        body.integrate_substep(self.gravity, sub_dt);
                    }
                    for (id, before) in previous {
                        if let Some(body) = self.bodies.get_mut(&id) {
                            body.resolve_static_aabb(before, &statics);
                        }
                    }
                }
            }
            self.tick += 1;
            ticks_simulated += 1;

            let diagnostics = self.collect_non_finite_diagnostics();
            if !diagnostics.is_empty() {
                self.halted = true;
                return Ok(StepReport {
                    state_hash: self.state_hash(),
                    ticks_simulated,
                    nan_detected: true,
                    diagnostics,
                });
            }
        }

        Ok(StepReport {
            state_hash: self.state_hash(),
            ticks_simulated,
            nan_detected: false,
            diagnostics: Vec::new(),
        })
    }

    /// Serializa o estado completo em texto canônico estável, codificando floats
    /// pelos bits exatos IEEE-754 em hexadecimal minúsculo.
    pub fn canonical_state(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{STATE_HEADER}");
        let _ = writeln!(out, "tick={}", self.tick);
        let _ = writeln!(out, "seed={:016x}", self.seed);
        let _ = writeln!(out, "rng_state={:016x}", self.rng.state());
        let _ = writeln!(out, "dt={:016x}", canonical_f64_bits(self.dt));
        let _ = writeln!(out, "substeps={}", self.substeps);
        let _ = writeln!(
            out,
            "gravity={:016x} {:016x} {:016x}",
            canonical_f64_bits(self.gravity.x),
            canonical_f64_bits(self.gravity.y),
            canonical_f64_bits(self.gravity.z)
        );
        let _ = writeln!(out, "halted={}", u8::from(self.halted));
        let _ = writeln!(out, "bodies={}", self.bodies.len());

        for body in self.bodies.values() {
            let pos = body.position();
            let vel = body.velocity();
            let _ = writeln!(
                out,
                "body {} {:016x} {:016x} {:016x} {:016x} {:016x} {:016x} {:016x}",
                body.id().as_str(),
                canonical_f64_bits(pos.x),
                canonical_f64_bits(pos.y),
                canonical_f64_bits(pos.z),
                canonical_f64_bits(vel.x),
                canonical_f64_bits(vel.y),
                canonical_f64_bits(vel.z),
                canonical_f64_bits(body.inv_mass()),
            );
        }
        out
    }

    /// Serializa o estado completo em bytes UTF-8 canônicos.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        self.canonical_state().into_bytes()
    }

    /// Calcula o hash SHA-256 canônico no formato `sha256:<64 hex minúsculos>`.
    pub fn state_hash(&self) -> String {
        sha256_prefixed(&self.canonical_bytes())
    }

    /// Restaura um [`World`] a partir da representação textual produzida por
    /// [`World::canonical_state`], validando ordem canônica e invariantes.
    pub fn from_canonical_state(input: &str) -> Result<Self, PhysicsError> {
        let mut lines = input.lines();

        let header = lines
            .next()
            .ok_or_else(|| invalid_state("cabeçalho ausente"))?;
        if header != STATE_HEADER {
            return Err(invalid_state(format!("cabeçalho inesperado: '{header}'")));
        }

        let tick = parse_u64_field(next_line(&mut lines, "tick")?, "tick")?;
        let seed = parse_hex_u64_field(next_line(&mut lines, "seed")?, "seed")?;
        let rng_state = parse_hex_u64_field(next_line(&mut lines, "rng_state")?, "rng_state")?;
        let dt = f64::from_bits(parse_hex_u64_field(next_line(&mut lines, "dt")?, "dt")?);
        let substeps = parse_u32_field(next_line(&mut lines, "substeps")?, "substeps")?;
        let gravity = parse_gravity_field(next_line(&mut lines, "gravity")?)?;
        let halted = parse_halted_field(next_line(&mut lines, "halted")?)?;
        let body_count = parse_usize_field(next_line(&mut lines, "bodies")?, "bodies")?;

        let mut world = Self::new(gravity, dt, substeps, seed)?;
        world.tick = tick;
        world.rng = DeterministicRng::from_state(rng_state);
        world.halted = halted;

        let mut previous_id: Option<BodyId> = None;
        for idx in 0..body_count {
            let line = lines
                .next()
                .ok_or_else(|| invalid_state(format!("linha do corpo {idx} ausente")))?;
            let body = parse_body_line(line, halted)?;
            if let Some(prev) = &previous_id {
                if body.id() <= prev {
                    return Err(invalid_state(format!(
                        "corpos fora de ordem canônica ou duplicados: '{}' após '{}'",
                        body.id().as_str(),
                        prev.as_str()
                    )));
                }
            }
            previous_id = Some(body.id().clone());
            world.bodies.insert(body.id().clone(), body);
        }

        if let Some(extra) = lines.next() {
            return Err(invalid_state(format!(
                "linha inesperada após fim do estado: '{extra}'"
            )));
        }

        // Consistência halted <-> evidência: estado interrompido sem nenhum
        // valor não-finito declararia falha sem diagnóstico correspondente.
        let diagnostics = world.collect_non_finite_diagnostics();
        if halted && diagnostics.is_empty() {
            return Err(invalid_state(
                "halted=1 sem nenhum valor não-finito nos corpos",
            ));
        }
        if !halted && !diagnostics.is_empty() {
            return Err(invalid_state("halted=0 com valor não-finito nos corpos"));
        }

        // Representação estritamente canônica: reserializar precisa
        // reproduzir a entrada byte a byte.
        if world.canonical_state() != input {
            return Err(invalid_state("representação não canônica do estado"));
        }

        Ok(world)
    }

    fn collect_non_finite_diagnostics(&self) -> Vec<NanDiagnostic> {
        let mut diagnostics = Vec::new();
        for body in self.bodies.values() {
            let pos = body.position();
            let vel = body.velocity();
            let checks = [
                ("position.x", pos.x),
                ("position.y", pos.y),
                ("position.z", pos.z),
                ("velocity.x", vel.x),
                ("velocity.y", vel.y),
                ("velocity.z", vel.z),
            ];
            for (field, value) in checks {
                if !value.is_finite() {
                    diagnostics.push(NanDiagnostic {
                        code: NAN_CODE.to_string(),
                        tick: self.tick,
                        body_id: body.id().as_str().to_string(),
                        field: field.to_string(),
                        message: format!(
                            "valor não-finito ({value}) detectado em {field} do corpo '{}' no tick {}",
                            body.id().as_str(),
                            self.tick
                        ),
                    });
                }
            }
        }
        diagnostics
    }
}

fn invalid_state(reason: impl Into<String>) -> PhysicsError {
    PhysicsError::InvalidState {
        reason: reason.into(),
    }
}

fn next_line<'a>(lines: &mut std::str::Lines<'a>, label: &str) -> Result<&'a str, PhysicsError> {
    lines
        .next()
        .ok_or_else(|| invalid_state(format!("campo obrigatório '{label}' ausente")))
}

fn strip_key<'a>(line: &'a str, key: &str) -> Result<&'a str, PhysicsError> {
    let prefix = format!("{key}=");
    line.strip_prefix(&prefix)
        .ok_or_else(|| invalid_state(format!("esperado prefixo '{prefix}' em '{line}'")))
}

fn parse_u64_field(line: &str, key: &str) -> Result<u64, PhysicsError> {
    strip_key(line, key)?
        .parse::<u64>()
        .map_err(|_| invalid_state(format!("inteiro u64 inválido em '{line}'")))
}

fn parse_u32_field(line: &str, key: &str) -> Result<u32, PhysicsError> {
    strip_key(line, key)?
        .parse::<u32>()
        .map_err(|_| invalid_state(format!("inteiro u32 inválido em '{line}'")))
}

fn parse_usize_field(line: &str, key: &str) -> Result<usize, PhysicsError> {
    strip_key(line, key)?
        .parse::<usize>()
        .map_err(|_| invalid_state(format!("inteiro usize inválido em '{line}'")))
}

fn parse_hex_u64_field(line: &str, key: &str) -> Result<u64, PhysicsError> {
    let raw = strip_key(line, key)?;
    parse_exact_hex_u64(raw, line)
}

fn parse_exact_hex_u64(raw: &str, context: &str) -> Result<u64, PhysicsError> {
    if raw.len() != 16
        || !raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid_state(format!(
            "hexadecimal canônico inválido (esperados 16 dígitos minúsculos) em '{context}'"
        )));
    }
    u64::from_str_radix(raw, 16)
        .map_err(|_| invalid_state(format!("hexadecimal u64 inválido em '{context}'")))
}

fn parse_gravity_field(line: &str) -> Result<Vec3, PhysicsError> {
    let raw = strip_key(line, "gravity")?;
    let mut parts = raw.split(' ');
    let x = parse_exact_hex_u64(
        parts
            .next()
            .ok_or_else(|| invalid_state("gravity.x ausente"))?,
        line,
    )?;
    let y = parse_exact_hex_u64(
        parts
            .next()
            .ok_or_else(|| invalid_state("gravity.y ausente"))?,
        line,
    )?;
    let z = parse_exact_hex_u64(
        parts
            .next()
            .ok_or_else(|| invalid_state("gravity.z ausente"))?,
        line,
    )?;
    if parts.next().is_some() {
        return Err(invalid_state("componentes extras em 'gravity'"));
    }
    Ok(Vec3::new(
        f64::from_bits(x),
        f64::from_bits(y),
        f64::from_bits(z),
    ))
}

fn parse_halted_field(line: &str) -> Result<bool, PhysicsError> {
    match strip_key(line, "halted")? {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(invalid_state(format!(
            "valor booleano inválido em '{line}'"
        ))),
    }
}

fn parse_body_line(line: &str, allow_non_finite: bool) -> Result<Body, PhysicsError> {
    let mut parts = line.split(' ');
    if parts.next() != Some("body") {
        return Err(invalid_state(format!("prefixo 'body' ausente em '{line}'")));
    }
    let raw_id = parts
        .next()
        .ok_or_else(|| invalid_state(format!("id de corpo ausente em '{line}'")))?;
    let id = BodyId::new(raw_id)?;

    let mut values = [0.0_f64; 7];
    for slot in &mut values {
        let token = parts
            .next()
            .ok_or_else(|| invalid_state(format!("campos insuficientes em '{line}'")))?;
        *slot = f64::from_bits(parse_exact_hex_u64(token, line)?);
    }
    if parts.next().is_some() {
        return Err(invalid_state(format!("campos extras em '{line}'")));
    }

    let position = Vec3::new(values[0], values[1], values[2]);
    let velocity = Vec3::new(values[3], values[4], values[5]);
    let inv_mass = values[6];

    if allow_non_finite {
        if !inv_mass.is_finite() || inv_mass < 0.0 {
            return Err(PhysicsError::InvalidInverseMass { inv_mass });
        }
        Ok(Body::from_raw_parts(id, position, velocity, inv_mass))
    } else {
        Body::from_inv_mass(id, position, velocity, inv_mass)
    }
}

#[cfg(test)]
mod canonical_tests {
    use super::canonical_f64_bits;
    #[test]
    fn canonical_bits_cover_nan_and_negative_zero() {
        assert_eq!(canonical_f64_bits(-0.0), 0);
        assert_eq!(
            canonical_f64_bits(f64::from_bits(0x7ff8_0000_0000_0001)),
            0x7ff8_0000_0000_0000
        );
        assert_eq!(
            canonical_f64_bits(f64::from_bits(0x7ff0_0000_0000_0001)),
            0x7ff8_0000_0000_0000
        );
        assert_eq!(canonical_f64_bits(1.5), 1.5f64.to_bits());
    }

    #[test]
    fn state_hash_treats_negative_zero_gravity_as_positive() {
        let pos = super::World::new(crate::math::Vec3::new(0.0, -9.81, 0.0), 1.0 / 60.0, 1, 7);
        let neg = super::World::new(crate::math::Vec3::new(-0.0, -9.81, -0.0), 1.0 / 60.0, 1, 7);
        assert!(pos.is_ok() && neg.is_ok());
        if let (Ok(pos), Ok(neg)) = (pos, neg) {
            assert_eq!(pos.state_hash(), neg.state_hash());
        }
    }
}
