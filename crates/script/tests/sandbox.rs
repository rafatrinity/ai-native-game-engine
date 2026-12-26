//! Contrato do sandbox: execução, limites, imports e rollback.

mod support;

use engine_script::{Limits, ScriptError, ScriptHost, ScriptInstance, ABI_IMPORT, ABI_VERSION};
use support::{Guest, CALL_IMPORT, GROW, SPIN, UNREACHABLE, WRITE_THEN_TRAP};

/// Prazo folgado: só o teste de epoch depende de tempo de parede.
fn relaxed() -> Limits {
    Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    }
}

fn host() -> Result<ScriptHost, ScriptError> {
    ScriptHost::new(relaxed())
}

fn load_error(host: &ScriptHost, guest: &Guest) -> Option<ScriptError> {
    host.load(&guest.wasm()).err()
}

/// Instância acumuladora já com estado 7.
fn seeded(host: &ScriptHost) -> Result<ScriptInstance, ScriptError> {
    let mut instance = host.load(&Guest::default().wasm())?;
    instance.call("run", 7)?;
    Ok(instance)
}

#[test]
fn executes_export_and_keeps_state() -> Result<(), ScriptError> {
    let mut instance = seeded(&host()?)?;
    assert_eq!(instance.call("run", 5)?, 12);
    Ok(())
}

#[test]
fn allowlisted_import_is_callable() -> Result<(), ScriptError> {
    let guest = Guest {
        imports: &[ABI_IMPORT],
        run: CALL_IMPORT,
        ..Guest::default()
    };
    assert_eq!(host()?.load(&guest.wasm())?.call("run", 0)?, ABI_VERSION);
    Ok(())
}

#[test]
fn unknown_imports_block_loading() -> Result<(), ScriptError> {
    const CASES: [&[(&str, &str)]; 3] = [
        &[("wasi_snapshot_preview1", "fd_write")],
        &[("engine_v1", "clock_now")],
        &[ABI_IMPORT, ("env", "random")],
    ];
    let host = host()?;
    for imports in CASES {
        let guest = Guest {
            imports,
            ..Guest::default()
        };
        let error = load_error(&host, &guest);
        assert!(
            matches!(error, Some(ScriptError::ForbiddenImport { .. })),
            "{imports:?}: {error:?}"
        );
    }
    Ok(())
}

#[test]
fn initial_memory_above_ceiling_is_rejected() -> Result<(), ScriptError> {
    let host = host()?;
    let at_limit = Guest {
        pages: Some(1024),
        ..Guest::default()
    };
    assert_eq!(load_error(&host, &at_limit), None);
    let above = Guest {
        pages: Some(1025),
        ..Guest::default()
    };
    assert_eq!(
        load_error(&host, &above),
        Some(ScriptError::MemoryLimit {
            limit_bytes: 64 * 1024 * 1024,
            requested_bytes: 1025 * 65536,
        })
    );
    Ok(())
}

#[test]
fn memory_growth_above_ceiling_aborts() -> Result<(), ScriptError> {
    let guest = Guest {
        pages: Some(1),
        run: GROW,
        ..Guest::default()
    };
    let mut instance = host()?.load(&guest.wasm())?;
    let error = instance.call("run", 1024).err();
    assert!(
        matches!(error, Some(ScriptError::MemoryLimit { .. })),
        "{error:?}"
    );
    // A instância segue utilizável e o tamanho anterior foi preservado.
    assert_eq!(instance.call("run", 0)?, 1);
    Ok(())
}

#[test]
fn fuel_exhaustion_aborts() -> Result<(), ScriptError> {
    let guest = Guest {
        run: SPIN,
        ..Guest::default()
    };
    let error = host()?.load(&guest.wasm())?.call("run", 0).err();
    assert_eq!(
        error,
        Some(ScriptError::FuelExhausted { limit: 10_000_000 })
    );
    Ok(())
}

#[test]
fn epoch_deadline_aborts() -> Result<(), ScriptError> {
    let host = ScriptHost::new(Limits {
        fuel_per_call: u64::MAX,
        timeout_ms: 20,
        ..Limits::default()
    })?;
    let guest = Guest {
        run: SPIN,
        ..Guest::default()
    };
    let error = host.load(&guest.wasm())?.call("run", 0).err();
    assert_eq!(error, Some(ScriptError::Deadline { timeout_ms: 20 }));
    Ok(())
}

#[test]
fn failed_reload_keeps_previous_instance_and_state() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = seeded(&host)?;
    let candidates = [
        (
            "script.trap",
            Guest {
                start: Some(UNREACHABLE),
                ..Guest::default()
            }
            .wasm(),
        ),
        (
            "script.fuel_exhausted",
            Guest {
                start: Some(&[0x03, 0x40, 0x0c, 0x00, 0x0b]),
                ..Guest::default()
            }
            .wasm(),
        ),
        (
            "script.memory_limit",
            Guest {
                pages: Some(1025),
                ..Guest::default()
            }
            .wasm(),
        ),
        (
            "script.forbidden_import",
            Guest {
                imports: &[("env", "open")],
                ..Guest::default()
            }
            .wasm(),
        ),
        ("script.invalid_module", b"nao e wasm".to_vec()),
        // Texto WAT não é aceito: somente binário.
        ("script.invalid_module", b"(module)".to_vec()),
    ];
    for (code, wasm) in candidates {
        let error = host.reload(&mut instance, &wasm).err();
        assert_eq!(error.as_ref().map(ScriptError::code), Some(code));
        assert_eq!(instance.call("run", 0)?, 7, "após {code}");
    }
    Ok(())
}

#[test]
fn successful_reload_replaces_instance() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = seeded(&host)?;
    host.reload(&mut instance, &Guest::default().wasm())?;
    assert_eq!(instance.call("run", 0)?, 0);
    Ok(())
}

/// Fixa a fronteira documentada: trap em chamada não desfaz escritas.
#[test]
fn trap_during_call_reports_error_without_undoing_writes() -> Result<(), ScriptError> {
    let guest = Guest {
        run: WRITE_THEN_TRAP,
        ..Guest::default()
    };
    let mut instance = host()?.load(&guest.wasm())?;
    let error = instance.call("run", 3).err();
    assert!(matches!(error, Some(ScriptError::Trap { .. })), "{error:?}");
    // A instância continua utilizável e a escrita anterior ao trap permanece.
    assert_eq!(instance.call("run", 0)?, 3);
    Ok(())
}

#[test]
fn missing_export_is_structured() -> Result<(), ScriptError> {
    let error = seeded(&host()?)?.call("nope", 0).err();
    assert_eq!(
        error,
        Some(ScriptError::MissingExport {
            name: "nope".to_owned()
        })
    );
    Ok(())
}

#[test]
fn limits_outside_contract_are_rejected() {
    let defaults = Limits::default();
    for limits in [
        Limits {
            max_memory_bytes: defaults.max_memory_bytes + 1,
            ..defaults
        },
        Limits {
            fuel_per_call: 0,
            ..defaults
        },
        Limits {
            timeout_ms: 0,
            ..defaults
        },
    ] {
        let error = ScriptHost::new(limits).err();
        assert!(
            matches!(error, Some(ScriptError::InvalidLimits { .. })),
            "{limits:?}: {error:?}"
        );
    }
}
