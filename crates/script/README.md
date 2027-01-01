# engine-script

Runtime WASM sandboxed para scripts de gameplay (ADR 0009): sandbox,
hot-reload com preservação de estado e medição de reload, binding mínimo
`engine_v1` (tick/posição/impulso) integrado ao runtime, bateria golden de
determinismo e exposição no MCP: cena com componente `script` executa no
`physics_step` pelo mesmo motor de passo do runtime (hash
`simulation-result-v2`, ADR 0010), incluindo pré-visualização de
hot-reload transacional via `script_reload` (hash
`simulation-result-v3`, ADR 0012): candidato inválido mantém o módulo
anterior ativo e vira diagnóstico estruturado. O ADR cita
`crates/engine-script`; o diretório é `crates/script`, pela convenção do
workspace.

## Contrato do sandbox

| Recurso | Limite |
| --- | --- |
| Memória linear | 64 MiB (teto; pode ser reduzido), uma memória por módulo |
| Tabela | uma, até 10 000 elementos |
| Fuel | 10 000 000 por instanciação e por chamada |
| Tempo de parede | 4 ms por instanciação e por chamada |
| Imports | somente a allowlist `engine_v1` (`abi_version`, `tick`, `entity_count`, `position`, `apply_impulse`); sem WASI |

Entrada apenas em `.wasm` binário. Threads, memory64, multi-memory, relaxed
SIMD, GC e component model ficam desligados; NaN de aritmética é
canonicalizado. A prova golden bit-a-bit (aritmética/conversões `f64`, NaN,
`-0.0`, estado entre ticks e hot-reload) vive em
`tests/golden_determinism.rs`, conforme
`docs/architecture/04-determinism-policy.md`.

`reload` troca a instância só após carregar o candidato por inteiro e restaurar
o estado nele. Um trap durante uma chamada **não desfaz** escritas já feitas
pelo guest, e o `reload` seguinte copia o estado como estiver.

## Estado preservado no hot-reload

O guest declara a região exportando:

| Export | Tipo |
| --- | --- |
| `memory` | memória linear |
| `engine_state_ptr` | `() -> i32` |
| `engine_state_len` | `() -> i32` |

A região é resolvida na carga e precisa ser fixa (por exemplo, um `static`).
`snapshot` e `restore` copiam os bytes sem executar o guest.

| Instância atual | Módulo novo | Resultado do `reload` |
| --- | --- | --- |
| sem região | qualquer | troca; estado começa do zero |
| com região | região do mesmo tamanho (o endereço pode mudar) | troca; bytes copiados |
| com região | sem região ou de outro tamanho | `script.state_mismatch`; nada muda |

Limitações: globais e memória fora da região não são preservados. O host compara
só o **tamanho**; mudar o layout mantendo o tamanho reinterpreta os bytes.
Durante o `reload` coexistem as duas instâncias e a cópia do estado.

## Tempo de hot-reload

Mede `reload` (compilar, instanciar e restaurar) de um módulo sintético de 1 000
funções com 64 KiB de estado, em build release:

```sh
python3 crates/script/bench/measure_reload.py
```

O cronômetro fica no script porque `clippy.toml` proíbe `std::time::Instant`.
Os intervalos incluem o custo de escrever e ler uma linha no pipe.

Threshold: 3 × p95 medido, arredondado para cima em ms. Ele não é verificado no
CI.

| Campo | Valor |
| --- | --- |
| Hardware | AMD EPYC 9D25, 4 CPUs, Linux x86_64 (VM do orquestrador, 2026-12-27) |
| Mediana / p95 / máximo | 1232.21 / 1323.73 / 1398.12 ms (100 reloads) |
| Threshold | 3972 ms (3 × p95) |

## Exceção de determinismo: epoch

Uma thread por `ScriptHost` avança o epoch a cada 1 ms. É o único uso de tempo
de parede, restrito a esta crate, e só aborta execuções: o guest não o observa.
Se uma execução perto do limite é abortada depende da máquina e da carga.
Testes e replays determinísticos devem usar prazo folgado e depender do fuel.
A precisão é de cerca de 1 ms, mais o atraso do escalonador.

## Custo de CI medido

`wasmtime` e `cranelift` são, de longe, as maiores dependências do workspace:
14 dos 240 pacotes do `Cargo.lock` (`wasmtime 48.0.12` + 13 `cranelift*
0.135.12`). Medição de 2027-01-01, reproduzível com:

```sh
python3 crates/script/bench/measure_ci_cost.py --actions --build
```

GitHub Actions (`ubuntu-latest`, sem cache de build — só o binário
`cargo-llvm-cov` é cacheado), n=5 runs verdes recentes por workflow
(heads `0dee482`, `1d1cd4c`, `e16d75f`, `fd1588f`, `6e0ab65`; cobertura troca
`6e0ab65` por `f206760`), duração de job mediana (mín–máx):

| Job | Mediana | Mín–máx | Step dominante (mediana) |
| --- | --- | --- | --- |
| `rust-checks` (fmt + clippy + test do workspace) | 167 s | 152–224 s | `Check Rust workspace` 160 s |
| `coverage` (llvm-cov do workspace) | 149 s | 142–196 s | `Generate coverage JSON` 135 s |
| `cargo-deny` (licenças/advisories do lock) | 41 s | 34–49 s | execução da action 22 s |

`rust-checks` e `coverage` compilam o workspace inteiro: o número é o custo
do job que carrega wasmtime/cranelift, não atribuição exclusiva a esta crate.
A atribuição isolada, local (AMD EPYC 9D25, 4 CPUs, Linux x86_64, fontes das
dependências já no cache do cargo, compilação do zero em diretório
temporário): build limpo só de `engine-script` em perfil dev levou
**154 s** e gerou **932 MiB** de artefatos. A variância entre runs do
Actions (até ~1,5× na mediana) é do runner compartilhado; por isso nenhum
threshold de parede é verificado no CI — re-meça pelo script quando o pin, o
hardware ou os workflows mudarem.

## Impacto no cargo-deny

`deny.toml` passa a permitir `Apache-2.0 WITH LLVM-exception` (licença de
wasmtime/cranelift). A versão é exata (`=48.0.12`, LTS), então correções de
segurança exigem um PR que mude o pin. O job `cargo-deny` custa a mediana de
41 s acima, dos quais ~15 s são o build da própria action.
