//! Contrato de `check_tick_export`, `load_tick` e `reload_tick` (#69).

use engine_script::{Limits, ScriptError, ScriptHost, TickContext};

const COUNTER: i32 = 16;

// Tipos: 0=(i32)->i32, 1=()->i32, 2=(i32)->(), 3=(i64)->i32,
// 4=()->(), 5=(i32)->i64.
const TYPES: &[u8] = &[
    6, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 0, 1, 0x7f, 0x60, 1, 0x7f, 0, 0x60, 1, 0x7e, 1, 0x7f, 0x60, 0,
    0, 0x60, 1, 0x7f, 1, 0x7e,
];

#[derive(Clone)]
struct Import {
    module: &'static str,
    name: &'static str,
    descriptor: &'static [u8],
}

#[derive(Clone)]
struct Function {
    type_index: u8,
    code: Vec<u8>,
}

#[derive(Clone)]
struct Export {
    name: &'static str,
    kind: u8,
    index: u32,
}

#[derive(Clone, Default)]
struct Module {
    imports: Vec<Import>,
    functions: Vec<Function>,
    exports: Vec<Export>,
    memory: bool,
    start: Option<u32>,
}

fn unsigned(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn signed(out: &mut Vec<u8>, mut value: i32) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign = byte & 0x40 != 0;
        if (value == 0 && !sign) || (value == -1 && sign) {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn name(out: &mut Vec<u8>, text: &str) {
    unsigned(out, text.len());
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    unsigned(out, body.len());
    out.extend_from_slice(body);
}

impl Module {
    fn wasm(&self) -> Vec<u8> {
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        section(&mut out, 1, TYPES);

        if !self.imports.is_empty() {
            let mut body = Vec::new();
            unsigned(&mut body, self.imports.len());
            for import in &self.imports {
                name(&mut body, import.module);
                name(&mut body, import.name);
                body.extend_from_slice(import.descriptor);
            }
            section(&mut out, 2, &body);
        }

        let mut body = Vec::new();
        unsigned(&mut body, self.functions.len());
        body.extend(self.functions.iter().map(|function| function.type_index));
        section(&mut out, 3, &body);

        if self.memory {
            section(&mut out, 5, &[1, 0x00, 1]);
        }

        let mut body = Vec::new();
        unsigned(&mut body, self.exports.len());
        for export in &self.exports {
            name(&mut body, export.name);
            body.push(export.kind);
            unsigned(&mut body, export.index as usize);
        }
        section(&mut out, 7, &body);

        if let Some(start) = self.start {
            let mut body = Vec::new();
            unsigned(&mut body, start as usize);
            section(&mut out, 8, &body);
        }

        let mut body = Vec::new();
        unsigned(&mut body, self.functions.len());
        for function in &self.functions {
            unsigned(&mut body, function.code.len() + 2);
            body.push(0); // sem variáveis locais
            body.extend_from_slice(&function.code);
            body.push(0x0b);
        }
        section(&mut out, 10, &body);
        out
    }

    fn shift_function_exports(&mut self, by: u32) {
        for export in &mut self.exports {
            if export.kind == 0 {
                export.index += by;
            }
        }
        if let Some(start) = &mut self.start {
            *start += by;
        }
    }

    fn add_function_import(&mut self, module: &'static str, name: &'static str, type_index: u8) {
        self.imports.push(Import {
            module,
            name,
            descriptor: match type_index {
                0 => &[0x00, 0],
                _ => &[0x00, 1],
            },
        });
        self.shift_function_exports(1);
    }
}

fn function(type_index: u8, code: &[u8]) -> Function {
    Function {
        type_index,
        code: code.to_vec(),
    }
}

fn export(name: &'static str, index: u32) -> Export {
    Export {
        name,
        kind: 0,
        index,
    }
}

/// `on_tick(arg) = arg + engine_v1.abi_version()`.
fn abi_tick_module() -> Module {
    let mut module = Module {
        functions: vec![function(0, &[0x10, 0, 0x20, 0, 0x6a])],
        exports: vec![export("on_tick", 0)],
        ..Module::default()
    };
    module.add_function_import("engine_v1", "abi_version", 1);
    module
}

/// Módulo com contador em memória: `on_tick(arg)` soma `arg + bias`.
fn stateful_module(bias: i32, state_len: Option<i32>) -> Module {
    let mut tick = vec![
        0x41, 16, // endereço de destino
        0x41, 16, 0x28, 0x02, 0x00, // mem[16]
        0x20, 0x00, 0x6a, // + arg
        0x41,
    ];
    signed(&mut tick, bias);
    tick.extend_from_slice(&[
        0x6a, // + bias
        0x36, 0x02, 0x00, // mem[16] = ...
        0x41, 16, 0x28, 0x02, 0x00, // mem[16]
    ]);

    let mut functions = vec![
        function(0, &tick),
        function(0, &[0x20, 0, 0x28, 0x02, 0x00]), // peek(addr)
    ];
    let mut exports = vec![export("on_tick", 0), export("run", 0), export("peek", 1)];
    if let Some(len) = state_len {
        let mut ptr = vec![0x41];
        signed(&mut ptr, COUNTER);
        let mut len_code = vec![0x41];
        signed(&mut len_code, len);
        functions.push(function(1, &ptr));
        functions.push(function(1, &len_code));
        exports.push(export("engine_state_ptr", 2));
        exports.push(export("engine_state_len", 3));
    }
    exports.push(Export {
        name: "memory",
        kind: 2,
        index: 0,
    });
    Module {
        functions,
        exports,
        memory: true,
        ..Module::default()
    }
}

fn missing_tick_module() -> Module {
    let mut module = stateful_module(1, Some(8));
    module.exports.retain(|export| export.name != "on_tick");
    module
}

fn wrong_tick_module(type_index: u8, code: &[u8]) -> Module {
    let mut module = stateful_module(1, Some(8));
    module.functions[0] = function(type_index, code);
    module
}

fn host() -> Result<ScriptHost, ScriptError> {
    ScriptHost::new(Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    })
}

fn missing_export() -> ScriptError {
    ScriptError::MissingExport {
        name: "on_tick".to_owned(),
    }
}

#[test]
fn check_tick_export_accepts_exact_signature_only() -> Result<(), ScriptError> {
    let host = host()?;

    let mut valid = host.load(&abi_tick_module().wasm())?;
    valid.check_tick_export()?;
    // Repetir a checagem não executa nem invalida a instância.
    valid.check_tick_export()?;
    assert_eq!(valid.call("on_tick", 41)?, 42);

    let mut missing = host.load(&missing_tick_module().wasm())?;
    assert_eq!(missing.check_tick_export(), Err(missing_export()));
    // O módulo continua carregável/usável pelos outros exports.
    assert_eq!(missing.call("run", 7)?, 8);

    // Assinaturas divergentes: sem parâmetro, sem retorno, i64 nos dois lados.
    for (type_index, code) in [
        (1, &[0x41, 0][..]),
        (2, &[][..]),
        (3, &[0x20, 0, 0xa7][..]), // i32.wrap_i64
        (5, &[0x20, 0, 0xac][..]), // i64.extend_i32_s
    ] {
        let mut instance = host.load(&wrong_tick_module(type_index, code).wasm())?;
        assert_eq!(
            instance.check_tick_export(),
            Err(missing_export()),
            "tipo {type_index}"
        );
    }

    // `on_tick` exportando memória também não é a função exigida.
    let mut memory_export = missing_tick_module();
    memory_export.exports.push(Export {
        name: "on_tick",
        kind: 2,
        index: 0,
    });
    let mut instance = host.load(&memory_export.wasm())?;
    assert_eq!(instance.check_tick_export(), Err(missing_export()));
    Ok(())
}

#[test]
fn load_tick_requires_on_tick_and_valid_abi_imports() -> Result<(), ScriptError> {
    let host = host()?;

    let mut instance = host.load_tick(&abi_tick_module().wasm())?;
    assert_eq!(instance.call("on_tick", 41)?, 42);
    let impulses = instance.run_tick(TickContext {
        tick: 41,
        positions: vec![[0.0, 0.0, 0.0]],
    })?;
    assert!(impulses.is_empty());

    assert_eq!(
        host.load_tick(&missing_tick_module().wasm()).err(),
        Some(missing_export())
    );
    assert_eq!(
        host.load_tick(&wrong_tick_module(1, &[0x41, 0]).wasm())
            .err(),
        Some(missing_export())
    );

    // Import fora da allowlist é recusado mesmo com on_tick válido.
    let mut forbidden = abi_tick_module();
    forbidden.add_function_import("env", "open", 1);
    assert_eq!(
        host.load_tick(&forbidden.wasm()).err(),
        Some(ScriptError::ForbiddenImport {
            module: "env".to_owned(),
            name: "open".to_owned(),
        })
    );

    // ABI com assinatura errada: (i32)->i32 em vez de ()->i32.
    let mut mistyped = stateful_module(1, Some(8));
    mistyped.add_function_import("engine_v1", "abi_version", 0);
    assert_eq!(
        host.load_tick(&mistyped.wasm()).err(),
        Some(ScriptError::ImportMismatch {
            module: "engine_v1".to_owned(),
            name: "abi_version".to_owned(),
        })
    );

    // ABI importada como global, não função, também é mismatch.
    let mut global_abi = stateful_module(1, Some(8));
    global_abi.imports.push(Import {
        module: "engine_v1",
        name: "abi_version",
        descriptor: &[0x03, 0x7f, 0x00],
    });
    assert_eq!(
        host.load_tick(&global_abi.wasm()).err(),
        Some(ScriptError::ImportMismatch {
            module: "engine_v1".to_owned(),
            name: "abi_version".to_owned(),
        })
    );
    Ok(())
}

#[test]
fn reload_tick_replaces_module_and_preserves_declared_state() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = host.load_tick(&stateful_module(1, Some(8)).wasm())?;
    assert_eq!(instance.call("on_tick", 7)?, 8);
    let before = instance.snapshot();
    assert_eq!(before.as_deref(), Some(&[8, 0, 0, 0, 0, 0, 0, 0][..]));

    // Candidato com bias 10 e import de ABI correto: estado entra intacto e
    // o comportamento novo aparece na chamada seguinte.
    let mut candidate = stateful_module(10, Some(8));
    candidate.add_function_import("engine_v1", "abi_version", 1);
    host.reload_tick(&mut instance, &candidate.wasm())?;
    assert_eq!(instance.snapshot(), before);
    assert_eq!(instance.call("peek", COUNTER)?, 8);
    assert_eq!(instance.call("on_tick", 1)?, 19);
    Ok(())
}

#[test]
fn failed_reload_tick_keeps_current_instance_and_state() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = host.load_tick(&stateful_module(1, Some(8)).wasm())?;
    assert_eq!(instance.call("on_tick", 7)?, 8);
    let before = instance.snapshot();

    let mut forbidden = stateful_module(10, Some(8));
    forbidden.add_function_import("env", "open", 1);
    let mut mistyped_abi = stateful_module(10, Some(8));
    mistyped_abi.add_function_import("engine_v1", "abi_version", 0);
    let mut trapping_start = stateful_module(10, Some(8));
    trapping_start.functions.push(function(4, &[0x00]));
    trapping_start.start = Some(4);

    let candidates: Vec<(&str, Module, ScriptError)> = vec![
        ("sem on_tick", missing_tick_module(), missing_export()),
        (
            "on_tick com assinatura errada",
            wrong_tick_module(2, &[]),
            missing_export(),
        ),
        (
            "import proibido",
            forbidden,
            ScriptError::ForbiddenImport {
                module: "env".to_owned(),
                name: "open".to_owned(),
            },
        ),
        (
            "ABI com assinatura errada",
            mistyped_abi,
            ScriptError::ImportMismatch {
                module: "engine_v1".to_owned(),
                name: "abi_version".to_owned(),
            },
        ),
        (
            "estado menor",
            stateful_module(10, Some(4)),
            ScriptError::StateMismatch {
                snapshot_bytes: 8,
                region_bytes: Some(4),
            },
        ),
        (
            "sem região de estado",
            stateful_module(10, None),
            ScriptError::StateMismatch {
                snapshot_bytes: 8,
                region_bytes: None,
            },
        ),
    ];

    for (label, candidate, expected) in candidates {
        assert_eq!(
            host.reload_tick(&mut instance, &candidate.wasm()).err(),
            Some(expected),
            "{label}"
        );
        assert_eq!(instance.snapshot(), before, "{label}");
        assert_eq!(instance.call("peek", COUNTER)?, 8, "{label}");
    }

    // Trap na start do candidato: erro estruturado e instância intacta.
    let error = host
        .reload_tick(&mut instance, &trapping_start.wasm())
        .err();
    assert!(matches!(error, Some(ScriptError::Trap { .. })), "{error:?}");
    assert_eq!(instance.snapshot(), before);
    // Comportamento antigo (bias 1) segue valendo.
    assert_eq!(instance.call("on_tick", 1)?, 10);
    Ok(())
}

#[test]
fn reload_tick_from_stateless_starts_fresh() -> Result<(), ScriptError> {
    let host = host()?;
    let mut instance = host.load_tick(&stateful_module(1, None).wasm())?;
    assert_eq!(instance.call("on_tick", 7)?, 8);
    assert_eq!(instance.snapshot(), None);

    host.reload_tick(&mut instance, &stateful_module(3, Some(8)).wasm())?;
    assert_eq!(instance.call("peek", COUNTER)?, 0);
    assert_eq!(instance.call("on_tick", 2)?, 5);
    Ok(())
}
