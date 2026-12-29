"""Run the Dockerfile's sccache setup against a stub sccache."""
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[3]

STUB = '''#!/bin/sh
echo "$*" >> "$CALLS"
[ "$(wc -l < "$CALLS")" -gt "$FAILURES" ]
'''

BUILD = '''
set -e
export CC=clang CXX=clang++
source "$HOME/env"
echo "$CC|$CXX|${RUSTC_WRAPPER:-}|$CARGO_INCREMENTAL|$SCCACHE_IDLE_TIMEOUT"
'''


class DockerSccacheStartTests(unittest.TestCase):
    def source_env(self, failures):
        dockerfile = (ROOT / 'Dockerfile').read_text()
        stage = dockerfile.split(' AS deps-sccache\n', 1)[1]
        setup = textwrap.dedent(stage.split('<<EOS\n', 1)[1].split('\nEOS\n', 1)[0])
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            (home / 'credentials').touch()
            stub = home / 'sccache'
            stub.write_text(STUB)
            stub.chmod(0o755)
            sleep = home / 'sleep'
            sleep.write_text('#!/bin/sh\n')
            sleep.chmod(0o755)
            env = {'HOME': directory, 'PATH': f'{directory}:/usr/bin:/bin',
                   'CALLS': str(home / 'calls'), 'FAILURES': str(failures),
                   'SCCACHE_BUCKET': 'test-bucket', 'AWS_PROFILE': 'sccache'}
            setup = (setup.replace('/root/', f'{directory}/')
                     .replace('/run/secrets/AWS', str(home / 'credentials')))
            (home / 'calls').touch()
            subprocess.run(['bash', '-c', setup], env=env, check=True, capture_output=True)
            self.assertEqual((home / 'calls').read_text(), '')
            result = subprocess.run(['bash', '-c', BUILD], env=env, check=True,
                                    capture_output=True, text=True)
            self.assertEqual((home / 'sccache.toml').read_text(), 'server_startup_timeout_ms = 20000\n')
            calls = (home / 'calls').read_text().splitlines()
        self.assertEqual(set(calls), {'--zero-stats'})
        return result, len(calls)

    def test_should_start_the_server_once_before_compiling(self):
        result, starts = self.source_env(failures=0)
        self.assertEqual(result.stdout, 'sccache clang|sccache clang++|sccache|0|0\n')
        self.assertEqual(starts, 1)

    def test_should_retry_a_slow_start_and_keep_the_cache(self):
        result, starts = self.source_env(failures=2)
        self.assertEqual(result.stdout, 'sccache clang|sccache clang++|sccache|0|0\n')
        self.assertEqual(starts, 3)

    def test_should_compile_without_sccache_when_the_cache_stays_unavailable(self):
        result, starts = self.source_env(failures=99)
        self.assertEqual(result.stdout, 'clang|clang++||0|0\n')
        self.assertEqual(starts, 3)
        self.assertIn('building without the compiler cache', result.stderr)

    def test_should_configure_every_rust_build_step_through_the_shared_env(self):
        dockerfile = (ROOT / 'Dockerfile').read_text()
        steps = [step for step in dockerfile.split('\nRUN ')[1:]
                 if 'cargo chef cook' in step or 'cargo build ' in step
                 or 'ultra -r' in step or 'make -j' in step]
        self.assertTrue(steps)
        for step in steps:
            self.assertIn('source /root/env', step)
            self.assertIn('--mount=type=secret,id=AWS', step)


if __name__ == '__main__':
    unittest.main()
