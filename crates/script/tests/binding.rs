//! Binding scene/runtime: leitura de posição, impulso limitado, rollback.

use engine_script::{Limits, ScriptError, ScriptHost, TickContext};

fn leb(out: &mut Vec<u8>, mut value: u32) {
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

fn name(out: &mut Vec<u8>, text: &str) {
    leb(out, u32::try_from(text.len()).unwrap_or(0));
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    leb(out, u32::try_from(body.len()).unwrap_or(0));
    out.extend_from_slice(body);
}

/// Guest: importa position/apply_impulse, exporta on_tick(i32)->i32 que
/// aplica impulso (position(0,0), 0, 0) na entidade 0 e devolve o status;
/// com argumento != 0, aplica e depois `unreachable`.
fn guest() -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0=(i32,i32)->f64 1=(i32,f64,f64,f64)->i32 2=(i32)->i32
    section(
        &mut out,
        1,
        &[
            3, 0x60, 2, 0x7f, 0x7f, 1, 0x7c, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, 0x60, 1,
            0x7f, 1, 0x7f,
        ],
    );
    let mut body = vec![2];
    name(&mut body, "engine_v1");
    name(&mut body, "position");
    body.extend_from_slice(&[0x00, 0]);
    name(&mut body, "engine_v1");
    name(&mut body, "apply_impulse");
    body.extend_from_slice(&[0x00, 1]);
    section(&mut out, 2, &body);
    section(&mut out, 3, &[1, 2]);
    let mut body = vec![1];
    name(&mut body, "on_tick");
    body.extend_from_slice(&[0x00, 2]);
    section(&mut out, 7, &body);
    // i32.const 0; i32.const 0; i32.const 0; call position;
    // f64.const 0; f64.const 0; call apply_impulse;
    // local.get 0; if; unreachable; end
    let mut code = vec![0x41, 0, 0x41, 0, 0x41, 0, 0x10, 0, 0x44];
    code.extend_from_slice(&0f64.to_le_bytes());
    code.push(0x44);
    code.extend_from_slice(&0f64.to_le_bytes());
    code.extend_from_slice(&[0x10, 1, 0x20, 0, 0x04, 0x40, 0x00, 0x0b]);
    let mut body = vec![1];
    leb(&mut body, u32::try_from(code.len() + 2).unwrap_or(0));
    body.push(0);
    body.extend_from_slice(&code);
    body.push(0x0b);
    section(&mut out, 10, &body);
    out
}

fn context(tick: u64, x: f64) -> TickContext {
    TickContext {
        tick,
        positions: vec![[x, 0.0, 0.0]],
    }
}

#[test]
fn impulse_uses_position_and_is_deterministic() -> Result<(), ScriptError> {
    let host = ScriptHost::new(Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    })?;
    let mut a = host.load(&guest())?;
    let mut b = host.load(&guest())?;
    let first = a.run_tick(context(0, 3.0))?;
    let second = b.run_tick(context(0, 3.0))?;
    assert_eq!(first, second);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].entity, 0);
    assert_eq!(first[0].vector, [3.0, 0.0, 0.0]);
    Ok(())
}

#[test]
fn impulse_magnitude_is_clamped() -> Result<(), ScriptError> {
    let host = ScriptHost::new(Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    })?;
    let mut instance = host.load(&guest())?;
    let impulses = instance.run_tick(context(0, 5000.0))?;
    assert_eq!(impulses[0].vector, [1000.0, 0.0, 0.0]);
    Ok(())
}

#[test]
fn trap_discards_impulses() -> Result<(), ScriptError> {
    let host = ScriptHost::new(Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    })?;
    let mut instance = host.load(&guest())?;
    // tick != 0 vira argumento != 0: aplica impulso e aborta.
    assert!(instance.run_tick(context(9, 3.0)).is_err());
    // Instância segue utilizável e sem resíduo do tick abortado.
    let impulses = instance.run_tick(context(0, 3.0))?;
    assert_eq!(impulses.len(), 1);
    Ok(())
}
