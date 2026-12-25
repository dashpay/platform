"""A release publishes only a tree that full CI passed on.

check-release-full-ci.py records a pass at the end of a full run and looks it up
when release.yml starts.
"""
import http.client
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


RECORD = {"tests": "Record a full Tests pass", "kotlin": "Record a full Kotlin SDK pass"}
OTHER_TREE = "b" * 40


def run(workflow, tested=TREE, recorded="success", **changes):
    """A run of `workflow` that checked out `tested`; `recorded` is its record job's conclusion."""
    values = {"path": workflow, "event": "pull_request", "conclusion": "success",
              "head_repository": {"full_name": REPO}, "tested": tested, "recorded": recorded}
    return {**values, **changes}


def reference(sha, ref="refs/pull/7/merge", repository=REPO, workflow="tests-build-js.yml"):
    return {"path": f"{repository}/.github/workflows/{workflow}@{ref}", "ref": ref, "sha": sha}


def pull(head, number=7, merged_at="2026-12-25T00:00:00Z", base="v5.2-dev", repository=REPO):
    """What `commits/{sha}/pulls` says of one pull request."""
    return {"number": number, "merged_at": merged_at, "head": {"sha": head},
            "base": {"ref": base, "repo": {"full_name": repository}}}


class Api:
    """Answers the API reads the gate makes, from the runs that recorded a pass.

    A pull request run checks out a merge commit that only `referenced_workflows`
    names; its `head_sha` is the branch head, here always of another tree. A
    scheduled or manual run checks out its `head_sha`. The head of a pull request
    run belongs to pull request 7, merged, unless the run says otherwise with
    `pulls`, a function of the head.
    """

    def __init__(self, tests=(), kotlin=(), expired=False, filler_jobs=0):
        self.runs, self.artifacts, self.jobs, self.trees, self.pulls = {}, {}, {}, {}, {}
        for kind, runs in (("tests", tests), ("kotlin", kotlin)):
            listed = []
            for item in runs:
                number = len(self.runs) + 1
                head, merge = f"head{number}", f"merge{number}"
                from_pull = item["event"] == "pull_request"
                self.trees[head] = OTHER_TREE if from_pull else item["tested"]
                self.trees[merge] = item["tested"]
                if from_pull:
                    self.pulls[head] = item.get("pulls", lambda sha: [pull(sha)])(head)
                self.runs[number] = {
                    "id": number, "head_sha": head, "html_url": f"https://github.com/{REPO}/actions/runs/{number}",
                    "referenced_workflows": [reference(merge)] if from_pull else [], **item,
                }
                name = f"Tests / {RECORD[kind]}" if "full-ci" in item["path"] else RECORD[kind]
                jobs = [{"name": f"filler {index}", "conclusion": "success"} for index in range(filler_jobs)]
                if item["recorded"]:
                    jobs.append({"name": name, "conclusion": item["recorded"]})
                self.jobs[number] = jobs
                listed.append({"expired": expired, "workflow_run": {"id": number}})
            self.artifacts[f"full-ci-{kind}-{TREE}"] = listed

    def __call__(self, path):
        if found := re.fullmatch(r"actions/artifacts\?name=([\w-]+)&per_page=100", path):
            return {"artifacts": self.artifacts.get(found.group(1), [])}
        if found := re.fullmatch(r"commits/(\w+)/pulls", path):
            return self.pulls[found.group(1)]
        if found := re.fullmatch(r"git/commits/(\w+)", path):
            return {"tree": {"sha": self.trees[found.group(1)]}}
        if found := re.fullmatch(r"actions/runs/(\d+)/jobs\?filter=all&per_page=100&page=(\d+)", path):
            number, page = map(int, found.groups())
            return {"jobs": self.jobs[number][100 * (page - 1):100 * page]}
        return self.runs[int(re.fullmatch(r"actions/runs/(\d+)", path).group(1))]


GREEN = {"tests": [run(TESTS)], "kotlin": [run(KOTLIN)]}


def unreachable(path):
    raise OSError("HTTP 503")


def truncated(path):
    raise http.client.IncompleteRead(b"")


class VerifyTest(unittest.TestCase):
    def verify(self, tag="v5.2.0", api=None, event="release", skip="", tree=TREE):
        with tempfile.TemporaryDirectory() as directory:
            summary = Path(directory) / "summary"
            env = {"EVENT_NAME": event, "TAG": tag, "SKIP_CI_GATE": skip, "GITHUB_REPOSITORY": REPO,
                   "GITHUB_STEP_SUMMARY": str(summary)}
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                code = gate.verify(env, api or Api(**GREEN), lambda: tree)
            return code, out.getvalue(), summary.read_text() if summary.exists() else ""

    def verdict_for(self, item):
        """The verdict when `item` is the only Tests run and Kotlin passed."""
        return self.verify(api=Api(tests=[item], kotlin=[run(KOTLIN)]))[0]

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
        self.assertEqual(self.verdict_for(run(TESTS + "@refs/heads/v5.2-dev")), 0)

    def test_should_check_the_tree_the_run_checked_out_not_the_name_it_recorded(self):
        for event in ("schedule", "workflow_dispatch", "pull_request"):
            with self.subTest(event=event):
                self.assertEqual(self.verdict_for(run(TESTS, tested=OTHER_TREE, event=event)), 1)

    def test_should_not_trust_a_pull_request_run_without_its_merge_commit(self):
        for name, references in (("none", []),
                                 ("another repository", [reference("merge1", repository="someone/platform")]),
                                 ("not a merge ref", [reference("merge1", ref="refs/heads/main")]),
                                 ("two commits", [reference("merge1"), reference("head1")])):
            with self.subTest(name):
                self.assertEqual(self.verdict_for(run(TESTS, referenced_workflows=references)), 1)

    def test_should_trust_a_pull_request_run_only_for_the_head_that_was_merged(self):
        """An unmerged branch can define its own jobs and its own record."""
        for name, pulls in (("no pull request", lambda head: []),
                            ("not merged", lambda head: [pull(head, merged_at=None)]),
                            ("merged with another head", lambda head: [pull("later")]),
                            ("merged into a feature branch", lambda head: [pull(head, base="feat/x")]),
                            ("merged into a CI branch", lambda head: [pull(head, base="ci/x")]),
                            ("merged in a fork", lambda head: [pull(head, repository="someone/platform")])):
            with self.subTest(name):
                self.assertEqual(self.verdict_for(run(TESTS, pulls=pulls)), 1)

    def test_should_accept_a_head_merged_into_any_protected_branch(self):
        for base in ("master", "v5.2-dev", "v6.0-dev"):
            with self.subTest(base=base):
                merged = lambda head, base=base: [pull(head, number=9, merged_at=None), pull(head, base=base)]
                self.assertEqual(self.verdict_for(run(TESTS, pulls=merged)), 0)

    def test_should_take_the_merge_commit_only_from_the_merged_pull_request(self):
        """A workflow can refer to the merge ref of any pull request."""
        borrowed = [reference("merge1", ref="refs/pull/99/merge")]
        self.assertEqual(self.verdict_for(run(TESTS, referenced_workflows=borrowed)), 1)

    def test_should_ask_for_no_pull_request_of_a_run_that_checked_out_its_head(self):
        for event in ("schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertEqual(self.verdict_for(run(TESTS, event=event, pulls=lambda head: [])), 0)

    def test_should_accept_the_references_github_reports_for_each_workflow(self):
        """A label run refers to both workflows it calls. A Kotlin SDK run of its own
        refers only to its failure reporter, which GitHub lists though it is skipped."""
        label = [reference("merge1", workflow="tests.yml"), reference("merge1", workflow="kotlin-sdk-build.yml")]
        kotlin = [reference("merge2", workflow="report-nightly-failure.yml")]
        api = Api(tests=[run(FULL, referenced_workflows=label)],
                  kotlin=[run(KOTLIN, referenced_workflows=kotlin)])
        self.assertEqual(self.verify(api=api)[0], 0)

    def test_should_keep_a_pass_when_a_later_attempt_or_another_leg_failed(self):
        for conclusion in ("failure", "cancelled", None):
            with self.subTest(conclusion=conclusion):
                self.assertEqual(self.verdict_for(run(FULL, conclusion=conclusion)), 0)

    def test_should_require_a_successful_record_job(self):
        for recorded in ("skipped", "failure", None):
            with self.subTest(recorded=recorded):
                self.assertEqual(self.verdict_for(run(TESTS, recorded=recorded)), 1)

    def test_should_read_every_page_of_jobs(self):
        api = Api(tests=[run(TESTS)], kotlin=[run(KOTLIN)], filler_jobs=150)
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
        for name, changes in (("another workflow", {"path": ".github/workflows/other.yml"}),
                              ("after a merge", {"event": "push"}),
                              ("another trigger", {"event": "pull_request_target"}),
                              ("a fork", {"head_repository": {"full_name": "someone/platform"}}),
                              ("a deleted fork", {"head_repository": None})):
            with self.subTest(name):
                self.assertEqual(self.verdict_for({**run(TESTS), **changes}), 1)

    def test_should_not_count_a_tests_run_as_a_kotlin_one(self):
        self.assertEqual(self.verify(api=Api(tests=[run(TESTS)], kotlin=[run(TESTS)]))[0], 1)

    def test_should_not_count_an_expired_record(self):
        self.assertEqual(self.verify(api=Api(**GREEN, expired=True))[0], 1)

    def test_should_take_any_run_that_passed(self):
        api = Api(tests=[run(TESTS, tested=OTHER_TREE), run(TESTS)], kotlin=[run(KOTLIN)])
        self.assertEqual(self.verify(api=api)[0], 0)

    def test_should_not_let_one_unreadable_run_hide_a_good_one(self):
        api = Api(tests=[run(TESTS), run(TESTS)], kotlin=[run(KOTLIN)])
        del api.runs[1]
        self.assertEqual(self.verify(api=api)[0], 0)

    def test_should_look_up_the_tree_that_is_released(self):
        self.assertEqual(self.verify(tree=OTHER_TREE)[0], 1)

    def test_should_fail_closed_when_the_runs_cannot_be_read(self):
        for api, reason in ((unreachable, "HTTP 503"), (truncated, "IncompleteRead")):
            with self.subTest(reason=reason):
                code, out, _ = self.verify(api=api)
                self.assertEqual(code, 1)
                self.assertIn(reason, out)
                self.assertEqual(self.verify("v5.2.0-dev.2", api)[0], 0)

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


class Clock:
    def __init__(self):
        self.now, self.timeouts = 0, []

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def hang(self, request, timeout):
        """An answer that never comes."""
        self.timeouts.append(timeout)
        self.now += timeout
        raise OSError("timed out")


class GitHubApiTest(unittest.TestCase):
    ENV = {"GITHUB_API_URL": "https://api.github.invalid", "GITHUB_REPOSITORY": REPO, "GH_TOKEN": "token"}

    def call(self, *answers):
        with mock.patch.object(gate.time, "sleep"), \
                mock.patch.object(gate.urllib.request, "urlopen", side_effect=answers) as opened:
            return gate.github(self.ENV)("x"), opened.call_count

    def test_should_retry_a_read_that_fails(self):
        self.assertEqual(self.call(OSError("reset"), http.client.IncompleteRead(b""), io.BytesIO(b'{"a": 1}')),
                         ({"a": 1}, 3))

    def test_should_give_up_after_three_reads(self):
        with self.assertRaises(OSError):
            self.call(OSError("1"), OSError("2"), OSError("3"), io.BytesIO(b"{}"))

    def test_should_stop_reading_when_its_time_is_up(self):
        """The job's own time limit would kill it before it could say anything."""
        clock = Clock()
        with mock.patch.object(gate, "time", clock), \
                mock.patch.object(gate.urllib.request, "urlopen", side_effect=clock.hang):
            api = gate.github(self.ENV)
            for _ in range(10):
                with self.assertRaises(OSError):
                    api("x")
        self.assertEqual(clock.now, gate.BUDGET_SECONDS)
        self.assertEqual(max(clock.timeouts), 30)
        limit = re.search(r"timeout-minutes: (\d+)", jobs((ROOT / ".github/workflows/release.yml").read_text())
                          ["verify-full-ci"])
        self.assertLess(gate.BUDGET_SECONDS, int(limit.group(1)) * 60 - 120)


class CommandTest(unittest.TestCase):
    def test_should_check_a_commit_before_its_release_is_published(self):
        """The release skill runs the gate on the merge commit, outside Actions."""
        seen = {}

        def verify(env, api, tree):
            seen.update(env=env, tree=tree())
            return 7

        argv = ["check-release-full-ci.py", "verify", "--commit", "abc"]
        with mock.patch.dict("os.environ", {"TAG": "v5.2.0", "GH_TOKEN": "token"}, clear=True), \
                mock.patch.object(gate, "verify", verify), mock.patch.object(gate.sys, "argv", argv), \
                mock.patch.object(gate.subprocess, "check_output", return_value=TREE + "\n") as git:
            self.assertEqual(gate.main(), 7)
        self.assertEqual(git.call_args.args[0], ["git", "rev-parse", "abc^{tree}"])
        self.assertEqual(seen["tree"], TREE)
        self.assertEqual((seen["env"]["GITHUB_REPOSITORY"], seen["env"]["EVENT_NAME"]), (REPO, "release"))


class RecordTest(unittest.TestCase):
    def needs(self, *jobs, **results):
        return {**{job: {"result": "success"} for job in jobs}, **{job: {"result": r} for job, r in results.items()}}

    def test_should_name_the_record_after_the_tested_tree(self):
        self.assertEqual(gate.record("tests", self.needs("changes", "test-suite"), TREE), f"full-ci-tests-{TREE}")
        self.assertEqual(gate.record("kotlin", self.needs("kotlin-sdk-build"), TREE), f"full-ci-kotlin-{TREE}")

    def test_should_allow_only_the_jobs_a_full_run_skips(self):
        needs = self.needs("changes", **{"rs-wallet-tests": "skipped", "rs-arm64-image-tests": "skipped",
                                        "single-node-test-suite": "skipped"})
        self.assertTrue(gate.record("tests", needs, TREE))

    def test_should_record_nothing_when_a_job_did_not_pass(self):
        for results in ({"build-images": "skipped"}, {"test-suite": "failure"}, {"js-lint": "cancelled"},
                        {"a-new-job": "skipped"}, {"rs-wallet-tests": "failure"},
                        {"single-node-test-suite": "failure"}):
            with self.subTest(results=results), mock.patch("sys.stdout", new_callable=io.StringIO):
                self.assertEqual(gate.record("tests", self.needs("changes", **results), TREE), "")

    def test_should_warn_when_a_full_run_records_nothing(self):
        with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
            gate.record("tests", self.needs("changes", **{"build-images": "skipped"}), TREE)
        self.assertIn("::warning::", out.getvalue())
        self.assertIn("build-images", out.getvalue())

    def test_should_record_nothing_without_any_job(self):
        with mock.patch("sys.stdout", new_callable=io.StringIO):
            self.assertEqual(gate.record("tests", {}, TREE), "")

    def recording(self, listed):
        """Run `record` in a run that lists the artifacts `listed`, or cannot be read."""
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            output.touch()
            env = {"GITHUB_OUTPUT": str(output), "RUNNER_TEMP": directory, "GITHUB_RUN_ID": "5", "GITHUB_SHA": "c" * 40}
            argv = ["check-release-full-ci.py", "record", "--kind", "tests",
                    "--needs", json.dumps(self.needs("changes"))]

            def api(path):
                self.assertEqual(path, f"actions/runs/5/artifacts?name=full-ci-tests-{TREE}")
                if listed is None:
                    raise OSError("HTTP 503")
                return {"artifacts": listed}

            with mock.patch.dict("os.environ", env), mock.patch.object(gate, "head_tree", return_value=TREE), \
                    mock.patch.object(gate, "github", return_value=api), mock.patch.object(gate.sys, "argv", argv), \
                    mock.patch("sys.stdout", new_callable=io.StringIO):
                self.assertEqual(gate.main(), 0)
            values = dict(line.split("=", 1) for line in output.read_text().splitlines())
            if values:
                values["content"] = json.loads(Path(values["path"]).read_text())
            return values

    def test_should_write_the_record_for_the_upload_step(self):
        values = self.recording([])
        self.assertEqual(values["name"], f"full-ci-tests-{TREE}")
        self.assertEqual(values["content"], {"tree": TREE, "sha": "c" * 40, "run_id": "5"})

    def test_should_keep_the_record_an_earlier_attempt_uploaded(self):
        """Replacing it deletes it first, and a failed upload would leave none."""
        self.assertEqual(self.recording([{"expired": False}]), {})

    def test_should_record_again_when_the_earlier_record_expired_or_cannot_be_seen(self):
        for listed in ([{"expired": True}], None):
            with self.subTest(listed=listed):
                self.assertIn("name", self.recording(listed))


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
        self.assertIn("      actions: read\n      contents: read\n      pull-requests: read\n", gate_job)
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
                self.assertIn("if-no-files-found: error", record)
                self.assertNotIn("overwrite", record)
                self.assertIn("GH_TOKEN: ${{ github.token }}", record)
                self.assertIn(workflow, gate.WORKFLOWS[kind][1])
                self.assertIn(f"    name: {gate.RECORD_JOBS[kind]}\n", record)

    def test_should_let_the_kotlin_record_job_list_its_run_and_report_its_failure(self):
        kotlin = jobs((ROOT / KOTLIN).read_text())
        self.assertIn("      actions: read\n      contents: read\n", kotlin["record-full-ci"])
        self.assertIn("record-full-ci", needed(kotlin["report-nightly-failure"]))

    def test_should_keep_a_reusable_call_in_every_recording_workflow(self):
        """Without one, GitHub does not say which merge commit a pull request run checked out."""
        for workflow in (TESTS, KOTLIN):
            with self.subTest(workflow=workflow):
                self.assertRegex((ROOT / workflow).read_text(), r"\n    uses: \./\.github/workflows/")


if __name__ == "__main__":
    unittest.main()
