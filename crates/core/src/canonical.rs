//! Canonicalização numérica única para hashes semânticos (issue #68).
//!
//! Política: hash **semântico** (estado físico, revisão de cena, snapshot,
//! rotação no `state_hash` do MCP) canonicaliza floats — `-0.0` e `+0.0`
//! são o mesmo valor, e qualquer NaN (qualquer payload/sinal) colapsa no
//! quiet NaN canônico. Hash de **bytes** (ex.: `ir_hash` sobre arquivos)
//! não canonicaliza: bytes diferentes são snapshots diferentes.

/// Bits do quiet NaN canônico usado em hashes semânticos.
pub const CANONICAL_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// Bits estáveis de um `f64` para hash semântico: NaN vira
/// [`CANONICAL_NAN_BITS`], qualquer zero vira `0`, o resto é `to_bits()`
/// (infinitos preservam sinal).
#[must_use]
pub fn canonical_f64_bits(value: f64) -> u64 {
    if value.is_nan() {
        CANONICAL_NAN_BITS
    } else if value == 0.0 {
        0
    } else {
        value.to_bits()
    }
}

/// Valor canônico equivalente: `-0.0` vira `+0.0`, NaN vira o quiet NaN
/// canônico, o resto é o próprio valor.
#[must_use]
pub fn canonical_f64(value: f64) -> f64 {
    f64::from_bits(canonical_f64_bits(value))
}

/// Bits canônicos em big-endian, prontos para alimentar um hash.
#[must_use]
pub fn canonical_f64_be_bytes(value: f64) -> [u8; 8] {
    canonical_f64_bits(value).to_be_bytes()
}

/// Acrescenta os bits canônicos big-endian de `value` a `out`.
pub fn write_canonical_f64_be(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&canonical_f64_be_bytes(value));
}

#[cfg(test)]
mod tests {
    use super::{
        canonical_f64, canonical_f64_be_bytes, canonical_f64_bits, write_canonical_f64_be,
        CANONICAL_NAN_BITS,
    };

    #[test]
    fn negative_and_positive_zero_collapse() {
        assert_eq!(canonical_f64_bits(-0.0), 0);
        assert_eq!(canonical_f64_bits(0.0), 0);
        assert_eq!(canonical_f64(-0.0).to_bits(), 0.0f64.to_bits());
        assert_eq!(canonical_f64_be_bytes(-0.0), canonical_f64_be_bytes(0.0));
    }

    #[test]
    fn nan_payloads_and_sign_collapse() {
        for bits in [
            0x7ff8_0000_0000_0001,
            0x7ff0_0000_0000_0001,
            0xfff8_1234_5678_9abc,
            CANONICAL_NAN_BITS,
        ] {
            assert_eq!(canonical_f64_bits(f64::from_bits(bits)), CANONICAL_NAN_BITS);
        }
        assert!(canonical_f64(f64::NAN).is_nan());
        assert_eq!(canonical_f64(f64::NAN).to_bits(), CANONICAL_NAN_BITS);
    }

    #[test]
    fn finite_and_infinite_values_preserve_bits() {
        for value in [
            1.5,
            -2.25,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
        ] {
            assert_eq!(canonical_f64_bits(value), value.to_bits());
            assert_eq!(canonical_f64(value).to_bits(), value.to_bits());
        }
        assert_ne!(
            canonical_f64_bits(f64::INFINITY),
            canonical_f64_bits(f64::NEG_INFINITY)
        );
    }

    #[test]
    fn write_appends_big_endian_canonical_bits() {
        let mut out = vec![0xAA];
        write_canonical_f64_be(&mut out, -0.0);
        write_canonical_f64_be(&mut out, 1.0);
        assert_eq!(out.len(), 17);
        assert_eq!(&out[1..9], &[0u8; 8]);
        assert_eq!(&out[9..], &1.0f64.to_bits().to_be_bytes());
    }
}
