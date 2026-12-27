//! Região de estado declarada pelo guest e sua cópia para fora do módulo.
//!
//! O guest declara a região exportando `engine_state_ptr: () -> i32`,
//! `engine_state_len: () -> i32` e a memória linear como `memory`. A região é
//! resolvida uma única vez, na carga: copiar ou restaurar o estado depois
//! disso não executa código guest.

use std::ops::Range;

use wasmtime::{Instance, Memory, Store};

use crate::{arm, classify, Guard, Limits, ScriptError};

const MEMORY_EXPORT: &str = "memory";
const PTR_EXPORT: &str = "engine_state_ptr";
const LEN_EXPORT: &str = "engine_state_len";

/// Região já validada contra o tamanho da memória (que nunca diminui).
pub(crate) struct StateRegion {
    memory: Memory,
    range: Range<usize>,
}

impl StateRegion {
    /// Resolve a região declarada; `None` se o módulo não declara estado.
    pub(crate) fn locate(
        store: &mut Store<Guard>,
        instance: &Instance,
        limits: &Limits,
    ) -> Result<Option<Self>, ScriptError> {
        let has_ptr = instance.get_export(&mut *store, PTR_EXPORT).is_some();
        let has_len = instance.get_export(&mut *store, LEN_EXPORT).is_some();
        match (has_ptr, has_len) {
            (false, false) => return Ok(None),
            (true, true) => {}
            _ => return Err(invalid("exporte ptr e len de estado, ou nenhum")),
        }
        let memory = instance
            .get_memory(&mut *store, MEMORY_EXPORT)
            .ok_or_else(|| invalid("estado declarado sem export 'memory'"))?;
        let ptr = getter(store, instance, limits, PTR_EXPORT)?;
        let len = getter(store, instance, limits, LEN_EXPORT)?;

        let size = memory.data_size(&*store);
        let range = usize::try_from(ptr)
            .ok()
            .zip(usize::try_from(len).ok().filter(|len| *len > 0))
            .and_then(|(start, len)| Some(start..start.checked_add(len)?))
            .filter(|range| range.end <= size)
            .ok_or_else(|| invalid("região de estado vazia ou fora da memória"))?;
        Ok(Some(Self { memory, range }))
    }

    pub(crate) fn len(&self) -> usize {
        self.range.len()
    }

    pub(crate) fn read(&self, store: &Store<Guard>) -> Vec<u8> {
        self.memory.data(store)[self.range.clone()].to_vec()
    }

    /// `state` deve ter exatamente [`StateRegion::len`] bytes.
    pub(crate) fn write(&self, store: &mut Store<Guard>, state: &[u8]) {
        self.memory.data_mut(store)[self.range.clone()].copy_from_slice(state);
    }
}

/// Executa um dos exports de declaração sob fuel e prazo próprios.
fn getter(
    store: &mut Store<Guard>,
    instance: &Instance,
    limits: &Limits,
    name: &str,
) -> Result<i32, ScriptError> {
    let function = instance
        .get_typed_func::<(), i32>(&mut *store, name)
        .map_err(|_| invalid("exports de estado devem ser funções () -> i32"))?;
    arm(store, limits)?;
    function
        .call(&mut *store, ())
        .map_err(|error| classify(store, limits, &error, |reason| ScriptError::Trap { reason }))
}

fn invalid(reason: &str) -> ScriptError {
    ScriptError::InvalidState {
        reason: reason.to_owned(),
    }
}
