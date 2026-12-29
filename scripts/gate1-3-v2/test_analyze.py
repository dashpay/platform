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
            dict(
                policy="4/5",
                fee=0,
                role="R",
                case="a",
                filler=1000,
                proc=200,
                request_wall_p95=1000,
                positions=[1, 20],
            ),
            dict(
                policy="4/5", fee=0, role="R.control.1", case="a", filler=50, proc=201, positions=[]
            ),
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

        good = dict(T=1, price=1, ceiling=True, budget=True, funded=True)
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
                request_wall_p95=2_000_000,
                positions=[10_000],
            ),
            dict(
                policy="4/5",
                fee=19_000_000,
                role="R",
                case="b",
                filler=100_000,
                proc=190_000_000,
                request_wall_p95=200_000,
                positions=[2_000],
            ),
        ]
        result = derive(rows)
        self.assertEqual(result["T"], 10_000)
        self.assertEqual(result["s"], Fraction(1, 100))
        self.assertEqual(result["legacy_price"], 19_000_000)
        self.assertEqual(result["price"], 3_800_000)
        self.assertTrue(result["funded"])
        rows[1]["proc"] = 950_000_001
        self.assertFalse(derive(rows)["ceiling"])
        self.assertFalse(derive(rows)["funded"])

    def test_same_block_erase_and_growth(self):
        from analyze import growth_steps

        row = dict(
            policy="7/8",
            fee=19_000_000,
            role="R",
            case="F5-a",
            f=5,
            filler=100_000,
            proc=200_000,
            request_wall_p95=90_000_000,
            positions=[30_000, 100_000, 210_000, 35_000],
        )
        erase = dict(row, f=6, case="F6-b", proc=20_000_000, positions=[900_000])
        other = dict(row, role="full", positions=[100], proc=900_000)
        result = derive([row, erase, other])
        self.assertEqual(result["price"], 420_000)
        self.assertEqual(result["legacy_price"], 180_000_000)
        self.assertEqual(result["s"], Fraction(1, 100))
        self.assertTrue(result["budget"])
        self.assertFalse(derive([dict(row, policy="7/7")])["budget"])
        self.assertEqual(growth_steps(row), [3])
        self.assertEqual(growth_steps(dict(row, positions=[101, 100, 300])), [])
        self.assertEqual(growth_steps(dict(row, positions=[100, 100, 301])), [3])
        self.assertEqual(growth_steps(dict(row, positions=[180000, 180000, 200001])), [3])

    def test_untreated_exact_limits_and_repeat(self):
        from analyze import unresolved, untreated

        for value in (9800, 10000, 10200):
            self.assertTrue(untreated(value, 10000))
        for value in (9799, 10201):
            self.assertFalse(untreated(value, 10000))
        base = dict(case="x", role="A", invalid_noise=True)
        repeat = dict(base, case="y", repeat_of="x", invalid_noise=False)
        self.assertEqual(unresolved([base]), 1)
        self.assertEqual(unresolved([base, dict(repeat, invalid_noise=True)]), 1)
        self.assertEqual(unresolved([base, repeat]), 0)
        self.assertEqual(unresolved([dict(base, role="B"), repeat]), 1)

    def test_confirm_decision(self):
        from analyze import verdict

        m = dict(status="complete", preset="confirm", trials=200, contaminated=False)
        good = dict(T=1, price=1, ceiling=True, budget=True, funded=True)
        self.assertEqual(verdict(m, good, 0, 0, 0, True), "PASS")
        self.assertEqual(verdict(m, good, 1, 0, 0, True), "MISS")
        self.assertEqual(verdict(m, good, 0, 0, 0, True, invalid=1), "INVALID_NOISE")
        self.assertEqual(verdict(m, dict(good, funded=False), 0, 0, 0, True), "MISS")
        for change in [dict(trials=2), dict(status="failed"), dict(contaminated=True)]:
            self.assertEqual(verdict(dict(m, **change), good, 0, 0, 0, True), "INCOMPLETE")
        self.assertEqual(verdict(m, good, 0, 0, 0, False), "INCOMPLETE")

    def test_partial_verdict_preserves_observed_misses(self):
        from analyze import verdict

        row = dict(
            policy="7/8",
            fee=19_000_000,
            role="R",
            case="first",
            f=4,
            filler=100,
            proc=100,
            request_wall_p95=1000,
            positions=[1],
        )
        for status in ("running", "deadline", "failed"):
            m = dict(status=status, preset="confirm", trials=200, contaminated=False)
            empty = derive([dict(row, positions=[])])
            self.assertEqual(verdict(m, empty, 0, 0, 0, False), "INCOMPLETE")
            self.assertEqual(verdict(m, empty, 1, 0, 0, False), "MISS")
            self.assertEqual(verdict(m, derive([row]), 0, 0, 0, False), "INCOMPLETE")
            for change in (dict(positions=[20]), dict(proc=2_000_000_000), dict(fee=0)):
                result = derive([dict(row, **change)])
                self.assertEqual(verdict(m, result, 0, 0, 0, False), "MISS")
            erase = derive([dict(row, f=6)])
            self.assertEqual(verdict(m, erase, 0, 0, 0, False), "INCOMPLETE")

    def test_confirm_matrix(self):
        from runner import matrix

        cases = list(matrix("confirm"))
        self.assertEqual(len(set(cases)), 13)
        self.assertEqual([c[-1] for c in cases if c[0] == 5], [20, 21, 22])
        self.assertEqual([c[-1] for c in cases if c[0] == 4 and c[1] == "tiny"], [5, 6, 7, None])
        self.assertIn((3, "tiny", 10, True, 9, 0, None), cases)
        self.assertIn((4, "price_upd", 3, True, 2, 0, None), cases)

    @staticmethod
    def sample(role="A", filler=100, items=100, suffix=100):
        def duration(n):
            return dict(wall=n, cpu=n)

        trace = dict(
            items=duration(items),
            scopes=duration(0),
            rewinds=[],
            grove=[],
            settlement=duration(0),
            suffix=duration(suffix),
            request=duration(500),
            filler=duration(filler),
            outer=[],
            usage={"rss": 1},
        )
        control = dict(trace, items=duration(100), filler=duration(100), suffix=duration(100))
        return dict(
            role=role,
            trial=5,
            start="start",
            end="end",
            work="work",
            paid=0,
            local=0,
            unpaid=0,
            cap=False,
            debit_base=0,
            proc=100,
            divergence=0,
            declared=0,
            target_bytes=1,
            surcharges=[],
            debit_paid=0,
            reverse=False,
            admission_gas_reserve=[],
            check_tx_first=duration(1),
            check_tx_recheck=duration(1),
            fit=dict(
                clipped=None,
                filler=dict(count=5),
                total=dict(gas=1, reserve=2),
                requested=1,
                observed=1,
            ),
            trace=trace,
            control=[control],
            negative=[],
        )

    def test_success_validity_precedes_ratios(self):
        from analyze import summarize

        case = dict(
            name="fixed",
            seed=1,
            n=10,
            f=4,
            workload="tiny",
            split=False,
            filler_count=5,
            confirm=True,
        )
        for role in ("A", "B"):
            for filler, items, suffix, gate in [
                (98, 105, 102, "pass"),
                (102, 106, 102, "MISS"),
                (100, 104, 103, "MISS"),
                (97, 120, 100, "INVALID_NOISE"),
                (103, 100, 100, "INVALID_NOISE"),
            ]:
                sample = self.sample(role, filler, items, suffix)
                row = summarize(case, "7/8", 19_000_000, role, [sample])[0]
                self.assertEqual(row["gate"], gate)
                self.assertEqual(row["untreated_filler"], filler / 100)
                if gate == "INVALID_NOISE":
                    self.assertIsNone(row["pass"])

    def test_short_replay_preserves_direct_gate(self):
        from analyze import summarize

        case = dict(
            name="fixed",
            seed=1,
            n=10,
            f=4,
            workload="tiny",
            split=False,
            filler_count=5,
            confirm=True,
        )
        for role, limit in [("R", 10), ("ordinary", 25), ("full", 25)]:
            for extra in [limit, limit + 1]:
                sample = self.sample(role, items=100 + extra)
                sample["negative"] = sample["control"]
                sample["fit"]["clipped"] = ["gas", {}, 4]
                row = summarize(case, "7/8", 19_000_000, role, [sample])[0]
                self.assertEqual(row["pass"], extra == limit)

    def test_failed_case_keeps_reports_and_limits_repeats(self):
        import json
        from argparse import Namespace
        from tempfile import TemporaryDirectory
        from unittest.mock import patch

        import runner
        from analyze import publish, summarize

        def read_case(path, case, policy, fee):
            sample = self.sample(filler=103)
            sample["fit"]["filler"]["count"] = case["filler_count"] or 8
            return summarize(case, policy, fee, "A", [sample]), []

        with TemporaryDirectory() as folder:
            out = Path(folder)
            args = Namespace(
                out_dir=out,
                rewind_fee=19_000_000,
                policy="7/8",
                trials=2,
                seed=2,
                preset="confirm",
                timeout_hours=6,
                pin_cpu=1,
            )
            cells = list(runner.matrix("confirm"))
            statuses = []

            def refresh(m, lines, rows):
                publish(out, [(lines, rows)])
                statuses.append((m["status"], len(m["cases"])))

            with (
                patch.object(runner, "snapshot", return_value={}),
                patch.object(runner, "read_case", side_effect=read_case),
                patch.object(
                    runner.subprocess,
                    "run",
                    side_effect=[None] * len(cells) + [RuntimeError("lost case")],
                ),
                patch("builtins.print"),
            ):
                ok = runner.run_policy(
                    args, args.policy, dict(source_status=""), float("inf"), refresh
                )
            self.assertFalse(ok)
            self.assertIn(("running", 1), statuses)
            self.assertEqual(statuses[-1], ("failed", len(cells)))
            m = json.loads((out / "7-8-fee19000000" / "manifest.json").read_text())
            first = m["cases"][0]
            self.assertTrue(first["name"].startswith("F4-price_upd3-split-"))
            self.assertEqual([c["name"] for c in m["cases"]], m["expected"])
            self.assertEqual(m["active"]["repeat_of"], first["name"])
            self.assertNotEqual(m["active"]["seed"], first["seed"])
            self.assertIn("lost case", m["error"])
            self.assertIn("lost case", (out / "GATE13_V2_SUMMARY.md").read_text())
            self.assertIn(first["name"], (out / "GATE13_V2_SERIES.csv").read_text())

    def test_archive_without_top_level_index(self):
        import json
        from tempfile import TemporaryDirectory

        from analyze import regenerate

        with TemporaryDirectory() as folder:
            out = Path(folder)
            child = out / "7-8-fee19000000"
            child.mkdir()
            (child / "manifest.json").write_text(
                json.dumps(dict(policy="7/8", fee=19_000_000, cases=[], status="failed"))
            )
            regenerate(out)
            self.assertIn("INCOMPLETE", (out / "GATE13_V2_SUMMARY.md").read_text())

    def test_paired_signed_extra(self):
        self.assertEqual(paired([100, 10], [98, 20]), [2, -10])
        with self.assertRaises(ValueError):
            paired([10], [])


if __name__ == "__main__":
    unittest.main()
