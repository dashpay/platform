import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import unittest


class ConfigureE2eTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.script = self.root / "scripts/configure_e2e.sh"
        self.script.parent.mkdir()
        shutil.copyfile(Path(__file__).parents[1] / self.script.name, self.script)
        self.default = self.root / "packages/rs-platform-e2e/.env"
        self.default.parent.mkdir(parents=True)
        self.config = self.root / "config.json"

    def node(self, miner, platform, interval="60s"):
        return {
            "group": "local",
            "core": {
                "miner": {"enable": miner, "interval": interval},
                "masternode": {"enable": platform},
                "rpc": {"port": 20002, "users": {"dashmate": {"password": "sentinel"}}},
            },
            "platform": {
                "enable": platform,
                "gateway": {"listeners": {"dapiAndDrive": {"port": 2443 if platform else 1443}}},
            },
        }

    def configure(self, configs, *args, **env):
        self.config.write_text(json.dumps({"configs": configs}))
        result = subprocess.run(
            ["bash", str(self.script), *args], capture_output=True, text=True,
            env={"PATH": os.environ["PATH"], "DASHMATE_HOME_DIR": str(self.root), **env},
        )
        for secret in ["sentinel", "test-key"]:
            self.assertNotIn(secret, result.stdout + result.stderr)
        return result

    def test_should_handle_both_topologies(self):
        for interval, configs in [
            (10, {"local_1": self.node(True, True, "10s")}),
            (60, {"local_seed": self.node(True, False), "local_1": self.node(False, True)}),
        ]:
            result = self.configure(configs)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(stat.S_IMODE(self.default.stat().st_mode), 0o600)
            contents = self.default.read_text().splitlines()
            self.assertIn("configure_e2e.sh", contents[0])
            for pair in ["NETWORK=regtest", "DAPI_ADDRESSES=http://127.0.0.1:2443",
                         f"CORE_BLOCK_SECONDS={interval}", "CORE_RPC_HOST=127.0.0.1",
                         "CORE_RPC_PORT=20002", "CORE_RPC_USER=dashmate",
                         "CORE_RPC_PASSWORD=sentinel", "JOBS=4"]:
                self.assertIn("DASH_E2E_" + pair, contents)

    def test_should_convert_miner_intervals_to_whole_seconds(self):
        for interval, seconds in [("1500ms", 2), ("0.5m", 30), ("1h", 3600), (10, 10)]:
            with self.subTest(interval=interval):
                result = self.configure({"local_1": self.node(True, True, interval)})
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"DASH_E2E_CORE_BLOCK_SECONDS={seconds}",
                              self.default.read_text().splitlines())

    def test_should_reject_invalid_intervals_without_writing_config(self):
        for interval in ["0s", "10", "10x", "bad10s", None]:
            with self.subTest(interval=interval):
                result = self.configure({"local_1": self.node(True, True, interval)})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("interval", result.stderr)
                self.assertFalse(self.default.exists())

    def test_should_require_exactly_one_local_miner(self):
        for enabled in [True, False]:
            result = self.configure({"a": self.node(enabled, True), "b": self.node(enabled, True)})
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("miner", result.stderr)
            self.assertFalse(self.default.exists())

    def test_should_preserve_faucet_at_custom_path(self):
        path = self.root / "run file"
        configs = {"local_1": self.node(True, True)}
        for attempt in range(2):
            result = self.configure(configs, E2E_ENV_FILE=str(path))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse(self.default.exists())
            if attempt == 0:
                with path.open("a") as output:
                    output.write("DASH_E2E_FAUCET_PRIVATE_KEY=test-key\nDASH_E2E_FAUCET_ADDRESS=test-address\n")
        self.assertIn("DASH_E2E_FAUCET_PRIVATE_KEY=test-key\n", path.read_text())
        self.assertIn("DASH_E2E_FAUCET_ADDRESS=test-address\n", path.read_text())

    def test_should_protect_user_file(self):
        self.default.write_text("untouched")
        result = self.configure({"local_1": self.node(True, True)}, E2E_ENV_FILE=str(self.default))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(str(self.default), result.stderr)
        self.assertEqual(self.default.read_text(), "untouched")

    def test_should_keep_mint_output_private(self):
        stub = self.root / "yarn"
        stub.write_text("""#!/bin/sh
test "$*" = "dashmate wallet mint --verbose --config=local_1 50" || exit 99
echo "$MARKER" >&2
printf '  > Private key: %s\\n' "$MARKER"
case "$MODE" in
  fail) exit 42 ;;
  missing) exit 0 ;;
  empty) echo 'Address: '; exit 0 ;;
  duplicate) echo 'Address: another' ;;
  key) echo "Private key: $MARKER" ;;
esac
echo '  > Address: test-address'
""")
        stub.chmod(0o700)
        for mode in ["missing", "duplicate", "empty", "key", "fail", "success"]:
            with self.subTest(mode=mode):
                result = self.configure(
                    {"local_1": self.node(True, True, "10s")}, "--mint",
                    PATH=f'{self.root}:{os.environ["PATH"]}', MARKER="test-key",
                    TMPDIR=str(self.root), MODE=mode,
                )
                self.assertEqual(result.returncode == 0, mode == "success", result.stderr)
                self.assertEqual(self.default.exists(), mode == "success")
                if mode == "fail":
                    self.assertIn("42", result.stderr)
                for path in self.root.rglob("*"):
                    if path.is_file() and path != self.default:
                        self.assertNotIn("test-key", path.read_text())
                self.assertFalse(list(self.root.glob("e2e-mint.*")))
        self.assertEqual(stat.S_IMODE(self.default.stat().st_mode), 0o600)
        self.assertIn("DASH_E2E_CORE_BLOCK_SECONDS=10", self.default.read_text().splitlines())
        self.assertIn("DASH_E2E_FAUCET_PRIVATE_KEY=test-key\n", self.default.read_text())
        self.assertIn("DASH_E2E_FAUCET_ADDRESS=test-address\n", self.default.read_text())
