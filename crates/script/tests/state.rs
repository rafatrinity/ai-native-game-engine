//! Contrato de estado no hot-reload e limites endurecidos.

mod state_support;

use engine_script::{Limits, ScriptError, ScriptHost, ScriptInstance, MAX_TABLE_ELEMENTS};
use state_support::{Getter, Module, COUNTER};

/// Prazo folgado: nada aqui depende de tempo de parede.
fn host() -> Result<ScriptHost, ScriptError> {
    ScriptHost::new(Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    })
}

/// Instância com o acumulador em 7.
fn seeded(host: &ScriptHost) -> Result<ScriptInstance, ScriptError> {
    let mut instance = host.load(&Module::default().wasm())?;
    instance.call("run", 7)?;
    Ok(instance)
}

fn stateless() -> Module {
    Module {
        ptr: Getter::Missing,
        len: Getter::Missing,
        ..Module::default()
    }
}

#[test]
fn reload_preserves_declared_region_only() -> Result<(), ScriptError> {
    let host = host()?;
    let old = Module {
        data: Some((64, 1)),
        ..Module::default()
    };
    let new = Module {
        data: Some((64, 2)),
        ..Module::default()
    };
    let mut instance = host.load(&old.wasm())?;
    instance.call("run", 7)?;
    host.reload(&mut instance, &new.wasm())?;
    assert_eq!(instance.call("run", 0)?, 7);
    // Fora da região valem os dados do módulo novo.
    assert_eq!(instance.call("peek", 64)?, 2);
    Ok(())
}

#[test]
fn restored_state_overrides_initial_data_and_may_move() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = seeded(&host)?;
    let moved = Module {
        ptr: Getter::Const(128),
        data: Some((128, 99)),
        ..Module::default()
    };
    host.reload(&mut instance, &moved.wasm())?;
    assert_eq!(instance.call("peek", 128)?, 7);
    assert_eq!(instance.call("peek", COUNTER)?, 0);
    Ok(())
}

#[test]
fn failed_reload_keeps_instance_and_state() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = seeded(&host)?;
    let before = instance.snapshot();
    let candidates = [
        (
            "script.trap",
            Module {
                trapping_start: true,
                ..Module::default()
            },
        ),
        (
            "script.trap",
            Module {
                len: Getter::Trap,
                ..Module::default()
            },
        ),
        ("script.state_mismatch", stateless()),
        (
            "script.state_mismatch",
            Module {
                len: Getter::Const(4),
                ..Module::default()
            },
        ),
        (
            "script.invalid_state",
            Module {
                len: Getter::Missing,
                ..Module::default()
            },
        ),
        (
            "script.invalid_state",
            Module {
                ptr: Getter::WrongType,
                ..Module::default()
            },
        ),
        (
            "script.invalid_state",
            Module {
                export_memory: false,
                ..Module::default()
            },
        ),
        (
            "script.invalid_state",
            Module {
                len: Getter::Const(0),
                ..Module::default()
            },
        ),
        (
            "script.invalid_state",
            Module {
                ptr: Getter::Const(-1),
                ..Module::default()
            },
        ),
        (
            "script.invalid_state",
            Module {
                ptr: Getter::Const(65_532),
                ..Module::default()
            },
        ),
    ];
    for (code, candidate) in candidates {
        let error = host.reload(&mut instance, &candidate.wasm()).err();
        assert_eq!(error.as_ref().map(ScriptError::code), Some(code));
        assert_eq!(instance.snapshot(), before, "após {code}");
        assert_eq!(instance.call("run", 0)?, 7, "após {code}");
    }
    Ok(())
}

#[test]
fn stateless_instance_reloads_into_fresh_state() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = host.load(&stateless().wasm())?;
    instance.call("run", 7)?;
    assert_eq!(instance.snapshot(), None);
    host.reload(&mut instance, &Module::default().wasm())?;
    assert_eq!(instance.call("run", 0)?, 0);
    Ok(())
}

#[test]
fn snapshot_can_be_restored() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = seeded(&host)?;
    let saved = instance.snapshot().unwrap_or_default();
    assert_eq!(saved, [7, 0, 0, 0, 0, 0, 0, 0]);
    instance.call("run", 4)?;
    instance.restore(&saved)?;
    assert_eq!(instance.call("run", 0)?, 7);
    Ok(())
}

#[test]
fn incompatible_restore_writes_nothing() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = seeded(&host)?;
    let error = instance.restore(&[0; 4]).err();
    assert_eq!(
        error,
        Some(ScriptError::StateMismatch {
            snapshot_bytes: 4,
            region_bytes: Some(8),
        })
    );
    assert_eq!(instance.call("run", 0)?, 7);

    let error = host.load(&stateless().wasm())?.restore(&[0; 4]).err();
    assert_eq!(
        error,
        Some(ScriptError::StateMismatch {
            snapshot_bytes: 4,
            region_bytes: None,
        })
    );
    Ok(())
}

#[test]
fn mistyped_allowlisted_import_is_rejected() -> Result<(), ScriptError> {
    let module = Module {
        mistyped_import: true,
        ..Module::default()
    };
    assert_eq!(
        host()?.load(&module.wasm()).err(),
        Some(ScriptError::ImportMismatch {
            module: "engine_v1".to_owned(),
            name: "abi_version".to_owned(),
        })
    );
    Ok(())
}

#[test]
fn table_above_ceiling_is_rejected() -> Result<(), ScriptError> {
    let host = host()?;
    let limit = u32::try_from(MAX_TABLE_ELEMENTS).unwrap_or(u32::MAX);
    let at_limit = Module {
        table: Some(limit),
        ..Module::default()
    };
    assert_eq!(host.load(&at_limit.wasm()).err(), None);
    let above = Module {
        table: Some(limit + 1),
        ..Module::default()
    };
    assert_eq!(
        host.load(&above.wasm()).err(),
        Some(ScriptError::TableLimit {
            limit: MAX_TABLE_ELEMENTS,
            requested: MAX_TABLE_ELEMENTS + 1,
        })
    );
    Ok(())
}

#[test]
fn zero_memory_limit_is_rejected() {
    let error = ScriptHost::new(Limits {
        max_memory_bytes: 0,
        ..Limits::default()
    })
    .err();
    assert!(
        matches!(error, Some(ScriptError::InvalidLimits { .. })),
        "{error:?}"
    );
}
