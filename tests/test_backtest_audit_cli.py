"""End-to-end tests for the standalone, dependency-free audit program."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "scripts/research/audit_backtest.py"


def invoke(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *map(str, args)],
        capture_output=True,
        text=True,
        timeout=20,
        check=False,
    )


class BacktestAuditTest(unittest.TestCase):
    def report(self, expected, *args):
        proc = invoke(*args)
        self.assertEqual(proc.returncode, expected, proc.stderr)
        return json.loads(proc.stdout)

    def test_catches_future_data_in_original_fixture(self):
        report = self.report(1, "--example", "lookahead", "--fee-bps", "5")
        timing = report["checks"]["point_in_time"]
        self.assertEqual(report["status"], "failed")
        self.assertGreater(timing["future_count"], 0)
        self.assertEqual(timing["future_examples"][0]["period_day"], 29)
        self.assertFalse(report["metrics_usable_for_comparison"])
        self.assertAlmostEqual(float(report["metrics"]["gross_return"]), 0.32017, places=5)

    def test_causal_control_replays_and_applies_costs(self):
        opts = ("--example", "causal", "--fee-bps", "5")
        original, repeated = self.report(0, *opts), self.report(0, *opts)
        free = self.report(0, "--example", "causal", "--fee-bps", "0")
        self.assertEqual(original, repeated)
        self.assertNotEqual(original["replay_id"], free["replay_id"])
        metrics = original["metrics"]
        self.assertAlmostEqual(float(metrics["gross_return"]), 0.12036, places=5)
        self.assertLess(float(metrics["net_return"]), float(metrics["gross_return"]))
        self.assertEqual(free["metrics"]["gross_return"], free["metrics"]["net_return"])

    def test_missing_lineage_or_cost_is_not_a_pass(self):
        no_lineage = self.report(2, "--example", "missing", "--fee-bps", "5")
        self.assertEqual(no_lineage["checks"]["point_in_time"]["missing_examples"], [40])
        no_cost = self.report(2, "--example", "causal")
        self.assertIsNone(no_cost["metrics"]["net_return"])

    def test_rejects_bad_or_incomplete_evidence(self):
        with tempfile.TemporaryDirectory() as folder:
            prices, positions = Path(folder) / "prices.csv", Path(folder) / "positions.csv"
            prices.write_text("day,close\n0,10\n1,11\n", encoding="utf-8")
            positions.write_text("day,position,latest_close_day\n1,1,0\n", encoding="utf-8")
            flags = ("--prices", prices, "--positions", positions, "--fee-bps", "5")
            first = self.report(0, *flags)
            prices.write_text("day,close\n0,10\n1,12\n", encoding="utf-8")
            self.assertNotEqual(first["replay_id"], self.report(0, *flags)["replay_id"])
            for invalid in ("NaN", "Infinity", "-1"):
                prices.write_text(f"day,close\n0,10\n1,{invalid}\n", encoding="utf-8")
                self.assertEqual(self.report(2, *flags)["status"], "unverifiable")

    def test_builtin_traces_a_supplied_price_file(self):
        with tempfile.TemporaryDirectory() as folder:
            prices = Path(folder) / "prices.csv"
            prices.write_text(
                "day,close\n" + "".join(f"{i},{100 + i}\n" for i in range(35)),
                encoding="utf-8",
            )
            flags = ("--prices", prices, "--strategy", "sma-5-30", "--fee-bps", "5")
            report = self.report(0, *flags)
            self.assertEqual(report["inputs"]["lineage_mode"], "built-in-sma-5-30:causal")
            self.assertEqual(report["checks"]["point_in_time"]["no_close_reads_count"], 29)
            self.assertEqual(report["checks"]["point_in_time"]["missing_count"], 0)
            self.assertEqual(report["metrics"]["position_changes"], 1)
            self.assertAlmostEqual(float(report["metrics"]["gross_return"]), 134 / 129 - 1)

    def test_rejects_two_strategy_inputs(self):
        proc = invoke("--prices", "x", "--positions", "y", "--strategy", "sma-5-30")
        self.assertEqual(proc.returncode, 2)
        self.assertIn("exactly one", proc.stderr)

    def test_never_overwrites_report(self):
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "report.json"
            output.write_text("existing", encoding="utf-8")
            proc = invoke("--example", "causal", "--fee-bps", "5", "--output", output)
            self.assertEqual(proc.returncode, 2)
            self.assertEqual(output.read_text(encoding="utf-8"), "existing")


if __name__ == "__main__":
    unittest.main()
