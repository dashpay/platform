"""A release publishes only a tree that full CI passed on.

check-release-full-ci.py records a pass at the end of a full run and looks it up
when release.yml starts.
"""
import importlib.util
import io
import json
from pathlib import Path
import re
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[4]
spec = importlib.util.spec_from_file_location("release_gate", ROOT / ".github/scripts/check-release-full-ci.py")
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

REPO = "dashpay/platform"
TREE = "a" * 40
TESTS = ".github/workflows/tests.yml"
KOTLIN = ".github/workflows/kotlin-sdk-build.yml"
FULL = ".github/workflows/full-ci.yml"


def run(workflow, **changes):
    values = {"path": workflow, "event": "pull_request", "conclusion": "success",
              "html_url": f"https://github.com/{REPO}/actions/runs/1", "head_repository": {"full_name": REPO}}
    return {**values, **changes}


class Api:
    """Answers the two API reads the gate makes, from the runs that recorded a pass."""

    def __init__(self, tests=(), kotlin=(), expired=False):
        self.runs, self.artifacts = {}, {}
        for kind, runs in (("tests", tests), ("kotlin", kotlin)):
            listed = []
            for item in runs:
                number = len(self.runs) + 1
                self.runs[number] = item
                listed.append({"expired": expired, "workflow_run": {"id": number}})
            self.artifacts[f"full-ci-{kind}-{TREE}"] = listed

    def __call__(self, path):
        artifact = re.fullmatch(r"actions/artifacts\?name=([\w-]+)&per_page=100", path)
        if artifact:
            return {"artifacts": self.artifacts.get(artifact.group(1), [])}
        return self.runs[int(re.fullmatch(r"actions/runs/(\d+)", path).group(1))]


GREEN = {"tests": [run(TESTS)], "kotlin": [run(KOTLIN)]}


def unreachable(path):
    raise OSError("HTTP 503")


class VerifyTest(unittest.TestCase):
    def verify(self, tag="v5.2.0", api=None, event="release", skip="", tree=TREE):
        with tempfile.TemporaryDirectory() as directory:
            summary = Path(directory) / "summary"
            env = {"EVENT_NAME": event, "TAG": tag, "SKIP_CI_GATE": skip, "GITHUB_REPOSITORY": REPO,
                   "GITHUB_STEP_SUMMARY": str(summary)}
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                code = gate.verify(env, api or Api(**GREEN), lambda: tree)
            return code, out.getvalue(), summary.read_text() if summary.exists() else ""

    def test_should_pass_a_release_whose_tree_passed_both_workflows(self):
        code, out, summary = self.verify()
        self.assertEqual(code, 0)
        self.assertNotIn("::warning::", out)
        self.assertIn("/actions/runs/1", summary)

    def test_should_accept_every_way_a_full_run_starts(self):
        for event in ("schedule", "workflow_dispatch", "pull_request"):
            with self.subTest(event=event):
                api = Api(tests=[run(TESTS, event=event)], kotlin=[run(KOTLIN, event=event)])
                self.assertEqual(self.verify(api=api)[0], 0)
        self.assertEqual(self.verify(api=Api(tests=[run(FULL)], kotlin=[run(FULL)]))[0], 0)

    def test_should_accept_a_run_path_that_names_its_ref(self):
        api = Api(tests=[run(TESTS + "@refs/heads/v5.2-dev")], kotlin=[run(KOTLIN)])
        self.assertEqual(self.verify(api=api)[0], 0)

    def test_should_block_a_release_that_misses_either_workflow(self):
        for missing, present in (("Tests", "kotlin"), ("Build and test Kotlin SDK", "tests")):
            with self.subTest(missing=missing):
                code, out, summary = self.verify(api=Api(**{present: GREEN[present]}))
                self.assertEqual(code, 1)
                self.assertIn("::error::", out)
                self.assertIn(missing, out)
                self.assertIn("gh workflow run tests.yml --ref v5.2.0", summary)

    def test_should_gate_every_release_but_a_dev_one(self):
        for tag in ("v5.2.0", "v5.1.3", "v5.2.0-rc.1", "v5.2.0-beta.1", "v5.2.0-alpha.1", "v5.2.0-hotfix.1"):
            with self.subTest(tag=tag):
                self.assertEqual(self.verify(tag, Api())[0], 1)

    def test_should_only_warn_for_a_dev_release(self):
        for tag in ("v5.2.0-dev.2", "v5.2.0-dev"):
            with self.subTest(tag=tag):
                code, out, summary = self.verify(tag, Api())
                self.assertEqual(code, 0)
                self.assertIn("::warning::", out)
                self.assertNotIn("::error::", out)
                self.assertIn("No full CI pass", summary)

    def test_should_not_count_a_run_that_proves_nothing(self):
        for name, changes in (("failed", {"conclusion": "failure"}),
                              ("unfinished", {"conclusion": None}),
                              ("another workflow", {"path": ".github/workflows/other.yml"}),
                              ("after a merge", {"event": "push"}),
                              ("another trigger", {"event": "pull_request_target"}),
                              ("a fork", {"head_repository": {"full_name": "someone/platform"}}),
                              ("a deleted fork", {"head_repository": None})):
            with self.subTest(name):
                api = Api(tests=[run(TESTS, **changes)], kotlin=[run(KOTLIN)])
                self.assertEqual(self.verify(api=api)[0], 1)

    def test_should_not_count_a_tests_run_as_a_kotlin_one(self):
        self.assertEqual(self.verify(api=Api(tests=[run(TESTS)], kotlin=[run(TESTS)]))[0], 1)

    def test_should_not_count_an_expired_record(self):
        self.assertEqual(self.verify(api=Api(**GREEN, expired=True))[0], 1)

    def test_should_take_any_run_that_passed(self):
        api = Api(tests=[run(TESTS, conclusion="failure"), run(TESTS)], kotlin=[run(KOTLIN)])
        self.assertEqual(self.verify(api=api)[0], 0)

    def test_should_look_up_the_tree_that_is_released(self):
        self.assertEqual(self.verify(tree="b" * 40)[0], 1)

    def test_should_fail_closed_when_the_runs_cannot_be_read(self):
        code, out, _ = self.verify(api=unreachable)
        self.assertEqual(code, 1)
        self.assertIn("HTTP 503", out)
        self.assertEqual(self.verify("v5.2.0-dev.2", unreachable)[0], 0)

    def test_should_skip_an_npm_dry_run(self):
        code, out, _ = self.verify("npm-test:v5.2.0", unreachable, event="workflow_dispatch")
        self.assertEqual(code, 0)
        self.assertNotIn("::warning::", out)

    def test_should_skip_loudly_when_a_dispatch_asks_to(self):
        code, out, summary = self.verify(api=unreachable, event="workflow_dispatch", skip="true")
        self.assertEqual(code, 0)
        self.assertIn("::warning::", out)
        self.assertIn("skip_ci_gate", summary)

    def test_should_not_let_a_published_release_skip(self):
        self.assertEqual(self.verify(api=Api(), skip="true")[0], 1)
        self.assertEqual(self.verify(api=Api(), event="workflow_dispatch", skip="false")[0], 1)


class RecordTest(unittest.TestCase):
    def needs(self, *jobs, **results):
        return {**{job: {"result": "success"} for job in jobs}, **{job: {"result": r} for job, r in results.items()}}

    def test_should_name_the_record_after_the_tested_tree(self):
        self.assertEqual(gate.record("tests", self.needs("changes", "test-suite"), TREE), f"full-ci-tests-{TREE}")
        self.assertEqual(gate.record("kotlin", self.needs("kotlin-sdk-build"), TREE), f"full-ci-kotlin-{TREE}")

    def test_should_allow_only_the_jobs_a_full_run_skips(self):
        needs = self.needs("changes", **{"rs-wallet-tests": "skipped", "rs-arm64-image-tests": "skipped"})
        self.assertTrue(gate.record("tests", needs, TREE))

    def test_should_record_nothing_when_a_job_did_not_pass(self):
        for results in ({"build-images": "skipped"}, {"test-suite": "failure"}, {"js-lint": "cancelled"},
                        {"a-new-job": "skipped"}, {"rs-wallet-tests": "failure"}):
            with self.subTest(results=results), mock.patch("sys.stdout", new_callable=io.StringIO):
                self.assertEqual(gate.record("tests", self.needs("changes", **results), TREE), "")

    def test_should_record_nothing_without_any_job(self):
        with mock.patch("sys.stdout", new_callable=io.StringIO):
            self.assertEqual(gate.record("tests", {}, TREE), "")

    def test_should_write_the_record_for_the_upload_step(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            env = {"GITHUB_OUTPUT": str(output), "RUNNER_TEMP": directory, "GITHUB_RUN_ID": "5", "GITHUB_SHA": "c" * 40}
            argv = ["check-release-full-ci.py", "record", "--kind", "tests",
                    "--needs", json.dumps(self.needs("changes"))]
            with mock.patch.dict("os.environ", env), mock.patch.object(gate, "head_tree", return_value=TREE), \
                    mock.patch.object(gate.sys, "argv", argv), mock.patch("sys.stdout", new_callable=io.StringIO):
                self.assertEqual(gate.main(), 0)
            values = dict(line.split("=", 1) for line in output.read_text().splitlines())
            self.assertEqual(values["name"], f"full-ci-tests-{TREE}")
            self.assertEqual(json.loads(Path(values["path"]).read_text()),
                             {"tree": TREE, "sha": "c" * 40, "run_id": "5"})


def jobs(text):
    """Map each job of a workflow to its text."""
    parts = re.split(r"^  ([\w-]+):\n", text.split("\njobs:\n", 1)[1], flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2]))


def needed(job):
    listed = re.search(r"^    needs:((?:\n      - \S+)+|[^\n]+)", job, re.MULTILINE)
    if not listed:
        return []
    value = listed.group(1).strip()
    if value.startswith("-"):
        return re.findall(r"- (\S+)", value)
    return [name.strip() for name in value.strip("[]").split(",")]


def condition(job):
    found = re.search(r"^    if:(.*(?:\n      .*)*)", job, re.MULTILINE)
    return " ".join(found.group(1).split()) if found else ""


class ReleaseWorkflowTest(unittest.TestCase):
    def setUp(self):
        self.workflow = (ROOT / ".github/workflows/release.yml").read_text()
        self.jobs = jobs(self.workflow)

    def test_should_always_run_the_gate_first(self):
        """A skipped gate would skip every job that needs it."""
        gate_job = self.jobs["verify-full-ci"]
        self.assertEqual((needed(gate_job), condition(gate_job)), ([], ""))
        self.assertIn("run: python3 .github/scripts/check-release-full-ci.py verify", gate_job)
        self.assertIn("      actions: read\n      contents: read\n", gate_job)
        self.assertNotIn("id-token", gate_job)
        self.assertIn("TAG: ${{ inputs.tag || github.event.release.tag_name }}", gate_job)
        self.assertIn("SKIP_CI_GATE: ${{ inputs.skip_ci_gate }}", gate_job)

    def test_should_hold_every_other_job_until_the_gate_passes(self):
        def waits(name):
            return any(other == "verify-full-ci" or waits(other) for other in needed(self.jobs[name]))
        for name in self.jobs.keys() - {"verify-full-ci"}:
            with self.subTest(job=name):
                self.assertTrue(waits(name))

    def test_should_not_let_a_status_function_run_past_a_failed_gate(self):
        """`!cancelled()` runs a job whose needs were skipped unless it looks at their results."""
        for name, job in self.jobs.items():
            if re.search(r"(cancelled|always|failure)\(\)", condition(job)):
                with self.subTest(job=name):
                    looked = re.findall(r"needs\.([\w-]+)\.result (?:== 'success'|!= 'skipped')", condition(job))
                    self.assertTrue(looked)

    def test_should_offer_the_escape_hatch_only_as_an_explicit_input(self):
        inputs = self.workflow.split("      skip_ci_gate:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("type: boolean", inputs)
        self.assertIn("default: false", inputs)

    def test_should_record_under_the_names_the_gate_looks_up(self):
        for workflow, kind in ((TESTS, "tests"), (KOTLIN, "kotlin")):
            with self.subTest(kind=kind):
                record = jobs((ROOT / workflow).read_text())["record-full-ci"]
                self.assertIn(f"record --kind {kind} ", record)
                self.assertIn("name: ${{ steps.record.outputs.name }}", record)
                self.assertIn("path: ${{ steps.record.outputs.path }}", record)
                self.assertIn("if: steps.record.outputs.name != ''", record)
                self.assertIn(workflow, gate.WORKFLOWS[kind][1])


if __name__ == "__main__":
    unittest.main()
