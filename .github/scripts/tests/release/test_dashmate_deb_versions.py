"""Repack oclif's Dashmate debs under Debian versions that apt orders by release, adding the
apt repository's source file and keyring."""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

# The control file oclif 4 writes for Dashmate, as shipped in v5.0.0-rc.5: Description is
# followed by Aliases.
CONTROL = '''Package: dashmate
Version: {version}
Section: main
Priority: standard
Architecture: {arch}
Maintainer: {maintainer}
Description: Distribution package for Dash node installation
Aliases: undefined
'''

SOURCES = 'etc/apt/sources.list.d/dashmate.sources'
KEYRING = 'etc/apt/keyrings/dashmate-archive-keyring.gpg'
PREFERENCES = 'etc/apt/preferences.d/dashmate.pref'
SYSTEMD = 'usr/lib/systemd/system'
UNITS = ['dashmate-auto-update.timer', 'dashmate-auto-update.service',
         'dashmate-auto-update@.timer', 'dashmate-auto-update@.service']
APT_HOOK = 'usr/lib/dashmate/apt-hook'
APT_HOOK_CONFIG = 'etc/apt/apt.conf.d/90dashmate-verify'
LINTIAN_OVERRIDES = 'usr/share/lintian/overrides/dashmate'

# The registration apt reads: one absolute command, so apt keys the protocol version by the
# hook's own path rather than by a command other packages' hooks could share.
APT_HOOK_CONFIG_CONTENT = '''DPkg::Pre-Install-Pkgs { "/usr/lib/dashmate/apt-hook"; };
DPkg::Tools::Options::/usr/lib/dashmate/apt-hook::Version "3";
'''

# The pack script reads only how many signers the package enrolls and the threshold.
POPULATED_POLICY = '''export const RELEASE_SIGNERS = Object.freeze([{ id: 'one' }, { id: 'two' }]);
export const RELEASE_POLICY = Object.freeze({ threshold: 2 });
'''
UNPOPULATED_POLICY = '''export const RELEASE_SIGNERS = Object.freeze([]);
export const RELEASE_POLICY = Object.freeze({ threshold: 2 });
'''

# The keyring infra handed over for the repository: its digest, its primary key and its two
# signing subkeys, the online one and the standby. A renewed or replaced keyring has to come
# with a deliberate change here.
REPOSITORY_KEYRING_SHA256 = '125c88496371e021c9a141662799563263e18b5b169c447bca4f617fe6e75ba0'
REPOSITORY_KEY_FINGERPRINT = 'A5F90926475EF25346DCE26836EF5BF853D100FE'
REPOSITORY_SUBKEY_FINGERPRINTS = ['51C0AF253270F3DACE9F40078A30392F222E0ACC',
                                  'DC18F6BCA9E18230382A5DE8DB2BE49D413AFC33']

# The stanza infra specified for the repository. The suite stays `stable` for every version,
# prereleases included: switching to `testing` is the operator's choice, and the file is a
# conffile so that choice survives upgrades.
STANZA = '''Types: deb
URIs: https://apt.services.dash.org/dashmate
Suites: stable
Components: main
Architectures: amd64 arm64
Signed-By: /etc/apt/keyrings/dashmate-archive-keyring.gpg
'''

# Limits the repository to the dashmate package: no other package, in any architecture, is
# a candidate from that host, even under an APT::Default-Release that names its suite.
# `origin` matches the host name in the source's URI, which the client sets and the
# repository cannot change. apt applies the first record that names a package, so
# dashmate's record comes first.
PREFERENCES_CONTENT = '''Explanation: Dash's apt repository is meant for the dashmate package only. dashmate, in any
Explanation: architecture, keeps the default priority. This record has to come first: apt
Explanation: uses the first record that names a package.
Package: dashmate:any
Pin: origin apt.services.dash.org
Pin-Priority: 500

Explanation: No other package, in any architecture, is a candidate from this repository,
Explanation: whatever version it offers, including under an APT::Default-Release setting.
Package: *:any
Pin: origin apt.services.dash.org
Pin-Priority: -1
'''

# All three are conffiles, so they share one lifecycle: an operator's suite choice survives
# upgrades, removing the package without purging it or rolling back to a version that ships
# none of them keeps the source together with the key it names, and purging removes them all.
CONFFILES = [f'/{SOURCES}', f'/{KEYRING}', f'/{PREFERENCES}']


def oclif_maintainer():
    """The Maintainer oclif writes: the package's author, or `undefined` when it has none."""
    author = json.loads((ROOT / 'packages/dashmate/package.json').read_text()).get('author')
    return 'undefined' if author is None else author


def rewrite_function():
    script = (ROOT / 'scripts/pack_dashmate.sh').read_text()
    start = script.index('rewrite_deb_versions() {\n')
    return script[start:script.index('\n}\n', start) + len('\n}\n')]


def ar_members(deb):
    """Names of the members of a deb's outer ar archive, which name its compression."""
    data = deb.read_bytes()
    assert data.startswith(b'!<arch>\n')
    names, offset = [], 8
    while offset < len(data):
        header = data[offset:offset + 60]
        names.append(header[:16].decode().strip().rstrip('/'))
        size = int(header[48:58].decode().strip())
        offset += 60 + size + size % 2
    return names


def payload(deb):
    """What dpkg installs: every entry's path, type, mode, owner, size and link target."""
    tar = subprocess.run(['dpkg-deb', '--fsys-tarfile', str(deb)], check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(tar)) as archive:
        return sorted((m.name, m.type, m.mode, m.uid, m.gid, m.uname, m.gname, m.size, m.linkname)
                      for m in archive.getmembers())


def payload_file(deb, path):
    tar = subprocess.run(['dpkg-deb', '--fsys-tarfile', str(deb)], check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(tar)) as archive:
        return archive.extractfile(f'./{path}').read()


def control_member(deb, name):
    """A file from the deb's control archive, with its mode."""
    tar = subprocess.run(['dpkg-deb', '--ctrl-tarfile', str(deb)], check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(tar)) as archive:
        member = archive.getmember(f'./{name}')
        return archive.extractfile(member).read().decode(), member.mode


def added_entries(keyring, registered=True):
    """The entries the repack adds to oclif's payload: the repository files, the units, the apt
    hook and, when registered, its registration, and the directories holding them that oclif's
    payload has no entry for, all root owned."""
    root = (0, 0, 'root', 'root')
    deb = ROOT / 'packages/dashmate/deb'
    directories = ['./etc', './etc/apt', './etc/apt/keyrings', './etc/apt/preferences.d',
                   './etc/apt/sources.list.d', './usr/lib/dashmate/release-keys', './usr/lib/systemd', f'./{SYSTEMD}']
    units = [(f'./{SYSTEMD}/{name}', tarfile.REGTYPE, 0o644, *root, (deb / name).stat().st_size, '') for name in UNITS]
    hook = [(f'./{APT_HOOK}', tarfile.REGTYPE, 0o755, *root, (deb / 'apt-hook').stat().st_size, '')]
    if registered:
        directories += ['./etc/apt/apt.conf.d', './usr/share', './usr/share/lintian', './usr/share/lintian/overrides']
        hook += [(f'./{APT_HOOK_CONFIG}', tarfile.REGTYPE, 0o644, *root, len(APT_HOOK_CONFIG_CONTENT.encode()), ''),
                 (f'./{LINTIAN_OVERRIDES}', tarfile.REGTYPE, 0o644, *root,
                  (deb / 'lintian-overrides').stat().st_size, '')]
    return ([(d, tarfile.DIRTYPE, 0o755, *root, 0, '') for d in directories]
            + [(f'./{SOURCES}', tarfile.REGTYPE, 0o644, *root, len(STANZA.encode()), ''),
               (f'./{KEYRING}', tarfile.REGTYPE, 0o644, *root, len(keyring), ''),
               (f'./{PREFERENCES}', tarfile.REGTYPE, 0o644, *root, len(PREFERENCES_CONTENT.encode()), '')]
            + units + hook)


def four_byte_length_header(keyring):
    """The keyring with its first packet, a public key under the two-byte length header 0x99
    or the one-byte 0x98, re-encoded under the old format's four-byte length header 0x9a."""
    if keyring[0] == 0x98:
        length, body = keyring[1], keyring[2:]
    else:
        length, body = int.from_bytes(keyring[1:3], 'big'), keyring[3:]
    return bytes([0x9a]) + length.to_bytes(4, 'big') + body


def gpg(home, *args):
    return subprocess.run(['gpg', '--batch', '--no-options', '--homedir', str(home), *args], check=True,
                          capture_output=True, env=dict(os.environ, GNUPGHOME=str(home))).stdout


def field(deb, name):
    return subprocess.run(['dpkg-deb', '--field', str(deb), name], check=True, capture_output=True,
                          text=True).stdout.strip()


# gpg is not a reason to skip: the repack needs it, so a host without it fails loudly.
@unittest.skipUnless(shutil.which('dpkg-deb') and shutil.which('node'), 'needs dpkg-deb and node')
class RewriteDebVersionsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        """A throwaway signing key, exported the ways a keyring file could arrive."""
        # gpg-agent's socket lives in the home directory, and macOS caps socket paths at 104
        # bytes, which the default temporary directory there can exceed.
        home = Path(tempfile.mkdtemp(dir='/tmp' if os.path.isdir('/tmp') else None))
        try:
            gpg(home, '--passphrase', '', '--pinentry-mode', 'loopback', '--quick-gen-key',
                'Dashmate repack test <test@example.invalid>', 'ed25519', 'sign', 'never')
            cls.keyring = gpg(home, '--export')
            cls.armored_keyring = gpg(home, '--armor', '--export')
            cls.secret_key = gpg(home, '--passphrase', '', '--pinentry-mode', 'loopback',
                                 '--export-secret-keys')
            gpg(home, '--passphrase', '', '--pinentry-mode', 'loopback', '--quick-gen-key',
                'Another key <other@example.invalid>', 'ed25519', 'sign', 'never')
            cls.other_keyring = gpg(home, '--export', 'other@example.invalid')
        finally:
            subprocess.run(['gpgconf', '--homedir', str(home), '--kill', 'all'], capture_output=True)
            shutil.rmtree(home, ignore_errors=True)

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.package = self.tmp / 'package'
        self.dist = self.package / 'dist/deb'
        self.dist.mkdir(parents=True)
        # The repack reads its inputs under ROOT_PATH. Point that at a copy of the repository
        # layout holding copies of the real version script and source file, so each test
        # chooses the keyring without one ever being written into the repository. The version
        # script only runs as a command when invoked under its real path, so it is copied
        # rather than linked, under a path without symlinks (macOS's temporary directory is
        # one).
        self.root = self.tmp.resolve() / 'root'
        dashmate = self.root / 'packages/dashmate'
        (dashmate / 'deb').mkdir(parents=True)
        shutil.copytree(ROOT / 'packages/dashmate/scripts', dashmate / 'scripts')
        shutil.copy(ROOT / 'packages/dashmate/deb/dashmate.sources', dashmate / 'deb/dashmate.sources')
        shutil.copy(ROOT / 'packages/dashmate/deb/dashmate.pref', dashmate / 'deb/dashmate.pref')
        for file in [*UNITS, 'postinst', 'prerm', 'postrm', 'apt-hook', '90dashmate-verify', 'lintian-overrides']:
            shutil.copy(ROOT / 'packages/dashmate/deb' / file, dashmate / 'deb' / file)
        self.use_keyring(self.keyring)
        self.use_policy(POPULATED_POLICY)

    def use_policy(self, contents):
        policy = self.root / 'packages/dashmate/src/update/release/policy.js'
        policy.parent.mkdir(parents=True, exist_ok=True)
        policy.write_text(contents)

    def use_keyring(self, contents):
        path = self.root / 'packages/dashmate/deb/dashmate-archive-keyring.gpg'
        if contents is None:
            path.unlink(missing_ok=True)
        else:
            path.write_bytes(contents)

    def build_oclif_deb(self, version, arch, control=CONTROL, extra=None, link=None):
        """A deb shaped like oclif's: root owned, an executable, a data file and a symlink."""
        workspace = Path(tempfile.mkdtemp(dir=self.tmp))
        (workspace / 'DEBIAN').mkdir()
        (workspace / 'DEBIAN/control').write_text(control.format(version=version, arch=arch,
                                                                  maintainer=oclif_maintainer()))
        bin_dir = workspace / 'usr/lib/dashmate/bin'
        bin_dir.mkdir(parents=True)
        (bin_dir / 'dashmate').write_text('#!/bin/sh\n')
        (bin_dir / 'dashmate').chmod(0o755)
        (workspace / 'usr/lib/dashmate/package.json').write_text('{}\n')
        (workspace / 'usr/bin').mkdir(parents=True)
        os.symlink('../lib/dashmate/bin/dashmate', workspace / 'usr/bin/dashmate')
        for path, contents in (extra or {}).items():
            target = workspace / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(contents)
            if path in ('DEBIAN/postinst', 'DEBIAN/prerm', 'DEBIAN/postrm'):
                target.chmod(0o755)
        if link is not None:
            target, path = link
            (workspace / path).parent.mkdir(parents=True, exist_ok=True)
            os.symlink(target, workspace / path)
        deb = self.dist / f'dashmate_{version}_{arch}.deb'
        built = subprocess.run(['dpkg-deb', '--root-owner-group', '--build', str(workspace), str(deb)],
                               capture_output=True, text=True)
        self.assertEqual(built.returncode, 0, built.stderr)
        return deb

    def rewrite(self, semver, revision='1', allow_unpopulated=False):
        (self.package / 'package.json').write_text(f'{{"version": "{semver}"}}\n')
        return subprocess.run(
            ['bash', '-c', f'set -e\n{rewrite_function()}\nrewrite_deb_versions dist/deb'],
            cwd=self.package, capture_output=True, text=True,
            env=dict(os.environ, ROOT_PATH=str(self.root), DASHMATE_DEB_REVISION=revision, DASHMATE_DEB_EPOCH='',
                     ALLOW_UNPOPULATED_SIGNERS='true' if allow_unpopulated else 'false'))

    def test_should_give_each_deb_the_debian_version_of_its_tag_and_keep_oclifs_payload(self):
        originals = {arch: self.build_oclif_deb('4.1.0.61be67f7bf-1', arch) for arch in ['amd64', 'arm64']}
        before = {arch: (ar_members(deb), payload(deb)) for arch, deb in originals.items()}

        result = self.rewrite('4.1.0-rc.3')

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(sorted(p.name for p in self.dist.iterdir()),
                         ['dashmate_4.1.0.rc.3-1_amd64.deb', 'dashmate_4.1.0.rc.3-1_arm64.deb'])
        for arch, (members, files) in before.items():
            with self.subTest(arch=arch):
                deb = self.dist / f'dashmate_4.1.0.rc.3-1_{arch}.deb'
                # `~` keeps the release candidate below 4.1.0-1, so apt upgrades it to the release
                self.assertEqual(field(deb, 'Version'), '4.1.0~rc.3-1')
                self.assertEqual(field(deb, 'Architecture'), arch)
                self.assertIn('gpgv', field(deb, 'Depends').split(', '))
                # the same compression, and the same files, modes and root ownership oclif built,
                # next to the apt repository's source file, keyring and preferences file
                self.assertEqual(ar_members(deb), members)
                self.assertEqual(payload(deb), sorted(files + added_entries(self.keyring)))
                self.assertTrue(all(entry[3:7] == (0, 0, 'root', 'root') for entry in files))

    def test_should_keep_the_git_sha_in_the_description_ahead_of_the_next_field(self):
        self.build_oclif_deb('4.1.0.61be67f7bf-1', 'amd64')

        self.assertEqual(self.rewrite('4.1.0').returncode, 0)

        control = subprocess.run(['dpkg-deb', '--info', str(self.dist / 'dashmate_4.1.0-1_amd64.deb'), 'control'],
                                 check=True, capture_output=True, text=True).stdout.splitlines()
        description = control.index('Description: Distribution package for Dash node installation')
        self.assertEqual(control[description + 1], ' Built from git commit 61be67f7bf.')
        self.assertTrue(control[description + 2].startswith('Aliases:'))

    def test_should_keep_dev_builds_below_beta_and_take_the_revision_from_the_environment(self):
        self.build_oclif_deb('5.1.0.0f38a693a4-1', 'amd64')

        self.assertEqual(self.rewrite('5.1.0-dev.1', revision='2').returncode, 0)

        deb = self.dist / 'dashmate_5.1.0.dev.1-2_amd64.deb'
        self.assertEqual(field(deb, 'Version'), '5.1.0~~dev.1-2')

    def test_should_leave_the_built_debs_alone_when_it_cannot_rewrite_them(self):
        cases = {
            'no git sha in the version': ('4.1.0-1', CONTROL, 'Expected a git sha'),
            'no description to record the sha in': ('4.1.0.61be67f7bf-1',
                                                     CONTROL.replace('Description: Distribution package for Dash'
                                                                     ' node installation\n', ''),
                                                     'No Description field'),
            # valid for dpkg, but not the line the rewrite replaces
            'a Version line the rewrite does not recognise': ('4.1.0.61be67f7bf-1',
                                                              CONTROL.replace('Version: {version}',
                                                                              'Version:{version}'),
                                                              'Could not rewrite the Version field'),
            # what oclif writes when the package has no author
            'an undefined Maintainer': ('4.1.0.61be67f7bf-1', CONTROL.replace('{maintainer}', 'undefined'),
                                        'Expected a Maintainer'),
            'no Maintainer': ('4.1.0.61be67f7bf-1', CONTROL.replace('Maintainer: {maintainer}\n', ''),
                              'Expected a Maintainer'),
            # Debian requires the maintainer's address
            'a Maintainer without an address': ('4.1.0.61be67f7bf-1',
                                                CONTROL.replace('{maintainer}', 'Dash Core Team'),
                                                'Expected a Maintainer'),
            'an address with a second @': ('4.1.0.61be67f7bf-1',
                                           CONTROL.replace('{maintainer}', 'Dash Core Team <dev@@dash.org>'),
                                           'Expected a Maintainer'),
            # only a plain address is accepted, not a quoted local part
            'a quoted local part': ('4.1.0.61be67f7bf-1',
                                    CONTROL.replace('{maintainer}', 'Dash Core Team <"dev"@dash.org>'),
                                    'Expected a Maintainer'),
        }
        for case, (version, control, reason) in cases.items():
            with self.subTest(case):
                for leftover in self.dist.iterdir():
                    leftover.unlink()
                deb = self.build_oclif_deb(version, 'amd64', control)
                contents = deb.read_bytes()

                result = self.rewrite('4.1.0')

                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stdout)
                self.assertEqual(sorted(p.name for p in self.dist.iterdir()), [deb.name])
                self.assertEqual(deb.read_bytes(), contents)

    def test_should_ship_host_timer_and_registration_units_and_maintainer_scripts(self):
        self.build_oclif_deb('5.2.0.0f38a693a4-1', 'amd64')
        result = self.rewrite('5.2.0-dev.1')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for deb in self.dist.glob('*.deb'):
            timer, service, registration, noop = [payload_file(deb, f'{SYSTEMD}/{unit}').decode() for unit in UNITS]
            self.assertEqual(timer.split('[Timer]')[1], registration.split('[Timer]')[1])
            self.assertIn('ExecStart=/bin/true', noop.splitlines())
            self.assertNotIn('auto-update --', noop)
            self.assertNotIn('[Install]', service)
            for directive in ['OnCalendar=00/6:00:00', 'RandomizedDelaySec=6h',
                              'FixedRandomDelay=true', 'Persistent=true']:
                self.assertIn(directive, timer.splitlines())
            for directive in ['Type=oneshot', 'WorkingDirectory=/',
                              'ExecStart=/usr/bin/dashmate auto-update --all-homes',
                              'TimeoutStartSec=5h45m']:
                self.assertIn(directive, service.splitlines())
            self.assertNotIn('StateDirectory=', service)
            postinst, mode = control_member(deb, 'postinst')
            self.assertEqual(mode, 0o755)
            self.assertIn('systemctl daemon-reload', postinst)
            self.assertIn('deb-systemd-helper --quiet was-enabled', postinst)
            self.assertIn('deb-systemd-invoke start', postinst)
            for verb in ['start', 'stop', 'restart', 'enable']:
                self.assertNotIn(f'systemctl {verb}', postinst)
            prerm, mode = control_member(deb, 'prerm')
            self.assertEqual(mode, 0o755)
            self.assertIn('= remove', prerm)
            self.assertIn('deb-systemd-invoke stop', prerm)
            self.assertNotIn('= upgrade', prerm)
            postrm, mode = control_member(deb, 'postrm')
            self.assertEqual(mode, 0o755)
            self.assertIn('purge', postrm)
            self.assertIn('deb-systemd-helper purge', postrm)
            for script in [postinst, prerm, postrm]:
                self.assertIn('DPKG_ROOT', script)
                self.assertIn('dashmate-auto-update.timer', script)
            self.assertIn('/var/lib/dashmate-auto-update', postrm)

    def test_should_ship_the_stable_source_its_keyring_and_the_pin_in_every_deb(self):
        self.build_oclif_deb('5.1.0.0f38a693a4-1', 'amd64')
        self.build_oclif_deb('5.1.0.0f38a693a4-1', 'arm64')

        # a prerelease still names `stable`
        result = self.rewrite('5.1.0-rc.1')

        self.assertEqual(result.returncode, 0, result.stderr)
        for arch in ['amd64', 'arm64']:
            with self.subTest(arch=arch):
                deb = self.dist / f'dashmate_5.1.0.rc.1-1_{arch}.deb'
                self.assertEqual(payload_file(deb, SOURCES).decode(), STANZA)
                # the key the source file names is the one shipped next to it
                self.assertEqual(payload_file(deb, KEYRING), self.keyring)
                self.assertEqual(payload_file(deb, PREFERENCES).decode(), PREFERENCES_CONTENT)

    def test_should_ship_the_committed_keyring_of_the_repository_key(self):
        committed = (ROOT / 'packages/dashmate/deb/dashmate-archive-keyring.gpg').read_bytes()
        self.assertEqual(hashlib.sha256(committed).hexdigest(), REPOSITORY_KEYRING_SHA256)
        home = Path(tempfile.mkdtemp(dir='/tmp' if os.path.isdir('/tmp') else None))
        try:
            keys = subprocess.run(
                ['gpg', '--batch', '--no-options', '--homedir', str(home), '--with-colons', '--show-keys'],
                input=committed, check=True, capture_output=True).stdout.decode().splitlines()
        finally:
            subprocess.run(['gpgconf', '--homedir', str(home), '--kill', 'all'], capture_output=True)
            shutil.rmtree(home, ignore_errors=True)
        # the fingerprint of a key is the record that follows its `pub` or `sub` record
        primary = [keys[i + 1].split(':')[9] for i, line in enumerate(keys) if line.startswith('pub:')]
        subkeys = [keys[i + 1].split(':')[9] for i, line in enumerate(keys) if line.startswith('sub:')]
        self.assertEqual(primary, [REPOSITORY_KEY_FINGERPRINT])
        self.assertEqual(subkeys, REPOSITORY_SUBKEY_FINGERPRINTS)

        # the repack's guard accepts it, and ships it byte for byte
        self.use_keyring(committed)
        self.build_oclif_deb('5.1.0.0f38a693a4-1', 'amd64')
        result = self.rewrite('5.1.0')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(payload_file(self.dist / 'dashmate_5.1.0-1_amd64.deb', KEYRING), committed)

    def test_should_list_the_source_file_keyring_and_pin_as_the_only_conffiles(self):
        self.build_oclif_deb('5.1.0.0f38a693a4-1', 'amd64')

        self.assertEqual(self.rewrite('5.1.0').returncode, 0)

        # a final release names `stable` too
        self.assertEqual(payload_file(self.dist / 'dashmate_5.1.0-1_amd64.deb', SOURCES).decode(), STANZA)
        self.assertEqual(control_member(self.dist / 'dashmate_5.1.0-1_amd64.deb', 'conffiles'),
                         (''.join(f'{path}\n' for path in CONFFILES), 0o644))

    def dpkg(self, host, *args):
        """dpkg on a scratch host root, as the current user, with no terminal to answer a
        conffile prompt, so a prompt fails the command. Its log stays in the scratch root."""
        return subprocess.run(['dpkg', f'--root={host}', f'--log={host}/var/log/dpkg.log', '--force-not-root',
                               '--force-bad-path', '--force-script-chrootless', *args],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True)

    def package_state(self, host):
        """dashmate's status and version as the scratch host's dpkg database records them."""
        return subprocess.run(['dpkg-query', f'--root={host}', '--show',
                               '--showformat=${db:Status-Abbrev}${Version}', 'dashmate'],
                              capture_output=True, text=True).stdout.strip() or None

    def scratch_host(self):
        host = self.tmp / 'host'
        for directory in ['var/lib/dpkg/info', 'var/lib/dpkg/updates', 'var/lib/dpkg/triggers', 'var/log']:
            (host / directory).mkdir(parents=True)
        (host / 'var/lib/dpkg/status').write_text(
            'Package: gpgv\nStatus: install ok installed\nArchitecture: all\nVersion: 2.4.0\n'
            'Maintainer: Fixture <test@example.invalid>\nDescription: installed verifier dependency\n\n')
        return host

    def repack_into(self, semver, name):
        self.build_oclif_deb('5.1.0.0f38a693a4-1', 'all')
        result = self.rewrite(semver)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        (built,) = self.dist.iterdir()
        return built.rename(self.tmp / name)

    def assert_installed_files(self, host, expected):
        """Each conffile's content on the host, or None where it is absent."""
        actual = {path: (host / path).read_bytes() if (host / path).exists() else None
                  for path in [SOURCES, KEYRING, PREFERENCES]}
        self.assertEqual(actual, expected)

    @unittest.skipUnless(shutil.which('dpkg'), 'needs dpkg')
    def test_should_keep_the_source_and_its_key_together_until_the_package_is_purged(self):
        deb = self.repack_into('5.1.0', 'new.deb')
        # a version from before the repository files, such as the first release published
        # to the repository
        rollback = self.build_oclif_deb('5.1.0~rc.1-1', 'all')
        host = self.scratch_host()
        shipped = {SOURCES: STANZA.encode(), KEYRING: self.keyring, PREFERENCES: PREFERENCES_CONTENT.encode()}

        # each step is checked against the state dpkg records, so a step dpkg skipped, such as
        # a refused downgrade, cannot pass on the files alone
        for step, args, expected, state in [
            ('install', ['-i', str(deb)], shipped, 'ii 5.1.0-1'),
            # removing without purging keeps the source, so it has to keep its key too
            ('remove', ['-r', 'dashmate'], shipped, 'rc 5.1.0-1'),
            ('install again', ['-i', str(deb)], shipped, 'ii 5.1.0-1'),
            ('roll back to a version without the files', ['-i', str(rollback)], shipped, 'ii 5.1.0~rc.1-1'),
            ('purge', ['-P', 'dashmate'], dict.fromkeys(shipped), None),
        ]:
            with self.subTest(step):
                result = self.dpkg(host, *args)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assert_installed_files(host, expected)
                self.assertEqual(self.package_state(host), state)

    @unittest.skipUnless(shutil.which('dpkg'), 'needs dpkg')
    def test_should_upgrade_to_a_renewed_keyring_and_keep_the_operators_suite(self):
        first = self.repack_into('5.1.0', 'first.deb')
        self.use_keyring(self.other_keyring)
        renewed = self.repack_into('5.1.1', 'renewed.deb')
        host = self.scratch_host()

        self.assertEqual(self.dpkg(host, '-i', str(first)).returncode, 0)
        testing = STANZA.replace('Suites: stable', 'Suites: testing').encode()
        (host / SOURCES).write_bytes(testing)

        # no prompt: the operator's change is kept, and the unchanged keyring is replaced
        result = self.dpkg(host, '-i', str(renewed))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assert_installed_files(host, {SOURCES: testing, KEYRING: self.other_keyring,
                                           PREFERENCES: PREFERENCES_CONTENT.encode()})

    def test_should_leave_the_built_debs_alone_without_a_usable_keyring(self):
        cases = {
            'no keyring': (None, 'No apt repository keyring at'),
            'an empty file': (b'', 'is not a binary OpenPGP public keyring holding exactly one key'),
            'not a key': (b'not a keyring\n', 'is not a binary OpenPGP public keyring holding exactly one key'),
            # apt reads a `.gpg` keyring as binary only
            'an ASCII-armored key': (self.armored_keyring, 'is not a binary OpenPGP public keyring holding exactly one key'),
            'a secret key': (self.secret_key, 'is not a binary OpenPGP public keyring holding exactly one key'),
            # starts like a public key but gpg cannot read a key from it
            'a truncated key': (self.keyring[:8], 'is not a binary OpenPGP public keyring holding exactly one key'),
            # starts like a public key, but must never ship
            'a public key followed by its secret key': (self.keyring + self.secret_key,
                                                        'is not a binary OpenPGP public keyring holding exactly one key'),
            # gpg labels a version 3 secret key packet as a plain key packet, and fails to parse
            # this one; either is reason enough to refuse it
            'a public key followed by a version 3 secret key packet': (
                self.keyring + b'\x95\x01\x03', 'is not a binary OpenPGP public keyring holding exactly one key'),
            # a valid public key packet behind a header apt does not accept as a keyring
            'a key behind a four-byte length header': (
                four_byte_length_header(self.keyring), 'is not a binary OpenPGP public keyring holding exactly one key'),
            # infra hands over one key; a second one would be trusted for the repository too
            'two keys': (self.keyring + self.other_keyring,
                         'is not a binary OpenPGP public keyring holding exactly one key'),
        }
        for case, (keyring, reason) in cases.items():
            with self.subTest(case):
                for leftover in self.dist.iterdir():
                    leftover.unlink()
                self.use_keyring(keyring)
                deb = self.build_oclif_deb('5.1.0.0f38a693a4-1', 'amd64')
                contents = deb.read_bytes()

                result = self.rewrite('5.1.0')

                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stdout)
                self.assertEqual(sorted(p.name for p in self.dist.iterdir()), [deb.name])
                self.assertEqual(deb.read_bytes(), contents)

    def test_should_refuse_a_deb_where_oclif_already_wrote_what_the_repack_adds(self):
        # writing over oclif's files would silently drop them, and writing through a symlinked
        # directory would leave the files out of the package
        cases = {
            'DEBIAN/conffiles': ({'DEBIAN/conffiles': '/usr/lib/dashmate/package.json\n'}, None,
                                 'already has DEBIAN/conffiles'),
            SOURCES: ({SOURCES: 'Types: deb\n'}, None, f'already has {SOURCES}'),
            KEYRING: ({KEYRING: 'key\n'}, None, f'already has {KEYRING}'),
            PREFERENCES: ({PREFERENCES: 'Package: *\n'}, None, f'already has {PREFERENCES}'),
            'a symlinked keyrings directory': ({'usr/lib/dashmate/keyrings/.keep': ''},
                                               ('../../usr/lib/dashmate/keyrings', 'etc/apt/keyrings'),
                                               'has etc/apt/keyrings as a symlink'),
        }
        for path in ['DEBIAN/postinst', 'DEBIAN/prerm', 'DEBIAN/postrm', *(f'{SYSTEMD}/{unit}' for unit in UNITS),
                     APT_HOOK, APT_HOOK_CONFIG, LINTIAN_OVERRIDES]:
            cases[path] = ({path: 'oclif-generated file\n'}, None, f'already has {path}')
        for case, (extra, link, reason) in cases.items():
            with self.subTest(case):
                for leftover in self.dist.iterdir():
                    leftover.unlink()
                deb = self.build_oclif_deb('5.1.0.0f38a693a4-1', 'amd64', extra=extra, link=link)
                contents = deb.read_bytes()

                result = self.rewrite('5.1.0')

                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stdout)
                self.assertEqual(sorted(p.name for p in self.dist.iterdir()), [deb.name])
                self.assertEqual(deb.read_bytes(), contents)

    def test_should_register_the_apt_hook_outside_conffiles_in_a_package_with_enrolled_signers(self):
        self.build_oclif_deb('5.2.0.0f38a693a4-1', 'amd64')

        result = self.rewrite('5.2.0')

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        deb = self.dist / 'dashmate_5.2.0-1_amd64.deb'
        self.assertEqual(payload_file(deb, APT_HOOK_CONFIG).decode(), APT_HOOK_CONFIG_CONTENT)
        self.assertEqual(payload_file(deb, APT_HOOK), (ROOT / 'packages/dashmate/deb/apt-hook').read_bytes())
        self.assertIn('file-in-etc-not-marked-as-conffile [etc/apt/apt.conf.d/90dashmate-verify]',
                      payload_file(deb, LINTIAN_OVERRIDES).decode())
        # a conffile would outlive the hook program on `apt remove` and break every apt run
        conffiles, _ = control_member(deb, 'conffiles')
        self.assertNotIn(f'/{APT_HOOK_CONFIG}', conffiles.splitlines())
        self.assertEqual(conffiles, ''.join(f'{path}\n' for path in CONFFILES))

    def test_should_ship_the_hook_program_without_its_registration_when_signers_are_unpopulated(self):
        # an unregistered hook cannot refuse anything, so a test build cannot block apt on a host
        self.use_policy(UNPOPULATED_POLICY)
        original = self.build_oclif_deb('5.2.0.0f38a693a4-1', 'amd64')
        files = payload(original)

        result = self.rewrite('5.2.0-dev.1', allow_unpopulated=True)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('without the apt hook registration', result.stdout)
        deb = self.dist / 'dashmate_5.2.0.dev.1-1_amd64.deb'
        self.assertEqual(payload(deb), sorted(files + added_entries(self.keyring, registered=False)))
        self.assertNotIn(f'./{APT_HOOK_CONFIG}', [entry[0] for entry in payload(deb)])

    def test_should_not_register_the_hook_in_a_build_that_allows_unpopulated_signers(self):
        # the flag marks a test build even when the policy it packs has signers
        self.build_oclif_deb('5.2.0.0f38a693a4-1', 'amd64')

        result = self.rewrite('5.2.0', allow_unpopulated=True)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        entries = [entry[0] for entry in payload(self.dist / 'dashmate_5.2.0-1_amd64.deb')]
        self.assertIn(f'./{APT_HOOK}', entries)
        self.assertNotIn(f'./{APT_HOOK_CONFIG}', entries)

    def test_should_refuse_a_package_without_enrolled_signers_unless_allowed(self):
        self.use_policy(UNPOPULATED_POLICY)
        deb = self.build_oclif_deb('5.2.0.0f38a693a4-1', 'amd64')
        contents = deb.read_bytes()

        result = self.rewrite('5.2.0')

        self.assertNotEqual(result.returncode, 0)
        self.assertIn('fewer release signers than its threshold', result.stdout)
        self.assertEqual(sorted(p.name for p in self.dist.iterdir()), [deb.name])
        self.assertEqual(deb.read_bytes(), contents)

    @unittest.skipUnless(shutil.which('dpkg'), 'needs dpkg')
    def test_should_replace_the_hook_registration_on_upgrade_and_remove_it_with_the_package(self):
        first = self.repack_into('5.2.0', 'first.deb')
        second = self.repack_into('5.2.1', 'second.deb')
        host = self.scratch_host()
        config = host / APT_HOOK_CONFIG

        self.assertEqual(self.dpkg(host, '-i', str(first)).returncode, 0)
        self.assertEqual(config.read_text(), APT_HOOK_CONFIG_CONTENT)
        # an edited copy is replaced without a question: dpkg has no terminal to ask on
        config.write_text('// disabled\n')
        result = self.dpkg(host, '-i', str(second))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(config.read_text(), APT_HOOK_CONFIG_CONTENT)
        self.assertEqual(self.package_state(host), 'ii 5.2.1-1')

        # removing the package removes the registration with the program it names
        result = self.dpkg(host, '-r', 'dashmate')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(config.exists())
        self.assertFalse((host / APT_HOOK).exists())
        self.assertEqual(self.package_state(host), 'rc 5.2.1-1')
        result = self.dpkg(host, '-P', 'dashmate')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(config.exists())

        # an earlier deletion by the operator is restored by the next install
        self.assertEqual(self.dpkg(host, '-i', str(first)).returncode, 0)
        config.unlink()
        self.assertEqual(self.dpkg(host, '-i', str(second)).returncode, 0)
        self.assertEqual(config.read_text(), APT_HOOK_CONFIG_CONTENT)

    def test_should_refuse_to_run_without_debs(self):
        self.assertNotEqual(self.rewrite('4.1.0').returncode, 0)


if __name__ == '__main__':
    unittest.main()
