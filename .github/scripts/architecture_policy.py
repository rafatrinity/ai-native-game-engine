#!/usr/bin/env python3
"""Verificador de fronteiras entre crates (issue #72, fatia 1).

Fonte única da política: `architecture/crate-boundaries.json`, lido por este
script (CI/local) e pelo teste Rust `crates/core/tests/architecture.rs`.
Semântica espelhada nos dois caminhos:
- arestas internas contam dependências de produção e build (dev fica fora);
- apelido `package = "engine-*"` e herança `workspace = true` são resolvidos;
- isolamento do núcleo vale para qualquer dependência, inclusive dev, com
  comparação por segmento separado por `-`/`_`.
Entrada malformada reprova (fail-closed), nunca passa em silêncio.
"""
import argparse
import json
import sys
import tomllib
from pathlib import Path

POLICY_REL = "architecture/crate-boundaries.json"
DEP_SECTIONS = ("dependencies", "build-dependencies", "dev-dependencies")


class PolicyError(Exception):
    pass


def load_policy(root: Path) -> dict:
    path = root / POLICY_REL
    try:
        policy = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as e:
        raise PolicyError(f"política ilegível em {POLICY_REL}: {e}") from e
    crates = policy.get("crates")
    forbidden = policy.get("forbidden_edges")
    core = policy.get("core_crates")
    banned = policy.get("isolation_banned")
    if not (isinstance(crates, list) and crates and all(isinstance(c, str) for c in crates)):
        raise PolicyError("política: `crates` deve ser lista não vazia de strings")
    if len(set(crates)) != len(crates):
        raise PolicyError("política: `crates` com duplicatas")
    if not isinstance(forbidden, dict) or set(forbidden) != set(crates):
        raise PolicyError("política: `forbidden_edges` deve ter exatamente uma entrada por crate")
    for crate, targets in forbidden.items():
        if not isinstance(targets, list) or not all(t in crates for t in targets):
            raise PolicyError(f"política: alvos proibidos inválidos para `{crate}`")
        if crate in targets:
            raise PolicyError(f"política: `{crate}` proíbe a si mesmo")
    if not isinstance(core, list) or not set(core) <= set(crates):
        raise PolicyError("política: `core_crates` deve ser subconjunto de `crates`")
    if not (isinstance(banned, list) and banned and all(isinstance(b, str) for b in banned)):
        raise PolicyError("política: `isolation_banned` deve ser lista não vazia de strings")
    return policy


def read_toml(path: Path) -> dict:
    try:
        with path.open("rb") as f:
            return tomllib.load(f)
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise PolicyError(f"manifest ilegível {path}: {e}") from e


def dependencies(manifest: dict, workspace_deps: dict) -> list:
    """[(pacote_real, dev)] de todas as seções, incl. target.*."""
    found = []

    def collect(section: dict, dev: bool):
        for key, value in section.items():
            attrs = value if isinstance(value, dict) else {}
            if attrs.get("workspace") is True:
                base = workspace_deps.get(key)
                if base is None:
                    raise PolicyError(f"`{key}.workspace = true` sem entrada em [workspace.dependencies]")
                merged = dict(base) if isinstance(base, dict) else {}
                merged.update({k: v for k, v in attrs.items() if k != "workspace"})
                attrs = merged
            found.append((attrs.get("package", key), dev))

    for name in DEP_SECTIONS:
        section = manifest.get(name)
        if isinstance(section, dict):
            collect(section, name == "dev-dependencies")
    target = manifest.get("target")
    if isinstance(target, dict):
        for cfg in target.values():
            if isinstance(cfg, dict):
                for name in DEP_SECTIONS:
                    section = cfg.get(name)
                    if isinstance(section, dict):
                        collect(section, name == "dev-dependencies")
    return found


def is_banned(name: str, banned: list) -> bool:
    return any(segment in banned for segment in name.lower().replace("_", "-").split("-"))


def check(root: Path) -> list:
    policy = load_policy(root)
    root_manifest = read_toml(root / "Cargo.toml")
    workspace_deps = root_manifest.get("workspace", {}).get("dependencies", {})
    if not isinstance(workspace_deps, dict):
        raise PolicyError("[workspace.dependencies] malformado")
    violations = []
    for crate in policy["crates"]:
        manifest = read_toml(root / "crates" / crate / "Cargo.toml")
        for package, dev in dependencies(manifest, workspace_deps):
            if not dev and package.startswith("engine-"):
                target = package[len("engine-"):]
                if target in policy["forbidden_edges"][crate]:
                    violations.append(f"[FRONTEIRA] `engine-{crate}` nao pode depender de `engine-{target}`.")
            if crate in policy["core_crates"] and is_banned(package, policy["isolation_banned"]):
                violations.append(f"[ISOLAMENTO] `engine-{crate}` depende de `{package}`, proibido no núcleo.")
    return violations


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    args = parser.parse_args()
    try:
        violations = check(args.root)
    except PolicyError as e:
        print(f"::error::[FRONTEIRA] {e}")
        return 1
    for v in violations:
        print(f"::error::{v}")
    if violations:
        return 1
    print("Fronteiras entre crates OK (política única architecture/crate-boundaries.json).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
