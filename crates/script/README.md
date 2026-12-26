# engine-script

Runtime WASM sandboxed para scripts de gameplay (ADR 0009). Esta é a fatia 1:
fundação isolada, sem ABI de cena, sem integração com o runtime e sem
`project.toml`. O ADR cita `crates/engine-script`; o diretório é
`crates/script`, pela convenção do workspace.

## Contrato do sandbox

| Recurso | Limite |
| --- | --- |
| Memória linear | 64 MiB (teto; pode ser reduzido), uma memória por módulo |
| Tabela | uma, até 10 000 elementos |
| Fuel | 10 000 000 por instanciação e por chamada |
| Tempo de parede | 4 ms por instanciação e por chamada |
| Imports | somente `engine_v1.abi_version: () -> i32`; sem WASI |

Entrada apenas em `.wasm` binário. Threads, memory64, multi-memory, relaxed
SIMD, GC e component model ficam desligados; NaN é canonicalizado.

`reload` troca a instância só após carregar o candidato por inteiro. Um trap
durante uma chamada **não desfaz** escritas já feitas pelo guest.

## Exceção de determinismo: epoch

Uma thread por `ScriptHost` avança o epoch a cada 1 ms. É o único uso de tempo
de parede, restrito a esta crate, e só aborta execuções: o guest não o observa.
Se uma execução perto do limite é abortada depende da máquina e da carga.
Testes e replays determinísticos devem usar prazo folgado e depender do fuel.
A precisão é de cerca de 1 ms, mais o atraso do escalonador.

## Custo de build

`wasmtime` e `cranelift` são, de longe, as maiores dependências do workspace.
Estimativa **não medida**: alguns minutos a mais num build limpo de CI e
centenas de MiB em `target/`. Os workflows atuais não usam cache de build, e a
cobertura ainda instala ferramentas e recompila do zero.

## Impacto no cargo-deny

`deny.toml` passa a permitir `Apache-2.0 WITH LLVM-exception`. A versão é
exata (`=48.0.12`, LTS), então correções de segurança exigem um PR que mude o
pin.
