#!/usr/bin/env python3
"""Testes dos estados do review adversarial (issue #72)."""
import os
import tempfile
import unittest
from unittest import mock

import adversarial_review as ar


class ClassifyStateTest(unittest.TestCase):
    def test_approved_is_passed(self):
        self.assertEqual(ar.classify_state("VEREDITO: APROVADO\nNenhuma", []), "passed")

    def test_blocked_is_failed(self):
        self.assertEqual(ar.classify_state("VEREDITO: BLOQUEADO", []), "failed")

    def test_no_verdict_is_not_run_never_passed(self):
        self.assertEqual(ar.classify_state("Parece bom no geral.", []), "not_run")
        self.assertEqual(ar.classify_state("", []), "not_run")
        self.assertEqual(ar.classify_state(None, []), "not_run")

    def test_contradictory_verdicts_are_not_run(self):
        text = "VEREDITO: APROVADO\nVEREDITO: BLOQUEADO"
        self.assertEqual(ar.classify_state(text, []), "not_run")

    def test_static_findings_fail_even_if_approved(self):
        self.assertEqual(ar.classify_state("VEREDITO: APROVADO", ["violação"]), "failed")


class FinishTest(unittest.TestCase):
    def run_finish(self, state):
        with tempfile.TemporaryDirectory() as tmp:
            summary = os.path.join(tmp, "summary.md")
            with mock.patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": summary}), \
                    mock.patch.object(ar, "post_or_update_comment") as post:
                code = ar.finish(state, "corpo")
            with open(summary, encoding="utf-8") as f:
                text = f.read()
            return code, text, post.call_args[0][0]

    def test_passed_is_the_only_green(self):
        code, summary, comment = self.run_finish("passed")
        self.assertEqual(code, 0)
        self.assertIn("`passed`", summary)
        self.assertIn("`passed`", comment)

    def test_not_run_is_not_green_and_says_so(self):
        code, summary, comment = self.run_finish("not_run")
        self.assertEqual(code, 1)
        self.assertIn("`not_run`", summary)
        self.assertIn("não equivale a aprovação", summary)
        self.assertIn("`not_run`", comment)

    def test_failed_is_not_green(self):
        code, _, _ = self.run_finish("failed")
        self.assertEqual(code, 1)


if __name__ == "__main__":
    unittest.main()
