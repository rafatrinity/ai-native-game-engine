//! Binding mínimo scene/runtime (fatia 3 da #8).
//!
//! Imports adicionais da allowlist `engine_v1`, válidos durante
//! [`crate::ScriptInstance::run_tick`]:
//! - `tick() -> i32`: tick atual (truncado em i32).
//! - `entity_count() -> i32`
//! - `position(index: i32, axis: i32) -> f64`: 0.0 fora do intervalo.
//! - `apply_impulse(index: i32, x: f64, y: f64, z: f64) -> i32`:
//!   1 aceito, 0 rejeitado (índice inválido ou não-finito). Magnitude
//!   limitada a [`MAX_IMPULSE`].
//!
//! Impulsos só são devolvidos ao chamador se o tick terminar sem erro:
//! trap/limite descarta todos (sem avanço parcial).

/// Magnitude máxima de um impulso aceito.
pub const MAX_IMPULSE: f64 = 1000.0;

/// Teto de impulsos aceitos por tick (heap do host fora do limiter WASM).
pub const MAX_IMPULSES_PER_TICK: usize = 4096;

/// Contexto de um tick exposto ao guest.
#[derive(Debug, Clone, Default)]
pub struct TickContext {
    /// Tick atual da simulação.
    pub tick: u64,
    /// Posições das entidades, na ordem determinística do runtime.
    pub positions: Vec<[f64; 3]>,
}

/// Impulso aceito durante um tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Impulse {
    /// Índice da entidade.
    pub entity: usize,
    /// Vetor do impulso (magnitude já limitada).
    pub vector: [f64; 3],
}

/// Estado do binding dentro do `Store`.
#[derive(Default)]
pub(crate) struct BindingState {
    pub(crate) context: TickContext,
    pub(crate) impulses: Vec<Impulse>,
}

impl BindingState {
    pub(crate) fn position(&self, index: i32, axis: i32) -> f64 {
        let (Ok(index), Ok(axis)) = (usize::try_from(index), usize::try_from(axis)) else {
            return 0.0;
        };
        self.context
            .positions
            .get(index)
            .and_then(|p| p.get(axis))
            .copied()
            .unwrap_or(0.0)
    }

    pub(crate) fn apply_impulse(&mut self, index: i32, x: f64, y: f64, z: f64) -> i32 {
        let Ok(entity) = usize::try_from(index) else {
            return 0;
        };
        if entity >= self.context.positions.len()
            || self.impulses.len() >= MAX_IMPULSES_PER_TICK
            || ![x, y, z].iter().all(|v| v.is_finite())
        {
            return 0;
        }
        let m = x.abs().max(y.abs()).max(z.abs());
        let magnitude = if m == 0.0 {
            0.0
        } else {
            m * ((x / m) * (x / m) + (y / m) * (y / m) + (z / m) * (z / m)).sqrt()
        };
        let scale = if magnitude > MAX_IMPULSE {
            MAX_IMPULSE / magnitude
        } else {
            1.0
        };
        self.impulses.push(Impulse {
            entity,
            vector: [x * scale, y * scale, z * scale],
        });
        1
    }
}

#[cfg(test)]
mod tests {
    use super::{BindingState, TickContext};

    fn state() -> BindingState {
        BindingState {
            context: TickContext {
                tick: 7,
                positions: vec![[1.0, 2.0, 3.0]],
            },
            impulses: Vec::new(),
        }
    }

    #[test]
    fn position_out_of_range_is_zero() {
        let state = state();
        assert_eq!(state.position(0, 1), 2.0);
        assert_eq!(state.position(9, 0), 0.0);
        assert_eq!(state.position(0, 9), 0.0);
        assert_eq!(state.position(-1, 0), 0.0);
        assert_eq!(state.position(0, -1), 0.0);
    }

    #[test]
    fn invalid_impulses_are_rejected() {
        let mut state = state();
        assert_eq!(state.apply_impulse(9, 1.0, 0.0, 0.0), 0);
        assert_eq!(state.apply_impulse(-1, 1.0, 0.0, 0.0), 0);
        assert_eq!(state.apply_impulse(0, f64::NAN, 0.0, 0.0), 0);
        assert_eq!(state.apply_impulse(0, 0.0, f64::INFINITY, 0.0), 0);
        assert!(state.impulses.is_empty());
        assert_eq!(state.apply_impulse(0, 1e200, 0.0, 0.0), 1);
        assert_eq!(state.impulses[0].vector, [1000.0, 0.0, 0.0]);
        state.impulses.clear();
        assert_eq!(state.apply_impulse(0, 3.0, 4.0, 0.0), 1);
        assert_eq!(state.impulses[0].vector, [3.0, 4.0, 0.0]);
    }

    #[test]
    fn impulse_count_is_capped() {
        let mut state = state();
        for _ in 0..super::MAX_IMPULSES_PER_TICK {
            assert_eq!(state.apply_impulse(0, 1.0, 0.0, 0.0), 1);
        }
        assert_eq!(state.apply_impulse(0, 1.0, 0.0, 0.0), 0);
    }
}
