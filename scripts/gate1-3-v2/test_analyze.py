"""Regression tests for exact pricing and per-policy qualification."""

import sys
import unittest
from fractions import Fraction
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from analyze import compare, derive, paired, quantile, round_fee, saturation


class AnalysisTest(unittest.TestCase):
    def test_nearest_rank(self):
        self.assertEqual(quantile(range(30, 0, -1), 95), 29)
        self.assertEqual(quantile(range(1, 31), 50), 15)
        self.assertEqual(quantile([5, 1, 2], 95), 5)
        with self.assertRaises(ValueError):
            quantile([], 95)

    def test_ceiling(self):
        self.assertEqual(round_fee(0), 0)
        self.assertEqual(round_fee(Fraction(19_000_000)), 19_000_000)
        self.assertEqual(round_fee(Fraction(190_000_001, 10)), 20_000_000)
        self.assertEqual(round_fee(Fraction(101, 100)), 2)
        self.assertEqual(round_fee(999), 1000)

    def test_thresholds(self):
        self.assertTrue(compare(105, 100, 105))
        self.assertFalse(compare(10500001, 10000000, 105))
        self.assertFalse(compare(10201, 10000, 102))
        self.assertTrue(compare(10, 100, 10))
        self.assertFalse(compare(26, 100, 25))

    def test_cost(self):
        for r, c, unpaid in [(4, 8, 3), (4, 5, 0), (7, 8, 0)]:
            self.assertEqual(
                saturation(r, c, 100, 20), (unpaid, 100 + 20 * r, (100 + 20 * r) * 28800)
            )

    def test_isolation_and_control_rate(self):
        rows = [
            dict(policy="4/5", fee=0, role="R", case="a", filler=1000, proc=200, positions=[1, 20]),
            dict(policy="4/5", fee=0, role="bare", case="a", filler=50, proc=201, positions=[]),
        ]
        result = derive(rows)
        self.assertEqual(result["price"], 81)
        self.assertEqual(result["T"], 20)
        self.assertTrue(result["budget"])
        for changed in [dict(policy="4/8"), dict(fee=1)]:
            with self.assertRaises(ValueError):
                derive(rows + [dict(rows[0], **changed)])
        self.assertFalse(derive([dict(rows[0], positions=[25])])["budget"])
        self.assertFalse(derive([dict(rows[0], policy="7/8")])["budget"])

    def test_verdict(self):
        from analyze import verdict

        good = dict(ceiling=True, budget=True, funded=True)
        m = dict(status="complete", preset="full", contaminated=False, trials=50)
        self.assertEqual(verdict(m, good, 0, 0, 0, True), "PASS")
        for key in ("budget", "ceiling"):
            self.assertEqual(verdict(m, dict(good, **{key: False}), 0, 0, 0, True), "MISS")
        for partial in [
            dict(status="failed"),
            dict(preset="pilot"),
            dict(contaminated=True),
            dict(source_status="uncommitted"),
            dict(trials=49),
        ]:
            self.assertEqual(verdict(dict(m, **partial), good, 0, 0, 0, True), "INCOMPLETE")
        self.assertEqual(verdict(m, good, 1, 0, 0, True), "MISS")
        self.assertEqual(verdict(m, good, 0, 1, 0, True), "INCOMPLETE")
        self.assertEqual(verdict(m, good, 0, 0, 1, True), "INCOMPLETE")
        self.assertEqual(verdict(m, good, 0, 0, 0, False), "INCOMPLETE")
        self.assertEqual(verdict(m, dict(good, funded=False), 0, 0, 0, True), "INCOMPLETE")

    def test_matrix_and_host_counters(self):
        from runner import dirty, matrix

        cells = list(matrix("full"))
        self.assertEqual(len(set(cells)), len(cells))
        self.assertEqual({cell[2] for cell in cells}, set(range(1, 11)))
        self.assertEqual({cell[0] for cell in cells}, set(range(1, 7)))
        self.assertEqual({cell[4] for cell in cells if cell[2] == 2}, {0, 1})
        self.assertEqual(len(list(matrix("pilot"))), 10)
        for field in ["steal", "swap_in", "swap_out", "thermal_throttle/core_throttle_count"]:
            self.assertTrue(dirty({field: 1}, {field: 2}))
            self.assertFalse(dirty({field: 1}, {field: 1}))

    def test_different_duration_and_rate_setters(self):
        rows = [
            dict(
                policy="4/5",
                fee=19_000_000,
                role="full",
                case="a",
                filler=1_000_000,
                proc=1_000_000,
                positions=[10_000],
            ),
            dict(
                policy="4/5",
                fee=19_000_000,
                role="R",
                case="b",
                filler=100_000,
                proc=190_000_000,
                positions=[2_000],
            ),
        ]
        result = derive(rows)
        self.assertEqual(result["T"], 10_000)
        self.assertEqual(result["s"], Fraction(1, 50))
        self.assertEqual(result["price"], 19_000_000)
        self.assertTrue(result["funded"])
        rows[1]["proc"] += 1
        self.assertFalse(derive(rows)["ceiling"])
        self.assertFalse(derive(rows)["funded"])

    def test_paired_signed_extra(self):
        self.assertEqual(paired([100, 10], [98, 20]), [2, -10])
        with self.assertRaises(ValueError):
            paired([10], [])


if __name__ == "__main__":
    unittest.main()
