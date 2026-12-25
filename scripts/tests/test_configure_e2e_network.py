import os
from pathlib import Path
import stat
import subprocess
import tempfile
import unittest


class ConfigureE2eNetworkTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.configs = self.home / "dash-network-configs"
        self.configs.mkdir()
        (self.configs / "devnet-example.yml").write_text(
            "faucet_address: testaddress\nfaucet_privkey: secretMarker\n"
        )
        (self.configs / "devnet-example.inventory").write_text(
            "hp-masternode-1 ansible_host=192.0.2.1 private_ip=10.0.0.1\n"
            "masternode-2 ansible_host=192.0.2.2\n"
            "hp-masternode-3 ansible_user=dash ansible_host=192.0.2.3\n"
        )
        self.script = Path(__file__).resolve().parents[1] / "configure_e2e_network.sh"
        self.output = self.home / ".config/platform-e2e/devnet-example.env"

    def configure(self, name="devnet-example", **env):
        result = subprocess.run(
            ["bash", self.script, name, self.configs], capture_output=True, text=True,
            env={"HOME": str(self.home), "PATH": os.environ["PATH"], **env},
        )
        self.assertNotIn("secretMarker", result.stdout + result.stderr)
        return result

    def test_should_write_private_config_and_print_only_the_path(self):
        for path in [self.home / ".config", self.home / "alternate"]:
            result = self.configure(XDG_CONFIG_HOME=str(path) if path.name == "alternate" else "")
            self.assertEqual(result.returncode, 0, result.stderr)
            output = path / "platform-e2e/devnet-example.env"
            self.assertEqual(result.stdout, f"{output}\n")
            self.assertEqual(stat.S_IMODE(output.stat().st_mode), 0o600)
            self.assertEqual(set(output.read_text().splitlines()), {
                "DASH_E2E_NETWORK=devnet",
                "DASH_E2E_DEVNET_NAME=example",
                "DASH_E2E_DAPI_ADDRESSES=http://192.0.2.1:1443,http://192.0.2.3:1443",
                "DASH_E2E_FAUCET_PRIVATE_KEY=secretMarker",
                "DASH_E2E_FAUCET_ADDRESS=testaddress",
                "DASH_E2E_INSIGHT_URL=http://insight.example.networks.dash.org:3001/insight-api",
            })

    def test_should_refuse_unknown_networks_and_actions(self):
        for name in ["unknown", "../devnet-example", "mainnet"]:
            self.assertNotEqual(self.configure(name).returncode, 0)
        for flag in ["true", ""]:
            self.assertNotEqual(self.configure(GITHUB_ACTIONS=flag).returncode, 0)
        self.assertFalse(self.output.exists())

    def test_should_leave_an_existing_file_intact_on_invalid_input(self):
        self.assertEqual(self.configure().returncode, 0)
        original = self.output.read_bytes()
        for malformed in ["faucet_privkey: secretMarker", "faucet_privkey: [secretMarker"]:
            (self.configs / "devnet-example.yml").write_text(malformed)
            self.assertNotEqual(self.configure().returncode, 0)
            self.assertEqual(self.output.read_bytes(), original)
            self.assertEqual(list(self.output.parent.iterdir()), [self.output])

    def test_should_refuse_a_link_into_the_checkout(self):
        (self.home / ".config").symlink_to(self.script.parents[1])
        self.assertNotEqual(self.configure().returncode, 0)
        self.assertFalse(self.output.exists())
