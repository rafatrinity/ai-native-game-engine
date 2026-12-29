#!/usr/bin/env python3
"""Provas negativas do validador factual de docs (issue #72, fatia 2)."""

from __future__ import annotations

import unittest
from pathlib import Path

import docs_facts

ROOT = Path(__file__).resolve().parents[2]


def mutated(rel: str, old: str, new: str) -> dict[str, str]:
    text = (ROOT / rel).read_text(encoding="utf-8")
    assert old in text, f"trecho não encontrado em {rel}: {old!r}"
    return {rel: text.replace(old, new, 1)}


class DocsFactsTest(unittest.TestCase):
    def test_real_docs_match_code(self) -> None:
        self.assertEqual(docs_facts.check_docs(ROOT), [])

    def test_wrong_crate_count_fails_naming_fact(self) -> None:
        errors = docs_facts.check_docs(
            ROOT, mutated("README.md", "10 crates", "8 crates")
        )
        self.assertTrue(any("número de crates declara 8" in e for e in errors), errors)

    def test_stale_adr_range_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT, mutated("docs/wiki/Home.md", "ADRs 0001–0011", "ADRs 0001–0009")
        )
        self.assertTrue(any("maior ADR declara 9" in e for e in errors), errors)

    def test_wrong_implemented_tool_count_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT, mutated("README.md", "5 implementadas", "7 implementadas")
        )
        self.assertTrue(
            any("ferramentas MCP implementadas declara 7" in e for e in errors), errors
        )

    def test_tool_claimed_implemented_but_not_in_code_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT,
            mutated(
                "docs/architecture/03-mcp-contract.md",
                "`scene_patch`.\n\nDeclaradas no contrato",
                "`scene_patch`, `shader_check`.\n\nDeclaradas no contrato",
            ),
        )
        self.assertTrue(any("shader_check" in e for e in errors), errors)

    def test_existing_crate_listed_as_planned_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT,
            mutated(
                "docs/architecture/00-overview.md",
                'ASSETS["engine-assets',
                'SHADERS["engine-shaders<br/>planejado"]\n        ASSETS["engine-assets',
            ),
        )
        self.assertTrue(any("engine-shaders" in e for e in errors), errors)

    def test_graph_edge_diverging_from_manifests_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT,
            mutated(
                "docs/architecture/00-overview.md",
                "    MCP --> SCENE\n",
                "    MCP --> SCENE\n    MCP --> RUNTIME\n",
            ),
        )
        self.assertTrue(any("grafo de dependências diverge" in e for e in errors), errors)

    def test_missing_fact_declaration_fails_closed(self) -> None:
        errors = docs_facts.check_docs(
            ROOT, mutated("SECURITY.md", "10 crates", "várias crates")
        )
        self.assertTrue(any("fato ausente" in e for e in errors), errors)


if __name__ == "__main__":
    unittest.main()
