//! Física determinística isolada de nuvem e renderização.
//!
//! Implementa simulação headless mínima e determinística de corpos com colisor AABB opcional:
//! - validação de IDs estáveis (`^[a-z][a-z0-9_-]{0,63}$`), `dt > 0`,
//!   `substeps` em `1..=64` e valores finitos;
//! - integração semi-implícita de Euler em ordem determinística (`BTreeMap`);
//! - colisão mínima dinâmico×estático AABB (#70): menor penetração, restituição
//!   0, anti-tunneling por segmento; dinâmico×dinâmico/rotação/atrito fora;
//! - RNG determinístico SplitMix64 com seed explícita;
//! - detecção e interrupção imediata em estado não-finito (`NaN`/infinito);
//! - serialização/restauração canônica exata (bits IEEE-754 em hex);
//! - hash de estado `sha256:<64 hex minúsculos>` (FIPS 180-4, zero deps externas).

pub mod body;
pub mod builder;
pub mod error;
pub mod id;
pub mod math;
pub mod rng;
pub mod sha256;
pub mod world;

pub use body::{validate_half_extents, Body};
pub use builder::{
    build_world, validate_body_metadata, BodyKind, BodySpec, BuildWorldError, WorldConfig,
};
pub use error::{NanDiagnostic, PhysicsError};
pub use id::{is_valid_stable_id, BodyId, MAX_BODY_ID_LEN};
pub use math::Vec3;
pub use rng::DeterministicRng;
pub use sha256::{sha256_bytes, sha256_hex, sha256_prefixed};
pub use world::{StepReport, World, MAX_SUBSTEPS, MIN_SUBSTEPS};
