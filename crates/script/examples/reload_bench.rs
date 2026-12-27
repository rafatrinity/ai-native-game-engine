//! Executa hot-reloads em sequência e imprime uma linha ao fim de cada um.
//!
//! Quem mede o tempo é `bench/measure_reload.py`. Uso: `reload_bench [N]`.

use std::error::Error;
use std::io::{self, Write};

use engine_script::{Limits, ScriptHost};

const FUNCTIONS: usize = 1_000;
/// Operações `i32.const k; i32.add` por função.
const OPERATIONS: usize = 32;

fn unsigned(out: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    unsigned(out, body.len());
    out.extend_from_slice(body);
}

/// Módulo com uma página de memória, toda ela declarada como estado.
fn module() -> Vec<u8> {
    let total = FUNCTIONS + 2;
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0 = (i32)->i32, 1 = ()->i32.
    section(&mut out, 1, &[2, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 0, 1, 0x7f]);

    let mut body = Vec::new();
    unsigned(&mut body, total);
    body.extend_from_slice(&[1, 1]);
    body.resize(body.len() + FUNCTIONS, 0);
    section(&mut out, 3, &body);
    section(&mut out, 5, &[1, 0x00, 1]);

    let mut body = vec![3, 6];
    body.extend_from_slice(b"memory");
    body.extend_from_slice(&[0x02, 0, 16]);
    body.extend_from_slice(b"engine_state_ptr");
    body.extend_from_slice(&[0x00, 0, 16]);
    body.extend_from_slice(b"engine_state_len");
    body.extend_from_slice(&[0x00, 1]);
    section(&mut out, 7, &body);

    let mut body = Vec::new();
    unsigned(&mut body, total);
    // ptr = 0; len = 65 536 (LEB com sinal).
    body.extend_from_slice(&[4, 0, 0x41, 0, 0x0b]);
    body.extend_from_slice(&[6, 0, 0x41, 0x80, 0x80, 0x04, 0x0b]);
    for function in 0..FUNCTIONS {
        let mut code = vec![0, 0x20, 0];
        for operation in 0..OPERATIONS {
            let constant = (function + operation) % 63;
            code.extend_from_slice(&[0x41, constant.to_le_bytes()[0], 0x6a]);
        }
        code.push(0x0b);
        unsigned(&mut body, code.len());
        body.extend_from_slice(&code);
    }
    section(&mut out, 10, &body);
    out
}

fn main() -> Result<(), Box<dyn Error>> {
    let iterations: usize = match std::env::args().nth(1) {
        Some(text) => text.parse()?,
        None => 50,
    };
    let wasm = module();
    let host = ScriptHost::new(Limits::default())?;
    let mut instance = host.load(&wasm)?;

    let mut stdout = io::stdout().lock();
    writeln!(stdout, "ready {} bytes", wasm.len())?;
    stdout.flush()?;
    for _ in 0..iterations {
        host.reload(&mut instance, &wasm)?;
        writeln!(stdout, "reload")?;
        stdout.flush()?;
    }
    Ok(())
}
