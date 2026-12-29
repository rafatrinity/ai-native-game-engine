#!/usr/bin/env python3
"""Testes do verificador de fronteiras: python3 -m unittest discover -s .github/scripts"""
import json
import tempfile
import unittest
from pathlib import Path

import architecture_policy as ap

POLICY = {
    "crates": ["ir", "core", "mcp", "runtime", "shaders"],
    "forbidden_edges": {
        "ir": ["core", "mcp", "runtime", "shaders"],
        "core": ["mcp", "runtime", "shaders"],
        # #91: mcp é composition root e pode depender de shaders.
        "mcp": [],
        "runtime": ["mcp", "shaders"],
        "shaders": ["core", "mcp", "runtime"],
    },
    "core_crates": ["ir", "core"],
    "isolation_banned": ["tokio", "aws"],
}


def make_root(tmp: str, manifests: dict) -> Path:
    root = Path(tmp)
    (root / "architecture").mkdir()
    (root / "architecture" / "crate-boundaries.json").write_text(json.dumps(POLICY))
    (root / "Cargo.toml").write_text("[workspace]\nmembers = []\n")
    for crate in POLICY["crates"]:
        d = root / "crates" / crate
        d.mkdir(parents=True)
        (d / "Cargo.toml").write_text(manifests.get(crate, f'[package]\nname = "engine-{crate}"\n'))
    return root


class ArchitecturePolicyTest(unittest.TestCase):
    def test_clean_workspace_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"mcp": '[dependencies]\nengine-runtime = { path = "../runtime" }\n'})
            self.assertEqual(ap.check(root), [])

    def test_forbidden_edge_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"ir": '[dependencies]\nengine-core = { path = "../core" }\n'})
            violations = ap.check(root)
            self.assertEqual(len(violations), 1)
            self.assertIn("FRONTEIRA", violations[0])

    def test_alias_package_cannot_hide_edge(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"core": '[dependencies]\nrt = { package = "engine-runtime", path = "../runtime" }\n'})
            self.assertEqual(len(ap.check(root)), 1)

    def test_dev_dependency_edge_is_allowed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"runtime": '[dev-dependencies]\nengine-mcp = { path = "../mcp" }\n'})
            self.assertEqual(ap.check(root), [])

    def test_build_dependency_edge_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"runtime": '[build-dependencies]\nengine-mcp = { path = "../mcp" }\n'})
            self.assertEqual(len(ap.check(root)), 1)

    def test_core_isolation_by_segment(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"core": '[dependencies]\naws-sdk-s3 = "1"\nhypervisor-tools = "1"\n'})
            violations = ap.check(root)
            self.assertEqual(len(violations), 1)
            self.assertIn("ISOLAMENTO", violations[0])

    def test_malformed_policy_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {})
            (root / "architecture" / "crate-boundaries.json").write_text("{quebrado")
            with self.assertRaises(ap.PolicyError):
                ap.check(root)

    def test_shared_manifest_fixtures(self):
        # Paridade Python×Rust sobre manifests: os mesmos fixtures são
        # exercitados pelo teste Rust crates/core/tests/architecture.rs
        # (crate `core`, proibido de depender de engine-runtime,
        # engine-shaders e de
        # nomes com segmento `tokio`). O prefixo do nome diz o veredito:
        # isolation-*/workspace-isolation-* reprovam por isolamento,
        # edge-*/workspace-edge-* por fronteira, clean-*/workspace-clean-*
        # passam, error-* reprova como malformado (fail-closed).
        fixtures = Path(__file__).parent / "fixtures" / "manifests"
        cases = sorted(p.name for p in fixtures.iterdir())
        self.assertGreater(len(cases), 10)
        for name in cases:
            with self.subTest(fixture=name), tempfile.TemporaryDirectory() as tmp:
                path = fixtures / name
                if path.is_dir():
                    crate_toml = (path / "crate.toml").read_text()
                    root_toml = (path / "root.toml").read_text()
                else:
                    crate_toml = path.read_text()
                    root_toml = None
                root = make_root(tmp, {"core": crate_toml})
                if root_toml is not None:
                    (root / "Cargo.toml").write_text(root_toml)
                stem = name.removesuffix(".toml")
                if stem.startswith("error-"):
                    with self.assertRaises(ap.PolicyError):
                        ap.check(root)
                    continue
                violations = ap.check(root)
                if stem.startswith(("isolation-", "workspace-isolation-")):
                    self.assertTrue(
                        any("ISOLAMENTO" in v for v in violations),
                        f"{name}: esperado ISOLAMENTO, achado {violations}")
                elif stem.startswith(("edge-", "workspace-edge-")):
                    self.assertTrue(
                        any("FRONTEIRA" in v for v in violations),
                        f"{name}: esperado FRONTEIRA, achado {violations}")
                elif stem.startswith(("clean-", "workspace-clean")):
                    self.assertEqual(violations, [], f"{name} deveria passar")
                else:
                    self.fail(f"fixture sem prefixo de veredito: {name}")

    def test_mcp_may_depend_on_shaders_but_core_may_not(self):
        # Decisão da #91 (fatia 1): a aresta mcp -> shaders é permitida;
        # core -> shaders continua reprovando (fixture edge-shaders.toml
        # cobre o mesmo no caminho compartilhado).
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {
                "mcp": '[dependencies]\nengine-shaders = { path = "../shaders" }\n'})
            self.assertEqual(ap.check(root), [])
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {
                "core": '[dependencies]\nengine-shaders = { path = "../shaders" }\n'})
            violations = ap.check(root)
            self.assertEqual(len(violations), 1)
            self.assertIn("FRONTEIRA", violations[0])

    def test_real_policy_shaders_edges(self):
        # Catraca na política real: shaders proibido para núcleo, runtime,
        # export e script; permitido só para mcp (composition root, #91) e
        # render (exceção futura documentada na #88).
        root = Path(__file__).resolve().parents[2]
        policy = ap.load_policy(root)
        for crate in ("ir", "core", "physics", "scene", "runtime", "export", "script"):
            self.assertIn("shaders", policy["forbidden_edges"][crate], crate)
        for crate in ("mcp", "render"):
            self.assertNotIn("shaders", policy["forbidden_edges"][crate], crate)

    def test_shared_policy_fixtures(self):
        # Paridade Python×Rust: os mesmos fixtures são exercitados pelo
        # teste Rust crates/core/tests/architecture.rs. Só valid.json
        # pode ser aceito; todo o resto reprova nos dois caminhos.
        fixtures = Path(__file__).parent / "fixtures" / "policy"
        names = sorted(p.name for p in fixtures.glob("*.json"))
        self.assertIn("valid.json", names)
        self.assertGreater(len(names), 10)
        for name in names:
            with self.subTest(fixture=name), tempfile.TemporaryDirectory() as tmp:
                root = make_root(tmp, {})
                (root / "architecture" / "crate-boundaries.json").write_bytes(
                    (fixtures / name).read_bytes())
                if name == "valid.json":
                    ap.load_policy(root)
                else:
                    with self.assertRaises(ap.PolicyError):
                        ap.load_policy(root)


if __name__ == "__main__":
    unittest.main()
