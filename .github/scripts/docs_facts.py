#!/usr/bin/env python3
"""Valida fatos declarados nos docs contra o código (issue #72, fatia 2).

Fatos derivados do repositório, nunca de constante neste script:
- crates do workspace e arestas internas (Cargo.toml raiz + manifests);
- ferramentas MCP implementadas (`list_tools`) e declaradas sem
  implementação (dispatch) em `crates/mcp/src/lib.rs`;
- ferramentas do contrato (pares request/response em `schemas/mcp/v1/`);
- ADRs presentes em `docs/adr/`.

Os docs auditados declaram esses fatos em prosa; divergência, declaração
ausente ou fonte ilegível reprova nomeando o fato (fail-closed).
"""

from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path

DOCS = {
    "README.md": "README.md",
    "SECURITY.md": "SECURITY.md",
    "overview": "docs/architecture/00-overview.md",
    "home": "docs/wiki/Home.md",
    "mcp": "docs/architecture/03-mcp-contract.md",
}


class FactError(Exception):
    pass


def _read(root: Path, rel: str, overrides: dict[str, str]) -> str:
    if rel in overrides:
        return overrides[rel]
    path = root / rel
    if not path.is_file():
        raise FactError(f"arquivo ausente: {rel}")
    return path.read_text(encoding="utf-8")


def derive_facts(root: Path) -> dict:
    try:
        workspace = tomllib.loads(_read(root, "Cargo.toml", {}))
        members = workspace["workspace"]["members"]
    except (KeyError, TypeError, tomllib.TOMLDecodeError) as exc:
        raise FactError(f"Cargo.toml do workspace ilegível: {exc}") from exc
    if not members:
        raise FactError("workspace sem crates declaradas")

    crates: dict[str, str] = {}  # diretório -> nome do pacote
    edges: set[tuple[str, str]] = set()  # pacote -> pacote (produção)
    for member in members:
        manifest_rel = f"{member}/Cargo.toml"
        try:
            manifest = tomllib.loads(_read(root, manifest_rel, {}))
            package = manifest["package"]["name"]
        except (KeyError, TypeError, tomllib.TOMLDecodeError) as exc:
            raise FactError(f"manifest ilegível {manifest_rel}: {exc}") from exc
        crates[member.removeprefix("crates/")] = package
        for key, dep in manifest.get("dependencies", {}).items():
            if isinstance(dep, dict) and "path" in dep:
                edges.add((package, dep.get("package", key)))
    packages = set(crates.values())
    for source, target in edges:
        if target not in packages:
            raise FactError(f"aresta interna para pacote desconhecido: {source} -> {target}")

    mcp_src = _read(root, "crates/mcp/src/lib.rs", {})
    list_match = re.search(r"pub fn list_tools\(\).*?\n\}", mcp_src, re.S)
    if not list_match:
        raise FactError("list_tools não encontrado em crates/mcp/src/lib.rs")
    implemented = re.findall(r'\{"name":"([a-z_]+)"', list_match.group(0))
    if not implemented or len(set(implemented)) != len(implemented):
        raise FactError("ferramentas implementadas ilegíveis ou duplicadas em list_tools")
    dispatch = re.search(r"pub fn dispatch_tool\(.*?\n\}", mcp_src, re.S)
    if not dispatch:
        raise FactError("dispatch_tool não encontrado em crates/mcp/src/lib.rs")
    arm = re.search(r'((?:"[a-z_]+"\s*\|\s*)+"[a-z_]+")\s*=>', dispatch.group(0))
    not_implemented = re.findall(r'"([a-z_]+)"', arm.group(1)) if arm else []
    if not not_implemented:
        raise FactError("ferramentas declaradas sem implementação ilegíveis no dispatch")

    schema_dir = root / "schemas/mcp/v1"
    if not schema_dir.is_dir():
        raise FactError("schemas/mcp/v1 ausente")
    contract = set()
    for schema in schema_dir.glob("*.request.schema.json"):
        name = schema.name.removesuffix(".request.schema.json").replace("-", "_")
        if not (schema_dir / f"{schema.name.replace('.request.', '.response.')}").is_file():
            raise FactError(f"schema sem par response: {schema.name}")
        contract.add(name)
    if set(implemented) | set(not_implemented) != contract:
        raise FactError(
            "código e schemas divergem: "
            f"implementadas={sorted(implemented)} não implementadas={sorted(not_implemented)} "
            f"contrato={sorted(contract)}"
        )

    adr_dir = root / "docs/adr"
    adrs = sorted(p.name[:4] for p in adr_dir.glob("[0-9][0-9][0-9][0-9]-*.md"))
    if not adrs:
        raise FactError("nenhum ADR em docs/adr/")
    return {
        "crates": crates,
        "packages": packages,
        "edges": edges,
        "implemented": implemented,
        "not_implemented": not_implemented,
        "contract": contract,
        "adr_max": adrs[-1],
    }


def _numbers(pattern: str, text: str) -> list[int]:
    return [int(value) for value in re.findall(pattern, text)]


def check_docs(root: Path, overrides: dict[str, str] | None = None) -> list[str]:
    overrides = overrides or {}
    facts = derive_facts(root)
    texts = {key: _read(root, rel, overrides) for key, rel in DOCS.items()}
    errors: list[str] = []

    def expect_numbers(doc: str, pattern: str, expected: int, fact: str, required: bool):
        found = _numbers(pattern, texts[doc])
        if required and not found:
            errors.append(f"{DOCS[doc]}: fato ausente ({fact}); esperado {expected}")
        for value in found:
            if value != expected:
                errors.append(
                    f"{DOCS[doc]}: {fact} declara {value}, código diz {expected}"
                )

    for doc in ("README.md", "SECURITY.md", "overview", "home"):
        expect_numbers(doc, r"(\d+) crates", len(facts["crates"]), "número de crates", True)
    for doc in ("README.md", "overview", "home"):
        expect_numbers(
            doc,
            r"ADRs? 0001–(\d{4})",
            int(facts["adr_max"]),
            "maior ADR",
            True,
        )
        expect_numbers(
            doc,
            r"(\d+) ferramentas declaradas",
            len(facts["contract"]),
            "ferramentas declaradas no contrato MCP",
            doc != "overview",
        )
        expect_numbers(
            doc,
            r"(\d+) implementadas",
            len(facts["implemented"]),
            "ferramentas MCP implementadas",
            True,
        )

    # Overview: bullets de crates == workspace; planejados não existem ainda.
    overview = texts["overview"]
    bullet_dirs = set(re.findall(r"^- `crates/([a-z]+)`", overview, re.M))
    if bullet_dirs != set(facts["crates"]):
        errors.append(
            "overview: bullets de crates "
            f"{sorted(bullet_dirs)} != workspace {sorted(facts['crates'])}"
        )
    planned = re.search(r"### Módulos planejados.*?\n(.*?)\n\n- `crates/", overview, re.S)
    if not planned:
        errors.append("overview: seção de módulos planejados ausente")
    else:
        for name in re.findall(r"(engine-[a-z]+)", planned.group(1)):
            if name in facts["packages"]:
                errors.append(f"overview: {name} listado como planejado, mas já existe")

    # Overview: grafo mermaid == arestas internas de produção.
    graph = re.search(r"## Fronteiras Permanentes.*?```mermaid(.*?)```", overview, re.S)
    if not graph:
        errors.append("overview: grafo de fronteiras ausente")
        graph_text = ""
    else:
        graph_text = graph.group(1)
    nodes = dict(re.findall(r'([A-Z]+)\["(engine-[a-z]+)<br/>', graph_text))
    declared_edges = set()
    for source, target in re.findall(r"^\s+([A-Z]+) --> ([A-Z]+)$", graph_text, re.M):
        if source not in nodes or target not in nodes:
            errors.append(f"overview: aresta com nó desconhecido {source} --> {target}")
        else:
            declared_edges.add((nodes[source], nodes[target]))
    if declared_edges != facts["edges"]:
        errors.append(
            "overview: grafo de dependências diverge dos manifests; "
            f"só no doc={sorted(declared_edges - facts['edges'])} "
            f"só no código={sorted(facts['edges'] - declared_edges)}"
        )

    # Contrato MCP: tabela == schemas; listas de estado == código.
    mcp_doc = texts["mcp"]
    table_tools = set(re.findall(r"^\| `([a-z_]+)` \|", mcp_doc, re.M))
    if table_tools != facts["contract"]:
        errors.append(
            f"03-mcp-contract: tabela {sorted(table_tools)} != schemas {sorted(facts['contract'])}"
        )
    for label, expected in (
        ("Implementadas e expostas", set(facts["implemented"])),
        ("Declaradas no", set(facts["not_implemented"])),
    ):
        match = re.search(rf"{label}.*?\n\n", mcp_doc, re.S)
        if not match:
            errors.append(f"03-mcp-contract: declaração de estado ausente ({label}…)")
            continue
        named = set(re.findall(r"`([a-z_]+)`", match.group(0))) & facts["contract"]
        if named != expected:
            errors.append(
                f"03-mcp-contract: estado '{label}' declara {sorted(named)}, "
                f"código diz {sorted(expected)}"
            )
    return errors


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    try:
        errors = check_docs(root)
    except FactError as exc:
        print(f"FALHA docs-facts: {exc}")
        return 1
    if errors:
        print("FALHA docs-facts — documentação diverge do código:")
        for error in errors:
            print(f"- {error}")
        return 1
    print("Docs factuais OK: crates, ferramentas MCP, ADRs e grafo conferem com o código.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
