"""Exercise the local JS faucet with a fake mint and isolated configuration."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class LegacyJsFaucetTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        for directory in ("scripts", "logs", "bin", "packages/bench-suite", "packages/platform-test-suite"):
            (self.root / directory).mkdir(parents=True)
        self.script = self.root / "scripts/configure_legacy_js_faucet.sh"
        shutil.copy(Path(__file__).parents[1] / self.script.name, self.script)
        self.miner = {"group": "local", "core": {"miner": {"enable": True}}}
        self.config = self.root / "config.json"
        self.config.write_text(json.dumps({"configs": {"local_1": self.miner}}))
        yarn = self.root / "bin/yarn"
        yarn.write_text("""#!/bin/sh
echo "$*" >> calls
printf '%s' "$OUTPUT"
echo private-diagnostic >&2
exit "$STATUS"
""")
        yarn.chmod(0o755)

    def mint(self, output, status=0, *, sourced=False):
        env = dict(os.environ, DASHMATE_HOME_DIR=str(self.root), OUTPUT=output, STATUS=str(status),
                   PATH=f"{self.root}/bin:{os.environ['PATH']}")
        command = ["bash", "-ec", 'source "$1"', "configure", self.script] if sourced else [self.script]
        result = subprocess.run(command, env=env, cwd=self.root, capture_output=True, text=True)
        self.assertFalse((self.root / "packages/platform-test-suite/.env").exists())
        for value in ("sample-key", "sample-address", "private-diagnostic"):
            self.assertNotIn(value, result.stdout + result.stderr)
        return result

    def test_should_mint_once_for_the_js_tests_and_configure_bench(self):
        output = "  • Address: sample-address\n  • Private key: sample-key\n"
        result = self.mint(output)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "calls").read_text(), "dashmate wallet mint --verbose --config=local_1 50\n")
        self.assertEqual((self.root / "logs/mint.log").read_text(), output)
        self.assertEqual((self.root / "packages/bench-suite/.env").read_text(),
                         "DAPI_SEED=127.0.0.1:2443:self-signed\nFAUCET_ADDRESS=sample-address\n"
                         f"FAUCET_PRIVATE_KEY=sample-key\nDRIVE_LOG_PATH={self.root}/logs/drive.json\nNETWORK=regtest\n")

    def test_should_fail_when_either_label_is_missing(self):
        for output in ("", "  • Address: sample-address\n", "  • Private key: sample-key\n"):
            with self.subTest(output=output):
                result = self.mint(output)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Internal error", result.stdout)

    def test_should_make_earlier_key_files_private(self):
        files = [self.root / "logs/mint.log", self.root / "packages/bench-suite/.env"]
        for file in files:
            file.write_text("old")
            file.chmod(0o644)
        result = self.mint("  • Address: sample-address\n  • Private key: sample-key\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        for file in files:
            self.assertEqual(file.stat().st_mode & 0o777, 0o600, file)

    def test_should_refuse_ambiguous_mint_output(self):
        good = "  • Address: sample-address\n  • Private key: sample-key\n"
        for extra in ("  • Address: other-address\n", "  • Private key: other-key\n"):
            with self.subTest(extra=extra):
                env_file = self.root / "packages/bench-suite/.env"
                result = self.mint(extra + good)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Internal error", result.stdout)
                self.assertFalse(env_file.exists())

    def test_should_propagate_mint_failure(self):
        for sourced in (False, True):
            with self.subTest(sourced=sourced):
                result = self.mint("sample-key", 17, sourced=sourced)
                self.assertEqual(result.returncode, 17)
                self.assertIn("Faucet mint failed (exit 17)", result.stderr)
                self.assertIn("logs/mint.log", result.stderr)

    def test_should_require_exactly_one_local_miner_before_minting(self):
        for configs in ({}, {"one": self.miner, "two": self.miner}):
            self.config.write_text(json.dumps({"configs": configs}))
            self.assertNotEqual(self.mint("").returncode, 0)
            self.assertFalse((self.root / "calls").exists())
