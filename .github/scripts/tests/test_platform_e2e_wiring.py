"""Follow the Platform E2E tier from the planner to the runner and nightly report."""
from pathlib import Path
import re
import unittest


GITHUB = Path(__file__).resolve().parents[2]
WORKFLOW = (GITHUB / "workflows/tests.yml").read_text()
TIER = "needs.changes.outputs.platform-e2e"


def block(text, key, indent):
    """Read one workflow field, including its indented continuation lines."""
    prefix = " " * indent
    _, found, value = text.partition(f"\n{prefix}{key}:")
    if not found:
        raise AssertionError(f"Missing workflow field {key}")
    return re.split(rf"\n {{0,{indent}}}\S", value, maxsplit=1)[0].strip()


def job(name):
    return block(WORKFLOW.split("\njobs:", 1)[1], name, 2)


class PlatformE2eWiringTest(unittest.TestCase):
    def test_should_start_both_builds_and_request_the_complete_js_artifact(self):
        outputs = block(job("changes"), "outputs", 4)
        self.assertIn("platform-e2e: ${{ steps.plan.outputs.platform-e2e }}", outputs)
        js = job("build-js")
        self.assertIn(f"{TIER} != ''", block(js, "if", 4))
        build_filter = block(js, "filter", 6)
        self.assertIn(f"{TIER} == '' &&", build_filter)
        self.assertIn("needs.changes.outputs.js-build-filter || ''", build_filter)
        images = job("build-images")
        self.assertIn(f"{TIER} != ''", block(images, "if", 4))
        self.assertRegex(
            block(images, "matrix", 6),
            r"- name: Platform E2E\s+image_name: platform-e2e\s+target: platform-e2e\b",
        )

    def test_should_pass_the_tier_after_both_builds_and_report_nightly_failures(self):
        runner = job("platform-e2e")
        needs = block(runner, "needs", 4)
        self.assertEqual(
            set(re.findall(r"- ([\w-]+)", needs)),
            {"changes", "build-js", "build-images", "check-secrets"},
        )
        condition = block(runner, "if", 4)
        self.assertIn("needs.check-secrets.outputs.can_build_images == 'true'", condition)
        self.assertIn(f"{TIER} != ''", condition)
        self.assertEqual(block(runner, "uses", 4), "./.github/workflows/tests-platform-e2e.yml")
        self.assertEqual(block(runner, "tier", 6), "${{ needs.changes.outputs.platform-e2e }}")
        self.assertIn("- platform-e2e", block(job("report-nightly-failure"), "needs", 4))

    def test_should_run_strictly_with_a_deadline_only_for_smoke(self):
        workflow = (GITHUB / "workflows/tests-platform-e2e.yml").read_text()
        self.assertIn("TIER: ${{ inputs.tier }}", workflow)
        self.assertIn("timeout-minutes: ${{ inputs.tier == 'smoke' && 45 || 90 }}", workflow)
        command = block(workflow, "run", 8)
        self.assertIn('"$IMAGE_ORG/platform-e2e:sha-$GITHUB_SHA"', command)
        self.assertIn("--env-file packages/rs-platform-e2e/.env", command)
        self.assertIn("deadline=()", command)
        self.assertRegex(command, r'if \[\[ "\$TIER" == smoke \]\]; then\s+deadline=\(--deadline 600\)\s+fi')
        self.assertIn('--tier "$TIER" --strict --junit /logs/platform-e2e.xml "${deadline[@]}"', command)
        self.assertIn("path: logs/platform-e2e.xml", workflow)

    def test_should_mint_on_cache_miss_and_refresh_after_either_path(self):
        action = (GITHUB / "actions/local-network/action.yaml").read_text()
        steps = dict(step.split("\n", 1) for step in action.split("\n    - name: ")[1:])
        setup = steps["Setup local network"]
        self.assertIn("        ./scripts/configure_e2e.sh --mint\n", setup)
        self.assertIn("if: steps.local-network-data.outputs.cache-hit != 'true'", setup)
        names = list(steps)
        name = "Refresh Platform E2E configuration"
        self.assertLess(names.index("Save local network data"), names.index(name))
        self.assertLess(names.index(name), names.index("Start local network"))
        refresh = steps[name]
        self.assertIn("run: ./scripts/configure_e2e.sh\n", refresh)
        self.assertNotIn("if:", refresh)


if __name__ == "__main__":
    unittest.main()
