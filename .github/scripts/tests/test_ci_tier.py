"""Keep the tiers of tests.yml complete: a job no tier starts would never run."""
import importlib.util
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("ci_tier", ROOT / ".github/scripts/ci-tier.py")
tier = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tier)
WORKFLOW = (ROOT / ".github/workflows/tests.yml").read_text()
FILTERS = (ROOT / ".github/package-filters/ci-tiers.yml").read_text()
FILTER_NAMES = set(re.findall(r"^([a-z0-9-]+):$", FILTERS, re.MULTILINE))
PLANNER = [".github/workflows/tests.yml", ".github/package-filters/ci-tiers.yml", ".github/scripts/ci-tier.py"]


def started(outputs):
    return {name for name, value in outputs.items() if value}


class PlanTest(unittest.TestCase):
    def test_should_start_every_job_nightly_and_on_a_manual_run(self):
        for event in ("schedule", "workflow_dispatch"):
            outputs = tier.plan(tier.tier_of(event), "", [], [])
            self.assertEqual(started(outputs), set(outputs))
            self.assertEqual(len(outputs["test-suites"]), 3)
            self.assertEqual(len(outputs["dashmate-e2e"]), 3)

    def test_should_start_nothing_for_a_pull_request_that_changes_nothing_tested(self):
        self.assertEqual(started(tier.plan("pr", "", [], [])), set())

    def test_should_start_a_job_for_each_filter(self):
        for name in FILTER_NAMES:
            with self.subTest(filter=name):
                self.assertTrue(started(tier.plan("pr", "", [name], [])))

    def test_should_start_only_the_rust_jobs_for_a_rust_change(self):
        self.assertEqual(started(tier.plan("pr", "", [], ["dpp"])), {"rust"})

    def test_should_only_compile_for_wasm32_when_no_wasm_crate_changed(self):
        outputs = tier.plan("pr", "", ["rust-wasm-check"], ["dash-sdk"])
        self.assertEqual((outputs["rust-wasm"], outputs["rust-wasm-tests"]), (True, False))
        outputs = tier.plan("pr", "", ["rust-wasm"], ["wasm-sdk"])
        self.assertEqual((outputs["rust-wasm"], outputs["rust-wasm-tests"]), (True, True))

    def test_should_run_browser_suites_on_a_pull_request_only_for_the_suite_itself(self):
        self.assertEqual(tier.plan("pr", "", ["legacy-js-sdk"], [])["test-suites"], [tier.SUITE])
        self.assertEqual(len(tier.plan("pr", "", ["test-suite"], [])["test-suites"]), 3)

    def test_should_build_dashmate_whenever_its_end_to_end_test_runs(self):
        """That test uses a partial JS build unless a test suite runs beside it."""
        for name in FILTER_NAMES - {"dashmate-network"}:
            outputs = tier.plan("pr", "", [name], [])
            self.assertTrue(outputs["test-suites"] or not outputs["dashmate-e2e"], name)
        paths = re.findall(r"^  - (\S+)$", FILTERS.split("dashmate-network:\n", 1)[1].split("\n\n", 1)[0], re.MULTILINE)
        self.assertTrue(all(path.startswith("packages/dashmate/") for path in paths))

    def test_should_run_every_end_to_end_test_for_a_new_version(self):
        outputs = tier.plan("pr", "", ["version"], [])
        self.assertEqual((len(outputs["test-suites"]), len(outputs["dashmate-e2e"]), outputs["functional"]), (3, 3, True))

    def test_should_leave_all_but_rust_and_swift_to_the_nightly_run_after_a_merge(self):
        kept = {"rust", "swift-sdk-changed", "swift-schema"}
        self.assertEqual(started(tier.plan("push", "abc", sorted(FILTER_NAMES), ["dpp"])), kept)
        self.assertEqual(started(tier.plan("push", "abc", [], [])), set())
        # With nothing to compare with, everything a push runs has changed.
        self.assertEqual(started(tier.plan("push", "", [], [])), kept)


class LastGreenTest(unittest.TestCase):
    def test_should_take_the_newest_passed_run_the_branch_still_contains(self):
        runs = [
            {"event": "pull_request", "head_sha": "merged-elsewhere"},
            {"event": "push", "head_sha": "rewritten"},
            {"event": "schedule", "head_sha": "nightly"},
            {"event": "push", "head_sha": "older"},
        ]
        self.assertEqual(tier.last_green(runs, lambda commit: commit != "rewritten"), "nightly")
        self.assertEqual(tier.last_green([], lambda commit: True), "")


class WiringTest(unittest.TestCase):
    def test_should_define_every_filter_the_plan_reads(self):
        source = (ROOT / ".github/scripts/ci-tier.py").read_text()
        read = {name for call in re.findall(r"(?:when|off_push)\(([^)]*)\)", source) for name in re.findall(r'"([^"]+)"', call)}
        self.assertEqual(read - {"version"}, FILTER_NAMES)

    def test_should_pass_every_planned_output_to_a_job(self):
        block = WORKFLOW.split("  changes:\n", 1)[1].split("\n    outputs:\n", 1)[1].split("    steps:\n", 1)[0]
        declared = dict(re.findall(r"^      ([\w-]+): \$\{\{ (.*) \}\}$", block, re.MULTILINE))
        planned = {re.fullmatch(r"steps\.plan\.outputs\.([\w-]+)", value).group(1)
                   for value in declared.values() if value.startswith("steps.plan.")}
        # These two go to js-packages.py, which plans the JS jobs.
        self.assertEqual(planned | {"js", "js-everything"}, set(tier.plan("daily", "", [], [])))
        self.assertEqual(set(re.findall(r"needs\.changes\.outputs\.([\w-]+)", WORKFLOW)), set(declared))

    def test_should_start_the_rust_job_for_every_file_that_affects_all_crates(self):
        """A dependency bump may change nothing else, and must not pass untested."""
        patterns = FILTERS.split("rust-inputs:\n", 1)[1].split("\n\n", 1)[0]
        listed = re.findall(r"^  - (\S+)$", patterns, re.MULTILINE)
        self.assertIn("*planner", listed)
        for path in ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo/**", ".github/actions/rust/**",
                     ".github/workflows/tests-rs-workspace.yml",
                     ".github/scripts/rust-test-scope.py", ".github/runner-requirements.json"):
            self.assertIn(path, listed)
        self.assertTrue(tier.plan("pr", "", ["rust-inputs"], [])["rust"])

    def test_should_start_rust_for_the_legacy_e2e_manifest_inputs(self):
        patterns = FILTERS.split("rust-inputs:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("  - packages/platform-test-suite/test/**", patterns.splitlines())
        self.assertTrue(tier.plan("pr", "", ["rust-inputs"], [])["rust"])

    def test_should_start_jobs_for_a_change_to_the_planner(self):
        block = FILTERS.split("planner: &planner\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(re.findall(r"- (\S+)", block), PLANNER)
        starts = {section.split(":", 1)[0].splitlines()[-1] for section in re.split(r"\n\n", FILTERS) if "- *planner" in section}
        outputs = tier.plan("pr", "", sorted(starts & FILTER_NAMES), [])
        self.assertLessEqual({"rust", "rust-wasm", "swift-sdk-changed", "test-suites", "dashmate-e2e"}, started(outputs))

    def test_should_report_a_nightly_failure_of_any_job(self):
        jobs = re.findall(r"^  ([\w-]+):$", WORKFLOW.split("\njobs:\n", 1)[1], re.MULTILINE)
        report = WORKFLOW.split("  report-nightly-failure:\n", 1)[1]
        needs = re.findall(r"^      - ([\w-]+)$", report.split("    if:", 1)[0], re.MULTILINE)
        self.assertEqual(set(needs), set(jobs) - {"report-nightly-failure"})

    def test_should_let_a_run_after_a_merge_finish(self):
        self.assertIn("cancel-in-progress: ${{ github.event_name != 'push' && github.event_name != 'schedule' }}", WORKFLOW)
        self.assertIn("group: ${{ github.workflow }}-${{ github.event_name }}-${{ github.ref }}", WORKFLOW)

    def test_should_only_filter_paths_that_exist(self):
        for pattern in re.findall(r"^  - ([^*\s]\S*)$", FILTERS, re.MULTILINE):
            with self.subTest(pattern=pattern):
                self.assertTrue(any(ROOT.glob(pattern)), pattern)


if __name__ == "__main__":
    unittest.main()
