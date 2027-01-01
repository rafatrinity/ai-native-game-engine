//! Fuzzing determinístico do transporte JSON-RPC e do `scene_patch`
//! (fatia 3b da issue #72; critérios registrados na issue antes do PR).
//!
//! Mesmo harness da fatia 3a (`crates/ir/tests/fuzz_properties.rs`): RNG
//! próprio semeado (splitmix64, só aritmética inteira de 64 bits, sem
//! dependência nova) muta sementes válidas — truncar, trocar byte,
//! apagar/duplicar trecho, injetar token hostil, aninhamento profundo.
//! Mesma seed => mesma sequência de entradas em qualquer plataforma.
//! Roda no CI existente com orçamento fixo de iterações.
//!
//! Propriedades provadas:
//! - JSON-RPC (`serve_stdio`, bytes crus incl. UTF-8 inválido): nunca
//!   panic/travamento; toda linha de saída é envelope JSON-RPC 2.0 com
//!   `result` xor `error` (código inteiro, mensagem não-vazia); respostas
//!   nunca excedem as linhas de entrada; o servidor segue respondendo
//!   depois do lote hostil; mesmo lote => mesmas respostas.
//! - `scene_patch` (`dispatch_tool` sobre fixture descartável, reset por
//!   execução): nunca panic; `Err` sempre erro estruturado e cena em
//!   disco byte a byte intacta (tudo-ou-nada); `Ok` implica
//!   `applied=true`, revisão avançou exatamente 1 e o projeto resultante
//!   valida limpo; mesma entrada sobre o mesmo estado inicial => mesmo
//!   desfecho e mesmos bytes finais.
//!
//! Segurança do harness: no `scene_patch`, `project_path` é forçado para
//! a fixture descartável e a chave de idempotência é única por execução
//! (fora do fuzz, para o cache de idempotência não mascarar reaplicação
//! no teste de determinismo); `timeout_ms` mutado é removido (deadline
//! de parede não é propriedade determinística). No transporte, o
//! `tools/call` mutado só referencia caminho relativo inexistente.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_mcp::{dispatch_tool, serve_stdio};
use serde_json::{json, Value};

static NONCE: AtomicU64 = AtomicU64::new(0);

/// Orçamentos fixos de propósito: previsíveis no CI, sem flake de tempo;
/// subir é decisão revisada, não automática.
const RPC_ITERATIONS: u64 = 2_000;
const PATCH_ITERATIONS: u64 = 600;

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
    "\"contract_version\": 99999999999999999999,",
];

/// Uma mutação determinística sobre os bytes da semente. Diferente da
/// fatia 3a, o resultado pode ser UTF-8 inválido: o transporte recebe
/// bytes crus e precisa responder erro de parse, não quebrar.
fn mutate(rng: &mut SplitMix64, seed: &[u8]) -> Vec<u8> {
    let mut bytes: Vec<u8> = seed.to_vec();
    let rounds = 1 + rng.below(4);
    for _ in 0..rounds {
        if bytes.is_empty() {
            break;
        }
        match rng.below(6) {
            // Truncar em ponto arbitrário.
            0 => bytes.truncate(rng.below(bytes.len() + 1)),
            // Trocar um byte por outro estrutural/hostil (incl. UTF-8
            // inválido e quebra de linha embutida).
            1 => {
                let at = rng.below(bytes.len());
                const POOL: &[u8] = b"{}[]\",:0123456789.eE+-truefalsn \n\t\x00\xff\xfe\xc3";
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
        // Teto de tamanho: entrada hostil não vira teste de memória. A
        // linha acima do teto do transporte tem teste próprio.
        bytes.truncate(8 * 1024);
    }
    bytes
}

// ---------------------------------------------------------------- JSON-RPC

const RPC_SEEDS: [&str; 6] = [
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    r#"{"jsonrpc":"2.0","id":"abc","method":"tools/list"}"#,
    r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ferramenta_que_nao_existe","arguments":{}}}"#,
    r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"scene_patch","arguments":{"contract_version":1,"project_path":"zz-fuzz-nope/zz-nope","scene_id":"main_hall","base_ir_hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000","expected_revision":0,"idempotency_key":"fuzz-rpc","operations":[{"op":"remove_entity","entity_id":"hero"}]}}}"#,
    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    r#"{"jsonrpc":"2.0","id":null,"method":"metodo/que/nao/existe","params":[1,2,3]}"#,
];

fn check_envelope(response: &Value) {
    assert_eq!(
        response["jsonrpc"], "2.0",
        "envelope sem jsonrpc: {response}"
    );
    let has_result = response.get("result").is_some();
    let has_error = response.get("error").is_some();
    assert!(
        has_result ^ has_error,
        "result xor error violado: {response}"
    );
    if has_error {
        let error = &response["error"];
        assert!(error["code"].is_i64(), "código não-inteiro: {response}");
        assert!(
            error["message"].as_str().is_some_and(|m| !m.is_empty()),
            "mensagem vazia: {response}"
        );
    }
}

fn serve(input: &[u8]) -> Vec<Value> {
    let mut output: Vec<u8> = Vec::new();
    let result = serve_stdio(Cursor::new(input.to_vec()), &mut output);
    assert!(result.is_ok(), "serve_stdio falhou: {result:?}");
    String::from_utf8_lossy(&output)
        .lines()
        .map(|line| {
            let parsed: Result<Value, _> = serde_json::from_str(line);
            assert!(parsed.is_ok(), "saída não é JSON: {line:?}");
            parsed.unwrap_or(Value::Null)
        })
        .collect()
}

#[test]
fn mutated_rpc_lines_never_break_the_transport() {
    // Sementes íntegras respondem como esperado antes de mutar.
    let seed_input = RPC_SEEDS.join("\n") + "\n";
    let seed_responses = serve(seed_input.as_bytes());
    assert_eq!(
        seed_responses.len(),
        RPC_SEEDS.len() - 1,
        "notificação não responde"
    );
    for response in &seed_responses {
        check_envelope(response);
    }

    let mut rng = SplitMix64(0x72F0_1001);
    let mut lines: Vec<Vec<u8>> = Vec::new();
    for index in 0..RPC_ITERATIONS {
        let seed = RPC_SEEDS[(index as usize) % RPC_SEEDS.len()];
        lines.push(mutate(&mut rng, seed.as_bytes()));
    }
    // Lotes de 100 linhas hostis + uma linha válida no fim: prova que o
    // servidor continua vivo e respondendo depois do lote.
    for batch in lines.chunks(100) {
        let mut input: Vec<u8> = Vec::new();
        for line in batch {
            input.extend_from_slice(line);
            input.push(b'\n');
        }
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":999999,\"method\":\"tools/list\"}\n");
        let input_lines = input.iter().filter(|b| **b == b'\n').count();

        let first = serve(&input);
        let second = serve(&input);
        assert_eq!(first, second, "determinismo quebrado no transporte");
        assert!(
            first.len() <= input_lines,
            "mais respostas que linhas de entrada"
        );
        for response in &first {
            check_envelope(response);
        }
        let last = first.last().cloned().unwrap_or(Value::Null);
        assert_eq!(last["id"], 999999, "servidor não respondeu após o lote");
        assert!(
            last.get("result").is_some(),
            "tools/list final falhou: {last}"
        );
    }
}

#[test]
fn degenerate_rpc_lines_are_structured_errors() {
    // UTF-8 inválido, JSON quebrado, não-objeto, vazio: erro estruturado
    // ou silêncio (linha vazia), nunca quebra; a linha válida seguinte
    // sempre responde.
    let degenerate: Vec<&[u8]> = vec![
        b"\xff\xfe\xfd",
        b"{",
        b"[1,2",
        b"null",
        b"[]",
        b"123",
        b"\"texto\"",
        b"{}",
        b"",
        b"   ",
        b"\x00\x00",
        b"{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"tools/list\"}",
        b"{\"jsonrpc\":\"2.0\",\"id\":2}",
        b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":42}",
        b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":42}}",
        b"{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"scene_patch\",\"arguments\":[]}}",
    ];
    let mut input: Vec<u8> = Vec::new();
    for line in &degenerate {
        input.extend_from_slice(line);
        input.push(b'\n');
    }
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":777,\"method\":\"tools/list\"}\n");
    let responses = serve(&input);
    for response in &responses {
        check_envelope(response);
    }
    let last = responses.last().cloned().unwrap_or(Value::Null);
    assert_eq!(last["id"], 777);
    assert!(last.get("result").is_some());
    // UTF-8 inválido é parse error -32700, não silêncio.
    assert_eq!(responses[0]["error"]["code"], -32700, "{:?}", responses[0]);
}

#[test]
fn oversized_rpc_line_is_rejected_and_server_continues() {
    let mut input = vec![b'a'; 1024 * 1024 + 64];
    input.push(b'\n');
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":888,\"method\":\"tools/list\"}\n");
    let responses = serve(&input);
    assert_eq!(responses.len(), 2);
    check_envelope(&responses[0]);
    assert_eq!(responses[0]["error"]["code"], -32600);
    assert_eq!(
        responses[0]["error"]["data"]["code"],
        "INTERNAL_REQUEST_TOO_LARGE"
    );
    assert_eq!(responses[1]["id"], 888);
    assert!(responses[1].get("result").is_some());
}

// -------------------------------------------------------------- scene_patch

const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","components":[],"extensions":{"test:tag":1}}],"extensions":{"test:keep":true}}"#;

/// Fixture descartável sob o cwd do teste: `project_path` deve ser
/// relativo ao workspace do servidor (mesma postura dos testes unitários).
struct Fixture {
    dir: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new() -> Self {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = format!(".mcp-fuzz-test-{}-{nonce}", std::process::id());
        let fixture = Self { dir };
        assert!(fs::create_dir_all(fixture.scenes()).is_ok());
        assert!(fs::write(PathBuf::from(&fixture.dir).join("project.toml"), MANIFEST).is_ok());
        fixture.reset();
        fixture
    }

    fn scenes(&self) -> PathBuf {
        PathBuf::from(&self.dir).join("scenes")
    }

    fn scene_path(&self) -> PathBuf {
        self.scenes().join("main.scene.json")
    }

    fn state_path(&self) -> PathBuf {
        PathBuf::from(&self.dir).join(".engine-state.json")
    }

    /// Estado inicial idêntico para cada execução: cena original, sem
    /// arquivo de revisão lateral.
    fn reset(&self) {
        assert!(fs::write(self.scene_path(), SCENE).is_ok());
        let _ = fs::remove_file(self.state_path());
    }

    fn scene_bytes(&self) -> Vec<u8> {
        fs::read(self.scene_path()).unwrap_or_default()
    }

    fn validate(&self) -> Value {
        dispatch_tool(
            "project_validate",
            json!({"contract_version": 1, "project_path": self.dir}),
        )
        .unwrap_or(Value::Null)
    }

    fn base_hash(&self) -> String {
        self.validate()["ir_hash"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

/// Executa um `scene_patch` mutado sobre a fixture resetada e devolve
/// (desfecho comparável, bytes finais da cena). As propriedades de
/// tudo-ou-nada/validação são provadas aqui dentro.
fn run_patch(fixture: &Fixture, mut request: Value) -> (Value, Vec<u8>) {
    fixture.reset();
    if let Some(object) = request.as_object_mut() {
        // Fora do fuzz por desenho (ver cabeçalho): destino da escrita,
        // chave de idempotência e deadline de parede.
        object.insert("project_path".to_owned(), json!(fixture.dir));
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        object.insert(
            "idempotency_key".to_owned(),
            json!(format!("fuzz-patch-{}-{nonce}", std::process::id())),
        );
        object.remove("timeout_ms");
    }
    let outcome = dispatch_tool("scene_patch", request);
    let scene_bytes = fixture.scene_bytes();
    match outcome {
        Ok(response) => {
            assert_eq!(response["applied"], true, "{response}");
            assert_eq!(response["new_revision"], 1, "{response}");
            let validation = fixture.validate();
            assert_eq!(
                validation["valid"], true,
                "Ok mas projeto inválido: {validation}"
            );
            assert_eq!(validation["revision"], 1, "{validation}");
            (json!({"ok": response}), scene_bytes)
        }
        Err(error) => {
            assert!(
                error["code"].as_str().is_some_and(|c| !c.is_empty()),
                "erro sem código: {error}"
            );
            assert!(
                error["message"].as_str().is_some_and(|m| !m.is_empty()),
                "erro sem mensagem: {error}"
            );
            assert_eq!(
                scene_bytes,
                SCENE.as_bytes(),
                "Err mas a cena em disco mudou (tudo-ou-nada violado): {error}"
            );
            assert!(
                !fixture.state_path().exists(),
                "Err mas o estado lateral foi gravado: {error}"
            );
            (json!({"err": error}), scene_bytes)
        }
    }
}

fn check_patch_determinism(fixture: &Fixture, request: Value) {
    let (first, first_bytes) = run_patch(fixture, request.clone());
    let (second, second_bytes) = run_patch(fixture, request);
    assert_eq!(first, second, "determinismo quebrado no scene_patch");
    assert_eq!(first_bytes, second_bytes, "bytes finais divergem");
}

#[test]
fn mutated_scene_patch_envelope_is_atomic_and_structured() {
    let fixture = Fixture::new();
    let template = json!({
        "contract_version": 1,
        "project_path": fixture.dir,
        "scene_id": "main_hall",
        "base_ir_hash": fixture.base_hash(),
        "expected_revision": 0,
        "idempotency_key": "fuzz-envelope",
        "operations": [
            {"op": "set_transform", "entity_id": "hero",
             "transform": {"position": [1.0, 0.0, 0.0]}}
        ]
    });
    // A semente íntegra aplica: mutação é o que está sob teste.
    let (seed_outcome, _) = run_patch(&fixture, template.clone());
    assert!(seed_outcome.get("ok").is_some(), "{seed_outcome}");

    let seed_text = template.to_string();
    let mut rng = SplitMix64(0x72F0_2001);
    for _ in 0..PATCH_ITERATIONS {
        let mutated = mutate(&mut rng, seed_text.as_bytes());
        // Envelope que nem parseia é superfície do transporte (provada
        // acima); aqui só entra o que vira `Value`.
        let Ok(request) = serde_json::from_slice::<Value>(&mutated) else {
            continue;
        };
        check_patch_determinism(&fixture, request);
    }
}

#[test]
fn mutated_scene_patch_operations_are_atomic_and_structured() {
    let fixture = Fixture::new();
    let base_hash = fixture.base_hash();
    // Envelope íntegro, operações mutadas: alcança a aplicação das
    // operações, não só a validação de schema/conflito otimista.
    let operations_seed = json!([
        {"op": "add_entity", "entity_id": "lamp",
         "entity": {"id": "lamp", "components": []}},
        {"op": "upsert_component", "entity_id": "lamp",
         "component": {"type": "light", "kind": "point",
                       "color": [1.0, 1.0, 1.0, 1.0], "intensity": 2.0}},
        {"op": "set_transform", "entity_id": "hero",
         "transform": {"position": [1.0, 2.0, 3.0],
                       "rotation": [0.0, 0.0, 0.0, 1.0],
                       "scale": [1.0, 1.0, 1.0]}},
        {"op": "set_parent", "entity_id": "lamp", "parent": "hero"},
        {"op": "remove_component", "entity_id": "lamp", "component_type": "light"},
        {"op": "remove_entity", "entity_id": "hero"}
    ]);
    let seed_text = operations_seed.to_string();
    let mut rng = SplitMix64(0x72F0_3001);
    for _ in 0..PATCH_ITERATIONS {
        let mutated = mutate(&mut rng, seed_text.as_bytes());
        let Ok(operations) = serde_json::from_slice::<Value>(&mutated) else {
            continue;
        };
        let request = json!({
            "contract_version": 1,
            "project_path": fixture.dir,
            "scene_id": "main_hall",
            "base_ir_hash": base_hash,
            "expected_revision": 0,
            "idempotency_key": "fuzz-operations",
            "operations": operations
        });
        check_patch_determinism(&fixture, request);
    }
}

#[test]
fn harness_itself_is_deterministic() {
    let run = || {
        let mut rng = SplitMix64(0xDEAD_BEEF);
        (0..50)
            .map(|_| mutate(&mut rng, RPC_SEEDS[3].as_bytes()))
            .collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}
