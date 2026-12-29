"""Follow the Platform Test Suite tier from the planner to the runner and nightly report."""
from pathlib import Path
import re
import unittest


GITHUB = Path(__file__).resolve().parents[2]
WORKFLOW = (GITHUB / "workflows/tests.yml").read_text()
RUNNER = (GITHUB / "workflows/tests-platform-test-suite.yml").read_text()
STEPS = dict(step.split("\n", 1) for step in RUNNER.split("\n      - name: ")[1:])
TIER = "needs.changes.outputs.platform-test-suite"


def block(text, key, indent):
    """Read one workflow field, including its indented continuation lines."""
    prefix = " " * indent
    _, found, value = text.partition(f"\n{prefix}{key}:")
    if not found:
        raise AssertionError(f"Missing workflow field {key}")
    return re.split(rf"\n {{0,{indent}}}\S", value, maxsplit=1)[0].strip()


def job(name):
    return block(WORKFLOW.split("\njobs:", 1)[1], name, 2)


def tier_values(expression):
    match = re.fullmatch(r"\$\{\{ inputs\.tier == 'smoke' && (\d+) \|\| (\d+) \}\}", expression)
    if not match:
        raise AssertionError(f"Expected smoke and full values in {expression}")
    return tuple(map(int, match.groups()))


class PlatformTestSuiteWiringTest(unittest.TestCase):
    def test_should_omit_debug_info_only_for_the_ci_test_runner_image(self):
        image = (GITHUB / "workflows/tests-build-image.yml").read_text()
        args = block(image, "build_args", 10)
        self.assertIn("${{ inputs.build_args }}", args)
        self.assertIn("inputs.target == 'platform-test-suite' && 'CARGO_PROFILE_DEV_DEBUG=0' || ''", args)
        dockerfile = (GITHUB.parent / "Dockerfile").read_text()
        builder = dockerfile.split("FROM deps AS build-platform-test-suite\n", 1)[1].split("\nFROM ", 1)[0]
        self.assertIn("\nARG CARGO_PROFILE_DEV_DEBUG\n", builder.split("cargo chef cook", 1)[0])

    def test_should_remove_the_legacy_suite_matrix(self):
        self.assertNotIn("test-suites", WORKFLOW)
        self.assertNotIn("tests-test-suite.yml", WORKFLOW)
        self.assertNotIn("release-test-suite-image", (GITHUB / "workflows/release.yml").read_text())

    def test_should_keep_the_single_node_checks_without_the_retired_suite(self):
        caller = job("single-node-test-suite")
        self.assertEqual(block(caller, "uses", 4), "./.github/workflows/tests-single-node.yml")
        single = (GITHUB / "workflows/tests-single-node.yml").read_text()
        self.assertNotIn("@dashevo/platform-test-suite", single)
        self.assertIn("node_count: 1\n", single)
        for command in (
            "yarn workspace @dashevo/wallet-lib test:functional",
            "yarn workspace dash test:functional",
            "yarn workspace @dashevo/wasm-sdk test:functional",
            "yarn workspace dashmate run mocha test/e2e/localNetwork.spec.js",
        ):
            with self.subTest(command=command):
                self.assertIn(command, single)

    def test_should_start_both_builds_and_forward_the_planned_js_filter(self):
        outputs = block(job("changes"), "outputs", 4)
        self.assertIn("platform-test-suite: ${{ steps.plan.outputs.platform-test-suite }}", outputs)
        js = job("build-js")
        self.assertIn(f"{TIER} != ''", block(js, "if", 4))
        planner = job("changes").split("id: js-jobs", 1)[1]
        self.assertIn("PLATFORM_TEST_SUITE: ${{ steps.plan.outputs.platform-test-suite }}", planner)
        self.assertIn("FUNCTIONAL: ${{ steps.plan.outputs.functional }}", planner)
        self.assertEqual(block(js, "filter", 6), "${{ needs.changes.outputs.js-build-filter }}")
        images = job("build-images")
        self.assertIn(f"{TIER} != ''", block(images, "if", 4))
        self.assertNotIn("platform-test-suite", block(images, "matrix", 6))

    def test_should_only_build_the_runner_image_for_the_platform_test_suite(self):
        image = job("build-suite-image")
        self.assertEqual(block(image, "needs", 4), block(job("build-images"), "needs", 4))
        self.assertEqual(
            " ".join(block(image, "if", 4).split()),
            f">- needs.check-secrets.outputs.can_build_images == 'true' && {TIER} != ''",
        )
        self.assertEqual(block(image, "uses", 4), "./.github/workflows/tests-build-image.yml")
        self.assertEqual(block(image, "image_name", 6), "platform-test-suite")
        self.assertEqual(block(image, "target", 6), "platform-test-suite")
        for name in ("dashmate-e2e-tests", "single-node-test-suite", "test-functional"):
            needs = block(job(name), "needs", 4)
            self.assertIn("build-images", needs)
            self.assertNotIn("build-suite-image", needs)
        for name in ("record-full-ci", "report-nightly-failure"):
            self.assertIn("- build-suite-image", block(job(name), "needs", 4))

    def test_should_pass_the_tier_after_all_builds_and_report_nightly_failures(self):
        runner = job("platform-test-suite")
        needs = block(runner, "needs", 4)
        self.assertEqual(
            set(re.findall(r"- ([\w-]+)", needs)),
            {"changes", "build-js", "build-images", "build-suite-image", "check-secrets"},
        )
        condition = block(runner, "if", 4)
        self.assertIn("needs.check-secrets.outputs.can_build_images == 'true'", condition)
        self.assertIn("needs.build-js.result == 'success'", condition)
        self.assertIn("needs.build-images.result == 'success'", condition)
        self.assertIn("needs.build-suite-image.result == 'success'", condition)
        self.assertIn(f"{TIER} != ''", condition)
        self.assertEqual(block(runner, "uses", 4), "./.github/workflows/tests-platform-test-suite.yml")
        self.assertEqual(block(runner, "tier", 6), "${{ needs.changes.outputs.platform-test-suite }}")
        self.assertIn("- platform-test-suite", block(job("report-nightly-failure"), "needs", 4))

    def test_should_leave_twenty_minutes_for_setup_and_reporting_in_each_tier(self):
        limits = tier_values(block(RUNNER, "timeout-minutes", 4))
        deadlines = tier_values(block(STEPS["Run Platform Test Suite"], "DEADLINE", 10))
        for tier, minutes, seconds in zip(("smoke", "full"), limits, deadlines):
            with self.subTest(tier=tier):
                self.assertGreaterEqual(minutes * 60 - seconds, 20 * 60)
        self.assertEqual(limits, (45, 90))
        self.assertEqual(deadlines, (600, 4200))

    def test_should_run_strictly_with_the_selected_deadline(self):
        run = STEPS["Run Platform Test Suite"]
        self.assertIn("TIER: ${{ inputs.tier }}", run)
        command = block(run, "run", 8)
        self.assertIn('"$IMAGE_ORG/platform-test-suite:sha-$GITHUB_SHA"', command)
        self.assertIn("--env-file packages/rs-test-suite/.env", command)
        self.assertIn('--tier "$TIER" --strict --junit /logs/platform-test-suite.xml --deadline "$DEADLINE"', command)

    def test_should_propagate_runner_failures(self):
        self.assertNotIn("continue-on-error:", STEPS["Run Platform Test Suite"])
        self.assertNotRegex(block(STEPS["Run Platform Test Suite"], "run", 8), r"\|\|\s*true\b")

    def test_should_upload_after_success_or_failure_but_skip_after_setup_failure(self):
        self.assertIn("id: runner", STEPS["Run Platform Test Suite"])
        self.assertIn("if: ${{ !cancelled() && steps.runner.outcome != 'skipped' }}", STEPS["Upload JUnit report"])

    def test_should_replace_the_junit_report_on_rerun(self):
        upload = STEPS["Upload JUnit report"]
        self.assertIn("path: logs/platform-test-suite.xml", upload)
        self.assertIn("overwrite: true", upload)

    def test_should_invalidate_both_network_caches_when_either_mint_changes(self):
        keys = []
        for path in ("actions/local-network/action.yaml", "workflows/tests-dashmate.yml"):
            workflow = (GITHUB / path).read_text()
            key, = re.findall(r"^ +key: (local-network-volumes/.*)$", workflow, re.MULTILINE)
            keys.append(key)
            with self.subTest(path=path):
                self.assertIn("'scripts/configure_legacy_js_faucet.sh'", key)
                self.assertIn("'scripts/configure_e2e.sh'", key)
        action, dashmate = keys
        # Dashmate restores the network the action saves with its default inputs.
        inputs = block((GITHUB / "actions/local-network/action.yaml").read_text(), "inputs", 0)
        for name in ("node_count", "mining_interval_in_seconds"):
            default = block(block(inputs, name, 2), "default", 4).strip('"')
            action = action.replace("${{ inputs.%s }}" % name, default)
        self.assertEqual(action, dashmate)

    def test_should_mint_on_cache_miss_and_refresh_after_either_path(self):
        action = (GITHUB / "actions/local-network/action.yaml").read_text()
        steps = dict(step.split("\n", 1) for step in action.split("\n    - name: ")[1:])
        setup = steps["Setup local network"]
        self.assertIn("        ./scripts/configure_legacy_js_faucet.sh\n", setup)
        self.assertIn("        ./scripts/configure_e2e.sh --mint\n", setup)
        self.assertIn("if: steps.local-network-data.outputs.cache-hit != 'true'", setup)
        names = list(steps)
        name = "Refresh Platform Test Suite configuration"
        self.assertLess(names.index("Save local network data"), names.index(name))
        self.assertLess(names.index(name), names.index("Start local network"))
        refresh = steps[name]
        self.assertIn("run: ./scripts/configure_e2e.sh\n", refresh)
        self.assertNotIn("if:", refresh)


if __name__ == "__main__":
    unittest.main()
