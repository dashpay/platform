"""Authenticate the same cleartext before comparing genuine and modified release tarballs."""
import hashlib
import io
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[3] / 'scripts/release'
core = runpy.run_path(str(SCRIPTS / 'check_core_image.py'))


class CoreImageCheck(unittest.TestCase):
    def test_authentic_manifest_accepts_exact_binaries_and_detects_a_changed_tarball(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            archive = directory / 'dashcore-24.0.6-x86_64-linux-gnu.tar.gz'
            binaries = {'dashd': b'daemon', 'dash-cli': b'client'}
            with tarfile.open(archive, 'w:gz') as tar:
                for name, data in binaries.items():
                    member = tarfile.TarInfo('dashcore-24.0.6/bin/' + name)
                    member.size = len(data)
                    tar.addfile(member, io.BytesIO(data))
            gpg = ['gpg', '--batch', '--homedir', tmp, '--pinentry-mode', 'loopback', '--passphrase', '']
            subprocess.run([*gpg, '--quick-generate-key', 'Core fixture', 'ed25519', 'sign', 'never'],
                           capture_output=True, check=True)
            ring = directory / 'fixture.gpg'
            ring.write_bytes(subprocess.check_output([*gpg, '--export']))
            sums = directory / 'SHA256SUMS'
            sums.write_text(hashlib.sha256(archive.read_bytes()).hexdigest() + '  ' + archive.name + '\n')
            subprocess.run([*gpg, '--clearsign', sums], check=True)
            plaintext = core['authenticate'](directory / 'SHA256SUMS.asc', directory, [ring])
            image = lambda name: hashlib.sha256(binaries[name]).digest()
            core['check_tarball'](archive, plaintext, '24.0.6', image)
            with self.assertRaisesRegex(ValueError, 'Image binary differs'):
                core['check_tarball'](archive, plaintext, '24.0.6', lambda _: b'changed image')
            with archive.open('ab') as stream:
                stream.write(b'changed release')
            with self.assertRaisesRegex(ValueError, 'authenticated manifest'):
                core['check_tarball'](archive, plaintext, '24.0.6', image)
