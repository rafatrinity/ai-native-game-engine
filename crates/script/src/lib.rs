//! Runtime WASM sandboxed para scripts de gameplay (ADR 0009).
//!
//! O host é *deny-by-default*: não há WASI e o único import aceito é
//! [`ABI_IMPORT`]. Memória, tabelas, fuel e tempo de parede são limitados.
//!
//! # Rollback
//!
//! [`ScriptHost::reload`] só troca a instância depois que o candidato foi
//! compilado, validado, instanciado e de ter recebido o estado da instância
//! anterior. Em qualquer falha ela permanece intacta, inclusive seu estado.
//!
//! # Estado
//!
//! Só é preservada a região que o guest declara exportando
//! `engine_state_ptr: () -> i32`, `engine_state_len: () -> i32` e a memória
//! como `memory`. Globais, tabelas e o resto da memória vêm do módulo novo.
//!
//! Uma *chamada* que aborta devolve erro e mantém a instância utilizável, mas
//! **não desfaz** escritas em memória ou globais feitas antes do aborto.

mod error;
mod limits;
mod state;
mod ticker;

use std::sync::Arc;

use wasmtime::{
    Config, Engine, ExternType, FuncType, Instance, Linker, Module, ResourceLimiter, Store, Trap,
    ValType,
};

pub use error::ScriptError;
pub use limits::{Limits, MAX_MEMORY_BYTES, MAX_TABLE_ELEMENTS};

use state::StateRegion;
use ticker::Ticker;

/// Allowlist de imports: `(namespace, nome)` da única função exposta,
/// de assinatura `() -> i32`, que devolve [`ABI_VERSION`].
pub const ABI_IMPORT: (&str, &str) = ("engine_v1", "abi_version");

/// Versão da ABI do host.
pub const ABI_VERSION: i32 = 1;

/// Dados do `Store`: limites e a primeira violação observada.
struct Guard {
    max_memory_bytes: usize,
    violation: Option<ScriptError>,
}

impl Guard {
    fn deny(&mut self, violation: ScriptError) -> wasmtime::Result<bool> {
        let message = violation.to_string();
        self.violation = Some(violation);
        Err(wasmtime::Error::msg(message))
    }
}

impl ResourceLimiter for Guard {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired <= self.max_memory_bytes {
            return Ok(true);
        }
        self.deny(ScriptError::MemoryLimit {
            limit_bytes: self.max_memory_bytes,
            requested_bytes: desired,
        })
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired <= MAX_TABLE_ELEMENTS {
            return Ok(true);
        }
        self.deny(ScriptError::TableLimit {
            limit: MAX_TABLE_ELEMENTS,
            requested: desired,
        })
    }

    fn instances(&self) -> usize {
        1
    }

    fn memories(&self) -> usize {
        1
    }

    fn tables(&self) -> usize {
        1
    }
}

/// Fábrica de instâncias sandboxed.
pub struct ScriptHost {
    engine: Engine,
    limits: Limits,
    ticker: Arc<Ticker>,
}

impl ScriptHost {
    /// Cria um host com os limites dados e inicia o timer de epoch.
    ///
    /// # Errors
    ///
    /// [`ScriptError::InvalidLimits`] ou [`ScriptError::HostInit`].
    pub fn new(limits: Limits) -> Result<Self, ScriptError> {
        limits.validate()?;
        let mut config = Config::new();
        config
            .consume_fuel(true)
            .epoch_interruption(true)
            .cranelift_nan_canonicalization(true)
            .wasm_relaxed_simd(false)
            .wasm_multi_memory(false)
            .wasm_memory64(false);
        let engine = Engine::new(&config).map_err(|error| ScriptError::HostInit {
            reason: format!("{error:#}"),
        })?;
        let ticker = Arc::new(Ticker::start(engine.clone())?);
        Ok(Self {
            engine,
            limits,
            ticker,
        })
    }

    /// Compila, valida os imports e instancia um `.wasm` binário.
    ///
    /// A função `start`, se houver, e os exports que declaram a região de
    /// estado rodam sob os mesmos limites de uma chamada.
    ///
    /// # Errors
    ///
    /// Módulo inválido, import fora da allowlist, região de estado inválida,
    /// violação de limite ou trap.
    pub fn load(&self, wasm: &[u8]) -> Result<ScriptInstance, ScriptError> {
        let module = Module::from_binary(&self.engine, wasm).map_err(|error| {
            ScriptError::InvalidModule {
                reason: format!("{error:#}"),
            }
        })?;
        check_imports(&module)?;

        let mut linker: Linker<Guard> = Linker::new(&self.engine);
        linker
            .func_wrap(ABI_IMPORT.0, ABI_IMPORT.1, || ABI_VERSION)
            .map_err(|error| ScriptError::HostInit {
                reason: format!("{error:#}"),
            })?;

        let guard = Guard {
            max_memory_bytes: self.limits.max_memory_bytes,
            violation: None,
        };
        let mut store = Store::new(&self.engine, guard);
        store.limiter(|guard| guard);
        arm(&mut store, &self.limits)?;
        let instance = linker.instantiate(&mut store, &module).map_err(|error| {
            classify(&mut store, &self.limits, &error, |reason| {
                ScriptError::Instantiation { reason }
            })
        })?;

        let state = StateRegion::locate(&mut store, &instance, &self.limits)?;

        Ok(ScriptInstance {
            store,
            instance,
            state,
            limits: self.limits,
            _ticker: Arc::clone(&self.ticker),
        })
    }

    /// Substitui `current` pelo módulo novo somente se ele carregar por inteiro
    /// e receber o estado de `current`.
    ///
    /// O estado é copiado depois da `start` do módulo novo, sobrescrevendo o
    /// que ela tenha escrito na região. Se `current` não declara estado, o
    /// módulo novo começa do zero.
    ///
    /// # Errors
    ///
    /// Os de [`ScriptHost::load`] e [`ScriptError::StateMismatch`] se o módulo
    /// novo não declarar uma região do mesmo tamanho. `current` não é alterado.
    pub fn reload(&self, current: &mut ScriptInstance, wasm: &[u8]) -> Result<(), ScriptError> {
        let mut candidate = self.load(wasm)?;
        if let Some(state) = current.snapshot() {
            candidate.restore(&state)?;
        }
        *current = candidate;
        Ok(())
    }
}

/// Módulo instanciado, com seu próprio estado e limites.
pub struct ScriptInstance {
    store: Store<Guard>,
    instance: Instance,
    state: Option<StateRegion>,
    limits: Limits,
    _ticker: Arc<Ticker>,
}

impl ScriptInstance {
    /// Copia a região de estado para fora do módulo, sem executar o guest.
    ///
    /// `None` se o módulo não declara estado.
    #[must_use]
    pub fn snapshot(&self) -> Option<Vec<u8>> {
        self.state.as_ref().map(|region| region.read(&self.store))
    }

    /// Escreve `state` na região declarada, sem executar o guest.
    ///
    /// # Errors
    ///
    /// [`ScriptError::StateMismatch`] se não houver região ou o tamanho
    /// divergir; nada é escrito.
    pub fn restore(&mut self, state: &[u8]) -> Result<(), ScriptError> {
        match &self.state {
            Some(region) if region.len() == state.len() => {
                region.write(&mut self.store, state);
                Ok(())
            }
            region => Err(ScriptError::StateMismatch {
                snapshot_bytes: state.len(),
                region_bytes: region.as_ref().map(StateRegion::len),
            }),
        }
    }

    /// Chama a função exportada `name`, de assinatura `(i32) -> i32`.
    ///
    /// Cada chamada recebe fuel e prazo novos.
    ///
    /// # Errors
    ///
    /// Export ausente, violação de limite ou trap. Escritas feitas pelo guest
    /// antes do aborto não são desfeitas.
    pub fn call(&mut self, name: &str, argument: i32) -> Result<i32, ScriptError> {
        let function = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, name)
            .map_err(|_| ScriptError::MissingExport {
                name: name.to_owned(),
            })?;
        arm(&mut self.store, &self.limits)?;
        function.call(&mut self.store, argument).map_err(|error| {
            classify(&mut self.store, &self.limits, &error, |reason| {
                ScriptError::Trap { reason }
            })
        })
    }
}

/// Renova fuel, prazo e registro de violação antes de executar código guest.
fn arm(store: &mut Store<Guard>, limits: &Limits) -> Result<(), ScriptError> {
    store.data_mut().violation = None;
    store
        .set_fuel(limits.fuel_per_call)
        .map_err(|error| ScriptError::HostInit {
            reason: format!("{error:#}"),
        })?;
    // Um tick por milissegundo (ver `ticker`).
    store.set_epoch_deadline(limits.timeout_ms);
    Ok(())
}

fn classify(
    store: &mut Store<Guard>,
    limits: &Limits,
    error: &wasmtime::Error,
    other: impl FnOnce(String) -> ScriptError,
) -> ScriptError {
    if let Some(violation) = store.data_mut().violation.take() {
        return violation;
    }
    match error.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => ScriptError::FuelExhausted {
            limit: limits.fuel_per_call,
        },
        Some(Trap::Interrupt) => ScriptError::Deadline {
            timeout_ms: limits.timeout_ms,
        },
        Some(trap) => ScriptError::Trap {
            reason: trap.to_string(),
        },
        None => other(format!("{error:#}")),
    }
}

/// Rejeita todo import que não seja exatamente o da allowlist.
fn check_imports(module: &Module) -> Result<(), ScriptError> {
    for import in module.imports() {
        let namespace = import.module().to_owned();
        let name = import.name().to_owned();
        if (import.module(), import.name()) != ABI_IMPORT {
            return Err(ScriptError::ForbiddenImport {
                module: namespace,
                name,
            });
        }
        if !matches!(import.ty(), ExternType::Func(ty) if is_nullary_i32(&ty)) {
            return Err(ScriptError::ImportMismatch {
                module: namespace,
                name,
            });
        }
    }
    Ok(())
}

fn is_nullary_i32(ty: &FuncType) -> bool {
    let mut results = ty.results();
    ty.params().len() == 0 && matches!((results.next(), results.next()), (Some(ValType::I32), None))
}
