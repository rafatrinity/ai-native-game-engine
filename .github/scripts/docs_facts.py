#!/usr/bin/env python3
"""Valida fatos declarados nos docs contra o código (issue #72, fatia 2).

Fatos derivados do repositório, nunca de constante neste script:
- crates do workspace e arestas internas (Cargo.toml raiz + manifests);
- ferramentas MCP implementadas (`list_tools`) e declaradas sem
  implementação (dispatch) em `crates/mcp/src/lib.rs`;
- ferramentas do contrato (pares request/response em `schemas/mcp/v1/`);
- ADRs presentes em `docs/adr/`, conjunto completo e contínuo desde 0001;
- estado C0/C1 derivado das evidências versionadas declaradas abaixo
  (execução registrada + teste do loop; golden PNG + paridade de colisão
  + doc do gate visual), com conteúdo validado, não só existência:
  markdown com resultado identificável, teste Rust executável, PNG com
  assinatura/IHDR/sha256 conferindo com o doc do gate — afirmação de
  fechamento sem evidência, ou evidência vazia/inválida, reprova.

Os docs auditados declaram esses fatos em prosa; divergência, declaração
ausente ou fonte ilegível reprova nomeando o fato (fail-closed).
"""

from __future__ import annotations

import binascii
import hashlib
import re
import struct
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


def _evidence_bytes(root: Path, rel: str) -> bytes | None:
    path = root / rel
    return path.read_bytes() if path.is_file() else None


def _evidence_text(root: Path, rel: str) -> str | None:
    data = _evidence_bytes(root, rel)
    if data is None:
        return None
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise FactError(f"evidência inválida {rel}: não é UTF-8 ({exc})") from exc
    if not text.strip():
        raise FactError(f"evidência inválida {rel}: arquivo vazio")
    return text


def _check_recorded_run(root: Path, rel: str) -> bool:
    text = _evidence_text(root, rel)
    if text is None:
        return False
    for marker in ("world_state_hash", "simulation_result_hash"):
        if not re.search(rf"{marker}`?:\s*`sha256:[0-9a-f]{{64}}`", text):
            raise FactError(
                f"evidência inválida {rel}: resultado identificável ausente "
                f"({marker} com sha256 completo)"
            )
    return True


def _check_rust_test(root: Path, rel: str) -> bool:
    text = _evidence_text(root, rel)
    if text is None:
        return False
    lines = [line.strip() for line in text.splitlines()]
    for index, line in enumerate(lines):
        if not re.fullmatch(r"#\[(?:[a-z_]+::)?test\]", line):
            continue
        following = [
            candidate
            for candidate in lines[index + 1 :]
            if candidate and not candidate.startswith("#[")
        ]
        if following and re.match(r"(?:pub\s+)?fn\s+[a-z_][a-z0-9_]*\s*\(", following[0]):
            return True
    raise FactError(
        f"evidência inválida {rel}: nenhuma função de teste executável "
        "(#[test] seguido de fn)"
    )


def _check_visual_gate_doc(root: Path, rel: str) -> tuple[int, int, str] | None:
    text = _evidence_text(root, rel)
    if text is None:
        return None
    match = re.search(
        r"c1_caixa_no_chao\.png`\s*\((\d+)×(\d+),\s*sha256\s*`([0-9a-f]{64})`\)",
        text,
    )
    if not match:
        raise FactError(
            f"evidência inválida {rel}: golden do C1 sem dimensões/sha256 "
            "declarados (c1_caixa_no_chao.png)"
        )
    return int(match.group(1)), int(match.group(2)), match.group(3)


def _check_golden_png(
    root: Path, rel: str, expected: tuple[int, int, str] | None
) -> bool:
    data = _evidence_bytes(root, rel)
    if data is None:
        return False
    if expected is None:
        raise FactError(
            f"evidência inválida {rel}: sem doc do gate para conferir "
            "dimensões/sha256 esperados"
        )
    width, height, sha256 = expected
    signature = b"\x89PNG\r\n\x1a\n"
    if len(data) < 33 or not data.startswith(signature):
        raise FactError(f"evidência inválida {rel}: assinatura PNG ausente")
    ihdr_len = struct.unpack(">I", data[8:12])[0]
    if ihdr_len != 13 or data[12:16] != b"IHDR":
        raise FactError(f"evidência inválida {rel}: primeiro chunk não é IHDR")
    actual_width, actual_height = struct.unpack(">II", data[16:24])
    if (actual_width, actual_height) != (width, height):
        raise FactError(
            f"evidência inválida {rel}: IHDR {actual_width}×{actual_height}, "
            f"doc do gate declara {width}×{height}"
        )
    ihdr_crc = struct.unpack(">I", data[29:33])[0]
    if binascii.crc32(data[12:29]) & 0xFFFFFFFF != ihdr_crc:
        raise FactError(f"evidência inválida {rel}: CRC do IHDR não confere")
    if hashlib.sha256(data).hexdigest() != sha256:
        raise FactError(
            f"evidência inválida {rel}: sha256 diverge do doc do gate"
        )
    return True


def _milestones(root: Path) -> dict[str, bool]:
    gate = _check_visual_gate_doc(root, "docs/architecture/07-visual-gate.md")
    return {
        "C0": _check_recorded_run(
            root, "docs/architecture/c0-execucao-registrada.md"
        )
        and _check_rust_test(root, "crates/mcp/tests/c0_loop.rs"),
        "C1": gate is not None
        and _check_golden_png(
            root, "crates/render/tests/golden/c1_caixa_no_chao.png", gate
        )
        and _check_rust_test(root, "crates/mcp/tests/collision_parity.rs"),
    }


def derive_facts(root: Path) -> dict:
    try:
        workspace = tomllib.loads(_read(root, "Cargo.toml", {}))
        members = workspace["workspace"]["members"]
    except (KeyError, TypeError, tomllib.TOMLDecodeError) as exc:
        raise FactError(f"Cargo.toml do workspace ilegível: {exc}") from exc
    if not members:
        raise FactError("workspace sem crates declaradas")

    workspace_deps = workspace.get("workspace", {}).get("dependencies", {})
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
        tables = [manifest.get("dependencies", {})]
        for target in manifest.get("target", {}).values():
            if isinstance(target, dict):
                tables.append(target.get("dependencies", {}))
        for table in tables:
            for key, dep in table.items():
                if isinstance(dep, dict) and dep.get("workspace") is True:
                    dep = workspace_deps.get(key, {})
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
    requests = {s.name.removesuffix(".request.schema.json") for s in schema_dir.glob("*.request.schema.json")}
    responses = {s.name.removesuffix(".response.schema.json") for s in schema_dir.glob("*.response.schema.json")}
    for orphan in sorted(requests - responses):
        raise FactError(f"schema sem par response: {orphan}.request.schema.json")
    for orphan in sorted(responses - requests):
        raise FactError(f"schema sem par request: {orphan}.response.schema.json")
    contract = {name.replace("-", "_") for name in requests}
    if set(implemented) | set(not_implemented) != contract:
        raise FactError(
            "código e schemas divergem: "
            f"implementadas={sorted(implemented)} não implementadas={sorted(not_implemented)} "
            f"contrato={sorted(contract)}"
        )

    adr_dir = root / "docs/adr"
    adr_ids = [int(p.name[:4]) for p in adr_dir.glob("[0-9][0-9][0-9][0-9]-*.md")]
    if not adr_ids:
        raise FactError("nenhum ADR em docs/adr/")
    if len(set(adr_ids)) != len(adr_ids):
        raise FactError(f"IDs de ADR duplicados: {sorted(adr_ids)}")
    missing = [f"{i:04d}" for i in range(1, max(adr_ids) + 1) if i not in adr_ids]
    if missing:
        raise FactError(f"ADR intermediário ausente: {', '.join(missing)}")
    milestones = _milestones(root)
    return {
        "crates": crates,
        "packages": packages,
        "edges": edges,
        "implemented": implemented,
        "not_implemented": not_implemented,
        "contract": contract,
        "adr_max": f"{max(adr_ids):04d}",
        "milestones": milestones,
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


    # Identidade, não só contagem: conjuntos declarados == fontes reais.
    def expect_set(doc: str, pattern: str, expected: set, fact: str):
        match = re.search(pattern, texts[doc], re.S)
        if not match:
            errors.append(f"{DOCS[doc]}: identidade ausente ({fact})")
            return
        declared = set(re.findall(r"`([a-z][a-z0-9_-]*)`", match.group(1)))
        if declared != expected:
            errors.append(
                f"{DOCS[doc]}: identidade de {fact} declara {sorted(declared)}, "
                f"código diz {sorted(expected)}"
            )

    for doc in ("README.md", "SECURITY.md", "home"):
        expect_set(doc, r"\d+ crates[^()]*\(([^)]*)\)", facts["packages"], "crates")
    for doc in ("README.md", "overview", "home"):
        expect_set(
            doc,
            r"\d+ implementadas\s*\(([^)]*)\)",
            set(facts["implemented"]),
            "ferramentas implementadas",
        )
        expect_set(
            doc,
            r"\d+ declaradas sem implementação\s*\(([^)]*)\)",
            set(facts["not_implemented"]),
            "ferramentas declaradas sem implementação",
        )

    # Estado C0/C1: afirmação de fechamento exige evidência versionada,
    # e evidência presente exige a afirmação nas superfícies de status.
    claims = {
        "README.md": r"C0 e C1 fechados",
        "SECURITY.md": r"C0/C1 fechados",
        "home": r"C0 e C1 fechados",
        "overview": r"C0 fechado.*C1 fechado",
    }
    for doc, pattern in claims.items():
        claimed = re.search(pattern, texts[doc], re.S) is not None
        for name, evidenced in facts["milestones"].items():
            if claimed and not evidenced:
                errors.append(
                    f"{DOCS[doc]}: afirma {name} fechado sem evidência versionada"
                )
            if evidenced and not claimed:
                errors.append(
                    f"{DOCS[doc]}: evidência de {name} existe, afirmação ausente"
                )

    # Overview: bullets de crates == workspace; planejados não existem ainda.
    overview = texts["overview"]
    bullets = dict(
        re.findall(r"^- `crates/([a-z]+)` \(`(engine-[a-z]+)`\)", overview, re.M)
    )
    if bullets != facts["crates"]:
        errors.append(
            "overview: bullets de crates (diretório -> pacote) "
            f"{sorted(bullets.items())} != workspace {sorted(facts['crates'].items())}"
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
    if set(nodes.values()) != facts["packages"]:
        errors.append(
            "overview: nós do grafo "
            f"{sorted(nodes.values())} != crates {sorted(facts['packages'])}"
        )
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
