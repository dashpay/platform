"""Keep check-rust-tests-run.py failing for a crate whose tests CI does not run."""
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
              cargo test -p third --lib -j 2  # -p comment-tail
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

FILTER = textwrap.dedent(
    """\
    first: &first
      - packages/first/**
      # Fixtures its tests embed.
      - packages/shared/fixtures/**
    missed:
      - packages/missed/**
      - *first
    narrow:
      - packages/narrow/src/**
      - packages/narrow/Cargo.toml
    """
)


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def crate(root, directory, name, source):
    write(root / directory / "Cargo.toml", f'[package]\nname = "{name}"\n')
    write(root / directory / "src/lib.rs", source)


def workspace(root, crates, workflow=WORKFLOW, filter_text=FILTER):
    """Write a workspace of (directory, name, lib.rs source) crates and its CI files."""
    paths = ", ".join(f'"{directory}"' for directory, _, _ in crates)
    write(root / "Cargo.toml", f"[workspace]\nmembers = [{paths}]\n")
    for directory, name, source in crates:
        crate(root, directory, name, source)
    write(root / "tests.yml", workflow)
    write(root / "filter.yml", filter_text)


class CheckRustTestsRunTest(unittest.TestCase):
    def test_should_read_the_packages_of_test_commands_only(self):
        self.assertEqual(
            check.tested_packages([WORKFLOW]),
            {"first", "second", "third", "folded", "fourth"},
        )

    def test_should_find_test_attributes_but_not_ones_in_comments(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sources = {
                "tokio": "#[cfg(test)]\nmod t {\n    #[tokio::test]\n    async fn a() {}\n}\n",
                "conditional": (
                    '#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]\n'
                    '#[cfg_attr(not(target_arch = "wasm32"), test)]\nfn a() {}\n'
                ),
                "doc": "/// ```\n/// #[test]\n/// ```\n// works with `#[test]`\npub fn f() {}\n",
                "trailing": "pub fn f() {} // #[test]\n",
                "block": "/* an example:\n#[test]\nfn a() {}\n*/\npub fn f() {}\n",
                "condition": "#[cfg_attr(test, derive(Debug))]\n#[cfg_attr(not(test), allow(dead_code))]\npub struct S;\n",
                "untested": "#[cfg(test)]\nmod t {}\n",
            }
            for name, source in sources.items():
                crate(root, name, name, source)
            found = {name for name in sources if check.has_tests(root / name)}
            self.assertEqual(found, {"tokio", "conditional"})

    def test_should_leave_out_the_sources_of_a_nested_member_and_build_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            crate(root, "outer", "outer", "pub fn f() {}\n")
            crate(root, "outer/inner", "inner", "#[test]\nfn a() {}\n")
            write(root / "outer/target/debug/build/out.rs", "#[test]\nfn generated() {}\n")
            self.assertFalse(check.has_tests(root / "outer", [root / "outer/inner"]))
            self.assertTrue(check.has_tests(root / "outer"))

    def test_should_find_the_files_a_crate_embeds_inside_and_outside_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            crate(root, "packages/first", "first", textwrap.dedent(
                """\
                const A: &str = include_str!("../../shared/fixtures/a.json");
                const B: &[u8] = include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../shared/fixtures/",
                    "b.bin"
                ));
                const C: &str = include_str!("own.txt");
                // const D: &str = include_str!("../../commented/out.txt");
                """
            ))
            self.assertEqual(
                check.embedded_files(root / "packages/first"),
                sorted([
                    str(root / "packages/shared/fixtures/a.json"),
                    str(root / "packages/shared/fixtures") + "/",
                    str(root / "packages/first/src/own.txt"),
                ]),
            )

    def test_should_match_paths_against_filter_patterns_but_not_anchors(self):
        patterns = check.filter_patterns(FILTER)
        self.assertNotIn("*first", patterns)
        self.assertTrue(check.covered("packages/first/src/deep/mod.rs", patterns))
        self.assertTrue(check.covered("packages/shared/fixtures/", patterns))
        self.assertTrue(check.covered("packages/narrow/src/lib.rs", patterns))
        self.assertFalse(check.covered("packages/narrow/build.rs", patterns))

    def test_should_name_each_member_with_tests_that_no_workflow_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            workspace(root, [
                ("packages/first", "first", "#[test]\nfn a() {}\n"),
                ("packages/missed", "missed", "#[test]\nfn a() {}\n"),
                ("packages/empty", "empty", "pub fn f() {}\n"),
            ])
            missing, untriggered = check.check(root, ["tests.yml"], "filter.yml")
            self.assertEqual(missing, ["missed"])
            self.assertEqual(untriggered, {})

    def test_should_name_the_files_of_a_tested_crate_whose_change_starts_no_job(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            workflow = WORKFLOW.replace("-p fourth", "-p narrow -p fourth")
            workspace(root, [
                ("packages/first", "first", 'const A: &str = include_str!("../../other/a.json");\n#[test]\nfn a() {}\n'),
                ("packages/narrow", "narrow",
                 'const V: &str = include_str!("../tests/fixtures/v.json");\n#[test]\nfn a() {}\n'),
            ], workflow=workflow)
            write(root / "packages/narrow/build.rs", "fn main() {}\n")
            write(root / "packages/narrow/benches/b.rs", "fn main() {}\n")
            missing, untriggered = check.check(root, ["tests.yml"], "filter.yml")
            self.assertEqual(missing, [])
            self.assertEqual(
                untriggered,
                {
                    "first": ["packages/other/a.json"],
                    "narrow": ["packages/narrow/build.rs", "packages/narrow/tests/fixtures/v.json"],
                },
            )


if __name__ == "__main__":
    unittest.main()
