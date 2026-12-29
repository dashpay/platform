"""Run the Swift CI build step with a local stand-in for the compiler cache."""
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest


WORKFLOW = Path(__file__).resolve().parents[2] / "workflows/swift-sdk-build.yml"
BUILD = WORKFLOW.read_text().split("      - name: Build and test Swift SDK\n", 1)[1]
STEP = textwrap.dedent(BUILD.split("        run: |\n", 1)[1].split("\n      - ", 1)[0])


class SwiftCompilerCacheTests(unittest.TestCase):
    def run_build(self, failure=""):
        with tempfile.TemporaryDirectory(prefix="swift runner ") as directory:
            root = Path(directory)
            sdk = root / "packages/swift-sdk"
            sdk.mkdir(parents=True)
            (sdk / "run_tests.sh").write_text("""\
echo "${RUSTC_WRAPPER:-rustc}" >> calls
echo "$SCCACHE_SERVER_UDS" > socket
test "$SCCACHE_DIR" = "$PWD/target/swift-sccache" || exit 21
test "$SCCACHE_MULTILEVEL_CHAIN" = disk || exit 22
test "$SCCACHE_IDLE_TIMEOUT" -ge 1800 || exit 24
if [ "$FAIL" = tests ]; then exit 23; fi
""")
            for name, body in {
                "curl": 'test "$FAIL" != download',
                "shasum": 'cat >/dev/null; test "$FAIL" != checksum',
                "tar": 'cp "$PWD/sccache" "${SCCACHE_SERVER_UDS%/*}/sccache"',
                "sccache": 'echo "$1" >> calls; test "$FAIL" != "$1"',
            }.items():
                program = root / name
                program.write_text("#!/bin/bash\n" + body + "\n")
                program.chmod(0o755)
            result = subprocess.run(
                ["bash", "-eo", "pipefail", "-c", STEP], cwd=root,
                env={"PATH": f"{root}:{os.environ['PATH']}", "FAIL": failure},
                capture_output=True, text=True, timeout=10,
            )
            socket = Path((root / "socket").read_text().strip())
            self.assertFalse(socket.parent.exists())
            calls = (root / "calls").read_text().splitlines()
            return result.returncode, calls, str(socket.with_name("sccache"))

    def test_should_stop_the_private_server_even_if_swift_tests_fail(self):
        for failure, status in (("", 0), ("tests", 23), ("--stop-server", 0)):
            with self.subTest(failure=failure):
                code, calls, wrapper = self.run_build(failure)
                self.assertEqual(code, status)
                self.assertEqual(calls, ["--start-server", wrapper, "--stop-server"])

    def test_should_build_without_a_cache_if_setup_fails(self):
        for failure in ("download", "checksum", "--start-server"):
            with self.subTest(failure=failure):
                code, calls, _ = self.run_build(failure)
                self.assertEqual(code, 0)
                expected = ["--start-server", "rustc"] if failure == "--start-server" else ["rustc"]
                self.assertEqual(calls, expected)
