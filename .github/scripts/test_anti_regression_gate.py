#!/usr/bin/env python3
"""Testes do parser de layer declarada (tracking sem duplicacao, issue #129)."""
import unittest

from anti_regression_gate import KNOWN_LAYERS, parse_declared_layers


class ParseDeclaredLayersTest(unittest.TestCase):
    def test_layer_pura_no_bloco_yaml(self):
        body = "Refs #129\n\n```yaml\nlayer: ci\nin_scope:\n  - \".github/**\"\n```\n"
        self.assertEqual(parse_declared_layers(body), ["ci"])

    def test_sem_bloco_yaml(self):
        self.assertEqual(parse_declared_layers("Refs #129, sem escopo"), [])

    def test_bloco_sem_layer(self):
        self.assertEqual(parse_declared_layers("```yaml\nin_scope:\n  - \"x\"\n```"), [])

    def test_multiplas_layers(self):
        body = "```yaml\nlayer: ci, render\nin_scope:\n  - \"x\"\n```"
        self.assertEqual(parse_declared_layers(body), ["ci", "render"])

    def test_prefixo_legado_normalizado(self):
        body = "```yaml\nlayer: layer:ci\nin_scope:\n  - \"x\"\n```"
        self.assertEqual(parse_declared_layers(body), ["ci"])

    def test_camadas_conhecidas_batem_com_project(self):
        self.assertEqual(
            KNOWN_LAYERS,
            {"ai-mcp", "architecture", "assets", "audio", "ci", "cli", "cloud",
             "core", "export", "ir", "physics", "render", "runtime", "scene",
             "script", "shaders", "stream"},
        )


if __name__ == "__main__":
    unittest.main()
