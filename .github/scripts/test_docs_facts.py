#!/usr/bin/env python3
"""Provas negativas do validador factual de docs (issue #72, fatia 2)."""

from __future__ import annotations

import shutil
import tempfile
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

    def test_same_count_wrong_tool_identity_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT, mutated("README.md", "`scene_patch`)", "`shader_check`)")
        )
        self.assertTrue(any("identidade" in e and "shader_check" in e for e in errors), errors)

    def test_same_count_wrong_crate_identity_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT, mutated("README.md", "`engine-export`", "`engine-assets`")
        )
        self.assertTrue(any("crates" in e and "engine-assets" in e for e in errors), errors)

    def test_overview_bullet_package_mismatch_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT,
            mutated(
                "docs/architecture/00-overview.md",
                "- `crates/ir` (`engine-ir`)",
                "- `crates/ir` (`engine-core`)",
            ),
        )
        self.assertTrue(any("bullet" in e for e in errors), errors)

    def _temp_root(self) -> Path:
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp, True)
        for rel in ["Cargo.toml", *docs_facts.DOCS.values()]:
            dest = tmp / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / rel, dest)
        for manifest in ROOT.glob("crates/*/Cargo.toml"):
            dest = tmp / manifest.relative_to(ROOT)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(manifest, dest)
        for rel in [
            "crates/mcp/src/lib.rs",
            "crates/mcp/tests/c0_loop.rs",
            "crates/mcp/tests/collision_parity.rs",
            "docs/architecture/c0-execucao-registrada.md",
            "docs/architecture/07-visual-gate.md",
            "crates/render/tests/golden/c1_caixa_no_chao.png",
        ]:
            dest = tmp / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / rel, dest)
        for schema in (ROOT / "schemas/mcp/v1").glob("*.json"):
            dest = tmp / "schemas/mcp/v1" / schema.name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.touch()
        for adr in (ROOT / "docs/adr").glob("*.md"):
            dest = tmp / "docs/adr" / adr.name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.touch()
        return tmp

    def test_missing_intermediate_adr_fails(self) -> None:
        root = self._temp_root()
        (root / "docs/adr/0005-script-runtime-isolation-wasm.md").unlink()
        with self.assertRaises(docs_facts.FactError) as ctx:
            docs_facts.check_docs(root)
        self.assertIn("0005", str(ctx.exception))

    def test_orphan_response_schema_fails(self) -> None:
        root = self._temp_root()
        (root / "schemas/mcp/v1/extra-tool.response.schema.json").touch()
        with self.assertRaises(docs_facts.FactError) as ctx:
            docs_facts.check_docs(root)
        self.assertIn("extra-tool.response", str(ctx.exception))

    def test_orphan_request_schema_fails(self) -> None:
        root = self._temp_root()
        (root / "schemas/mcp/v1/extra-tool.request.schema.json").touch()
        with self.assertRaises(docs_facts.FactError) as ctx:
            docs_facts.check_docs(root)
        self.assertIn("extra-tool.request", str(ctx.exception))

    def test_target_cfg_dependency_enters_graph(self) -> None:
        root = self._temp_root()
        manifest = root / "crates/render/Cargo.toml"
        manifest.write_text(
            manifest.read_text(encoding="utf-8")
            + "\n[target.'cfg(unix)'.dependencies]\n"
            + 'engine-physics = { path = "../physics" }\n',
            encoding="utf-8",
        )
        errors = docs_facts.check_docs(root)
        self.assertTrue(
            any("engine-render" in e and "engine-physics" in e for e in errors), errors
        )

    def test_c1_claim_without_evidence_fails(self) -> None:
        root = self._temp_root()
        (root / "crates/render/tests/golden/c1_caixa_no_chao.png").unlink()
        errors = docs_facts.check_docs(root)
        self.assertTrue(any("C1" in e for e in errors), errors)

    def test_empty_or_invalid_evidence_content_fails(self) -> None:
        # Evidência presente mas vazia/inválida reprova sem remover arquivo:
        # existência não prova C0/C1, conteúdo sim.
        cases = [
            ("docs/architecture/c0-execucao-registrada.md", b""),
            ("docs/architecture/c0-execucao-registrada.md", b"# C0\nsem resultado\n"),
            ("crates/mcp/tests/c0_loop.rs", b""),
            ("crates/mcp/tests/c0_loop.rs", b"fn helper() {}\n"),
            ("crates/mcp/tests/collision_parity.rs", b""),
            ("crates/mcp/tests/collision_parity.rs", b"// #[test]\n// fn fake() {}\n"),
            ("crates/render/tests/golden/c1_caixa_no_chao.png", b""),
            ("crates/render/tests/golden/c1_caixa_no_chao.png", b"not a png at all"),
            ("docs/architecture/07-visual-gate.md", b""),
            ("docs/architecture/07-visual-gate.md", b"# Gate visual\n"),
        ]
        for rel, content in cases:
            with self.subTest(rel=rel, content=content[:20]):
                root = self._temp_root()
                (root / rel).write_bytes(content)
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn(rel, str(ctx.exception))

    def test_png_with_wrong_dimensions_fails(self) -> None:
        root = self._temp_root()
        png = root / "crates/render/tests/golden/c1_caixa_no_chao.png"
        data = bytearray(png.read_bytes())
        data[16:20] = (64).to_bytes(4, "big")  # largura do IHDR: 128 -> 64
        png.write_bytes(bytes(data))
        with self.assertRaises(docs_facts.FactError) as ctx:
            docs_facts.check_docs(root)
        self.assertIn("c1_caixa_no_chao.png", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
