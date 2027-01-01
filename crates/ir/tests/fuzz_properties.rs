//! Fuzzing determinístico do parser/validador IR (fatia 3a da issue #72).
//!
//! Sem dependência nova e sem libFuzzer: RNG próprio semeado (splitmix64)
//! muta as fixtures válidas congeladas dos 6 `DocumentKind` e entradas
//! degeneradas. Mesma seed => mesma sequência de entradas, bit a bit, em
//! qualquer plataforma (só aritmética inteira de 64 bits). Roda no CI
//! existente (`rust-checks`/`coverage`) com orçamento fixo de iterações.
//!
//! Propriedades provadas por iteração:
//! - nunca panic, qualquer que seja a entrada;
//! - `Err` sempre traz diagnósticos estruturados (código e mensagem
//!   não-vazios, arquivo presente);
//! - determinismo: a mesma entrada produz o mesmo resultado duas vezes
//!   (valor `Ok` idêntico ou mesma lista de códigos/pointers);
//! - coerência: `Ok` implica `validate_document` sem diagnósticos sobre o
//!   valor aceito.

use engine_ir::{parse_and_validate, parse_document, validate_document, DocumentKind};

const SEEDS: [(DocumentKind, &str, &str); 6] = [
    (
        DocumentKind::Project,
        "project.toml",
        include_str!("../../../schemas/ir/v1/fixtures/valid/project.toml"),
    ),
    (
        DocumentKind::Scene,
        "scenes/main_hall.scene.json",
        include_str!("../../../schemas/ir/v1/fixtures/valid/scene.json"),
    ),
    (
        DocumentKind::Material,
        "materials/hero.material.json",
        include_str!("../../../schemas/ir/v1/fixtures/valid/material.json"),
    ),
    (
        DocumentKind::Physics,
        "physics/hero.physics.json",
        include_str!("../../../schemas/ir/v1/fixtures/valid/physics.json"),
    ),
    (
        DocumentKind::TestCamera,
        "tests/cameras/main.json",
        include_str!("../../../schemas/ir/v1/fixtures/valid/test-camera.json"),
    ),
    (
        DocumentKind::TestScenario,
        "tests/scenarios/main.json",
        include_str!("../../../schemas/ir/v1/fixtures/valid/test-scenario.json"),
    ),
];

/// Iterações por tipo de documento. Fixo de propósito: orçamento de CI
/// previsível, sem flake de tempo; subir é decisão revisada, não automática.
const ITERATIONS_PER_KIND: u64 = 2_000;

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next() % bound as u64) as usize
    }
}

const INJECTIONS: [&str; 12] = [
    "1e999",
    "-1e999",
    "NaN",
    "Infinity",
    "null",
    "true",
    "\"\\u0000\\ud800\"",
    "999999999999999999999999999999",
    "-0.0",
    "[]",
    "{}",
    "\"schema_version\": 99999999999999999999,",
];

/// Uma mutação determinística sobre os bytes da semente. O resultado é
/// sempre UTF-8 válido (perda é substituída), porque a superfície pública
/// recebe `&str`; bytes inválidos são responsabilidade de quem lê o arquivo.
fn mutate(rng: &mut SplitMix64, seed: &str) -> String {
    let mut bytes: Vec<u8> = seed.bytes().collect();
    let rounds = 1 + rng.below(4);
    for _ in 0..rounds {
        if bytes.is_empty() {
            break;
        }
        match rng.below(6) {
            // Truncar em ponto arbitrário.
            0 => bytes.truncate(rng.below(bytes.len() + 1)),
            // Trocar um byte por outro imprimível/estrutural.
            1 => {
                let at = rng.below(bytes.len());
                const POOL: &[u8] = b"{}[]\",:0123456789.eE+-truefalsn \n\t\x00";
                bytes[at] = POOL[rng.below(POOL.len())];
            }
            // Apagar um trecho.
            2 => {
                let start = rng.below(bytes.len());
                let len = 1 + rng.below(32.min(bytes.len() - start));
                bytes.drain(start..start + len);
            }
            // Duplicar um trecho (chaves duplicadas, arrays repetidos).
            3 => {
                let start = rng.below(bytes.len());
                let len = 1 + rng.below(64.min(bytes.len() - start));
                let chunk: Vec<u8> = bytes[start..start + len].to_vec();
                let at = rng.below(bytes.len() + 1);
                for (offset, byte) in chunk.into_iter().enumerate() {
                    bytes.insert(at + offset, byte);
                }
            }
            // Injetar token hostil (número extremo, NaN textual, escape).
            4 => {
                let token = INJECTIONS[rng.below(INJECTIONS.len())];
                let at = rng.below(bytes.len() + 1);
                for (offset, byte) in token.bytes().enumerate() {
                    bytes.insert(at + offset, byte);
                }
            }
            // Aninhamento profundo a partir de um ponto.
            _ => {
                let depth = 1 + rng.below(200);
                let at = rng.below(bytes.len() + 1);
                let nest = "[".repeat(depth) + &"]".repeat(depth);
                for (offset, byte) in nest.bytes().enumerate() {
                    bytes.insert(at + offset, byte);
                }
            }
        }
        // Teto de tamanho: entrada hostil não vira teste de memória.
        bytes.truncate(64 * 1024);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn check(kind: DocumentKind, file: &str, input: &str) {
    // Parse puro: Ok ou diagnóstico estruturado, nunca panic.
    if let Err(diagnostics) = parse_document(kind, file, input) {
        assert!(
            !diagnostics.is_empty(),
            "parse Err sem diagnóstico: {input:?}"
        );
        for d in &diagnostics {
            assert!(!d.code.is_empty() && !d.message.is_empty());
            assert_eq!(d.file.as_deref(), Some(file));
        }
    }

    let first = parse_and_validate(kind, file, input);
    let second = parse_and_validate(kind, file, input);
    assert_eq!(
        first.is_ok(),
        second.is_ok(),
        "determinismo quebrado (Ok/Err divergem) para {input:?}"
    );
    match (&first, &second) {
        (Ok(a), Ok(b)) => {
            assert_eq!(a, b, "determinismo quebrado (Ok) para {input:?}");
            // Coerência: aceito implica validação limpa do valor aceito.
            assert!(
                validate_document(kind, file, a).is_empty(),
                "Ok com diagnóstico de validação para {input:?}"
            );
        }
        (Err(a), Err(b)) => {
            assert!(!a.is_empty(), "Err sem diagnóstico para {input:?}");
            let shape = |ds: &Vec<engine_ir::Diagnostic>| {
                ds.iter()
                    .map(|d| (d.code.clone(), d.json_pointer.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                shape(a),
                shape(b),
                "determinismo quebrado (Err) para {input:?}"
            );
            for d in a {
                assert!(!d.code.is_empty() && !d.message.is_empty());
                assert_eq!(d.file.as_deref(), Some(file));
            }
        }
        _ => {}
    }
}

#[test]
fn mutated_valid_fixtures_never_panic_and_stay_structured() {
    for (index, (kind, file, seed)) in SEEDS.iter().enumerate() {
        // A semente íntegra continua válida: mutação é o que está sob teste.
        assert!(
            parse_and_validate(*kind, file, seed).is_ok(),
            "fixture válida de {file} deixou de passar"
        );
        let mut rng = SplitMix64(0x72F0_0001_u64.wrapping_add(index as u64));
        for _ in 0..ITERATIONS_PER_KIND {
            let input = mutate(&mut rng, seed);
            check(*kind, file, &input);
        }
    }
}

#[test]
fn degenerate_inputs_are_structured_errors() {
    let degenerate = [
        "",
        " ",
        "\n\t\r",
        "\0",
        "\u{feff}",
        "{",
        "[",
        "}",
        "null",
        "[]",
        "{}",
        "\"texto\"",
        "123",
        "schema_version = ",
        "[[[[[[[[[[",
        "\u{1f600}\u{1f600}",
    ];
    for (kind, file, _) in SEEDS {
        for input in degenerate {
            check(kind, file, input);
            assert!(
                parse_and_validate(kind, file, input).is_err(),
                "entrada degenerada aceita em {file}: {input:?}"
            );
        }
    }
}

#[test]
fn harness_itself_is_deterministic() {
    let seed = SEEDS[1].2;
    let run = || {
        let mut rng = SplitMix64(0xDEAD_BEEF);
        (0..50).map(|_| mutate(&mut rng, seed)).collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}
