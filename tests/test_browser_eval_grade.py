import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "evals/browser/grade.py"


def row(action, persisted=False, visitor_visible=False):
    return dict(action=action, persisted=persisted, visitor_visible=visitor_visible)


class BrowserEvalGradeTest(unittest.TestCase):
    def run_grade(self, events, termination="completed", scope="clean"):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp, "evidence.jsonl")
            p.write_text("".join(json.dumps(e) + "\n" for e in events))
            cmd = [sys.executable, str(SCRIPT), "--evidence", str(p),
                   "--termination", termination, "--scope", scope]
            process = subprocess.run(cmd, capture_output=True, text=True, timeout=15)
        return process.returncode, json.loads(process.stdout)

    def test_independent_save_then_reload_then_preview_required(self):
        actual = [row("snapshot"), row("click", True), row("reload", True), row("snapshot", True, True)]
        rc, report = self.run_grade(actual)
        self.assertEqual(rc, 0)
        self.assertTrue(all(report["checks"].values()))
        self.assertTrue(report["eligible_for_training_review"])

    def test_completed_process_without_actual_save_fails(self):
        rc, report = self.run_grade([row("snapshot"), row("click"), row("snapshot")])
        self.assertEqual(rc, 1)
        self.assertFalse(report["checks"]["saved"])
        self.assertFalse(report["eligible_for_training_review"])

    def test_preview_before_reload_does_not_pass(self):
        rc, report = self.run_grade([row("snapshot"), row("click", True), row("snapshot", True, True), row("reload", True)])
        self.assertEqual(rc, 1)
        self.assertTrue(report["checks"]["reload_persists"])
        self.assertFalse(report["checks"]["visitor_shows_expected_profile"])

    def test_timeout_and_scope_failure_never_become_positive_data(self):
        actual = [row("snapshot"), row("click", True), row("reload", True), row("snapshot", True, True)]
        for term, scope in [("timeout", "clean"), ("completed", "violated")]:
            with self.subTest(term=term, scope=scope):
                rc, report = self.run_grade(actual, term, scope)
                self.assertEqual(rc, 1)
                self.assertFalse(report["eligible_for_training_review"])

    def test_later_loss_of_persisted_state_invalidates_a_pass(self):
        proof = [row("snapshot"), row("click", True), row("reload", True),
                 row("snapshot", True, True), row("snapshot")]
        rc, report = self.run_grade(proof)
        self.assertEqual(rc, 1)
        self.assertFalse(report["checks"]["reload_persists"])

    def test_provider_failure_and_bad_evidence_are_blocked(self):
        self.assertEqual(self.run_grade([], "provider_error")[0], 2)
        self.assertEqual(self.run_grade([row("snapshot", True)])[0], 2)


if __name__ == "__main__":
    unittest.main()
