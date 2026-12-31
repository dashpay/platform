"""Keep the pull request tier from skipping a Rust test the change can affect."""
import contextlib
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("rust_test_scope", ROOT / ".github/scripts/rust-test-scope.py")
scope = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scope)

SOURCES = {
    "packages/base/src/lib.rs": "",
    "packages/middle/src/lib.rs": 'include_str!("../../text/words.txt");',
    "packages/top/src/lib.rs": "",
    "packages/checker/src/lib.rs": "",
    "packages/reader/tests/it.rs": 'dir.join("../base/tests/vectors/one");',
    "packages/text/words.txt": "",
    "packages/js-tool/index.js": "",
}
# top -> middle -> base; checker -> (dev) base; after -> checker
DEPENDENCIES = {
    "base": [],
    "middle": [("base", None)],
    "top": [("middle", None)],
    "checker": [("base", "dev")],
    "after": [("checker", None)],
    "reader": [],
}


def workspace(root, dependencies):
    """Return a workspace of {crate: [(dependency, kind)]}."""
    return scope.Workspace({
        "workspace_root": str(root),
        "packages": [
            {
                "name": name,
                "manifest_path": f"{root}/packages/{name}/Cargo.toml",
                "dependencies": [{"name": other, "kind": kind, "path": "x"} for other, kind in needed],
            }
            for name, needed in dependencies.items()
        ],
    })


def repository_workspace():
    """Return the repository's own workspace, read from its manifests without cargo.

    `references` and `crate_of` need only the crates' names and directories, so
    the crates are given no dependencies.
    """
    root = (ROOT / "Cargo.toml").read_text()
    members = re.findall(r'"(packages/[^"]+)"', root.split("members = [", 1)[1].split("]", 1)[0])
    packages = []
    for member in members:
        manifest = ROOT / member / "Cargo.toml"
        name = re.search(r'^name = "([^"]+)"', manifest.read_text(), re.MULTILINE).group(1)
        packages.append({"name": name, "manifest_path": str(manifest), "dependencies": []})
    return scope.Workspace({"workspace_root": str(ROOT), "packages": packages})


def glob_matches(pattern, path):
    """Whether a paths-filter glob matches a path: `**` crosses directories, `*` does not."""
    expression, index = "", 0
    while index < len(pattern):
        if pattern.startswith("**/", index):
            expression, index = expression + "(?:.*/)?", index + 3
        elif pattern.startswith("**", index):
            expression, index = expression + ".*", index + 2
        elif pattern[index] == "*":
            expression, index = expression + "[^/]*", index + 1
        else:
            expression, index = expression + re.escape(pattern[index]), index + 1
    return re.fullmatch(expression, path) is not None


class RustTestScopeTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for path, text in SOURCES.items():
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)
        self.workspace = workspace(self.root, DEPENDENCIES)

    def affected(self, *changed):
        return scope.scope(self.workspace, list(changed))

    def test_should_test_a_crate_and_every_crate_built_on_it(self):
        self.assertEqual(self.affected("packages/middle/src/lib.rs"), ({"middle", "top"}, None))

    def test_should_stop_at_a_crate_that_only_tests_with_the_change(self):
        # `after` builds on `checker`, not on what checker's tests build on.
        self.assertEqual(self.affected("packages/base/src/lib.rs"), ({"base", "middle", "top", "checker"}, None))

    def test_should_test_a_crate_whose_source_names_the_changed_file(self):
        # Compiled into `middle`, so what is built on `middle` changes too.
        self.assertEqual(self.affected("packages/text/words.txt"), ({"middle", "top"}, None))
        # A fixture is read by the reader's own tests.
        crates, _ = self.affected("packages/base/tests/vectors/one/a.bin")
        self.assertIn("reader", crates)
        self.assertNotIn("reader", self.affected("packages/base/src/lib.rs")[0])

    def test_should_test_nothing_for_files_no_rust_test_reads(self):
        self.assertEqual(self.affected("packages/js-tool/index.js", "book/src/a.md", "README.md"), (set(), None))

    def test_should_keep_the_affected_crates_when_qa_plans_or_gitleaks_also_change(self):
        for path in (".gitleaks.toml", "qa-contract/plans/PLATFORM_PROTOCOL_TEST_PLAN.md"):
            with self.subTest(path=path):
                self.assertEqual(self.affected(path), (set(), None))
                self.assertEqual(self.affected(path, "packages/middle/src/lib.rs"), ({"middle", "top"}, None))

    def test_should_test_everything_for_a_file_it_cannot_place(self):
        for path in ("Cargo.lock", "Cargo.toml", "packages/base/Cargo.toml", "rust-toolchain.toml", ".cargo/config.toml",
                     ".github/workflows/tests-rs-workspace.yml", ".github/scripts/run-tests-of.sh",
                     ".gitleaks.toml.bak", "sub/.gitleaks.toml",
                     "qa-contract/plans/fixture.json", "qa-contract/plans/subdir/README.md",
                     "packages/unknown/a.json", "new/a"):
            with self.subTest(path=path):
                self.assertEqual(self.affected("packages/top/src/lib.rs", path), (None, path))
        self.assertEqual(self.affected()[0], None)

    def test_should_write_a_filterset_and_a_searchable_list(self):
        self.assertEqual(scope.outputs({"b", "a"}),
                         {"full": "false", "crates": "|a|b|", "filter": "package(=a) + package(=b)"})
        self.assertEqual(scope.outputs(set())["filter"], "none()")
        self.assertEqual(scope.outputs(None), {"full": "true", "crates": "", "filter": "all()"})


class RepositoryScopeTest(unittest.TestCase):
    """The repository's own crates: which Rust tests a change to another package starts."""

    @classmethod
    def setUpClass(cls):
        cls.workspace = repository_workspace()
        cls.references = cls.workspace.references()
        # `scope` reads every Rust source again on each call; they do not change here.
        cls.workspace.references = lambda: cls.references

    def test_should_test_only_the_jni_crate_for_a_change_to_the_kotlin_sdk_sources(self):
        """rs-unified-sdk-jni holds the SDK's `external fun`s to its exports, and reads its fixtures."""
        sdk = "packages/kotlin-sdk/sdk/src/"
        for path in (
            sdk + "main/kotlin/org/dashfoundation/dashsdk/ffi/TokensNative.kt",
            sdk + "main/kotlin/org/dashfoundation/dashsdk/wallet/PlatformWalletManager.kt",
            sdk + "androidTest/kotlin/org/dashfoundation/dashsdk/ffi/VerdictRoundTestHook.kt",
            sdk + "sharedTest/kotlin/org/dashfoundation/dashsdk/ffi/ChainForkTestHook.kt",
            sdk + "test/kotlin/org/dashfoundation/dashsdk/NetworkTest.kt",
            sdk + "test/resources/golden/batch_items.json",
        ):
            with self.subTest(path=path):
                crates, reason = scope.scope(self.workspace, [path])
                self.assertEqual((crates, reason), ({"rs-unified-sdk-jni"}, None))
                self.assertEqual(scope.outputs(crates), {
                    "full": "false", "crates": "|rs-unified-sdk-jni|", "filter": "package(=rs-unified-sdk-jni)",
                })
                self.assertFalse(crates & scope.SHIELDED_CRATES)
        # Nothing in the workspace reads the example app.
        self.assertEqual(scope.scope(self.workspace, ["packages/kotlin-sdk/KotlinExampleApp/app/build.gradle.kts"]),
                         (set(), None))

    def test_should_start_the_rust_job_for_every_file_of_another_package_a_crate_reads(self):
        """A change to such a file alone, a fixture or a Kotlin declaration, must reach the crate that reads it.

        rust-test-scope.py places the file, but only once the Rust job runs, and
        only the rust-inputs filter of ci-tiers.yml starts it for a file outside
        every crate.
        """
        filters = (ROOT / ".github/package-filters/ci-tiers.yml").read_text()
        block = filters.split("rust-inputs:\n", 1)[1].split("\n\n", 1)[0]
        patterns = [pattern for pattern in re.findall(r"^  - (\S+)$", block, re.MULTILINE) if not pattern.startswith("*")]
        checked = 0
        for crate, paths in sorted(self.references.items()):
            for path in sorted(paths):
                if self.workspace.crate_of(f"{path}/x") is not None:
                    continue
                target = ROOT / path
                if target.is_file():
                    files = [path]
                else:
                    parent = target if target.is_dir() else target.parent
                    files = [str(found.relative_to(ROOT)) for found in parent.rglob("*")
                             if found.is_file() and str(found.relative_to(ROOT)).startswith(path)]
                for file in files:
                    checked += 1
                    with self.subTest(crate=crate, file=file):
                        self.assertTrue(any(glob_matches(pattern, file) for pattern in patterns),
                                        f"{crate} reads {file}, but no rust-inputs pattern of ci-tiers.yml starts the Rust job for it")
        self.assertGreater(checked, 0)

    def test_should_match_globs_as_paths_filter_does(self):
        self.assertTrue(glob_matches("packages/kotlin-sdk/sdk/src/**", "packages/kotlin-sdk/sdk/src/main/a/B.kt"))
        self.assertTrue(glob_matches(".cargo/**", ".cargo/config.toml"))
        self.assertTrue(glob_matches("packages/*/Cargo.toml", "packages/rs-dpp/Cargo.toml"))
        self.assertFalse(glob_matches("packages/*/Cargo.toml", "packages/rs-dpp/fuzz/Cargo.toml"))
        self.assertFalse(glob_matches("packages/kotlin-sdk/sdk/src/**", "packages/kotlin-sdk/KotlinExampleApp/a.kt"))


class ShieldedTest(unittest.TestCase):
    """drive tests with checker; the wallet is built on drive."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "-q")
        for name in ("drive", "checker", "wallet"):
            self.write(f"packages/{name}/src/lib.rs", "fn plain() {}\n")
        self.commit()
        self.workspace = workspace(self.root, {"drive": [("checker", "dev")], "checker": [], "wallet": [("drive", None)]})

    def git(self, *args):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", *args],
                       cwd=self.root, check=True, capture_output=True)

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text)

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-q", "-m", "x")

    def mentioned(self, path, text):
        self.write(path, text)
        self.commit()
        with contextlib.chdir(self.root):
            return scope.mentions_shielded(self.workspace, "HEAD~1", [path])

    def selected(self, *paths, pr=False):
        output = self.root / "output"
        args = ["rust-test-scope.py", "--output", str(output)]
        if paths:
            args += ["--base", "base"]
        if pr:
            args.append("--shielded-if-mentioned")
        with mock.patch.object(scope.sys, "argv", args), mock.patch.object(scope, "changed_files", return_value=paths), \
                mock.patch.object(scope.subprocess, "check_output", return_value="{}"), \
                mock.patch.object(scope, "Workspace", return_value=self.workspace), mock.patch("builtins.print"):
            self.assertEqual(scope.main(), 0)
        values = dict(line.split("=", 1) for line in output.read_text().splitlines())
        return set(values["shielded-crates"].split())

    def test_should_limit_the_shielded_runner_to_affected_crates(self):
        self.workspace = workspace(self.root, {
            "drive": [], "drive-abci": [("drive", None)], "dash-sdk": [("drive", "dev")], "dpp": [],
        })
        self.assertEqual(self.selected("packages/dash-sdk/src/lib.rs"), {"dash-sdk"})
        self.assertEqual(self.selected("packages/drive/src/lib.rs"), {"drive", "drive-abci", "dash-sdk"})
        self.assertEqual(self.selected("packages/drive/src/lib.rs", pr=True), set())
        self.assertEqual(self.selected("packages/drive-abci/src/shielded.rs", pr=True), {"drive-abci"})

    def test_should_keep_every_shielded_package_on_full_or_unknown_runs(self):
        all_packages = {"drive", "drive-abci", "dash-sdk", "dpp", "drive-proof-verifier"}
        self.assertEqual(self.selected(), all_packages)
        self.assertEqual(self.selected("Cargo.lock", pr=True), all_packages)

    def test_should_run_the_phase_for_shielded_code_it_builds(self):
        self.assertTrue(self.mentioned("packages/drive/src/lib.rs", "fn shield_note() {}\n"))
        self.assertTrue(self.mentioned("packages/drive/src/shielded/a.rs", "fn a() {}\n"))
        self.assertTrue(self.mentioned("packages/checker/src/lib.rs", "use orchard;\n"))

    def test_should_skip_the_phase_for_other_code(self):
        self.assertFalse(self.mentioned("packages/drive/src/lib.rs", "fn other() {}\n"))
        # The wallet's shielded code is not built by the phase.
        self.assertFalse(self.mentioned("packages/wallet/src/shielded.rs", "fn shield_note() {}\n"))


class WorkflowScopeTest(unittest.TestCase):
    """The workflow names crates by hand; a renamed one would never be tested."""

    def setUp(self):
        self.workflow = (ROOT / ".github/workflows/tests-rs-workspace.yml").read_text()
        self.crates = {
            match.group(1)
            for manifest in ROOT.glob("packages/*/Cargo.toml")
            if (match := re.search(r'^name = "([^"]+)"', manifest.read_text(), re.MULTILINE))
        }

    def test_should_only_name_crates_of_the_workspace(self):
        named = re.findall(r"contains\(steps\.scope\.outputs\.crates, '\|([^|']+)\|'\)", self.workflow)
        self.assertTrue(named)
        self.assertLessEqual(set(named), self.crates)

    def test_should_run_the_shielded_tests_of_crates_that_are_built(self):
        """The runner script passes over a crate it is not told to run, and still succeeds."""
        self.assertIn("RUN_TESTS_OF: ${{ steps.scope.outputs.shielded-crates }}", self.workflow)
        self.assertIn("steps.scope.outputs.full == 'true' || steps.scope.outputs.shielded-crates != ''", self.workflow)
        packages = re.findall(r"--package (\S+)", self.workflow.split("      TEST_PACKAGES: >-\n", 1)[1].split("    defaults:", 1)[0])
        self.assertLessEqual(scope.SHIELDED_CRATES, set(packages))
        self.assertLessEqual(set(packages), self.crates)

    def test_should_start_the_shielded_tests_through_the_runner(self):
        step = self.workflow.split("        id: shielded-tests\n", 1)[1].split("\n      - name:", 1)[0]
        self.assertIn('_RUNNER=.github/scripts/run-tests-of.sh"\n', step)
        self.assertIn('read -ra PACKAGES <<< "$TEST_PACKAGES"\n', step)
        self.assertRegex(step, r'"\$\{RUN\[@\]\}" \\\n +--tests \\\n +"\$\{PACKAGES\[@\]\}" \\\n')

    def test_should_run_only_the_binaries_of_the_named_packages(self):
        for package, selected in (("drive", True), ("dpp", True), ("drive-abci", False), ("driv", False), ("abci", False)):
            with self.subTest(package=package):
                result = subprocess.run(
                    [str(ROOT / ".github/scripts/run-tests-of.sh"), "sh", "-c", 'echo "ran $1"; exit 3', "sh", "shield"],
                    env={"PATH": os.environ["PATH"], "RUN_TESTS_OF": "dpp drive", "CARGO_PKG_NAME": package},
                    capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 3 if selected else 0, result.stderr)
                self.assertEqual("ran shield" in result.stdout, selected)

    def test_should_build_wasm_sdk_after_the_phases_that_share_a_build(self):
        """It builds dash-sdk with other features over the copy those phases use."""
        order = [self.workflow.index(f"      - name: {name}") for name in (
            "Run non-shielded tests with nextest", "Run full chain-simulation suite", "Run shielded tests with cargo test",
            "Run native WASM SDK regression tests", "Record tests tree hash")]
        self.assertEqual(order, sorted(order))

    def test_should_run_everything_when_the_scope_is_full(self):
        """Each condition on the scope lets a full run through."""
        conditions = re.findall(r"^        if: (?:>-\n((?:          .*\n)+)|(.*)\n)", self.workflow, re.MULTILINE)
        scoped = [folded or inline for folded, inline in conditions if "steps.scope.outputs" in (folded or inline)]
        self.assertTrue(scoped)
        for condition in scoped:
            with self.subTest(condition=" ".join(condition.split())):
                self.assertRegex(condition, r"steps\.scope\.outputs\.(full|shielded) == 'true'|steps\.scope\.outputs\.crates != '\|\|'")

    def test_should_never_scope_the_nightly_run(self):
        step = self.workflow.split("        id: scope\n", 1)[1].split("\n      - name:", 1)[0]
        self.assertRegex(step, r"\n +else\n +python3 \.github/scripts/rust-test-scope\.py\n +fi")


if __name__ == "__main__":
    unittest.main()
