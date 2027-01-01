# Política de Determinismo Multiplataforma

Status: aceito (fatia 1 da issue #50). Nenhuma issue promete determinismo além do classificado aqui.

| Subsistema | Classe | Verificação |
|---|---|---|
| Serialização canônica/hashes, IDs, RNG SplitMix64 | Bit-a-bit | golden fixtures |
| Física headless (Euler, sem FMA/transcendentais) | Bit-a-bit no target de referência; cross-arch provado continuamente pelo workflow ARM64 contra a fixture x86_64 (fatia 2) | `crates/physics/tests/golden_determinism.rs` + `.github/workflows/arm64-determinism.yml` |
| Scripts WASM (ADR 0009) | Bit-a-bit no target de referência nas operações da bateria golden (aritmética/conversões `f64`, NaN de aritmética canonicalizado, sinais de zero, estado entre ticks e hot-reload); exceção: epoch é timer de parede, só prazo de interrupção, nunca valor numérico | `crates/script/tests/golden_determinism.rs` |
| Transcendentais, render GPU | Tolerância | SSIM/LPIPS, sem bit-a-bit |

Regras em caminhos bit-a-bit: proibido `mul_add`/FMA e fast-math; SIMD não altera ordem de redução; redução sequencial explícita; iteração só BTreeMap/BTreeSet ou ordem canônica (HashMap banido); sem clock/RNG do SO, seed explícita; `-0.0` canonicaliza para `+0.0` e NaN para `0x7ff8000000000000` na serialização canônica.

Falha golden nomeia a operação: `op=<nome> status=<DIVERGENT|MISSING> expected=<hash> actual=<hash>` (a bateria WASM congela os bytes crus em hex no lugar do hash: sem colisão e com diff visível).

Scripts WASM (#8): a bateria executa um guest binário pelo `ScriptHost` real e compara os bytes crus do estado declarado, operação a operação, incluindo NaN produzido por aritmética (canonicalizado, mesmo a partir de NaN com payload), `-0.0` preservado no snapshot cru onde a IEEE 754 manda (a canonicalização `-0.0` → `+0.0` acima é da serialização canônica, não do snapshot) e estado acumulado entre ticks do binding `engine_v1` atravessando um `reload_tick`. A declaração vale para o target de referência: o workflow ARM64 prova a física, não os scripts, e nenhuma declaração cross-arch de WASM é feita aqui.

Fatia 2 (#50): o workflow `arm64-determinism` roda a bateria golden num runner `ubuntu-24.04-arm` (confirmando `uname -m` = `aarch64`) e compara contra a fixture congelada do x86_64, sem tolerância nova. Divergência reprova o job e o relatório nomeia a operação divergente; se divergir de verdade, o resultado é reportado como divergência — nunca afrouxado para passar. O job ainda não é required no ruleset `protect-main` (decisão do dono); a declaração cross-arch vale para as operações da bateria enquanto esse gate estiver verde.

Auditoria fatia 1: physics já usava BTreeMap, aritmética escalar f64 sem FMA; correção aplicada: canonicalização de `-0.0`/NaN em `World::canonical_state` (antes `.to_bits()` cru).
