//! Prova golden de determinismo dos scripts WASM (residual da #8).
//!
//! Fecha o "prova golden WASM pendente" de
//! `docs/architecture/04-determinism-policy.md`: um guest binário montado
//! aqui (sem dependência nova e sem importar outra crate, pelo isolamento
//! do ADR 0009) executa operações `f64`/inteiras relevantes pelo
//! `ScriptHost` real e os bytes crus do estado declarado são comparados,
//! operação a operação, com o esperado congelado abaixo. Divergência
//! nomeia a operação no formato da política:
//! `op=<nome> status=<DIVERGENT|MISSING> expected=<bytes> actual=<bytes>`
//! (bytes em hex: sem colisão de hash e com diff visível).
//!
//! Semântica fixada pela bateria:
//! - NaN produzido por aritmética sai canonicalizado
//!   (`0x7ff8_0000_0000_0000`), inclusive a partir de NaN com payload;
//! - `-0.0` é preservado nos bytes crus do snapshot onde a IEEE 754
//!   manda; a canonicalização `-0.0 -> +0.0` da política é da
//!   serialização canônica, não do snapshot do guest;
//! - estado acumula entre ticks do binding `engine_v1` e atravessa um
//!   `reload_tick` para código variante com a mesma região de estado.
//!
//! O prazo de epoch é folgado: só o fuel limita, e nenhum valor numérico
//! depende de tempo de parede (exceção documentada da política).

use std::collections::BTreeMap;

use engine_script::{Impulse, Limits, ScriptHost, TickContext};

/// Endereço da região de estado declarada pelo guest.
const STATE_PTR: i32 = 16;
/// Tamanho da região: 8 slots de 8 bytes.
const STATE_LEN: i32 = 64;
/// Bits do NaN canônico da política de determinismo.
const CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;

// Índices de função: 0..4 são os imports `engine_v1`, 4.. são definidos.
const IMPORT_TICK: u8 = 0;
const IMPORT_ENTITY_COUNT: u8 = 1;
const IMPORT_POSITION: u8 = 2;
const IMPORT_APPLY_IMPULSE: u8 = 3;

// Opcodes usados pelo montador (WASM MVP + trunc_sat).
const BLOCK: u8 = 0x02;
const LOOP: u8 = 0x03;
const END: u8 = 0x0b;
const BR: u8 = 0x0c;
const BR_IF: u8 = 0x0d;
const CALL: u8 = 0x10;
const LOCAL_GET: u8 = 0x20;
const LOCAL_SET: u8 = 0x21;
const I64_LOAD: u8 = 0x29;
const F64_LOAD: u8 = 0x2b;
const I32_STORE: u8 = 0x36;
const I64_STORE: u8 = 0x37;
const F64_STORE: u8 = 0x39;
const I32_GE_S: u8 = 0x4e;
const I32_ADD: u8 = 0x6a;
const I64_ADD: u8 = 0x7c;
const I64_MUL: u8 = 0x7e;
const I64_DIV_S: u8 = 0x7f;
const I64_REM_S: u8 = 0x81;
const I64_XOR: u8 = 0x85;
const I64_SHR_U: u8 = 0x88;
const I64_ROTL: u8 = 0x89;
const F32_MUL: u8 = 0x94;
const F64_ABS: u8 = 0x99;
const F64_NEG: u8 = 0x9a;
const F64_CEIL: u8 = 0x9b;
const F64_FLOOR: u8 = 0x9c;
const F64_TRUNC: u8 = 0x9d;
const F64_NEAREST: u8 = 0x9e;
const F64_SQRT: u8 = 0x9f;
const F64_ADD: u8 = 0xa0;
const F64_SUB: u8 = 0xa1;
const F64_MUL: u8 = 0xa2;
const F64_DIV: u8 = 0xa3;
const F64_MIN: u8 = 0xa4;
const F64_MAX: u8 = 0xa5;
const F64_COPYSIGN: u8 = 0xa6;
const F32_DEMOTE_F64: u8 = 0xb6;
const F64_CONVERT_I32_S: u8 = 0xb7;
const F64_CONVERT_I32_U: u8 = 0xb8;
const F64_CONVERT_I64_S: u8 = 0xb9;
const F64_PROMOTE_F32: u8 = 0xbb;
const I64_REINTERPRET_F64: u8 = 0xbd;
/// Prefixo das conversões saturantes; `i64.trunc_sat_f64_s` é o sub-op 6.
const TRUNC_SAT: [u8; 2] = [0xfc, 0x06];

/// Esperado congelado por operação: bytes crus do estado (64 bytes) em
/// hex, exceto `state_ticks_reload`, cujo buffer é o snapshot final
/// seguido, por tick, de `entity: u64 LE` e dos bits LE do vetor de
/// impulso devolvido ao host.
const EXPECTED: &[(&str, &str)] = &[
    (
        "f64_arith_chain",
        concat!(
            "f0a8b83087345640e17a14ae47e1f23f",
            "000000000000f07fa216030000000000",
            "f0a8b83087345640245c37ab11eb3040",
            "343333333333d33f000000000000903c",
        ),
    ),
    (
        "f64_float_funcs",
        concat!(
            "607647f216261540909999999999c9bf",
            "0000000000001440cdccccccccccf43f",
            "cd3b7f669ea0f63f0000000000000000",
            "010000000000e03f0000000000000080",
        ),
    ),
    (
        "f64_nan_canonical",
        concat!(
            "000000000000f87f000000000000f87f",
            "000000000000f87f000000000000f87f",
            "000000000000f87f000000000000f8ff",
            "000000000000f87f000000000000f87f",
        ),
    ),
    (
        "f64_neg_zero",
        concat!(
            "00000000000000800000000000000000",
            "000000000000f0ff0000000000000080",
            "00000000000000000000000000000080",
            "00000000000000800000000000000080",
        ),
    ),
    (
        "conversions_integer_mix",
        concat!(
            "00000000000040c30000e0ffffffef41",
            "000000403333d33f000000a09999f13f",
            "ffffffffffffff7f0000000000000080",
            "30ae1d9f9e67fbf0f0bfe2ba7ce10c59",
        ),
    ),
    (
        "state_ticks_reload",
        concat!(
            "0100000080f8f93f0000000000000000",
            "00000000000000000000000000000000",
            "05000000000000000100000002000000",
            "000000000000fe3f020000c2d1130540",
            "000000000000000053b81e85eb4dc03f",
            "53b81e85eb4db0bf7b14ae47e17a843f",
            "000000000000000015ae47e17a0ed23f",
            "15ae47e17a0ec2bfba490c022b87863f",
            "0000000000000000c3f5285c8fb6dd3f",
            "c3f5285c8fb6cdbffa7e6abc7493883f",
            "000000000000000034333333332ef03f",
            "34333333332ee0bf3ab4c876be9f8a3f",
            "00000000000000000100000080f8f93f",
            "0100000080f8e9bf79e9263108ac8c3f",
        ),
    ),
];

/// Caso de slot: índice e expressão que produz o valor do slot.
type SlotCase = (i32, fn(&mut Emitter));

/// Montador mínimo de bytecode WASM para os corpos das funções.
#[derive(Default)]
struct Emitter {
    code: Vec<u8>,
}

impl Emitter {
    fn op(&mut self, opcode: u8) {
        self.code.push(opcode);
    }

    fn i32_const(&mut self, value: i32) {
        self.code.push(0x41);
        signed_leb(&mut self.code, i64::from(value));
    }

    fn i64_const(&mut self, value: i64) {
        self.code.push(0x42);
        signed_leb(&mut self.code, value);
    }

    fn f32_const(&mut self, value: f32) {
        self.code.push(0x43);
        self.code.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    fn f64_const(&mut self, value: f64) {
        self.f64_bits(value.to_bits());
    }

    fn f64_bits(&mut self, bits: u64) {
        self.code.push(0x44);
        self.code.extend_from_slice(&bits.to_le_bytes());
    }

    fn local_get(&mut self, index: u8) {
        self.code.extend_from_slice(&[LOCAL_GET, index]);
    }

    fn local_set(&mut self, index: u8) {
        self.code.extend_from_slice(&[LOCAL_SET, index]);
    }

    fn call(&mut self, index: u8) {
        self.code.extend_from_slice(&[CALL, index]);
    }

    /// Empilha o endereço do slot de estado (início de um store).
    fn slot_addr(&mut self, slot: i32) {
        self.i32_const(STATE_PTR + slot * 8);
    }

    fn f64_store(&mut self) {
        self.code.extend_from_slice(&[F64_STORE, 3, 0]);
    }

    fn i64_store(&mut self) {
        self.code.extend_from_slice(&[I64_STORE, 3, 0]);
    }

    fn f64_load_slot(&mut self, slot: i32) {
        self.slot_addr(slot);
        self.code.extend_from_slice(&[F64_LOAD, 3, 0]);
    }

    fn i64_load_slot(&mut self, slot: i32) {
        self.slot_addr(slot);
        self.code.extend_from_slice(&[I64_LOAD, 3, 0]);
    }

    /// `for (i = 0; i < arg; i++) { body }`, com `i` no local 5.
    fn loop_arg_times(&mut self, body: impl FnOnce(&mut Self)) {
        self.i32_const(0);
        self.local_set(5);
        self.op(BLOCK);
        self.op(0x40); // tipo void
        self.op(LOOP);
        self.op(0x40);
        self.local_get(5);
        self.local_get(0);
        self.op(I32_GE_S);
        self.op(BR_IF);
        self.op(1);
        body(self);
        self.local_get(5);
        self.i32_const(1);
        self.op(I32_ADD);
        self.local_set(5);
        self.op(BR);
        self.op(0);
        self.op(END);
        self.op(END);
    }
}

fn unsigned_leb(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn signed_leb(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = value.to_le_bytes()[0] & 0x7f;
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
    unsigned_leb(out, text.len());
    out.extend_from_slice(text.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    unsigned_leb(out, body.len());
    out.extend_from_slice(body);
}

/// Locais de toda função `(i32) -> i32`: parâmetro no 0, `f64` em 1..5,
/// `i32` em 5..7, `i64` em 7..9.
const LOCALS: &[u8] = &[3, 4, 0x7c, 2, 0x7f, 2, 0x7e];

/// Cadeia aritmética sequencial em loop (sem FMA: mul/add separados).
fn op_arith() -> Vec<u8> {
    let mut e = Emitter::default();
    // slot1 = ((1.1 + 2.2) * 3.3 - 4.4) / 5.5
    e.slot_addr(1);
    e.f64_const(1.1);
    e.f64_const(2.2);
    e.op(F64_ADD);
    e.f64_const(3.3);
    e.op(F64_MUL);
    e.f64_const(4.4);
    e.op(F64_SUB);
    e.f64_const(5.5);
    e.op(F64_DIV);
    e.f64_store();
    // acc = 0.1; repete: acc = acc * 1.0000001 + 0.1 - acc / 4096
    e.f64_const(0.1);
    e.local_set(1);
    e.loop_arg_times(|e| {
        e.local_get(1);
        e.f64_const(1.000_000_1);
        e.op(F64_MUL);
        e.f64_const(0.1);
        e.op(F64_ADD);
        e.local_get(1);
        e.f64_const(4096.0);
        e.op(F64_DIV);
        e.op(F64_SUB);
        e.local_set(1);
    });
    e.slot_addr(0);
    e.local_get(1);
    e.f64_store();
    // slot2 = 1e308 * 10 (overflow para +inf); slot3 = subnormal.
    e.slot_addr(2);
    e.f64_const(1e308);
    e.f64_const(10.0);
    e.op(F64_MUL);
    e.f64_store();
    e.slot_addr(3);
    e.f64_const(1e-308);
    e.f64_const(1e10);
    e.op(F64_DIV);
    e.f64_store();
    // slot4 = bits de acc; slot5 = acc/3 - acc/7.
    e.slot_addr(4);
    e.local_get(1);
    e.op(I64_REINTERPRET_F64);
    e.i64_store();
    e.slot_addr(5);
    e.local_get(1);
    e.f64_const(3.0);
    e.op(F64_DIV);
    e.local_get(1);
    e.f64_const(7.0);
    e.op(F64_DIV);
    e.op(F64_SUB);
    e.f64_store();
    // slot6 = 0.1 + 0.2; slot7 = (0.1 + 0.2) - 0.3.
    e.slot_addr(6);
    e.f64_const(0.1);
    e.f64_const(0.2);
    e.op(F64_ADD);
    e.f64_store();
    e.slot_addr(7);
    e.f64_const(0.1);
    e.f64_const(0.2);
    e.op(F64_ADD);
    e.f64_const(0.3);
    e.op(F64_SUB);
    e.f64_store();
    e.local_get(0);
    e.code
}

/// sqrt/min/max/arredondamentos/copysign (sem transcendentais).
fn op_float_funcs() -> Vec<u8> {
    let mut e = Emitter::default();
    // slot0 = sqrt(2) + sqrt(3) * sqrt(5)
    e.slot_addr(0);
    e.f64_const(2.0);
    e.op(F64_SQRT);
    e.f64_const(3.0);
    e.op(F64_SQRT);
    e.f64_const(5.0);
    e.op(F64_SQRT);
    e.op(F64_MUL);
    e.op(F64_ADD);
    e.f64_store();
    // slot1 = min(2.7, -2.9) + max(2.7, -2.9)
    e.slot_addr(1);
    e.f64_const(2.7);
    e.f64_const(-2.9);
    e.op(F64_MIN);
    e.f64_const(2.7);
    e.f64_const(-2.9);
    e.op(F64_MAX);
    e.op(F64_ADD);
    e.f64_store();
    // slot2 = ceil(1.1) + floor(-1.1) + trunc(-1.9)
    //         + nearest(2.5) + nearest(3.5)  (empates para o par)
    e.slot_addr(2);
    e.f64_const(1.1);
    e.op(F64_CEIL);
    e.f64_const(-1.1);
    e.op(F64_FLOOR);
    e.op(F64_ADD);
    e.f64_const(-1.9);
    e.op(F64_TRUNC);
    e.op(F64_ADD);
    e.f64_const(2.5);
    e.op(F64_NEAREST);
    e.op(F64_ADD);
    e.f64_const(3.5);
    e.op(F64_NEAREST);
    e.op(F64_ADD);
    e.f64_store();
    // slot3 = copysign(3.1, -1) + abs(-4.7) + neg(0.3)
    e.slot_addr(3);
    e.f64_const(3.1);
    e.f64_const(-1.0);
    e.op(F64_COPYSIGN);
    e.f64_const(-4.7);
    e.op(F64_ABS);
    e.op(F64_ADD);
    e.f64_const(0.3);
    e.op(F64_NEG);
    e.op(F64_ADD);
    e.f64_store();
    // slot4 = bits de sqrt(2)
    e.slot_addr(4);
    e.f64_const(2.0);
    e.op(F64_SQRT);
    e.op(I64_REINTERPRET_F64);
    e.i64_store();
    // slot5 = nearest(0.5) + nearest(1.5) + nearest(-2.5)
    e.slot_addr(5);
    e.f64_const(0.5);
    e.op(F64_NEAREST);
    e.f64_const(1.5);
    e.op(F64_NEAREST);
    e.op(F64_ADD);
    e.f64_const(-2.5);
    e.op(F64_NEAREST);
    e.op(F64_ADD);
    e.f64_store();
    // slot6 = sqrt(0.5) * sqrt(0.5); slot7 = min(-0.0, +0.0) = -0.0
    e.slot_addr(6);
    e.f64_const(0.5);
    e.op(F64_SQRT);
    e.f64_const(0.5);
    e.op(F64_SQRT);
    e.op(F64_MUL);
    e.f64_store();
    e.slot_addr(7);
    e.f64_const(-0.0);
    e.f64_const(0.0);
    e.op(F64_MIN);
    e.f64_store();
    e.local_get(0);
    e.code
}

/// NaN só por aritmética: o resultado deve ser o canônico da política.
fn op_nan() -> Vec<u8> {
    let mut e = Emitter::default();
    let cases: [SlotCase; 8] = [
        // 0.0 / 0.0
        (0, |e| {
            e.f64_const(0.0);
            e.f64_const(0.0);
            e.op(F64_DIV);
        }),
        // inf - inf
        (1, |e| {
            e.f64_const(f64::INFINITY);
            e.f64_const(f64::INFINITY);
            e.op(F64_SUB);
        }),
        // sqrt(-1)
        (2, |e| {
            e.f64_const(-1.0);
            e.op(F64_SQRT);
        }),
        // NaN sinalizante com payload em operação: payload não vaza.
        (3, |e| {
            e.f64_bits(0x7ff0_0000_0000_0001);
            e.f64_const(1.0);
            e.op(F64_ADD);
        }),
        // max(1.0, -NaN com payload)
        (4, |e| {
            e.f64_const(1.0);
            e.f64_bits(0xfff8_0000_0000_1234);
            e.op(F64_MAX);
        }),
        // neg(0.0 / 0.0): sinal invertido, payload continua canônico.
        (5, |e| {
            e.f64_const(0.0);
            e.f64_const(0.0);
            e.op(F64_DIV);
            e.op(F64_NEG);
        }),
        // 0.0 * inf
        (6, |e| {
            e.f64_const(0.0);
            e.f64_const(f64::INFINITY);
            e.op(F64_MUL);
        }),
        // inf / inf
        (7, |e| {
            e.f64_const(f64::INFINITY);
            e.f64_const(f64::INFINITY);
            e.op(F64_DIV);
        }),
    ];
    for (slot, expr) in cases {
        e.slot_addr(slot);
        expr(&mut e);
        e.f64_store();
    }
    e.local_get(0);
    e.code
}

/// Sinais de zero conforme a IEEE 754, crus no snapshot.
fn op_neg_zero() -> Vec<u8> {
    let mut e = Emitter::default();
    let cases: [SlotCase; 8] = [
        // -0 + -0 = -0
        (0, |e| {
            e.f64_const(-0.0);
            e.f64_const(-0.0);
            e.op(F64_ADD);
        }),
        // -0 + +0 = +0
        (1, |e| {
            e.f64_const(-0.0);
            e.f64_const(0.0);
            e.op(F64_ADD);
        }),
        // 1 / -0 = -inf
        (2, |e| {
            e.f64_const(1.0);
            e.f64_const(-0.0);
            e.op(F64_DIV);
        }),
        // -0 * 1 = -0
        (3, |e| {
            e.f64_const(-0.0);
            e.f64_const(1.0);
            e.op(F64_MUL);
        }),
        // -0 * -1 = +0
        (4, |e| {
            e.f64_const(-0.0);
            e.f64_const(-1.0);
            e.op(F64_MUL);
        }),
        // copysign(+0, -1) = -0
        (5, |e| {
            e.f64_const(0.0);
            e.f64_const(-1.0);
            e.op(F64_COPYSIGN);
        }),
        // sqrt(-0) = -0
        (6, |e| {
            e.f64_const(-0.0);
            e.op(F64_SQRT);
        }),
        // -0 - +0 = -0
        (7, |e| {
            e.f64_const(-0.0);
            e.f64_const(0.0);
            e.op(F64_SUB);
        }),
    ];
    for (slot, expr) in cases {
        e.slot_addr(slot);
        expr(&mut e);
        e.f64_store();
    }
    e.local_get(0);
    e.code
}

/// Conversões com arredondamento/saturação e mistura inteira (splitmix).
fn op_convert() -> Vec<u8> {
    let mut e = Emitter::default();
    // slot0 = (f64) -9007199254740993 (arredonda para o par representável)
    e.slot_addr(0);
    e.i64_const(-9_007_199_254_740_993);
    e.op(F64_CONVERT_I64_S);
    e.f64_store();
    // slot1 = (f64) (u32) -1
    e.slot_addr(1);
    e.i32_const(-1);
    e.op(F64_CONVERT_I32_U);
    e.f64_store();
    // slot2 = promote(0.1f32 * 3.0f32)
    e.slot_addr(2);
    e.f32_const(0.1);
    e.f32_const(3.0);
    e.op(F32_MUL);
    e.op(F64_PROMOTE_F32);
    e.f64_store();
    // slot3 = promote(demote(1.1))
    e.slot_addr(3);
    e.f64_const(1.1);
    e.op(F32_DEMOTE_F64);
    e.op(F64_PROMOTE_F32);
    e.f64_store();
    // slot4/5 = trunc_sat(+-1e30) = i64::MAX / i64::MIN
    e.slot_addr(4);
    e.f64_const(1e30);
    e.code.extend_from_slice(&TRUNC_SAT);
    e.i64_store();
    e.slot_addr(5);
    e.f64_const(-1e30);
    e.code.extend_from_slice(&TRUNC_SAT);
    e.i64_store();
    // slot6 = splitmix64 iterado `arg` vezes a partir de constante fixa.
    e.i64_const(0x243f_6a88_85a3_08d3_u64 as i64);
    e.local_set(7);
    e.loop_arg_times(|e| {
        e.local_get(7);
        e.i64_const(0x9e37_79b9_7f4a_7c15_u64 as i64);
        e.op(I64_ADD);
        e.local_set(7);
        for (shift, multiplier) in [
            (30, 0xbf58_476d_1ce4_e5b9_u64),
            (27, 0x94d0_49bb_1331_11eb_u64),
        ] {
            e.local_get(7);
            e.local_get(7);
            e.i64_const(shift);
            e.op(I64_SHR_U);
            e.op(I64_XOR);
            e.i64_const(multiplier as i64);
            e.op(I64_MUL);
            e.local_set(7);
        }
        e.local_get(7);
        e.local_get(7);
        e.i64_const(31);
        e.op(I64_SHR_U);
        e.op(I64_XOR);
        e.local_set(7);
    });
    e.slot_addr(6);
    e.local_get(7);
    e.i64_store();
    // slot7 = rotl(1234567890123456789 / -97, 13) ^ (idem % -97)
    e.slot_addr(7);
    e.i64_const(1_234_567_890_123_456_789);
    e.i64_const(-97);
    e.op(I64_DIV_S);
    e.i64_const(13);
    e.op(I64_ROTL);
    e.i64_const(1_234_567_890_123_456_789);
    e.i64_const(-97);
    e.op(I64_REM_S);
    e.op(I64_XOR);
    e.i64_store();
    e.local_get(0);
    e.code
}

/// Tick do binding: acumula posição no estado e devolve um impulso.
///
/// `step` é a constante que muda no hot-reload (código novo, mesmo layout
/// de estado): slot0 = acc, slot4 = contador de ticks, slot5 = retorno de
/// `apply_impulse` + `entity_count`, slot6 = soma da posição,
/// slot7 = acc * acc.
fn on_tick(step: f64) -> Vec<u8> {
    let mut e = Emitter::default();
    e.f64_load_slot(0);
    e.local_set(1);
    for (axis, local) in [(0, 2), (1, 3), (2, 4)] {
        e.i32_const(0);
        e.i32_const(axis);
        e.call(IMPORT_POSITION);
        e.local_set(local);
    }
    // acc = acc + px * step + py * 0.01 - pz / 1024 (sequencial)
    e.local_get(1);
    e.local_get(2);
    e.f64_const(step);
    e.op(F64_MUL);
    e.op(F64_ADD);
    e.local_get(3);
    e.f64_const(0.01);
    e.op(F64_MUL);
    e.op(F64_ADD);
    e.local_get(4);
    e.f64_const(1024.0);
    e.op(F64_DIV);
    e.op(F64_SUB);
    e.local_set(1);
    e.slot_addr(0);
    e.local_get(1);
    e.f64_store();
    // contador += 1
    e.slot_addr(4);
    e.i64_load_slot(4);
    e.i64_const(1);
    e.op(I64_ADD);
    e.i64_store();
    // apply_impulse(0, acc, -0.5 * acc, tick * 0.001)
    e.i32_const(0);
    e.local_get(1);
    e.local_get(1);
    e.f64_const(-0.5);
    e.op(F64_MUL);
    e.call(IMPORT_TICK);
    e.op(F64_CONVERT_I32_S);
    e.f64_const(0.001);
    e.op(F64_MUL);
    e.call(IMPORT_APPLY_IMPULSE);
    e.local_set(5);
    e.i32_const(STATE_PTR + 40);
    e.local_get(5);
    e.code.extend_from_slice(&[I32_STORE, 2, 0]);
    e.i32_const(STATE_PTR + 44);
    e.call(IMPORT_ENTITY_COUNT);
    e.code.extend_from_slice(&[I32_STORE, 2, 0]);
    e.slot_addr(6);
    e.local_get(2);
    e.local_get(3);
    e.op(F64_ADD);
    e.local_get(4);
    e.op(F64_ADD);
    e.f64_store();
    e.slot_addr(7);
    e.local_get(1);
    e.local_get(1);
    e.op(F64_MUL);
    e.f64_store();
    e.local_get(5);
    e.code
}

/// Getter `() -> i32` de constante (declaração da região de estado).
fn const_getter(value: i32) -> Vec<u8> {
    let mut e = Emitter::default();
    e.i32_const(value);
    e.code
}

/// Módulo completo: imports `engine_v1`, memória, estado e exports.
fn module(step: f64) -> Vec<u8> {
    // (export, índice do tipo, corpo, tem locais de função com parâmetro)
    let functions: Vec<(&str, u8, Vec<u8>, bool)> = vec![
        ("op_arith", 0, op_arith(), true),
        ("op_float_funcs", 0, op_float_funcs(), true),
        ("op_nan", 0, op_nan(), true),
        ("op_neg_zero", 0, op_neg_zero(), true),
        ("op_convert", 0, op_convert(), true),
        ("on_tick", 0, on_tick(step), true),
        ("engine_state_ptr", 1, const_getter(STATE_PTR), false),
        ("engine_state_len", 1, const_getter(STATE_LEN), false),
    ];
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: 0=(i32)->i32, 1=()->i32, 2=(i32,i32)->f64,
    // 3=(i32,f64,f64,f64)->i32.
    section(
        &mut out,
        1,
        &[
            4, 0x60, 1, 0x7f, 1, 0x7f, // 0
            0x60, 0, 1, 0x7f, // 1
            0x60, 2, 0x7f, 0x7f, 1, 0x7c, // 2
            0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7f, // 3
        ],
    );
    let mut body = vec![4];
    for (field, ty) in [
        ("tick", 1),
        ("entity_count", 1),
        ("position", 2),
        ("apply_impulse", 3),
    ] {
        name(&mut body, "engine_v1");
        name(&mut body, field);
        body.extend_from_slice(&[0x00, ty]);
    }
    section(&mut out, 2, &body);
    let mut body = Vec::new();
    unsigned_leb(&mut body, functions.len());
    body.extend(functions.iter().map(|function| function.1));
    section(&mut out, 3, &body);
    section(&mut out, 5, &[1, 0x00, 1]);
    let mut body = Vec::new();
    unsigned_leb(&mut body, functions.len() + 1);
    name(&mut body, "memory");
    body.extend_from_slice(&[0x02, 0]);
    for (index, (export, _, _, _)) in functions.iter().enumerate() {
        name(&mut body, export);
        body.push(0x00);
        unsigned_leb(&mut body, 4 + index);
    }
    section(&mut out, 7, &body);
    let mut body = Vec::new();
    unsigned_leb(&mut body, functions.len());
    for (_, _, code, has_locals) in &functions {
        let locals: &[u8] = if *has_locals { LOCALS } else { &[0] };
        unsigned_leb(&mut body, locals.len() + code.len() + 1);
        body.extend_from_slice(locals);
        body.extend_from_slice(code);
        body.push(END);
    }
    section(&mut out, 10, &body);
    out
}

/// Prazo folgado: só o fuel limita; nada aqui depende de parede.
fn host() -> Result<ScriptHost, String> {
    ScriptHost::new(Limits {
        timeout_ms: 60_000,
        ..Limits::default()
    })
    .map_err(|error| error.to_string())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Executa uma operação isolada numa instância nova e devolve o snapshot.
fn run_op(host: &ScriptHost, op: &str, export: &str, arg: i32) -> Result<Vec<u8>, String> {
    let mut instance = host
        .load(&module(0.1))
        .map_err(|error| format!("op={op} error=load:{error}"))?;
    let returned = instance
        .call(export, arg)
        .map_err(|error| format!("op={op} error=call:{error}"))?;
    if returned != arg {
        return Err(format!(
            "op={op} status=DIVERGENT expected=return:{arg} actual=return:{returned}"
        ));
    }
    instance
        .snapshot()
        .ok_or_else(|| format!("op={op} status=MISSING expected=state actual=none"))
}

/// Ticks com posições fixas, reload no meio, buffer canônico do host.
fn run_ticks(host: &ScriptHost) -> Result<Vec<u8>, String> {
    let op = "state_ticks_reload";
    let mut instance = host
        .load_tick(&module(0.1))
        .map_err(|error| format!("op={op} error=load_tick:{error}"))?;
    // Posições literais por tick (entidade 0 varia; a 1 só conta).
    let ticks: [(u64, [f64; 3]); 5] = [
        (10, [1.5, -2.25, 0.125]),
        (11, [1.75, -2.0, 0.25]),
        (12, [2.0, -1.75, 0.375]),
        (13, [2.25, -1.5, 0.5]),
        (14, [2.5, -1.25, 0.625]),
    ];
    let mut impulses: Vec<Impulse> = Vec::new();
    for (index, (tick, position)) in ticks.iter().enumerate() {
        if index == 3 {
            // Hot-reload: mesmo layout de estado, step novo (0.1 -> 0.25).
            host.reload_tick(&mut instance, &module(0.25))
                .map_err(|error| format!("op={op} error=reload_tick:{error}"))?;
        }
        let accepted = instance
            .run_tick(TickContext {
                tick: *tick,
                positions: vec![*position, [9.0, 9.0, 9.0]],
            })
            .map_err(|error| format!("op={op} error=run_tick:{error}"))?;
        if accepted.len() != 1 {
            return Err(format!(
                "op={op} status=DIVERGENT expected=impulses:1 actual=impulses:{}",
                accepted.len()
            ));
        }
        impulses.extend(accepted);
    }
    let mut buffer = instance
        .snapshot()
        .ok_or_else(|| format!("op={op} status=MISSING expected=state actual=none"))?;
    for impulse in &impulses {
        buffer.extend_from_slice(&(impulse.entity as u64).to_le_bytes());
        for component in impulse.vector {
            buffer.extend_from_slice(&component.to_bits().to_le_bytes());
        }
    }
    Ok(buffer)
}

/// Bateria completa: operação -> bytes crus produzidos.
fn battery() -> Result<BTreeMap<&'static str, Vec<u8>>, String> {
    let host = host()?;
    let mut actual = BTreeMap::new();
    for (op, export, arg) in [
        ("f64_arith_chain", "op_arith", 1000),
        ("f64_float_funcs", "op_float_funcs", 0),
        ("f64_nan_canonical", "op_nan", 0),
        ("f64_neg_zero", "op_neg_zero", 0),
        ("conversions_integer_mix", "op_convert", 64),
    ] {
        actual.insert(op, run_op(&host, op, export, arg)?);
    }
    actual.insert("state_ticks_reload", run_ticks(&host)?);
    Ok(actual)
}

/// Bits `f64` do slot `slot` de um snapshot de 64 bytes.
fn slot_bits(snapshot: &[u8], slot: usize) -> u64 {
    let start = slot * 8;
    let mut bytes = [0_u8; 8];
    if let Some(slice) = snapshot.get(start..start + 8) {
        bytes.copy_from_slice(slice);
    }
    u64::from_le_bytes(bytes)
}

/// Canonicalização da política para a serialização canônica.
fn canonical_bits(value: f64) -> u64 {
    if value.is_nan() {
        CANONICAL_NAN
    } else if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    }
}

#[test]
fn golden_wasm_bytes_match_frozen_expected() -> Result<(), String> {
    let actual = battery()?;
    let mut failures = Vec::new();
    for (op, expected) in EXPECTED {
        match actual.get(op) {
            Some(bytes) if hex(bytes) == *expected => {}
            Some(bytes) => failures.push(format!(
                "op={op} status=DIVERGENT expected={expected} actual={}",
                hex(bytes)
            )),
            None => failures.push(format!(
                "op={op} status=MISSING expected={expected} actual=none"
            )),
        }
    }
    for (op, bytes) in &actual {
        if !EXPECTED.iter().any(|(expected_op, _)| expected_op == op) {
            failures.push(format!(
                "op={op} status=DIVERGENT expected=missing actual={}",
                hex(bytes)
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

#[test]
fn battery_is_repeatable_with_fresh_hosts() -> Result<(), String> {
    assert_eq!(battery()?, battery()?);
    Ok(())
}

/// Asserções de slot: o golden não é uma caixa-preta para NaN e `-0.0`.
#[test]
fn nan_and_neg_zero_slots_are_explicit() -> Result<(), String> {
    let host = host()?;
    let nan = run_op(&host, "f64_nan_canonical", "op_nan", 0)?;
    for slot in [0, 1, 2, 3, 4, 6, 7] {
        assert_eq!(
            slot_bits(&nan, slot),
            CANONICAL_NAN,
            "slot {slot} deveria ser o NaN canônico"
        );
    }
    // neg(NaN canônico): sinal invertido, payload continua o canônico.
    assert_eq!(slot_bits(&nan, 5), CANONICAL_NAN | (1 << 63));

    let zero = run_op(&host, "f64_neg_zero", "op_neg_zero", 0)?;
    let neg_zero = (-0.0_f64).to_bits();
    let pos_zero = 0.0_f64.to_bits();
    for (slot, expected) in [
        (0, neg_zero),
        (1, pos_zero),
        (2, f64::NEG_INFINITY.to_bits()),
        (3, neg_zero),
        (4, pos_zero),
        (5, neg_zero),
        (6, neg_zero),
        (7, neg_zero),
    ] {
        assert_eq!(slot_bits(&zero, slot), expected, "slot {slot}");
    }
    // Na serialização canônica os dois zeros colapsam (política), embora
    // os bytes crus do snapshot acima os distingam.
    assert_eq!(
        canonical_bits(f64::from_bits(slot_bits(&zero, 0))),
        canonical_bits(f64::from_bits(slot_bits(&zero, 1)))
    );
    Ok(())
}
