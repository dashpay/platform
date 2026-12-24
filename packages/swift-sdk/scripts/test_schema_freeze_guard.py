#!/usr/bin/env python3
"""Tests for schema_freeze_guard.py.

Run from the repository root:

    python3 -m unittest discover -s packages/swift-sdk/scripts -p 'test_*.py'

Each test builds a throwaway git repository with one model, one value type and
a schema container, then judges commits made on top of it. Nothing here talks
to GitHub: the API is a recording stand-in.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import freeze_schema_models as gen  # noqa: E402
import schema_freeze_guard as guard  # noqa: E402

REPO = "dashpay/platform"
MODEL_PATH = gen.MODELS_DIR + "/PersistentThing.swift"
VALUES_PATH = "packages/swift-sdk/Sources/SwiftDashSDK/Persistence/Types/Values.swift"
OTHER_PATH = "packages/swift-sdk/Sources/SwiftDashSDK/Other.swift"

MODEL = """import SwiftData

/// A thing.
@Model
public final class PersistentThing {
    #Index<PersistentThing>([\\.name])
    @Attribute(.unique) public var id: Data
    public var name: String = "none"
    var payload: Payload?
    @Transient var cache: Int = 0
    var summary: String { name }

    func describe() -> String {
        return name
    }
}
"""
VALUES = """public struct Payload: Codable {
    var kind: Kind
}

public enum Kind: String, Codable {
    case first
    case second
}
"""
CONTAINER = """public enum DashModelContainer {
    static var schema: Schema {
        Schema(versionedSchema: DashSchemaV5.self)
    }

    public static var modelTypes: [any PersistentModel.Type] {
        [
            PersistentThing.self
        ]
    }
}

public enum DashSchemaV5: VersionedSchema {
    public static var versionIdentifier: Schema.Version { Schema.Version(5, 0, 0) }
}
"""
INVENTORY = {"format_version": 1, "models": {"PersistentThing": MODEL_PATH},
             "value_types": [{"path": VALUES_PATH, "names": ["Payload", "Kind"]}]}


def pull(number, ref="feature", repo=REPO, state="open"):
    return {"number": number, "state": state, "html_url": f"https://example.test/{number}",
            "base": {"ref": "v1-dev"}, "head": {"ref": ref, "repo": {"full_name": repo}}}


FREEZE = pull(9, guard.FREEZE_PREFIX + "5.0.0")


class Repository(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.root)
        self.git("init", "--quiet", "--initial-branch=v1-dev")
        self.base = self.commit({MODEL_PATH: MODEL, VALUES_PATH: VALUES, gen.CONTAINER_FILE: CONTAINER,
                                 gen.INVENTORY_FILE: json.dumps(INVENTORY), OTHER_PATH: "let a = 1\n"})

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True, env={
            **os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.test",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.test"})

    def commit(self, files):
        for path, text in files.items():
            full = os.path.join(self.root, path)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w", encoding="utf-8") as target:
                target.write(text)
        self.git("add", "-A")
        self.git("commit", "--quiet", "-m", "change")
        return self.git("rev-parse", "HEAD").strip()

    def judge(self, files, freezes=(FREEZE,), pr=None):
        head = self.commit(files)
        return guard.verdict(self.root, pr or pull(1), list(freezes), REPO, self.base, head)


class VerdictTests(Repository):
    def test_should_pass_when_no_freeze_pr_is_open(self):
        state, description, _ = self.judge({MODEL_PATH: MODEL.replace("var payload: Payload?", "")}, freezes=())
        self.assertEqual((state, description), ("success", "No schema freeze PR is open"))

    def test_should_pass_the_freeze_pr_itself(self):
        state, _, _ = self.judge({MODEL_PATH: MODEL.replace("var payload: Payload?", "")}, pr=FREEZE)
        self.assertEqual(state, "success")

    def test_should_not_exempt_a_fork_branch_that_reuses_the_freeze_prefix(self):
        fork = pull(2, guard.FREEZE_PREFIX + "5.0.0", repo="someone/platform")
        self.assertFalse(guard.is_freeze(fork, REPO))
        self.assertTrue(guard.is_freeze(pull(3, guard.FREEZE_PREFIX.upper() + "5.0.0"), REPO))
        state, _, _ = self.judge({MODEL_PATH: MODEL.replace("var payload: Payload?", "")}, pr=fork)
        self.assertEqual(state, "failure")

    def test_should_refuse_each_kind_of_stored_shape_change(self):
        changes = {
            "an added property": ({MODEL_PATH: MODEL.replace("var payload", "var extra: Data? = nil\n    var payload")},
                                  "PersistentThing: added `var extra : Data \\? = nil`"),
            "a changed default": ({MODEL_PATH: MODEL.replace('"none"', '"other"')}, 'String = "none"'),
            "a changed attribute": ({MODEL_PATH: MODEL.replace("@Attribute(.unique) ", "")}, "PersistentThing: removed"),
            "a changed index": ({MODEL_PATH: MODEL.replace("[\\.name]", "[\\.id]")}, "# Index"),
            "an optionality change": ({MODEL_PATH: MODEL.replace("Payload?", "Payload")}, "var payload : Payload"),
            "an enum case": ({VALUES_PATH: VALUES.replace("case second", "case second\n    case third")},
                             "Kind: added `case third`"),
            "a default hidden behind the word public": (
                {MODEL_PATH: MODEL.replace('"none"', '"public none"')}, 'String = "none"'),
            "reordered cases of an enum with implicit raw values": (
                {VALUES_PATH: VALUES.replace("case first\n    case second", "case second\n    case first")},
                "Kind: declarations reordered"),
            "a model registered without an inventory entry": (
                {gen.CONTAINER_FILE: CONTAINER.replace("PersistentThing.self", "PersistentThing.self,\n            PersistentOther.self // new")},
                "live models: added `PersistentOther`"),
            "a new schema version": ({gen.CONTAINER_FILE: CONTAINER.replace("V5", "V6").replace("(5,", "(6,")},
                                     "DashSchemaV5: removed"),
            "a computed helper becoming stored": (
                {MODEL_PATH: MODEL.replace("var summary: String { name }", "var summary: String = \"\"")},
                "var summary"),
        }
        for name, (files, expected) in changes.items():
            with self.subTest(name):
                state, description, url = self.judge(files)
                self.assertEqual(state, "failure")
                self.assertRegex(description, "Merge schema freeze #9 first: this changes the stored model shape")
                self.assertRegex(description, expected)
                self.assertEqual(url, FREEZE["html_url"])
                self.commit({MODEL_PATH: MODEL, VALUES_PATH: VALUES, gen.CONTAINER_FILE: CONTAINER})
                self.base = self.git("rev-parse", "HEAD").strip()

    def test_should_refuse_a_model_added_to_or_dropped_from_the_inventory(self):
        other = gen.MODELS_DIR + "/PersistentOther.swift"
        inventory = json.loads(json.dumps(INVENTORY))
        inventory["models"]["PersistentOther"] = other
        state, description, _ = self.judge({
            other: "@Model\nfinal class PersistentOther {\n    var id: Data\n}\n",
            gen.INVENTORY_FILE: json.dumps(inventory)})
        self.assertEqual(state, "failure")
        self.assertIn("PersistentOther: added", description)

    def test_should_refuse_a_change_made_while_renaming_a_model_file(self):
        moved = gen.MODELS_DIR + "/Thing.swift"
        self.git("mv", MODEL_PATH, moved)
        state, description, _ = self.judge({moved: MODEL.replace("var payload", "var extra: Data? = nil\n    var payload")})
        self.assertEqual(state, "failure")
        self.assertIn("Cannot read the stored model shape", description)

    def test_should_pass_changes_that_store_nothing_new(self):
        harmless = MODEL.replace("/// A thing.", "/// Something else.").replace(
            "return name", "return name + \"!\"").replace(
            "var summary: String { name }", "var summary: String { name + id.description }").replace(
            "@Transient var cache: Int = 0", "@Transient var cache: [Int] = []").replace(
            "    var payload: Payload?\n", "    // moved\n").replace(
            "    public var name", "    var payload: Payload?\n    public var name")
        for name, files in {"comments, methods, computed, transient and order": {MODEL_PATH: harmless},
                            "a comment after a schema declaration": {
                                gen.CONTAINER_FILE: CONTAINER.replace("Schema.Version(5, 0, 0) }",
                                                                      "Schema.Version(5, 0, 0) } // released")},
                            "another Swift SDK file": {OTHER_PATH: "let a = 2\n"},
                            "a file outside the Swift SDK": {"README.md": "x\n"}}.items():
            with self.subTest(name):
                state, description, _ = self.judge(files)
                self.assertEqual((state, description), ("success", "Stored model shape is unchanged (#9 is open)"))

    def test_should_compare_with_the_merge_base_not_the_moved_base(self):
        head = self.commit({OTHER_PATH: "let a = 3\n"})
        self.git("checkout", "--quiet", "-b", "moved", self.base)
        moved = self.commit({MODEL_PATH: MODEL.replace("var payload", "var extra: Data? = nil\n    var payload")})
        state, _, _ = guard.verdict(self.root, pull(1), [FREEZE], REPO, moved, head)
        self.assertEqual(state, "success")

    def test_should_fail_closed_when_the_head_cannot_be_parsed(self):
        state, description, _ = self.judge({MODEL_PATH: MODEL.replace("var payload: Payload?", "var payload = Payload()")})
        self.assertEqual(state, "failure")
        self.assertRegex(description, "Cannot read the stored model shape while #9 is open: .*inferred stored types")

    def test_should_refuse_a_malformed_inventory_instead_of_stopping(self):
        for name, text, expected in (("invalid JSON", "{", "Expecting"), ("a missing key", '{"format_version": 1}', "models")):
            with self.subTest(name):
                state, description, _ = self.judge({gen.INVENTORY_FILE: text})
                self.assertEqual(state, "failure")
                self.assertRegex(description, f"Cannot read the stored model shape while #9 is open: .*{expected}")

    def test_should_name_every_open_freeze_and_count_further_differences(self):
        second = pull(10, guard.FREEZE_PREFIX + "6.0.0")
        _, description, _ = self.judge(
            {MODEL_PATH: MODEL.replace("var payload: Payload?", "var a: Int = 0\n    var b: Int = 0")},
            freezes=(FREEZE, second))
        self.assertIn("#9, #10", description)
        self.assertIn("(+2 more)", description)


class FakeGitHub:
    def __init__(self, pulls):
        self.pulls, self.statuses = {pr["number"]: pr for pr in pulls}, {}

    def pull_request(self, number):
        return self.pulls[number]

    def open_pull_requests(self, base):
        return [pr for pr in self.pulls.values() if pr["state"] == "open" and pr["base"]["ref"] == base]

    def set_status(self, sha, state, description, target_url=None):
        self.statuses[sha] = state
        self.posted = getattr(self, "posted", []) + [state]
        for pr in self.arriving:
            self.pulls[pr["number"]] = pr
        self.arriving = []

    arriving = []


class EventTests(Repository):
    def setUp(self):
        super().setUp()
        self.changed = self.commit({MODEL_PATH: MODEL.replace("var payload", "var extra: Data? = nil\n    var payload")})
        self.git("checkout", "--quiet", "-b", "plain", self.base)
        self.plain = self.commit({OTHER_PATH: "let a = 4\n"})
        self.heads = {1: self.changed, 2: self.plain, 9: self.base}

    def run_guard(self, pulls, arriving=(), **arguments):
        api = FakeGitHub(pulls)
        api.arriving = list(arriving)
        self.api = api

        def fetch(root, base, numbers):
            for number in numbers:
                self.git("update-ref", f"refs/schema-freeze-guard/{number}", self.heads[number])
            self.git("update-ref", f"refs/remotes/origin/{base}", self.base)

        with mock.patch.object(guard, "fetch", side_effect=fetch), mock.patch("builtins.print"):
            refused = guard.run(self.root, api, REPO, **arguments)
        return refused, api.statuses

    def test_should_choose_what_an_event_evaluates(self):
        self.assertEqual(guard.scope(FREEZE, "opened", REPO), "all")
        self.assertEqual(guard.scope(FREEZE, "closed", REPO), "all")
        self.assertEqual(guard.scope(FREEZE, "edited", REPO), "all")
        self.assertEqual(guard.scope(FREEZE, "synchronize", REPO), "one")
        self.assertEqual(guard.scope(pull(1), "synchronize", REPO), "one")
        self.assertEqual(guard.scope(pull(1), "closed", REPO), "none")
        self.assertEqual(guard.scope(pull(1, guard.FREEZE_PREFIX + "5.0.0", repo="fork/platform"), "opened", REPO), "one")

    def test_should_re_evaluate_every_open_pull_request_when_a_freeze_pr_opens(self):
        refused, statuses = self.run_guard([pull(1), pull(2), FREEZE], number=9, action="opened")
        self.assertEqual(refused, 1)
        self.assertEqual(statuses, {self.changed: "failure", self.plain: "success", self.base: "success"})

    def test_should_clear_every_pull_request_when_the_freeze_pr_closes(self):
        # Still listed as open: the listing can lag the event.
        refused, statuses = self.run_guard([pull(1), pull(2), FREEZE], number=9, action="closed")
        self.assertEqual(refused, 0)
        self.assertEqual(set(statuses.values()), {"success"})

    def test_should_judge_only_the_pull_request_an_ordinary_event_names(self):
        refused, statuses = self.run_guard([pull(1), pull(2), FREEZE], number=1, action="synchronize")
        self.assertEqual((refused, statuses), (1, {self.changed: "failure"}))
        refused, statuses = self.run_guard([pull(1), pull(2)], number=1, action="synchronize")
        self.assertEqual((refused, statuses), (0, {self.changed: "success"}))

    def test_should_judge_again_when_a_freeze_pr_opens_while_the_status_is_written(self):
        refused, statuses = self.run_guard([pull(1)], arriving=[FREEZE], number=1, action="synchronize")
        self.assertEqual(self.api.posted, ["success", "failure"])
        self.assertEqual((refused, statuses), (1, {self.changed: "failure"}))

    def test_should_fail_the_run_when_the_freeze_prs_keep_changing(self):
        api = FakeGitHub([pull(1)])
        listings = iter([[pull(1)], [pull(1), FREEZE], [pull(1)], [pull(1), FREEZE]])
        api.open_pull_requests = lambda base: next(listings)

        def fetch(root, base, numbers):
            self.git("update-ref", "refs/schema-freeze-guard/1", self.changed)
            self.git("update-ref", f"refs/remotes/origin/{base}", self.base)

        with mock.patch.object(guard, "fetch", side_effect=fetch), mock.patch("builtins.print"):
            with self.assertRaisesRegex(SystemExit, "kept changing"):
                guard.run(self.root, api, REPO, number=1, action="synchronize")
        self.assertEqual(api.posted, ["success", "failure", "success"])

    def test_should_re_evaluate_both_bases_when_a_freeze_pr_moves(self):
        moved = pull(9, guard.FREEZE_PREFIX + "5.0.0")
        moved["base"] = {"ref": "v2-dev"}
        other = pull(2)
        other["base"] = {"ref": "v2-dev"}
        self.git("checkout", "--quiet", "-b", "other", self.base)
        self.heads[2] = self.commit({MODEL_PATH: MODEL.replace("Payload?", "Payload")})
        refused, statuses = self.run_guard([pull(1), other, moved], number=9, action="edited",
                                           previous_base="v1-dev")
        self.assertEqual(refused, 1)
        # Refused on the base the freeze PR moved to, released on the one it left.
        self.assertEqual(statuses, {self.heads[2]: "failure", self.base: "success", self.changed: "success"})

    def test_should_ignore_a_closed_pull_request_and_set_nothing_on_a_dry_run(self):
        self.assertEqual(self.run_guard([pull(1, state="closed"), FREEZE], number=1, action="edited"), (0, {}))
        self.assertEqual(self.run_guard([pull(1), FREEZE], base="v1-dev", dry_run=True), (1, {}))

    def test_should_refuse_a_base_name_that_is_not_a_branch(self):
        for base in ("--upload-pack=x", "a..b", "a b"):
            with self.subTest(base), self.assertRaisesRegex(SystemExit, "invalid base branch"):
                guard.fetch(self.root, base, [])


class WorkflowTests(unittest.TestCase):
    def setUp(self):
        self.root = gen.repo_root(None)
        path = os.path.join(self.root, ".github/workflows/swift-sdk-schema-freeze-guard.yml")
        with open(path, encoding="utf-8") as file:
            self.workflow = file.read()

    def test_should_name_the_guard_script_that_a_base_without_it_skips(self):
        named = re.findall(r"^ +guard=(\S+)$", self.workflow, re.M)
        self.assertEqual(named, [os.path.relpath(os.path.realpath(guard.__file__), os.path.realpath(self.root))])

    def test_should_run_for_every_path_the_guard_compares(self):
        trigger = self.workflow.split("workflow_dispatch:")[0]
        filters = re.findall(r"^    paths:\n((?:      - .*\n)+)", trigger, re.M)
        self.assertEqual(filters, [f"      - '{guard.SDK_PREFIX}**'\n"])


class StatusTests(unittest.TestCase):
    def test_should_post_a_status_no_longer_than_github_accepts(self):
        sent = []

        class Response:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def read(self, *_):
                return b"{}"

        def opener(request, timeout):
            sent.append((request.full_url, json.loads(request.data)))
            return Response()

        guard.GitHub(REPO, "token", opener=opener).set_status("abc", "failure", "x" * 500, "https://example.test")
        url, payload = sent[0]
        self.assertEqual(url, "https://api.github.com/repos/dashpay/platform/statuses/abc")
        self.assertEqual(payload["context"], "Swift schema freeze guard")
        self.assertEqual(len(payload["description"]), 140)


if __name__ == "__main__":
    unittest.main()
