#!/usr/bin/env python3
"""Verificador de fronteiras entre crates (issue #72, fatia 1).

Fonte única da política: `architecture/crate-boundaries.json`, lido por este
script (CI/local) e pelo teste Rust `crates/core/tests/architecture.rs`.
Semântica espelhada nos dois caminhos (fixtures compartilhados em
fixtures/manifests/ provam a paridade caso a caso):
- arestas internas contam dependências de produção e build (dev fica fora)
  e são julgadas pelo pacote real: apelido inocente com
  `package = "engine-*"` é aresta; apelido `engine-*` com pacote real
  inocente não é;
- herança `workspace = true` é resolvida contra `[workspace.dependencies]`
  (apelido sem entrada correspondente reprova);
- isolamento do núcleo vale para qualquer dependência, inclusive dev, e
  julga os DOIS nomes — a chave (apelido) e o pacote real: `tokio =
  { package = "serde" }` e `net = { package = "tokio" }` reprovam igual,
  com comparação por segmento separado por `-`/`_`.
Entrada malformada reprova (fail-closed), nunca passa em silêncio.
"""
import argparse
import json
import re
import sys
import tomllib
from pathlib import Path

POLICY_REL = "architecture/crate-boundaries.json"
DEP_SECTIONS = ("dependencies", "build-dependencies", "dev-dependencies")
POLICY_FIELDS = {"crates", "forbidden_edges", "core_crates", "isolation_banned"}
CRATE_NAME = re.compile(r"[a-z][a-z0-9-]*\Z")
BANNED_SEGMENT = re.compile(r"[a-z0-9]+\Z")


class PolicyError(Exception):
    pass


def _no_duplicate_keys(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise PolicyError(f"política: chave JSON duplicada `{key}`")
        obj[key] = value
    return obj


def _string_list(value, field: str) -> list:
    if not (isinstance(value, list) and value
            and all(isinstance(v, str) for v in value)):
        raise PolicyError(f"política: `{field}` deve ser lista não vazia de strings")
    if len(set(value)) != len(value):
        raise PolicyError(f"política: `{field}` com duplicatas")
    for v in value:
        try:
            v.encode("utf-8")
        except UnicodeEncodeError as e:
            raise PolicyError(f"política: `{field}` com string inválida") from e
    return value


def validate_policy(policy) -> dict:
    """Mesma validação estrutural do teste Rust (architecture.rs).

    Fixtures compartilhados em fixtures/policy/ provam a paridade:
    os dois caminhos aceitam `valid.json` e rejeitam todo o resto.
    """
    if not isinstance(policy, dict) or set(policy) != POLICY_FIELDS:
        raise PolicyError(
            "política: raiz deve ser objeto com exatamente "
            "crates/forbidden_edges/core_crates/isolation_banned")
    crates = _string_list(policy["crates"], "crates")
    if not all(CRATE_NAME.match(c) for c in crates):
        raise PolicyError("política: nome de crate inválido em `crates`")
    forbidden = policy["forbidden_edges"]
    if not isinstance(forbidden, dict) or set(forbidden) != set(crates):
        raise PolicyError("política: `forbidden_edges` deve ter exatamente uma entrada por crate")
    for crate, targets in forbidden.items():
        if not isinstance(targets, list) or not all(
                isinstance(t, str) and t in crates for t in targets):
            raise PolicyError(f"política: alvos proibidos inválidos para `{crate}`")
        if len(set(targets)) != len(targets):
            raise PolicyError(f"política: alvos proibidos duplicados para `{crate}`")
        if crate in targets:
            raise PolicyError(f"política: `{crate}` proíbe a si mesmo")
    core = _string_list(policy["core_crates"], "core_crates")
    if not set(core) <= set(crates):
        raise PolicyError("política: `core_crates` deve ser subconjunto de `crates`")
    banned = _string_list(policy["isolation_banned"], "isolation_banned")
    if not all(BANNED_SEGMENT.match(b) for b in banned):
        raise PolicyError(
            "política: `isolation_banned` deve conter segmentos "
            "minúsculos [a-z0-9] (a comparação é por segmento)")
    return policy


def load_policy(root: Path) -> dict:
    path = root / POLICY_REL
    try:
        policy = json.loads(path.read_text(encoding="utf-8"),
                            object_pairs_hook=_no_duplicate_keys)
    except PolicyError:
        raise
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as e:
        raise PolicyError(f"política ilegível em {POLICY_REL}: {e}") from e
    return validate_policy(policy)


def read_toml(path: Path) -> dict:
    try:
        with path.open("rb") as f:
            return tomllib.load(f)
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise PolicyError(f"manifest ilegível {path}: {e}") from e


PACKAGE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]*\Z")


def _dep_attrs(key: str, value) -> dict:
    if isinstance(value, str):
        return {"version": value}
    if isinstance(value, dict):
        return dict(value)
    raise PolicyError(f"dependência `{key}` malformada: esperado string ou tabela")


def dependencies(manifest: dict, workspace_deps: dict) -> list:
    """[(chave, pacote_real, dev)] de todas as seções, incl. target.*.

    A chave é preservada ao lado do pacote real porque o isolamento
    julga os dois nomes; descartar a chave aqui foi o furo que deixava
    `tokio = { package = "serde" }` passar no núcleo.
    """
    found = []

    def collect(section, dev: bool, where: str):
        if section is None:
            return
        if not isinstance(section, dict):
            raise PolicyError(f"seção `{where}` malformada: esperado tabela")
        for key, value in section.items():
            if not PACKAGE_NAME.match(key):
                raise PolicyError(f"nome de dependência inválido: `{key}`")
            attrs = _dep_attrs(key, value)
            if "workspace" in attrs and not isinstance(attrs["workspace"], bool):
                raise PolicyError(f"`{key}.workspace` deve ser booleano")
            if attrs.get("workspace") is True:
                if key not in workspace_deps:
                    raise PolicyError(f"`{key}.workspace = true` sem entrada em [workspace.dependencies]")
                merged = _dep_attrs(key, workspace_deps[key])
                merged.update({k: v for k, v in attrs.items() if k != "workspace"})
                attrs = merged
            package = attrs.get("package", key)
            if not isinstance(package, str) or not PACKAGE_NAME.match(package):
                raise PolicyError(f"`{key}.package` inválido: {package!r}")
            found.append((key, package, dev))

    for name in DEP_SECTIONS:
        collect(manifest.get(name), name == "dev-dependencies", name)
    target = manifest.get("target")
    if target is not None:
        if not isinstance(target, dict):
            raise PolicyError("seção `target` malformada: esperado tabela")
        for cfg_name, cfg in target.items():
            if not isinstance(cfg, dict):
                raise PolicyError(f"seção `target.{cfg_name}` malformada: esperado tabela")
            for name in DEP_SECTIONS:
                collect(cfg.get(name), name == "dev-dependencies",
                        f"target.{cfg_name}.{name}")
    return found


def is_banned(name: str, banned: list) -> bool:
    return any(segment in banned for segment in name.lower().replace("_", "-").split("-"))


def check(root: Path) -> list:
    policy = load_policy(root)
    root_manifest = read_toml(root / "Cargo.toml")
    workspace = root_manifest.get("workspace", {})
    if not isinstance(workspace, dict):
        raise PolicyError("[workspace] malformado")
    workspace_deps = workspace.get("dependencies", {})
    if not isinstance(workspace_deps, dict):
        raise PolicyError("[workspace.dependencies] malformado")
    violations = []
    for crate in policy["crates"]:
        manifest = read_toml(root / "crates" / crate / "Cargo.toml")
        for key, package, dev in dependencies(manifest, workspace_deps):
            if not dev and package.startswith("engine-"):
                target = package[len("engine-"):]
                if target in policy["forbidden_edges"][crate]:
                    violations.append(f"[FRONTEIRA] `engine-{crate}` nao pode depender de `engine-{target}`.")
            if crate in policy["core_crates"] and (
                    is_banned(key, policy["isolation_banned"])
                    or is_banned(package, policy["isolation_banned"])):
                violations.append(
                    f"[ISOLAMENTO] `engine-{crate}` depende de `{key}` "
                    f"(pacote `{package}`), proibido no núcleo.")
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
