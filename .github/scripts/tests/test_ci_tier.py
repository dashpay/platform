"""Keep the tiers of tests.yml complete: a job no tier starts would never run."""
import http.client
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from unittest import mock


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
            self.assertEqual(outputs["platform-test-suite"], "full")
            self.assertNotIn("test-suites", outputs)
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

    def test_should_run_platform_smoke_for_the_suite_or_network_on_pull_requests(self):
        for name in ("platform-test-suite", "e2e"):
            with self.subTest(filter=name):
                self.assertEqual(tier.plan("pr", "", [name], [])["platform-test-suite"], "smoke")

    def test_should_skip_the_platform_test_suite_on_swift_only_pull_requests_and_pushes(self):
        self.assertEqual(tier.plan("pr", "", ["swift-sdk"], [])["platform-test-suite"], "")
        for base in ("", "abc"):
            self.assertEqual(tier.plan("push", base, ["platform-test-suite", "e2e"], [])["platform-test-suite"], "")

    def test_should_build_dashmate_whenever_its_end_to_end_test_runs(self):
        """That test uses a partial JS build unless a test suite runs beside it."""
        for name in FILTER_NAMES - {"dashmate-network"}:
            outputs = tier.plan("pr", "", [name], [])
            self.assertTrue(outputs["platform-test-suite"] or not outputs["dashmate-e2e"], name)
        paths = re.findall(r"^  - (\S+)$", FILTERS.split("dashmate-network:\n", 1)[1].split("\n\n", 1)[0], re.MULTILINE)
        self.assertTrue(all(path.startswith("packages/dashmate/") for path in paths))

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


def diff_of(text):
    def git(command, **_):
        return text
    return git


def broken_git(command, **_):
    raise subprocess.CalledProcessError(128, command)


def no_labels(number):
    return []


class FullCiRequestTest(unittest.TestCase):
    """A new platform version or the full-ci label runs a pull request like the nightly run."""

    ENV = {"BASE_SHA": "base", "PR_NUMBER": "7", "PR_LABELS": "[]"}

    def requested(self, env=None, git=diff_of(""), labels=no_labels):
        return tier.full_ci_requested({**self.ENV, **(env or {})}, git, labels)

    def test_should_run_everything_for_a_labelled_pull_request(self):
        self.assertTrue(self.requested({"PR_LABELS": '["bug","full-ci"]'}, broken_git))

    def test_should_ignore_the_case_of_the_label_like_the_workflow_does(self):
        self.assertTrue(self.requested({"PR_LABELS": '["Full-CI"]'}))
        self.assertTrue(self.requested(labels=lambda number: ["FULL-CI"]))

    def test_should_read_a_label_the_event_does_not_carry(self):
        """A re-run replays the old event, and `opened` may run after `labeled`."""
        self.assertTrue(self.requested(labels=lambda number: ["full-ci"]))

    def test_should_run_everything_for_a_new_platform_version(self):
        git = diff_of('--- a/Cargo.toml\n+++ b/Cargo.toml\n-version = "5.1.3"\n+version = "5.1.4"\n')
        self.assertTrue(self.requested(git=git))

    def test_should_not_take_a_dependency_version_for_the_platform_version(self):
        git = diff_of('+serde = { version = "1.0.2" }\n')
        self.assertFalse(self.requested(git=git, labels=lambda number: ["bug"]))

    def test_should_compare_the_root_manifest_with_the_pull_request_base(self):
        seen = []
        self.requested(git=lambda command, **_: seen.append(command) or "")
        self.assertEqual(seen, [["git", "diff", "base...HEAD", "--", "Cargo.toml"]])

    def test_should_assume_a_new_version_when_the_diff_fails(self):
        self.assertTrue(self.requested(git=broken_git))

    def test_should_go_by_the_event_and_the_manifest_when_the_labels_cannot_be_read(self):
        bump = diff_of('+version = "5.2.0"\n')
        for error in (OSError("api down"), http.client.IncompleteRead(b""), ValueError("not JSON")):
            with self.subTest(error=type(error).__name__):
                def unreadable(number, error=error):
                    raise error
                self.assertFalse(self.requested(labels=unreadable))
                self.assertTrue(self.requested(git=bump, labels=unreadable))


class TierOutputTest(unittest.TestCase):
    def outputs(self, event, **env):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            values = {"EVENT_NAME": event, "GITHUB_OUTPUT": str(output), "GITHUB_REF_NAME": "v5.2-dev", **env}
            with mock.patch.dict(os.environ, values), mock.patch.object(tier, "passed_runs", return_value=[]), \
                    mock.patch.object(tier.sys, "argv", ["ci-tier.py", "base"]), mock.patch("builtins.print"):
                tier.main()
            return dict(line.split("=", 1) for line in output.read_text().splitlines())

    def test_should_give_a_labelled_pull_request_the_daily_tier(self):
        outputs = self.outputs("pull_request", PR_LABELS='["full-ci"]')
        self.assertEqual((outputs["tier"], outputs["full"]), ("daily", "true"))

    def test_should_keep_an_ordinary_pull_request_on_its_own_tier(self):
        with mock.patch.object(tier, "full_ci_requested", return_value=False):
            outputs = self.outputs("pull_request")
        self.assertEqual((outputs["tier"], outputs["full"]), ("pr", "false"))

    def test_should_mark_only_the_daily_events_as_full(self):
        for event, full in (("schedule", "true"), ("workflow_dispatch", "true"), ("push", "false")):
            with self.subTest(event=event):
                self.assertEqual(self.outputs(event)["full"], full)


class KotlinBuildTest(unittest.TestCase):
    """The Kotlin workflow asks the planner, so that a full run includes it."""

    def build(self, *paths, event="pull_request", full=False, git=None):
        env = {"EVENT_NAME": event, "BASE_SHA": "base"}
        git = git or diff_of("".join(f"{path}\0" for path in paths))
        return tier.kotlin_build(env, git, lambda env: full)

    def test_should_build_for_every_event_but_a_pull_request(self):
        for event in ("schedule", "workflow_dispatch", "workflow_call"):
            with self.subTest(event=event):
                self.assertTrue(self.build(event=event, git=broken_git))

    def test_should_build_for_a_full_ci_pull_request(self):
        self.assertTrue(self.build("book/src/README.md", full=True))

    def test_should_build_for_what_the_kotlin_sdk_is_made_of(self):
        for path in ("packages/kotlin-sdk/sdk/build.gradle.kts", "packages/rs-unified-sdk-jni/src/lib.rs",
                     ".github/workflows/kotlin-sdk-build.yml", ".github/scripts/kotlin-instrumented-tests.sh",
                     ".github/actions/rust/action.yaml", ".github/runner-requirements.json",
                     ".github/scripts/runner-image.py"):
            with self.subTest(path=path):
                self.assertTrue(self.build("README.md", path))

    def test_should_not_build_for_other_changes(self):
        self.assertFalse(self.build("packages/kotlin-sdk/README.md", "packages/kotlin-sdk/docs/a.md",
                                    "packages/rs-dpp/src/lib.rs", ".github/runner-requirements.arm64.json"))

    def test_should_build_when_the_diff_fails(self):
        self.assertTrue(self.build(git=broken_git))


def block(text, job):
    """The text of one job of a workflow, up to the next job."""
    rest = text.split(f"\n  {job}:\n", 1)[1]
    return re.split(r"\n(?:  #[^\n]*\n)*  [\w-]+:\n", rest, maxsplit=1)[0]


def job_names(text):
    return re.findall(r"^  ([\w-]+):$", text.split("\njobs:\n", 1)[1], re.MULTILINE)


def needed(text, job):
    listed = re.search(r"^    needs:((?:\n      - \S+)+|[^\n]+)", block(text, job), re.MULTILINE)
    if not listed:
        return []
    value = listed.group(1).strip()
    return re.findall(r"- (\S+)", value) if value.startswith("-") else [value]


def requested_permissions(path, seen=()):
    """Every `scope: level` a job of the workflow, or of one it calls, asks for."""
    text = (ROOT / path).read_text()
    found = set()
    for scopes in re.findall(r"^    permissions:\n((?:      .*\n)+)", text, re.MULTILINE):
        found |= set(re.findall(r"^      ([\w-]+): (read|write)", scopes, re.MULTILINE))
    for called in re.findall(r"^    uses: \./(\S+)$", text, re.MULTILINE):
        if called not in seen:
            found |= requested_permissions(called, seen + (path,))
    return found


class FullCiWorkflowTest(unittest.TestCase):
    def setUp(self):
        self.label = (ROOT / ".github/workflows/full-ci.yml").read_text()
        self.kotlin = (ROOT / ".github/workflows/kotlin-sdk-build.yml").read_text()
        self.rust = (ROOT / ".github/workflows/tests-rs-workspace.yml").read_text()

    def test_should_fetch_the_merge_parents_and_the_files_read_during_planning(self):
        changes = block(WORKFLOW, "changes")
        kotlin = block(self.kotlin, "changes")
        self.assertIn("fetch-depth: ${{ github.event_name == 'pull_request' && 2 || 0 }}", changes)
        self.assertIn("fetch-depth: 2", kotlin)
        for job in (changes, kotlin):
            self.assertIn("sparse-checkout-cone-mode: false", job)
            self.assertIn("/Cargo.toml", job)
            # It can be older than the merge's parents, and then has no merge base.
            self.assertNotIn("pull_request.base.sha", job)
        self.assertIn("/.github/scripts/ci-tier.py", kotlin)
        for path in ("/.github/", "/packages/*/package.json", "/packages/*/README.md", "/packages/*/src/lib.rs"):
            self.assertIn(path, changes)

    def test_should_check_sdk_parity_in_the_full_checkout_on_the_same_events(self):
        changes, scripts = (block(WORKFLOW, name) for name in ("changes", "ci-script-tests"))

        def trigger(job):
            return re.search(r"^    if: >-\n(?:      .*\n)+", job, re.MULTILINE).group()

        self.assertEqual(trigger(changes), trigger(scripts))
        self.assertNotIn("sparse-checkout", scripts)
        self.assertIn("python3 scripts/check_sdk_parity_manifest.py --print-summary", scripts)
        self.assertIn("python3 -m unittest discover -s scripts/tests", scripts)
        self.assertIn("ci-script-tests", needed(WORKFLOW, "record-full-ci"))

    def test_should_start_only_when_the_full_ci_label_is_added(self):
        self.assertIn("types: [labeled]", self.label)
        jobs = job_names(self.label)
        self.assertEqual(jobs, ["tests", "kotlin"])
        for job in jobs:
            self.assertIn("if: ${{ github.event.label.name == 'full-ci' }}", block(self.label, job))

    def test_should_leave_the_tests_run_alone_for_any_other_label(self):
        """A `labeled` type on tests.yml would replace its checks with skipped ones."""
        for text in (WORKFLOW, self.kotlin):
            self.assertNotIn("labeled", text.split("\njobs:\n", 1)[0])

    def test_should_take_over_the_concurrency_group_of_the_tests_run(self):
        self.assertIn("group: ${{ github.workflow }}-${{ github.event_name }}-${{ github.ref }}", WORKFLOW)
        self.assertIn("name: Tests\n", WORKFLOW)
        self.assertIn(
            "group: ${{ github.event.label.name == 'full-ci' && format('Tests-pull_request-{0}', github.ref)"
            " || format('full-ci-other-label-{0}', github.run_id) }}", self.label)

    def test_should_call_both_workflows_with_every_permission_they_ask_for(self):
        for job, path in (("tests", ".github/workflows/tests.yml"), ("kotlin", ".github/workflows/kotlin-sdk-build.yml")):
            with self.subTest(job=job):
                called = block(self.label, job)
                self.assertIn(f"uses: ./{path}", called)
                self.assertIn("secrets: inherit", called)
                granted = dict(re.findall(r"^      ([\w-]+): (read|write)$", called, re.MULTILINE))
                for scope, level in requested_permissions(path):
                    self.assertIn(granted.get(scope), ("write",) if level == "write" else ("read", "write"), scope)
                self.assertIn("\n  workflow_call:\n", (ROOT / path).read_text())

    def test_should_build_the_kotlin_sdk_only_when_the_planner_says_so(self):
        self.assertNotIn("paths:\n", self.kotlin.split("\njobs:\n", 1)[0])
        self.assertIn("run: python3 .github/scripts/ci-tier.py kotlin", block(self.kotlin, "changes"))
        self.assertEqual(needed(self.kotlin, "select-runner"), ["changes"])
        self.assertIn("if: needs.changes.outputs.build == 'true'", block(self.kotlin, "select-runner"))
        self.assertIn("changes", needed(self.kotlin, "report-nightly-failure"))

    def test_should_cancel_only_the_kotlin_build_of_the_same_pull_request(self):
        """A branch name is shared by forks and by pull requests into other bases."""
        self.assertIn("group: kotlin-sdk-build-${{ github.ref }}\n", self.kotlin)

    def test_should_fetch_the_runner_manifest_and_record_script_without_changing_the_build(self):
        selector = block(self.kotlin, "select-runner")
        self.assertIn("/.github/scripts/runner-image.py", selector)
        self.assertIn("/.github/runner-requirements.json", selector)
        self.assertNotIn("sparse-checkout", block(self.kotlin, "kotlin-sdk-build"))
        for workflow in (WORKFLOW, self.kotlin):
            record = block(workflow, "record-full-ci")
            self.assertIn("sparse-checkout: /.github/scripts/check-release-full-ci.py", record)
            self.assertNotIn("ref:", record)

    def test_should_record_a_full_pass_only_after_every_job(self):
        jobs = set(job_names(WORKFLOW))
        # The single-node tests are not yet reliable enough to hold back a release.
        unrecorded = {"record-full-ci", "report-nightly-failure", "single-node-test-suite"}
        self.assertEqual(set(needed(WORKFLOW, "record-full-ci")), jobs - unrecorded)
        record = block(WORKFLOW, "record-full-ci")
        self.assertIn("!cancelled() && !failure() && needs.changes.outputs.full == 'true'", record)
        self.assertIn("check-release-full-ci.py record --kind tests", record)
        record = block(self.kotlin, "record-full-ci")
        self.assertEqual(needed(self.kotlin, "record-full-ci"), ["changes", "select-runner", "kotlin-sdk-build"])
        self.assertIn("check-release-full-ci.py record --kind kotlin", record)

    def test_should_run_every_rust_test_on_a_full_run(self):
        self.assertIn("full: ${{ needs.changes.outputs.full == 'true' }}", block(WORKFLOW, "rs-workspace-tests"))
        step = self.rust.split("        id: scope\n", 1)[1].split("\n      - name:", 1)[0]
        self.assertRegex(step, r'if \[ "\$FULL" = true \]; then\n +python3 \.github/scripts/rust-test-scope\.py\n')
        reuse = self.rust.split("        id: coverage-cache\n", 1)[1].split("\n      - name:", 1)[0]
        self.assertIn('[ "${{ inputs.coverage || inputs.full }}" = "true" ]', reuse)

    def test_should_run_doctests_and_every_crate_on_a_full_run(self):
        for step in ("filter-doctests", "rs-scope"):
            with self.subTest(step=step):
                script = WORKFLOW.split(f"        id: {step}\n", 1)[1].split("\n      - name:", 1)[0]
                self.assertIn("TIER: ${{ steps.tier.outputs.tier }}", script)
                self.assertIn('if [ "$TIER" = daily ]; then', script)


class WiringTest(unittest.TestCase):
    def test_should_check_out_every_source_mounted_for_the_debian_installer(self):
        job = WORKFLOW.split("\n  dashmate-debian-installer:\n", 1)[1].split("\n  ci-script-tests:", 1)[0]
        checkout = job.split("sparse-checkout: |\n", 1)[1].split("\n      - uses:", 1)[0]
        directories = [Path(line.strip()) for line in checkout.splitlines()]
        script = ROOT / "scripts/release/test_dashmate_deb.sh"
        sources = re.findall(r"/source/([\w./-]+)", script.read_text())
        self.assertTrue(sources)
        for source in [script.relative_to(ROOT), *map(Path, sources)]:
            with self.subTest(source=source):
                self.assertTrue(any(source.is_relative_to(directory) for directory in directories))

    def test_should_define_every_filter_the_plan_reads(self):
        source = (ROOT / ".github/scripts/ci-tier.py").read_text()
        read = {name for call in re.findall(r"(?:when|off_push)\(([^)]*)\)", source) for name in re.findall(r'"([^"]+)"', call)}
        self.assertEqual(read, FILTER_NAMES)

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

    def test_should_trigger_platform_smoke_for_the_crate_script_and_workflow(self):
        inputs = FILTERS.split("\nplatform-test-suite:\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(set(re.findall(r"^  - (\S+)$", inputs, re.MULTILINE)), {
            "packages/rs-test-suite/**", "scripts/configure_e2e.sh", ".github/workflows/tests-platform-test-suite.yml",
        })
        network = FILTERS.split("\ne2e:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("  - scripts/configure_e2e.sh", network.splitlines())

    def test_should_start_jobs_for_a_change_to_the_planner(self):
        block = FILTERS.split("planner: &planner\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(re.findall(r"- (\S+)", block), PLANNER)
        starts = {section.split(":", 1)[0].splitlines()[-1] for section in re.split(r"\n\n", FILTERS) if "- *planner" in section}
        outputs = tier.plan("pr", "", sorted(starts & FILTER_NAMES), [])
        self.assertLessEqual({"rust", "rust-wasm", "swift-sdk-changed", "platform-test-suite", "dashmate-e2e"}, started(outputs))

    def test_should_share_core_resolution_between_network_cache_writer_and_reader(self):
        action = (ROOT / ".github/actions/local-network/action.yaml").read_text()
        consumer = (ROOT / ".github/workflows/tests-dashmate.yml").read_text()
        resolver = "packages/dashmate/scripts/resolve-local-core.js"
        for workflow in (action, consumer):
            self.assertIn(f"yarn node {resolver}", workflow)
            self.assertIn("${{ steps.core.outputs.digest }}", workflow)
        self.assertLess(consumer.index(resolver), consumer.index(".images.core.override"))
        e2e = FILTERS.split("\ne2e:\n", 1)[1].split("\n\n", 1)[0]
        for path in ("scripts/get_local_seed.sh", resolver):
            self.assertIn(path, e2e)

    @unittest.skipUnless(shutil.which("jq"), "needs jq")
    def test_should_pin_the_local_network_helper_for_an_unreleased_dashmate_version(self):
        action = (ROOT / ".github/actions/local-network/action.yaml").read_text()
        step = action.split("    - name: Configure pre-built docker images\n", 1)[1].split("\n    - name:", 1)[0]
        run = textwrap.dedent(step.split("      run: |\n", 1)[1])
        registry = "ghcr.io/dashpay/ci/example"
        sha = "a" * 40
        repository = f"{registry}/dashmate-helper"
        ref = f"{repository}:sha-{sha}"
        digest = "sha256:" + "b" * 64
        repo_digests = json.dumps(["dashpay/dashmate-helper@sha256:" + "c" * 64, f"{repository}@{digest}"])
        run = run.replace("${{ inputs.image_org }}", registry).replace("${{ github.sha }}", sha)
        mocks = f"""\
docker() {{
    case "$*" in
        'pull {ref}'|'tag {ref} dashpay/dashmate-helper:5.2.0-dev.1') ;;
        "image inspect --format {{{{json .RepoDigests}}}} {ref}") printf '%s\\n' '{repo_digests}' ;;
        *) return 1 ;;
    esac
}}
"""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            dashmate = root / "packages/dashmate"
            dashmate.mkdir(parents=True)
            (root / "package.json").write_text('{"version": "5.2.0-dev.1"}')
            (dashmate / "package.json").write_text('{"version": "5.2.0-dev.2"}')
            (root / ".dashmate").mkdir()
            (root / ".dashmate/config.json").write_text('{"configs": {}}')
            lock = dashmate / "image-lock.json"
            core = {"minimum": "24.0.6"}
            lock.write_text(json.dumps({"images": {"core": core}}))
            subprocess.run(["bash", "-eo", "pipefail", "-c", mocks + run], cwd=root, check=True,
                           env={**os.environ, "HOME": directory, "GITHUB_SHA": sha, "REGISTRY": registry})
            self.assertEqual(json.loads(lock.read_text())["images"], {
                "core": core,
                "dashmate_helper": {"ref": ref, "digest": digest, "stock": ["dashpay/dashmate-helper:5.2.0-dev.2"]},
            })

    def test_should_allow_a_manual_single_node_nightly(self):
        job = WORKFLOW.split("  single-node-test-suite:", 1)[1].split("\n\n", 1)[0]
        self.assertIn("github.event_name == 'schedule'", job)
        self.assertIn("github.event_name == 'workflow_dispatch'", job)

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


class RustScopeStepTest(unittest.TestCase):
    """The `rs-scope` step of tests.yml: which Rust job a pull request's changes take."""

    KOTLIN = "packages/kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/WalletManagerNative.kt"
    WALLET = "packages/rs-platform-wallet/src/lib.rs"

    def scope(self, *changed):
        step = WORKFLOW.split("        id: rs-scope\n", 1)[1].split("\n      - name:", 1)[0]
        run = textwrap.dedent(step.split("        run: |\n", 1)[1])
        for expression, value in (
            ("${{ github.event_name }}", "pull_request"),
            ("${{ github.event.pull_request.head.repo.full_name }}", "dashpay/platform"),
            ("${{ github.repository }}", "dashpay/platform"),
            ("${{ github.event.pull_request.head.repo.owner.login }}", "dashpay"),
        ):
            run = run.replace(expression, value)
        self.assertNotIn("${{", run)
        git = 'git() { printf "%s\\n" "$CHANGED_FILES"; }\n'
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            subprocess.run(["bash", "-eo", "pipefail", "-c", git + run], check=True, capture_output=True, text=True,
                           env={**os.environ, "TIER": "pr", "GITHUB_OUTPUT": str(output),
                                "CHANGED_FILES": "\n".join(changed)})
            return dict(line.split("=", 1) for line in output.read_text().splitlines())["scope"]

    def test_should_take_the_workspace_job_for_a_kotlin_sdk_change(self):
        """There rust-test-scope.py tests the JNI crate, which reads the Kotlin sources."""
        self.assertEqual(self.scope(self.KOTLIN), "full")
        self.assertEqual(self.scope(self.WALLET, self.KOTLIN), "full")
        self.assertEqual(self.scope(self.WALLET), "wallet")
        self.assertTrue(tier.plan("pr", "", ["rust-inputs"], [])["rust"])

    def test_should_start_the_rust_job_for_a_kotlin_sdk_source_alone(self):
        block = FILTERS.split("rust-inputs:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("  - packages/kotlin-sdk/sdk/src/**", block.splitlines())
        # The jobs a Kotlin source starts: the Kotlin build, and now the Rust one.
        self.assertTrue(tier.KOTLIN_PATHS.match(self.KOTLIN))


if __name__ == "__main__":
    unittest.main()
