"""The shell front end of Dashmate's apt hook: it reads apt's hook protocol 3 and passes every
line that could unpack a package named dashmate to `dashmate apt-verify`, and nothing else."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[3]
HOOK = ROOT / 'packages/dashmate/deb/apt-hook'
CONFIG = ROOT / 'packages/dashmate/deb/90dashmate-verify'
VERIFIER = '/usr/bin/dashmate'

# Every POSIX shell the hook may run under: Debian and Ubuntu run hooks through /bin/sh, which
# is dash there; bash stands in for a host that points /bin/sh elsewhere.
SHELLS = [shell for shell in [shutil.which('dash') or '/bin/sh', shutil.which('bash')] if shell]

CONFIGURATION = ['APT::Architecture=amd64', 'Dir=/', 'DPkg::Pre-Install-Pkgs::=/usr/lib/dashmate/apt-hook',
                 'Foo=dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none /tmp/x.deb',
                 'dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none /tmp/x.deb=1']
UNPACK = 'dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none /var/cache/apt/archives/dashmate_5.2.1-1_amd64.deb'


def protocol(*lines, configuration=CONFIGURATION, newline=True):
    text = '\n'.join(['VERSION 3', *configuration, '', *lines])
    return (text + '\n' if newline else text).encode()


class AptHookFrontEndTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.record = self.tmp / 'record'
        self.status = self.tmp / 'status'
        stub = self.tmp / 'verifier'
        stub.write_text('#!/bin/sh\n'
                        f'{{ printf "args=%s\\n" "$*"; env; echo --; cat; }} > {self.record}\n'
                        f'exit "$(cat {self.status} 2>/dev/null || echo 0)"\n')
        stub.chmod(0o755)
        source = HOOK.read_text()
        # The hook names the verifier by one absolute path; the test points it at the stub.
        self.assertEqual(source.count(VERIFIER), 1)
        self.hook = self.tmp / 'apt-hook'
        self.hook.write_text(source.replace(VERIFIER, str(stub)))
        self.hook.chmod(0o755)

    def run_hook(self, shell, data, env=None):
        return subprocess.run([shell, str(self.hook)], input=data, capture_output=True, cwd=self.tmp,
                              env=env if env is not None else dict(os.environ, CANARY='leak'))

    def verifier_input(self):
        """What the verifier was given, or None when it never ran."""
        if not self.record.exists():
            return None
        record = self.record.read_text()
        self.record.unlink()
        return record.split('--\n', 1)[1]

    def test_should_ship_an_executable_posix_shell_script(self):
        self.assertTrue(os.access(HOOK, os.X_OK))
        self.assertTrue(HOOK.read_text().startswith('#!/bin/sh\n'))
        for shell in SHELLS:
            with self.subTest(shell=shell):
                self.assertEqual(subprocess.run([shell, '-n', str(HOOK)]).returncode, 0)

    def test_should_register_one_absolute_command_with_protocol_3(self):
        # apt keys the protocol options by the command up to its first space, so the command is
        # one path with no guard in front of it
        self.assertEqual(CONFIG.read_text(), 'DPkg::Pre-Install-Pkgs { "/usr/lib/dashmate/apt-hook"; };\n'
                                             'DPkg::Tools::Options::/usr/lib/dashmate/apt-hook::Version "3";\n')

    def test_should_exit_at_once_without_starting_a_process_when_no_dashmate_package_is_unpacked(self):
        cases = {
            'unrelated packages': [
                'curl 8.5.0-2 amd64 same < 8.5.0-3 amd64 same /var/cache/apt/archives/curl_8.5.0-3_amd64.deb',
                'dashmate-extra 1 amd64 none < 2 amd64 none /var/cache/apt/archives/dashmate-extra_2_amd64.deb',
                'libc6 2.36-9 amd64 same < 2.36-9+deb12u1 amd64 same **CONFIGURE**'],
            'a removal of dashmate': ['dashmate 5.2.0-1 amd64 none > - - none **REMOVE**'],
            'a configuration of dashmate': ['dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none **CONFIGURE**'],
            'no packages': [],
        }
        for shell in SHELLS:
            for case, lines in cases.items():
                with self.subTest(shell=shell, case=case):
                    # without a PATH, any command that is not a shell builtin fails
                    result = self.run_hook(shell, protocol(*lines), env={'PATH': '/nonexistent'})
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stderr, b'')
                    self.assertIsNone(self.verifier_input())

    def test_should_pass_every_line_that_could_unpack_dashmate_unchanged(self):
        cases = {
            'a first install': ['dashmate - - none < 5.2.1-1 amd64 none /var/cache/apt/archives/d.deb'],
            'an upgrade': [UNPACK],
            'a reinstall': ['dashmate 5.2.1-1 amd64 none = 5.2.1-1 amd64 none /var/cache/apt/archives/d.deb'],
            'a downgrade': ['dashmate 5.2.1-1 amd64 none > 5.2.0-1 amd64 none /var/cache/apt/archives/d.deb'],
            # `*` must reach the verifier as written, never expanded against the working directory
            'a path with a glob': ['dashmate - - none < 5.2.1-1 amd64 none /tmp/*'],
            'a path with spaces': ['dashmate - - none < 5.2.1-1 amd64 none /tmp/my  debs/d.deb'],
            'a doubled space before a sentinel': ['dashmate 5.2.0-1 amd64 none > - - none  **REMOVE**'],
            'a path ending in a sentinel': ['dashmate - - none < 5.2.1-1 amd64 none /tmp/a **REMOVE**'],
            'a sentinel with a trailing space': ['dashmate 5.2.0-1 amd64 none > - - none **REMOVE** '],
            'too few fields': ['dashmate 5.2.0-1 amd64 none **REMOVE**'],
            'a bare name': ['dashmate'],
            'an error': ['dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none **ERROR**'],
            'two unpacks': [UNPACK, UNPACK],
        }
        (self.tmp / 'glob-match').write_text('')
        for shell in SHELLS:
            for case, lines in cases.items():
                with self.subTest(shell=shell, case=case):
                    surrounding = ['curl 1 amd64 none < 2 amd64 none /var/cache/apt/archives/curl_2_amd64.deb',
                                   'dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none **CONFIGURE**']
                    result = self.run_hook(shell, protocol(surrounding[0], *lines, surrounding[1]))
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(self.verifier_input(), ''.join(f'{line}\n' for line in lines))

    def test_should_pass_every_line_that_does_not_start_with_a_package_name(self):
        # apt copies a folded field value from the index verbatim, newline and indentation
        # included, so a signed index can split one package's line in two. No package name
        # starts outside [A-Za-z0-9], so such a line can only be an injected continuation.
        folded = ['dashmate 5.2.1-1 amd64 none < 5.9.0-1 amd64 none **CONFIGURE**',
                  ' x amd64 none /var/cache/apt/archives/dashmate_5.9.0-1_amd64.deb']
        cases = {
            'a folded version that hides an unpack behind a configure sentinel': (folded, folded[1:]),
            'a folded version after a genuine unpack': (
                [UNPACK, ' x amd64 none /var/cache/apt/archives/forged.deb'],
                [UNPACK, ' x amd64 none /var/cache/apt/archives/forged.deb']),
            'a line indented with a tab': (['\tx amd64 none /tmp/forged.deb'], ['\tx amd64 none /tmp/forged.deb']),
            'a tab-indented fold behind a configure sentinel': (
                [folded[0], '\tx amd64 none /tmp/forged.deb'], ['\tx amd64 none /tmp/forged.deb']),
            'a space-indented fold behind a remove sentinel': (
                ['dashmate 5.2.0-1 amd64 none > - - none **REMOVE**', ' x amd64 none /tmp/forged.deb'],
                [' x amd64 none /tmp/forged.deb']),
            'a tab-indented fold behind a remove sentinel': (
                ['dashmate 5.2.0-1 amd64 none > - - none **REMOVE**', '\tx amd64 none /tmp/forged.deb'],
                ['\tx amd64 none /tmp/forged.deb']),
            'a fold of an unrelated package beside a dashmate upgrade': (
                [UNPACK, 'curl 1 amd64 none < 2 amd64 none **CONFIGURE**', ' x amd64 none /tmp/curl.deb'],
                [UNPACK, ' x amd64 none /tmp/curl.deb']),
            'a line starting with punctuation': (['-x amd64 none /tmp/forged.deb'], ['-x amd64 none /tmp/forged.deb']),
            'a line starting with a non-ASCII byte': (['é /tmp/forged.deb'], ['é /tmp/forged.deb']),
            'an empty line inside the package list': (['', 'curl 1 amd64 none < 2 amd64 none /tmp/c.deb'], ['']),
        }
        for shell in SHELLS:
            for case, (lines, passed) in cases.items():
                with self.subTest(shell=shell, case=case):
                    # a locale that sorts letters together with other characters must not widen the range
                    env = dict(os.environ, LC_ALL='en_US.UTF-8', LANG='en_US.UTF-8')
                    result = self.run_hook(shell, protocol(*lines), env=env)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(self.verifier_input(), ''.join(f'{line}\n' for line in passed))

    def test_should_set_a_byte_wise_locale_before_matching(self):
        source = HOOK.read_text()
        self.assertLess(source.index('LC_ALL=C\n'), source.index('case $line in'))

    def test_should_pass_a_last_line_without_a_newline(self):
        for shell in SHELLS:
            with self.subTest(shell=shell):
                result = self.run_hook(shell, protocol(UNPACK, newline=False))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.verifier_input(), f'{UNPACK}\n')

    def test_should_run_the_verifier_with_a_clean_environment_and_return_its_status(self):
        self.status.write_text('7\n')
        for shell in SHELLS:
            with self.subTest(shell=shell):
                result = self.run_hook(shell, protocol(UNPACK))
                self.assertEqual(result.returncode, 7)
                record = self.record.read_text()
                self.assertIn('args=apt-verify\n', record)
                self.assertIn('PATH=/usr/sbin:/usr/bin:/sbin:/bin\n', record)
                self.assertIn('LC_ALL=C\n', record)
                self.assertNotIn('CANARY', record)
                self.verifier_input()

    def test_should_refuse_input_it_cannot_read_with_certainty(self):
        cases = {
            # protocol 1 sends bare paths, so a check could not tell which package a file holds
            'protocol 1': (b'/var/cache/apt/archives/dashmate_5.2.1-1_amd64.deb\n', 'apt did not use hook protocol 3'),
            # protocol 2 carries no architecture
            'protocol 2': (b'VERSION 2\nDir=/\n\ndashmate 5.2.0-1 < 5.2.1-1 /tmp/d.deb\n',
                           'apt did not use hook protocol 3'),
            'a version line with trailing text': (b'VERSION 3 \n\n', 'apt did not use hook protocol 3'),
            'no input': (b'', 'no hook input'),
            'a stream cut inside the configuration': (b'VERSION 3\nDir=/\nAPT::Architecture=amd64',
                                                       'hook input ended before the package list'),
            'a configuration without its closing empty line': (b'VERSION 3\nDir=/\n',
                                                               'hook input ended before the package list'),
        }
        for shell in SHELLS:
            for case, (data, message) in cases.items():
                with self.subTest(shell=shell, case=case):
                    result = self.run_hook(shell, data)
                    self.assertEqual(result.returncode, 1)
                    self.assertEqual(result.stderr.decode(),
                                     f"dashmate apt hook: {message}. Nothing was installed. "
                                     "See 'The apt hook' in the dashmate update guide.\n")
                    self.assertIsNone(self.verifier_input())

    def test_should_answer_a_run_without_dashmate_quickly(self):
        # a large configuration dump and full upgrade; POSIX read -r reads a pipe byte by byte,
        # so allow enough headroom for contended CI runners while still catching verifier spawns
        configuration = [f'APT::Option::{i}::Value=some-configured-value-{i}' for i in range(1500)]
        packages = [f'pkg{i} 1.0-{i} amd64 same < 1.1-{i} amd64 same /var/cache/apt/archives/pkg{i}_1.1-{i}_amd64.deb'
                    for i in range(200)]
        data = protocol(*packages, configuration=configuration)
        for shell in SHELLS:
            with self.subTest(shell=shell):
                timings = []
                for _ in range(5):
                    start = time.perf_counter()
                    result = self.run_hook(shell, data)
                    timings.append(time.perf_counter() - start)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIsNone(self.verifier_input())
                self.assertLess(min(timings), 0.5)


if __name__ == '__main__':
    unittest.main()
