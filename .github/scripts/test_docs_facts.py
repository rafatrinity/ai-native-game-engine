#!/usr/bin/env python3
"""Provas negativas do validador factual de docs (issue #72, fatia 2)."""

from __future__ import annotations

import binascii
import hashlib
import re
import shutil
import struct
import tempfile
import unittest
import zlib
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
            ROOT, mutated("README.md", "7 implementadas", "8 implementadas")
        )
        self.assertTrue(
            any("ferramentas MCP implementadas declara 8" in e for e in errors), errors
        )

    def test_tool_claimed_implemented_but_not_in_code_fails(self) -> None:
        errors = docs_facts.check_docs(
            ROOT,
            mutated(
                "docs/architecture/03-mcp-contract.md",
                "`shader_check`,\n`render_capture`.\n\nDeclaradas no contrato",
                "`shader_check`, `render_capture`, `regression_diff`.\n\nDeclaradas no contrato",
            ),
        )
        self.assertTrue(any("regression_diff" in e for e in errors), errors)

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
            ROOT, mutated("README.md", "`render_capture`)", "`regression_diff`)")
        )
        self.assertTrue(any("identidade" in e and "regression_diff" in e for e in errors), errors)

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
            "docs/architecture/c0-execucao-registrada-evidencia.md",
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

    def test_rust_test_only_in_comment_or_string_fails(self) -> None:
        cases = [
            "/* #[test]\nfn fake() {} */\n",
            "/* externo /* interno */\n#[test]\nfn fake() {} */\n",
            'const S: &str = "#[test] fn fake() {}";\n',
            'const S: &str = r#"#[test]\nfn fake() {}"#;\n',
            'const S: &[u8] = br##"#[test] fn fake() {}"##;\n',
            "const C: char = '#';\n// #[test]\n// fn fake() {}\n",
        ]
        for content in cases:
            with self.subTest(content=content[:30]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("collision_parity.rs", str(ctx.exception))

    def test_rust_test_after_tricky_literals_passes(self) -> None:
        root = self._temp_root()
        (root / "crates/mcp/tests/collision_parity.rs").write_text(
            'const A: &str = "// não é comentário /* nem bloco";\n'
            "const B: &str = r#\"aspas \" e #[test] falso\"#;\n"
            "const C: char = '\\'';\n"
            "fn helper<'a>(value: &'a str) -> &'a str { value }\n"
            "#[test]\nfn real() { assert_eq!(helper(A), A); }\n",
            encoding="utf-8",
        )
        self.assertEqual(docs_facts.check_docs(root), [])

    def test_disabled_rust_test_does_not_count_as_evidence(self) -> None:
        skipping = "#[ig" + "nore]"
        skipping_reason = "#[ig" + 'nore = "motivo"]'
        cases = [
            "#[cfg(any())]\n#[test]\nfn fake() {}\n",
            "#[test]\n#[cfg(any())]\nfn fake() {}\n",
            "#[cfg(not(test))]\n#[test]\nfn fake() {}\n",
            f"{skipping}\n#[test]\nfn fake() {{}}\n",
            f"#[test]\n{skipping}\nfn fake() {{}}\n",
            f"#[test]\n{skipping_reason}\nfn fake() {{}}\n",
            "#[cfg_attr(all(), ig" + "nore)]\n#[test]\nfn fake() {}\n",
            "#[test]\n#[cfg_attr(test, ig" + "nore)]\nfn fake() {}\n",
            '#[cfg_attr(feature = "x", ig' + "nore)]\n#[test]\nfn fake() {}\n",
            "#[cfg_attr(any(), test)]\nfn fake() {}\n",
            'const S: &str = r"#[test] fn fake() {}";\n',
            'const S: &[u8] = br"#[test] fn fake() {}";\n',
        ]
        for content in cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("collision_parity.rs", str(ctx.exception))

    def test_namespaced_test_attribute_does_not_count(self) -> None:
        # Só o #[test] nativo (path exatamente "test") é evidência;
        # atributo namespaced de framework não permitido não conta,
        # nem direto nem via cfg_attr.
        cases = [
            "#[bogus::test]\nfn fake() {}\n",
            "#[bogus :: test]\nfn fake() {}\n",
            "#[a::b::test]\nfn fake() {}\n",
            "#[cfg_attr(all(), bogus::test)]\nfn fake() {}\n",
            "#[cfg_attr(test, bogus::test)]\nfn fake() {}\n",
        ]
        for content in cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("collision_parity.rs", str(ctx.exception))

    def test_test_inside_macro_rules_or_invocation_does_not_count(self) -> None:
        # Token tree de macro_rules! não é código executável: macro
        # não invocada não gera teste, e teste gerado por invocação
        # não é evidência direta (política conservadora).
        cases = [
            "macro_rules! gen { () => { #[test] fn fake() {} } }\n",
            "macro_rules! gen { () => { #[test] fn fake() {} } }\ngen!();\n",
            "macro_rules! gen(() => { #[test] fn fake() {} });\n",
            "macro_rules! gen[() => { #[test] fn fake() {} }];\n",
            "#[macro_export]\nmacro_rules! gen {\n"
            "    () => { #[test] fn fake() {} };\n"
            "    ($n:ident) => { #[test] fn $n() {} };\n"
            "}\n",
            "gen! { #[test] fn fake() {} }\n",
            "crate::gen! { #[test] fn fake() {} }\n",
            "gen!(#[test] fn fake() {});\n",
        ]
        for content in cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("collision_parity.rs", str(ctx.exception))

    def test_non_plain_fn_test_attribute_does_not_count(self) -> None:
        # O harness nativo só executa fn comum: qualificadores que
        # mudam a forma de chamada/retorno não são evidência.
        cases = [
            "#[test]\nasync fn fake() {}\n",
            "#[test]\npub async fn fake() {}\n",
            "#[test]\nunsafe fn fake() {}\n",
            "#[test]\nasync unsafe fn fake() {}\n",
            "#[test]\nconst fn fake() {}\n",
            "#[test]\nconst unsafe fn fake() {}\n",
            '#[test]\nextern "C" fn fake() {}\n',
            "#[test]\nextern fn fake() {}\n",
        ]
        for content in cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("collision_parity.rs", str(ctx.exception))

    def test_unicode_macro_names_do_not_count_but_unicode_fn_does(self) -> None:
        # Identificadores Rust são Unicode XID: macro com nome
        # Unicode continua sendo macro (token tree apagado), e fn
        # real com nome Unicode continua sendo teste executável.
        fake_cases = [
            "macro_rules! geração { () => { #[test] fn fake() {} } }\n",
            "macro_rules! geração { () => { #[test] fn fake() {} } }\n"
            "geração!();\n",
            "geração! { #[test] fn fake() {} }\n",
            "crate::geração! { #[test] fn fake() {} }\n",
            "macro_rules! α { () => { #[test] fn fake() {} } }\n",
            "变量! { #[test] fn fake() {} }\n",
            "ge\u0301n! { #[test] fn fake() {} }\n",
        ]
        for content in fake_cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("collision_parity.rs", str(ctx.exception))
        real_cases = [
            "#[test]\nfn válido() {}\n",
            "#[test]\nfn 变量() {}\n",
            "#[test]\nfn ge\u0301n() {}\n",
            "geração! { #[test] fn fake() {} }\n"
            "#[test]\nfn válido() {}\n",
        ]
        for content in real_cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                self.assertEqual(docs_facts.check_docs(root), [])

    def test_real_test_beside_macro_or_namespaced_attr_passes(self) -> None:
        cases = [
            "macro_rules! gen { () => { #[test] fn fake() {} } }\n"
            "#[test]\nfn real() {}\n",
            "gen! { #[test] fn fake() {} }\n#[test]\nfn real() {}\n",
            "#[bogus::test]\nfn fake() {}\n#[test]\nfn real() {}\n",
            "#[test]\nfn real() { assert_eq!(vec![1, 2].len(), 2); }\n",
        ]
        for content in cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                self.assertEqual(docs_facts.check_docs(root), [])

    def test_enabled_rust_test_beside_disabled_or_raw_string_passes(self) -> None:
        cases = [
            "#[cfg(any())]\n#[test]\nfn off() {}\n#[test]\nfn real() {}\n",
            "#[cfg(test)]\n#[test]\nfn real() {}\n",
            "#[cfg_attr(any(), ig" + "nore)]\n#[test]\nfn real() {}\n",
            'const S: &str = r"// #[test] fn fake() {} /*";\n'
            "#[test]\nfn real() { assert!(!S.is_empty()); }\n",
        ]
        for content in cases:
            with self.subTest(content=content[:40]):
                root = self._temp_root()
                (root / "crates/mcp/tests/collision_parity.rs").write_text(
                    content, encoding="utf-8"
                )
                self.assertEqual(docs_facts.check_docs(root), [])

    def _rewrite_png(
        self, root: Path, data: bytes, dims: tuple[int, int] | None = None
    ) -> None:
        (root / "crates/render/tests/golden/c1_caixa_no_chao.png").write_bytes(data)
        gate = root / "docs/architecture/07-visual-gate.md"
        text = gate.read_text(encoding="utf-8")
        text = re.sub(
            r"sha256\s*`[0-9a-f]{64}`",
            f"sha256 `{hashlib.sha256(data).hexdigest()}`",
            text,
            count=1,
        )
        if dims is not None:
            text = re.sub(
                r"\(128×96,", f"({dims[0]}×{dims[1]},", text, count=1
            )
        gate.write_text(text, encoding="utf-8")

    @staticmethod
    def _chunk(kind: bytes, payload: bytes) -> bytes:
        crc = binascii.crc32(kind + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", crc)

    def _png(
        self,
        idat_payload: bytes,
        *,
        iend: bool = True,
        width: int = 128,
        height: int = 96,
    ) -> bytes:
        ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
        data = b"\x89PNG\r\n\x1a\n" + self._chunk(b"IHDR", ihdr)
        if idat_payload:
            data += self._chunk(b"IDAT", idat_payload)
        if iend:
            data += self._chunk(b"IEND", b"")
        return data

    def test_structurally_invalid_png_fails_despite_declared_sha(self) -> None:
        raw = b"".join(b"\x00" + bytes(128 * 4) for _ in range(96))
        valid = self._png(zlib.compress(raw))
        bad_crc = bytearray(valid)
        bad_crc[50] ^= 0xFF  # dentro do payload do IDAT, CRC não confere
        bad_filter = bytearray(raw)
        bad_filter[0] = 9
        cases = [
            (self._png(b"", iend=False), "IEND"),
            (self._png(b""), "IDAT ausente"),
            (valid[:-10], "truncado"),
            (valid + b"lixo", "lixo após o IEND"),
            (bytes(bad_crc), "CRC do chunk IDAT"),
            (self._png(b"isto nao e zlib"), "fluxo zlib"),
            (self._png(zlib.compress(raw[:100])), "scanlines com 100 bytes"),
            (self._png(zlib.compress(bytes(bad_filter))), "filtro de scanline"),
        ]
        for data, reason in cases:
            with self.subTest(reason=reason):
                root = self._temp_root()
                self._rewrite_png(root, data)
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn(reason, str(ctx.exception))

    def test_zero_dimension_png_fails_despite_doc_and_sha(self) -> None:
        for width, height in [(0, 96), (128, 0), (0, 0)]:
            with self.subTest(width=width, height=height):
                root = self._temp_root()
                data = self._png(
                    zlib.compress(b""), width=width, height=height
                )
                self._rewrite_png(root, data, dims=(width, height))
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertIn("dimensões inválidas", str(ctx.exception))

    def test_rebuilt_valid_png_passes(self) -> None:
        root = self._temp_root()
        raw = b"".join(b"\x00" + bytes(128 * 4) for _ in range(96))
        self._rewrite_png(root, self._png(zlib.compress(raw)))
        self.assertEqual(docs_facts.check_docs(root), [])

    def test_invented_c0_hash_fails_both_directions(self) -> None:
        invented = "sha256:" + "0" * 64
        cases = [
            # Hash inventado no resumo: não consta na evidência bruta.
            (
                "docs/architecture/c0-execucao-registrada.md",
                "sha256:94fae536186fa977beec89a48fa58b944c236aead997dc0b9984a64e829db128",
                invented,
            ),
            # Hash inventado na evidência bruta: ausente no resumo.
            (
                "docs/architecture/c0-execucao-registrada-evidencia.md",
                "- `world_state_hash`: `sha256:94fae536186fa977beec89a48fa58b944c236aead997dc0b9984a64e829db128`",
                f"- `world_state_hash`: `{invented}`",
            ),
        ]
        for rel, old, new in cases:
            with self.subTest(rel=rel):
                root = self._temp_root()
                path = root / rel
                text = path.read_text(encoding="utf-8")
                self.assertIn(old, text)
                path.write_text(text.replace(old, new, 1), encoding="utf-8")
                with self.assertRaises(docs_facts.FactError) as ctx:
                    docs_facts.check_docs(root)
                self.assertTrue(
                    "world_state_hash" in str(ctx.exception)
                    or "0" * 64 in str(ctx.exception),
                    str(ctx.exception),
                )

    def test_orphan_c0_hash_in_summary_fails(self) -> None:
        root = self._temp_root()
        path = root / "docs/architecture/c0-execucao-registrada.md"
        path.write_text(
            path.read_text(encoding="utf-8")
            + "\n- extra: `sha256:" + "f" * 64 + "`\n",
            encoding="utf-8",
        )
        with self.assertRaises(docs_facts.FactError) as ctx:
            docs_facts.check_docs(root)
        self.assertIn("sem campo declarado", str(ctx.exception))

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
