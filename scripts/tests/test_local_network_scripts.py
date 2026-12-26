import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class LocalNetworkScripts(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for name in ('logs', 'scripts', 'bin', '.dashmate', 'packages/dapi',
                     'packages/rs-drive-abci', 'packages/js-dash-sdk',
                     'packages/wallet-lib', 'packages/rs-sdk/tests'):
            (self.root / name).mkdir(parents=True)
        for name in ('configure_dotenv.sh', 'configure_test_suite.sh', 'get_local_seed.sh'):
            shutil.copy(Path(__file__).parents[1] / name, self.root / 'scripts')
        (self.root / 'packages/dapi/.env.example').touch()
        (self.root / 'packages/rs-drive-abci/.env.local').touch()
        miner = {'group': 'local', 'core': {'miner': {'enable': True}}}
        (self.root / '.dashmate/config.json').write_text(json.dumps({'configs': {'local_1': miner}}))
        yarn = self.root / 'bin/yarn'
        yarn.write_text('#!/bin/sh\nexit "${MINT_STATUS:-0}"\n')
        yarn.chmod(0o755)

    def run_script(self, script, mint_status=0):
        env = dict(os.environ, HOME=str(self.root / 'home'), DASHMATE_HOME_DIR=str(self.root / '.dashmate'),
                   PATH=f"{self.root}/bin:{os.environ['PATH']}", MINT_STATUS=str(mint_status))
        return subprocess.run(['bash', f'scripts/{script}.sh'], env=env, cwd=self.root,
                              text=True, capture_output=True)

    def test_should_allow_an_empty_mint_log_when_configuring_dotenv(self):
        result = self.run_script('configure_dotenv')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('FAUCET_ADDRESS=\n', (self.root / 'packages/js-dash-sdk/.env').read_text())

    def test_should_report_missing_labels_and_propagate_failed_mints(self):
        (self.root / 'logs/setup.log').touch()
        result = self.run_script('configure_test_suite')
        self.assertIn('Internal error', result.stdout)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.run_script('configure_test_suite', mint_status=17).returncode, 17)

    def test_should_keep_the_dedicated_seed_when_its_miner_is_disabled(self):
        node = {'group': 'local', 'core': {'miner': {'enable': False}}}
        (self.root / '.dashmate/config.json').write_text(
            json.dumps({'configs': {'local_1': node, 'local_seed': node}}))
        result = self.run_script('get_local_seed')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'local_seed')

    def test_should_read_the_options_of_a_seed_with_punctuation_in_its_name(self):
        seed = {'group': 'local', 'core': {
            'miner': {'enable': True}, 'rpc': {'port': 20302}}}
        (self.root / '.dashmate/config.json').write_text(
            json.dumps({'configs': {'dev-seed.a': seed}}))
        result = self.run_script('configure_dotenv')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('DASH_SDK_CORE_PORT="20302"', (self.root / 'packages/rs-sdk/tests/.env').read_text())

    def test_should_write_direct_dapi_addresses_only_for_legacy(self):
        for package in ('platform-test-suite', 'bench-suite'):
            (self.root / 'packages' / package).mkdir()
        (self.root / 'logs/setup.log').write_text(
            '[DATA] ProRegTx transaction ID: test-protx\n'
            '[DATA] Owner Private Key: test-owner-key\n'
        )
        (self.root / 'bin/yarn').write_text(
            '#!/bin/sh\nprintf "%s\\n" "[DATA] Address: test-faucet" '
            '"[DATA] Private key: test-faucet-key"\n'
        )

        local_node = {'group': 'local', 'core': {'miner': {'enable': False}}}
        three_nodes = {
            **{f'local_{index}': local_node for index in range(1, 4)},
            'local_seed': {'group': 'local', 'core': {'miner': {'enable': True}}},
        }
        for profile in ('legacy', 'rotation', None):
            with self.subTest(profile=profile):
                if profile is None:
                    configs = three_nodes
                else:
                    configs = {'local_1': {'group': 'local', 'core': {
                        'miner': {'enable': True},
                        'masternode': {'enable': True},
                        'local': {'chain': {'profile': profile}},
                    }}}
                (self.root / '.dashmate/config.json').write_text(json.dumps({'configs': configs}))

                result = self.run_script('configure_test_suite')
                self.assertEqual(result.returncode, 0, result.stderr)
                env = dict(line.split('=', 1) for line in
                           (self.root / 'packages/platform-test-suite/.env').read_text().splitlines())
                self.assertEqual(env['DAPI_SEED'], '127.0.0.1:2443:self-signed')
                if profile == 'legacy':
                    self.assertEqual(env['DAPI_ADDRESSES'], env['DAPI_SEED'])
                else:
                    self.assertNotIn('DAPI_ADDRESSES', env)
