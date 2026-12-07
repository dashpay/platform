"""Keep check-rust-tests-run.py failing for a crate whose tests no CI job runs."""
import importlib.util
from pathlib import Path
import tempfile
import textwrap
import unittest


ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location(
    "check_rust_tests_run", ROOT / ".github/scripts/check-rust-tests-run.py"
)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


WORKFLOW = textwrap.dedent(
    """\
    jobs:
      test:
        steps:
          - name: Lints
            run: |
              cargo clippy -p linted-only --all-targets
              cargo check -p checked-only --locked
          - name: Tests
            run: |
              if [ "$COVERAGE" = "true" ]; then
                RUN=(cargo llvm-cov nextest --no-report)
              else
                RUN=(cargo nextest run)
              fi
              "${RUN[@]}" \\
                --package first \\
                --package=second \\
                --all-features
              # cargo test -p commented-out
              cargo test -p third --lib -j 2
          - name: Build only
            run: cargo test --locked -p built-only --no-run
          - name: Doctests only
            run: cargo test --doc -p doctests-only
          - name: Folded
            run: >-
              cargo test --locked
              -p folded --target wasm32-unknown-unknown
          - name: Plain nextest
            run: cargo nextest run -p fourth
    """
)


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def crate(root, directory, name, source):
    write(root / directory / "Cargo.toml", f'[package]\nname = "{name}"\n')
    write(root / directory / "src/lib.rs", source)


class CheckRustTestsRunTest(unittest.TestCase):
    def test_should_read_the_packages_of_test_commands_only(self):
        self.assertEqual(
            check.tested_packages([WORKFLOW]),
            {"first", "second", "third", "folded", "fourth"},
        )

    def test_should_find_a_test_attribute_but_not_one_in_a_comment(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            crate(root, "tested", "tested", "#[cfg(test)]\nmod t {\n    #[tokio::test]\n    async fn a() {}\n}\n")
            crate(root, "commented", "commented", "/// ```\n/// #[test]\n/// ```\n// works with `#[test]`\n")
            crate(root, "untested", "untested", "#[cfg(test)]\nmod t {}\n")
            self.assertTrue(check.has_tests(root / "tested"))
            self.assertFalse(check.has_tests(root / "commented"))
            self.assertFalse(check.has_tests(root / "untested"))

    def test_should_leave_out_the_sources_of_a_nested_member_and_build_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            crate(root, "outer", "outer", "pub fn f() {}\n")
            crate(root, "outer/inner", "inner", "#[test]\nfn a() {}\n")
            write(root / "outer/target/debug/build/out.rs", "#[test]\nfn generated() {}\n")
            self.assertFalse(check.has_tests(root / "outer", [root / "outer/inner"]))
            self.assertTrue(check.has_tests(root / "outer"))

    def test_should_name_each_member_with_tests_that_no_workflow_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write(
                root / "Cargo.toml",
                '[workspace]\nmembers = ["packages/first", "packages/missed", "packages/empty"]\n',
            )
            crate(root, "packages/first", "first", "#[test]\nfn a() {}\n")
            crate(root, "packages/missed", "missed", "#[test]\nfn a() {}\n")
            crate(root, "packages/empty", "empty", "pub fn f() {}\n")
            write(root / "tests.yml", WORKFLOW)
            self.assertEqual(check.untested(root, ["tests.yml"]), ["missed"])


if __name__ == "__main__":
    unittest.main()
