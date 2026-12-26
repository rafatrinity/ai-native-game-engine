//! Timer de parede que avança o epoch da engine.
//!
//! Exceção de determinismo (ADR 0009): é a única fonte de tempo real e só
//! serve para abortar execuções. O guest nunca a observa, mas *se* uma
//! execução é interrompida por ela depende da máquina e da carga.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use wasmtime::Engine;

use crate::ScriptError;

/// Período de um epoch.
const TICK: Duration = Duration::from_millis(1);

/// Mantém a thread do timer viva; ao ser descartado, o canal fecha e ela sai.
pub(crate) struct Ticker {
    _stop: Sender<()>,
}

impl Ticker {
    pub(crate) fn start(engine: Engine) -> Result<Self, ScriptError> {
        let (stop, stopped) = mpsc::channel::<()>();
        thread::Builder::new()
            .name("engine-script-epoch".to_owned())
            .spawn(move || {
                while stopped.recv_timeout(TICK) == Err(RecvTimeoutError::Timeout) {
                    engine.increment_epoch();
                }
            })
            .map_err(|error| ScriptError::HostInit {
                reason: error.to_string(),
            })?;
        Ok(Self { _stop: stop })
    }
}
