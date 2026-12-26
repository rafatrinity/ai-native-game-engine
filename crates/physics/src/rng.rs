//! Gerador pseudoaleatório determinístico SplitMix64 com seed explícita.
//!
//! Não utiliza relógio do sistema, entropia do SO ou estado global.

/// Gerador pseudoaleatório determinístico baseado no algoritmo SplitMix64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    /// Cria um novo gerador inicializado com `seed`.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Restaura o gerador a partir de um estado interno serializado.
    pub const fn from_state(state: u64) -> Self {
        Self { state }
    }

    /// Retorna o estado interno atual do gerador para serialização canônica.
    pub const fn state(&self) -> u64 {
        self.state
    }

    /// Avança o estado e retorna o próximo inteiro pseudoaleatório de 64 bits.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Retorna um número em ponto flutuante uniformemente distribuído em `[0.0, 1.0)`.
    pub fn next_f64_unit(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1_u64 << 53) as f64);
        let upper = self.next_u64() >> 11;
        (upper as f64) * SCALE
    }

    /// Retorna um número em ponto flutuante uniformemente distribuído em `[-1.0, 1.0)`.
    pub fn next_f64_signed(&mut self) -> f64 {
        self.next_f64_unit() * 2.0 - 1.0
    }
}
