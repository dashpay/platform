from __future__ import annotations

import contextlib
import copy
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_sdk_parity_manifest as checker  # noqa: E402


class SdkParityManifestTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temp_dir = tempfile.TemporaryDirectory()
        self.repo_root = Path(self.temp_dir.name)
        (self.repo_root / "src").mkdir()
        (self.repo_root / "tests").mkdir()
        (self.repo_root / "src/api.rs").write_text(
            "pub fn shared_api() {}\n", encoding="utf-8"
        )
        (self.repo_root / "tests/plan.md").write_text(
            "# CAP-01 restart verification\n", encoding="utf-8"
        )
        self.manifest = {
            "schema_version": 1,
            "baseline": "PR #1 @ 0123456789abcdef0123456789abcdef01234567",
            "description": "Minimal valid parity manifest fixture.",
            "declared_persistence_capabilities": ["atomic_changesets"],
            "shared_symbols": {"shared_api": "src/api.rs"},
            "capabilities": [
                {
                    "id": "test.capability",
                    "title": "Fixture capability",
                    "area": "test",
                    "shared_apis": ["shared_api"],
                    "required_persistence_capabilities": ["atomic_changesets"],
                    "hosts": {
                        "swift": {
                            "sdk": "supported",
                            "example_app": "not-applicable",
                            "restart": "tested",
                            "reason": None,
                        },
                        "kotlin": {
                            "sdk": "unsupported",
                            "example_app": "unsupported",
                            "restart": "required",
                            "reason": "The fixture intentionally has no Kotlin implementation.",
                        },
                    },
                    "verification": [
                        {
                            "host": "swift",
                            "kind": "unit",
                            "file": "tests/plan.md",
                            "id": "CAP-01",
                            "command": "run-fixture-test",
                            "covers_restart": True,
                        }
                    ],
                }
            ],
        }

    def tearDown(self) -> None:
        self.temp_dir.cleanup()

    def test_valid_manifest_renders_deterministic_counts(self) -> None:
        checker.validate_manifest(self.manifest, self.repo_root)

        summary = checker.render_summary(self.manifest)

        self.assertIn("Audit baseline: `PR #1", summary)
        self.assertIn("Capabilities tracked: **1**", summary)
        self.assertIn("| Swift | SDK | 1 | 0 | 0 | 0 |", summary)
        self.assertIn("| Kotlin | Example app | 0 | 0 | 1 | 0 |", summary)
        self.assertIn("| Swift | 1 | 0 | 0 |", summary)

    def test_partial_or_unsupported_status_requires_reason(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["capabilities"][0]["hosts"]["kotlin"]["reason"] = None

        with self.assertRaisesRegex(checker.ManifestError, "requires a reason"):
            checker.validate_manifest(manifest, self.repo_root)

    def test_schema_version_rejects_boolean(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["schema_version"] = True

        with self.assertRaisesRegex(checker.ManifestError, "expected integer 1"):
            checker.validate_manifest(manifest, self.repo_root)

    def test_declared_shared_symbol_must_exist_in_source(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["shared_symbols"] = {"missing_api": "src/api.rs"}
        manifest["capabilities"][0]["shared_apis"] = ["missing_api"]

        with self.assertRaisesRegex(checker.ManifestError, "symbol is not present"):
            checker.validate_manifest(manifest, self.repo_root)

    def test_verification_id_must_exist_in_referenced_file(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["capabilities"][0]["verification"][0]["id"] = "CAP-99"

        with self.assertRaisesRegex(checker.ManifestError, "is not present"):
            checker.validate_manifest(manifest, self.repo_root)

    def test_restart_tested_requires_restart_verification(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["capabilities"][0]["verification"][0]["covers_restart"] = False

        with self.assertRaisesRegex(checker.ManifestError, "tested requires covers_restart"):
            checker.validate_manifest(manifest, self.repo_root)

    def test_manual_verification_rejects_executable_command(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        verification = manifest["capabilities"][0]["verification"][0]
        verification["kind"] = "manual"

        with self.assertRaisesRegex(
            checker.ManifestError,
            "manual verification must not declare a command",
        ):
            checker.validate_manifest(manifest, self.repo_root)

    def test_manual_verification_without_command_remains_valid(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        verification = manifest["capabilities"][0]["verification"][0]
        verification["kind"] = "manual"
        verification.pop("command")

        checker.validate_manifest(manifest, self.repo_root)

    def _host(self, manifest: dict, host: str) -> dict:
        return manifest["capabilities"][0]["hosts"][host]

    def test_caller_is_optional_and_leaves_the_summary_unchanged(self) -> None:
        # Rows written before the field have no caller; they stay valid while
        # their callers are filled in, and recording one changes no count.
        manifest = copy.deepcopy(self.manifest)
        self._host(manifest, "swift")["caller"] = "@dashevo/react-native-sdk"

        checker.validate_manifest(self.manifest, self.repo_root)
        checker.validate_manifest(manifest, self.repo_root)

        self.assertEqual(
            checker.render_summary(manifest), checker.render_summary(self.manifest)
        )

    def test_caller_is_accepted_beside_a_partial_example_app(self) -> None:
        # A partial screen may leave some of a capability's calls to a host
        # wallet, so the field is allowed whenever the app is not supported.
        manifest = copy.deepcopy(self.manifest)
        kotlin = self._host(manifest, "kotlin")
        kotlin.update(
            {
                "sdk": "partial",
                "example_app": "partial",
                "reason": "The fixture's example app shows part of the capability.",
                "caller": "An outside host wallet that reads the value before a send.",
            }
        )
        manifest["capabilities"][0]["verification"].append(
            {"host": "kotlin", "kind": "manual", "file": "tests/plan.md", "id": "CAP-01"}
        )

        checker.validate_manifest(manifest, self.repo_root)

    def test_caller_rejects_null(self) -> None:
        # Absent already means "none recorded"; null would be a second way to
        # say it.
        manifest = copy.deepcopy(self.manifest)
        self._host(manifest, "swift")["caller"] = None

        with self.assertRaisesRegex(checker.ManifestError, r"hosts\.swift\.caller: expected a non-empty string"):
            checker.validate_manifest(manifest, self.repo_root)

    def test_caller_rejects_an_empty_or_blank_string(self) -> None:
        for caller in ("", "   ", "\n\t"):
            with self.subTest(caller=caller):
                manifest = copy.deepcopy(self.manifest)
                self._host(manifest, "swift")["caller"] = caller

                with self.assertRaisesRegex(checker.ManifestError, "expected a non-empty string"):
                    checker.validate_manifest(manifest, self.repo_root)

    def test_caller_rejects_a_value_that_is_not_a_string(self) -> None:
        for caller in (["@dashevo/react-native-sdk"], {"name": "x"}, 1, True):
            with self.subTest(caller=caller):
                manifest = copy.deepcopy(self.manifest)
                self._host(manifest, "swift")["caller"] = caller

                with self.assertRaisesRegex(checker.ManifestError, "expected a non-empty string"):
                    checker.validate_manifest(manifest, self.repo_root)

    def test_caller_rejects_a_host_whose_sdk_bridges_nothing(self) -> None:
        not_applicable = {
            "sdk": "not-applicable",
            "example_app": "not-applicable",
            "restart": "not_applicable",
            "reason": None,
        }
        for status, host_update in (("unsupported", {}), ("not-applicable", not_applicable)):
            with self.subTest(sdk=status):
                manifest = copy.deepcopy(self.manifest)
                kotlin = self._host(manifest, "kotlin")
                kotlin.update(host_update)
                checker.validate_manifest(manifest, self.repo_root)
                kotlin["caller"] = "@dashevo/react-native-sdk"

                with self.assertRaisesRegex(
                    checker.ManifestError,
                    rf"hosts\.kotlin\.caller: sdk is '{status}', so there is no bridge",
                ):
                    checker.validate_manifest(manifest, self.repo_root)

    def test_caller_rejects_a_host_whose_example_app_is_supported(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        swift = self._host(manifest, "swift")
        swift["example_app"] = "supported"
        checker.validate_manifest(manifest, self.repo_root)
        swift["caller"] = "@dashevo/react-native-sdk"

        with self.assertRaisesRegex(
            checker.ManifestError,
            r"hosts\.swift\.caller: example_app is 'supported', so the example app is the caller",
        ):
            checker.validate_manifest(manifest, self.repo_root)

    def test_host_fields_stay_closed_beside_the_optional_caller(self) -> None:
        misspelled = copy.deepcopy(self.manifest)
        self._host(misspelled, "swift")["callers"] = "@dashevo/react-native-sdk"
        with self.assertRaisesRegex(checker.ManifestError, r"hosts\.swift: unknown fields: callers"):
            checker.validate_manifest(misspelled, self.repo_root)

        missing = copy.deepcopy(self.manifest)
        self._host(missing, "swift")["caller"] = "@dashevo/react-native-sdk"
        del self._host(missing, "swift")["reason"]
        with self.assertRaisesRegex(checker.ManifestError, r"hosts\.swift: missing fields: reason"):
            checker.validate_manifest(missing, self.repo_root)

    def _write_manifest(self, manifest: dict) -> None:
        (self.repo_root / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

    def _run_main(self, *extra: str) -> tuple[int, str]:
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(io.StringIO()):
            code = checker.main(
                ["--repo-root", str(self.repo_root), "--manifest", "manifest.json", *extra]
            )
        return code, stdout.getvalue()

    def test_check_mode_passes_without_a_committed_summary(self) -> None:
        # Parallel PRs must not collide on a committed rendering: check mode
        # validates the manifest alone and never reads or writes a summary.
        self._write_manifest(self.manifest)

        code, _ = self._run_main()

        self.assertEqual(code, 0)
        self.assertEqual(
            sorted(p.name for p in self.repo_root.iterdir()),
            ["manifest.json", "src", "tests"],
        )

    def test_check_mode_rejects_an_invalid_manifest(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["capabilities"][0]["hosts"]["kotlin"]["reason"] = None
        self._write_manifest(manifest)

        code, _ = self._run_main()

        self.assertEqual(code, 1)

    def test_rendered_summary_is_printed_for_the_job_summary(self) -> None:
        # CI appends stdout to $GITHUB_STEP_SUMMARY, so stdout must be exactly
        # the rendered Markdown with no status line mixed in.
        self._write_manifest(self.manifest)

        code, stdout = self._run_main("--print-summary")

        self.assertEqual(code, 0)
        self.assertEqual(stdout, checker.render_summary(self.manifest))

    def test_print_summary_emits_nothing_for_an_invalid_manifest(self) -> None:
        # Printing the summary must not weaken the gate: an invalid manifest
        # still fails the step and leaves no partial rendering behind.
        manifest = copy.deepcopy(self.manifest)
        manifest["capabilities"][0]["hosts"]["kotlin"]["reason"] = None
        self._write_manifest(manifest)

        code, stdout = self._run_main("--print-summary")

        self.assertEqual(code, 1)
        self.assertEqual(stdout, "")

    def test_write_summary_writes_the_rendering_to_the_given_path(self) -> None:
        self._write_manifest(self.manifest)

        code, _ = self._run_main("--write-summary", "out/summary.md")

        self.assertEqual(code, 0)
        self.assertEqual(
            (self.repo_root / "out/summary.md").read_text(encoding="utf-8"),
            checker.render_summary(self.manifest),
        )

    def test_bare_write_summary_uses_the_git_ignored_default_path(self) -> None:
        # The default path is listed in .gitignore so a local rendering cannot
        # be committed by accident.
        self._write_manifest(self.manifest)

        code, _ = self._run_main("--write-summary")

        self.assertEqual(code, 0)
        self.assertEqual(
            (self.repo_root / checker.DEFAULT_SUMMARY).read_text(encoding="utf-8"),
            checker.render_summary(self.manifest),
        )

    def test_swift_example_app_test_rejects_swift_package_command(self) -> None:
        example_test = self.repo_root / "packages/swift-sdk/SwiftExampleApp/SwiftExampleAppTests"
        example_test.mkdir(parents=True)
        test_file = example_test / "PricingTests.swift"
        test_file.write_text("func testPrice() {}\n", encoding="utf-8")
        verification = self.manifest["capabilities"][0]["verification"][0]
        verification.update(
            {
                "file": str(test_file.relative_to(self.repo_root)),
                "id": "testPrice",
                "command": "swift test --package-path packages/swift-sdk --filter PricingTests",
                "covers_restart": False,
            }
        )
        self.manifest["capabilities"][0]["hosts"]["swift"]["restart"] = "not_applicable"

        with self.assertRaisesRegex(checker.ManifestError, "SwiftExampleAppTests require"):
            checker.validate_manifest(self.manifest, self.repo_root)

    def test_swift_example_app_test_accepts_its_xcode_target(self) -> None:
        example_test = self.repo_root / "packages/swift-sdk/SwiftExampleApp/SwiftExampleAppTests"
        example_test.mkdir(parents=True)
        test_file = example_test / "PricingTests.swift"
        test_file.write_text("func testPrice() {}\n", encoding="utf-8")
        verification = self.manifest["capabilities"][0]["verification"][0]
        verification.update(
            {
                "file": str(test_file.relative_to(self.repo_root)),
                "id": "testPrice",
                "command": "xcodebuild test -project packages/swift-sdk/SwiftExampleApp/SwiftExampleApp.xcodeproj -scheme SwiftExampleApp",
                "covers_restart": False,
            }
        )
        self.manifest["capabilities"][0]["hosts"]["swift"]["restart"] = "not_applicable"

        checker.validate_manifest(self.manifest, self.repo_root)


if __name__ == "__main__":
    unittest.main()
