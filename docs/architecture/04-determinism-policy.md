# Política de Determinismo Multiplataforma

Status: aceito (fatia 1 da issue #50). Nenhuma issue promete determinismo além do classificado aqui.

| Subsistema | Classe | Verificação |
|---|---|---|
| Serialização canônica/hashes, IDs, RNG SplitMix64 | Bit-a-bit | golden fixtures |
| Física headless (Euler, sem FMA/transcendentais) | Bit-a-bit no target de referência; cross-arch provado continuamente pelo workflow ARM64 contra a fixture x86_64 (fatia 2) | `crates/physics/tests/golden_determinism.rs` + `.github/workflows/arm64-determinism.yml` |
| Scripts WASM (ADR 0009) | Bit-a-bit no target de referência, NaN canonicalizado; exceção: epoch é timer de parede, só prazo de interrupção, nunca valor numérico; prova golden WASM pendente | `crates/script/tests/sandbox.rs` |
| Transcendentais, render GPU | Tolerância | SSIM/LPIPS, sem bit-a-bit |

Regras em caminhos bit-a-bit: proibido `mul_add`/FMA e fast-math; SIMD não altera ordem de redução; redução sequencial explícita; iteração só BTreeMap/BTreeSet ou ordem canônica (HashMap banido); sem clock/RNG do SO, seed explícita; `-0.0` canonicaliza para `+0.0` e NaN para `0x7ff8000000000000` na serialização canônica.

Falha golden nomeia a operação: `op=<nome> status=<DIVERGENT|MISSING> expected=<hash> actual=<hash>`.

Fatia 2 (#50): o workflow `arm64-determinism` roda a bateria golden num runner `ubuntu-24.04-arm` (confirmando `uname -m` = `aarch64`) e compara contra a fixture congelada do x86_64, sem tolerância nova. Divergência reprova o job e o relatório nomeia a operação divergente; se divergir de verdade, o resultado é reportado como divergência — nunca afrouxado para passar. O job ainda não é required no ruleset `protect-main` (decisão do dono); a declaração cross-arch vale para as operações da bateria enquanto esse gate estiver verde.

Auditoria fatia 1: physics já usava BTreeMap, aritmética escalar f64 sem FMA; correção aplicada: canonicalização de `-0.0`/NaN em `World::canonical_state` (antes `.to_bits()` cru).
