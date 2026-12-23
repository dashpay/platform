"""Tests for scripts/release/piv_sign.py with fake YubiKeys.

CI has neither yubikey-manager nor a token, so each fake token holds a P-384 key
that Node signs with, and Node verifies the result in place of the cryptography
package. The token selection, the refusals and the file writing are the script's
own code either way.
"""

import base64
import contextlib
import importlib.util
import io
import json
import os
import inspect
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[4]
SPEC = importlib.util.spec_from_file_location('piv_sign', ROOT / 'scripts/release/piv_sign.py')
piv_sign = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(piv_sign)

NODE_KEY = r"""
const crypto = require('node:crypto');
const pair = crypto.generateKeyPairSync('ec', { namedCurve: process.argv[1] });
process.stdout.write(JSON.stringify({
  private: pair.privateKey.export({ type: 'pkcs8', format: 'pem' }),
  public: pair.publicKey.export({ type: 'spki', format: 'pem' }),
  spki: pair.publicKey.export({ type: 'spki', format: 'der' }).toString('base64'),
}));
"""
NODE_SIGN = r"""
const crypto = require('node:crypto');
const fs = require('node:fs');
process.stdout.write(crypto.sign(process.argv[1], fs.readFileSync(0), process.env.KEY).toString('base64'));
"""
NODE_VERIFY = r"""
const crypto = require('node:crypto');
const fs = require('node:fs');
const [spki, signature] = process.argv.slice(1);
const key = crypto.createPublicKey({ key: Buffer.from(spki, 'base64'), format: 'der', type: 'spki' });
process.exitCode = crypto.verify('sha384', fs.readFileSync(0), key, Buffer.from(signature, 'base64')) ? 0 : 1;
"""


def node_key(curve='secp384r1'):
    key = json.loads(subprocess.check_output(['node', '-e', NODE_KEY, curve]))
    key['spki'] = base64.b64decode(key['spki'])
    return key


def node_sign(key, digest, payload):
    env = dict(os.environ, KEY=key['private'])
    return base64.b64decode(subprocess.check_output(['node', '-e', NODE_SIGN, digest], input=payload, env=env))


def node_verify(spki, payload, der):
    return subprocess.run(['node', '-e', NODE_VERIFY, base64.b64encode(spki).decode(), base64.b64encode(der).decode()],
                          input=payload).returncode == 0


class FakeSession:
    def __init__(self, token):
        self.token = token

    def verify_pin(self, pin):
        self.token.calls.append(('verify_pin', pin))

    def sign(self, payload):
        self.token.calls.append(('sign', payload))
        der = node_sign(self.token.key, self.token.digest, payload)
        return self.token.mangle(der)


class FakeToken:
    """One attached YubiKey: what PIV slot 9C holds and how it signs."""

    def __init__(self, serial, key=None, key_type='ECCP384', pin_policy='ONCE', touch_policy='ALWAYS',
                 digest='sha384', mangle=lambda der: der, error=None):
        self.serial = serial
        self.key = key
        self.slot = piv_sign.Slot(key['spki'] if key else None, key_type, pin_policy, touch_policy)
        self.digest = digest
        self.mangle = mangle
        self.error = error
        self.calls = []

    def read_slot(self):
        if self.error:
            raise piv_sign.PivSignError(self.error)
        return self.slot

    @contextlib.contextmanager
    def session(self):
        self.calls.append(('open',))
        yield FakeSession(self)


@unittest.skipUnless(shutil.which('node'), 'needs node')
class PivSignTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.enrolled = node_key()
        cls.other = node_key()

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.keyfile = self.tmp / 'enrolled.pem'
        self.keyfile.write_text(self.enrolled['public'])
        self.payloads = []
        for name in ['drive', 'rs-dapi', 'dashmate-helper']:
            payload = self.tmp / f'image-{name}.payload'
            payload.write_bytes(json.dumps({'optional': {'version': '5.2.5'}, 'name': name}).encode())
            self.payloads.append((payload, self.tmp / f'image-{name}.first.cosig'))
        self.pins = []

    def read_pin(self):
        self.pins.append(True)
        return '123456'

    def sign(self, *tokens, keyfiles=None, payloads=None):
        argv = []
        for keyfile in keyfiles or [self.keyfile]:
            argv += ['--key', str(keyfile)]
        for payload, sig in payloads or self.payloads:
            argv += [str(payload), str(sig)]
        self.stderr = io.StringIO()
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(self.stderr):
            return piv_sign.main(argv, open_tokens=lambda: list(tokens), read_pin=self.read_pin, verify=node_verify)

    def assertRefused(self, pattern, *tokens, **options):
        with self.assertRaisesRegex(piv_sign.PivSignError, pattern):
            self.sign(*tokens, **options)
        self.assertEqual(self.pins, [], 'no PIN is asked for')
        self.assertEqual([sig for _, sig in self.payloads if sig.exists()], [], 'nothing is written')

    def test_should_sign_every_payload_on_the_token_that_holds_the_enrolled_key(self):
        token = FakeToken(7, self.enrolled)

        self.sign(FakeToken(5, self.other), token)

        self.assertEqual(self.pins, [True], 'one PIN entry for every payload')
        self.assertEqual([call[0] for call in token.calls],
                         ['open', 'verify_pin', 'sign', 'verify_pin', 'sign', 'verify_pin', 'sign'])
        for payload, sig in self.payloads:
            text = sig.read_text()
            self.assertNotIn('\n', text)
            self.assertEqual(sig.stat().st_mode & 0o777, 0o600)
            self.assertTrue(node_verify(self.enrolled['spki'], payload.read_bytes(), base64.b64decode(text, validate=True)))

    def test_should_take_the_key_from_the_slot_certificate_without_metadata(self):
        # Firmware before 5.3 has no metadata command: no key type and no policies.
        token = FakeToken(7, self.enrolled, key_type=None, pin_policy=None, touch_policy=None)

        self.sign(token)

        self.assertTrue(all(sig.exists() for _, sig in self.payloads))
        self.assertIn('could not be checked', self.stderr.getvalue())

    def test_should_not_warn_when_the_slot_reports_its_policies(self):
        for pin_policy, touch_policy in [('ONCE', 'ALWAYS'), ('ALWAYS', 'CACHED')]:
            with self.subTest(pin=pin_policy, touch=touch_policy):
                for _, sig in self.payloads:
                    sig.unlink(missing_ok=True)

                self.sign(FakeToken(7, self.enrolled, pin_policy=pin_policy, touch_policy=touch_policy))

                self.assertTrue(all(sig.exists() for _, sig in self.payloads))
                self.assertEqual(self.stderr.getvalue(), '')

    def test_should_refuse_without_a_token(self):
        self.assertRefused('No YubiKey')

    def test_should_refuse_when_no_token_holds_an_enrolled_key(self):
        self.assertRefused('No attached YubiKey holds an enrolled image key',
                           FakeToken(5, self.other), FakeToken(6))

    def test_should_refuse_two_tokens_with_an_enrolled_key(self):
        self.assertRefused('More than one', FakeToken(5, self.enrolled), FakeToken(6, self.enrolled))

    def test_should_name_scdaemon_when_a_token_cannot_be_read(self):
        self.assertRefused('gpgconf --kill scdaemon', FakeToken(5, error='Could not open YubiKey 5: sharing violation. '
                                                                          + piv_sign.BUSY_HINT))

    def test_should_refuse_a_slot_policy_that_needs_no_pin_or_touch(self):
        # On slot 9C a DEFAULT touch policy means no touch, and a DEFAULT PIN policy is not one a
        # signer chose, so only explicit policies that need the PIN and a touch are accepted.
        for options in [dict(key_type='ECCP256'), dict(pin_policy='NEVER'), dict(pin_policy='DEFAULT'),
                        dict(touch_policy='NEVER'), dict(touch_policy='DEFAULT')]:
            with self.subTest(**options):
                for _, sig in self.payloads:
                    sig.unlink(missing_ok=True)
                self.pins.clear()
                self.assertRefused('slot 9C', FakeToken(5, self.enrolled, **options))

    def test_should_refuse_an_enrolled_key_that_is_not_p384(self):
        keyfile = self.tmp / 'p256.pem'
        keyfile.write_text(node_key('prime256v1')['public'])

        self.assertRefused('P-384', FakeToken(5, self.enrolled), keyfiles=[keyfile])

    def test_should_refuse_a_payload_over_8192_bytes(self):
        payload, sig = self.payloads[1]
        payload.write_bytes(b' ' * 8193)

        self.assertRefused('8192', FakeToken(5, self.enrolled))

    def test_should_refuse_an_existing_signature_file(self):
        _, sig = self.payloads[2]
        sig.write_text('kept')

        with self.assertRaisesRegex(piv_sign.PivSignError, 'exists'):
            self.sign(FakeToken(5, self.enrolled))

        self.assertEqual(self.pins, [])
        self.assertEqual(sig.read_text(), 'kept')
        self.assertFalse(self.payloads[0][1].exists())

    def test_should_refuse_a_signature_the_slot_key_does_not_verify(self):
        for name, options in [('over SHA-256', dict(digest='sha256')),
                              ('with a trailing byte', dict(mangle=lambda der: der + b'\0'))]:
            with self.subTest(name):
                self.pins.clear()
                with self.assertRaisesRegex(piv_sign.PivSignError, 'did not verify'):
                    self.sign(FakeToken(5, self.enrolled, **options))
                self.assertEqual([sig for _, sig in self.payloads if sig.exists()], [])

    def test_should_refuse_an_odd_number_of_paths(self):
        token = FakeToken(5, self.enrolled)
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            piv_sign.main(['--key', str(self.keyfile), str(self.payloads[0][0])],
                          open_tokens=lambda: [token], read_pin=self.read_pin, verify=node_verify)
        self.assertEqual(token.calls, [])


class PinTests(unittest.TestCase):
    def test_should_refuse_to_read_the_pin_from_stdin_without_a_terminal(self):
        # sign_dashmate_checksums.sh pipes the SLH-DSA passphrase into the signing run, and getpass
        # reads stdin when it cannot open the terminal. A new session has no controlling terminal.
        program = '\n'.join([
            'import importlib.util, inspect, sys',
            f'spec = importlib.util.spec_from_file_location("piv_sign", {str(ROOT / "scripts/release/piv_sign.py")!r})',
            'module = importlib.util.module_from_spec(spec)',
            'spec.loader.exec_module(module)',
            'try:',
            '    pin = inspect.signature(module.main).parameters["read_pin"].default()',
            'except module.PivSignError as error:',
            '    sys.exit(f"refused: {error}")',
            'print("read: " + pin)',
        ])
        result = subprocess.run([sys.executable, '-I', '-c', program], input='slh-dsa passphrase\n', capture_output=True,
                                text=True, start_new_session=True, timeout=30)

        self.assertNotIn('slh-dsa passphrase', result.stdout)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('refused: ', result.stderr)
        self.assertIn('terminal', result.stderr)


class FakeYubikitError(Exception):
    pass


class FakeKey:
    def __init__(self, spki):
        self.spki = spki

    def public_bytes(self, encoding, form):
        assert (encoding, form) == ('DER', 'SubjectPublicKeyInfo')
        return self.spki


class FakeDevice:
    """A device as ykman lists it: with PIV disabled, with a key and metadata, or with a key
    and only a slot certificate (firmware before 5.3)."""

    def __init__(self, key=None, piv=True, metadata=True):
        self.key = key
        self.piv = piv
        self.metadata = metadata

    @contextlib.contextmanager
    def open_connection(self, connection_type):
        yield self


def fake_yubikit():
    """The modules piv_sign.py imports from yubikey-manager, over FakeDevice."""
    core = types.ModuleType('yubikit.core')
    core.NotSupportedError = type('NotSupportedError', (FakeYubikitError,), {})
    core.ApplicationNotAvailableError = type('ApplicationNotAvailableError', (FakeYubikitError,), {})
    smartcard = types.ModuleType('yubikit.core.smartcard')
    smartcard.ApduError = type('ApduError', (FakeYubikitError,), {})
    smartcard.SmartCardConnection = object()
    smartcard.ApplicationNotAvailableError = core.ApplicationNotAvailableError

    class PivSession:
        def __init__(self, device):
            if not device.piv:
                raise core.ApplicationNotAvailableError()
            self.device = device

        def get_slot_metadata(self, slot):
            if not self.device.metadata:
                raise core.NotSupportedError()
            if not self.device.key:
                raise smartcard.ApduError()
            name = types.SimpleNamespace
            return name(public_key=FakeKey(self.device.key['spki']), key_type=name(name='ECCP384'),
                        pin_policy=name(name='ONCE'), touch_policy=name(name='ALWAYS'))

        def get_certificate(self, slot):
            if not self.device.key:
                raise smartcard.ApduError()
            return types.SimpleNamespace(public_key=lambda: FakeKey(self.device.key['spki']))

        def verify_pin(self, pin):
            pass

        def sign(self, slot, key_type, payload, hash_algorithm):
            return node_sign(self.device.key, 'sha384', payload)

    piv = types.ModuleType('yubikit.piv')
    piv.PivSession = PivSession
    piv.SLOT = types.SimpleNamespace(SIGNATURE=0x9C)
    piv.KEY_TYPE = types.SimpleNamespace(ECCP384='ECCP384')
    serialization = types.ModuleType('cryptography.hazmat.primitives.serialization')
    serialization.Encoding = types.SimpleNamespace(DER='DER')
    serialization.PublicFormat = types.SimpleNamespace(SubjectPublicKeyInfo='SubjectPublicKeyInfo')
    primitives = types.ModuleType('cryptography.hazmat.primitives')
    primitives.serialization = serialization
    primitives.hashes = types.SimpleNamespace(SHA384=lambda: 'SHA384')
    yubikit = types.ModuleType('yubikit')
    yubikit.core, yubikit.piv, core.smartcard = core, piv, smartcard
    return {'yubikit': yubikit, 'yubikit.core': core, 'yubikit.core.smartcard': smartcard, 'yubikit.piv': piv,
            'cryptography': types.ModuleType('cryptography'), 'cryptography.hazmat': types.ModuleType('cryptography.hazmat'),
            'cryptography.hazmat.primitives': primitives, 'cryptography.hazmat.primitives.serialization': serialization}


@unittest.skipUnless(shutil.which('node'), 'needs node')
class YubiKeyTokenTests(unittest.TestCase):
    """The adapter over yubikey-manager, with its modules replaced by fakes."""

    def setUp(self):
        self.enrolled = node_key()
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.keyfile = self.tmp / 'enrolled.pem'
        self.keyfile.write_text(self.enrolled['public'])
        self.payload = self.tmp / 'image-drive.payload'
        self.payload.write_bytes(b'{"optional":{"version":"5.2.5"}}')
        self.sig = self.tmp / 'image-drive.first.cosig'
        patcher = mock.patch.dict(sys.modules, fake_yubikit())
        patcher.start()
        self.addCleanup(patcher.stop)

    def sign(self, *devices):
        tokens = [piv_sign.YubiKeyToken(device, serial) for serial, device in enumerate(devices, 1)]
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            piv_sign.main(['--key', str(self.keyfile), str(self.payload), str(self.sig)], open_tokens=lambda: tokens,
                          read_pin=lambda: '123456', verify=node_verify)

    def test_should_skip_a_key_whose_piv_application_is_disabled(self):
        self.sign(FakeDevice(piv=False), FakeDevice(self.enrolled))

        self.assertTrue(node_verify(self.enrolled['spki'], self.payload.read_bytes(),
                                    base64.b64decode(self.sig.read_text(), validate=True)))

    def test_should_find_no_key_on_a_device_whose_piv_application_is_disabled(self):
        with self.assertRaisesRegex(piv_sign.PivSignError, 'No attached YubiKey holds an enrolled image key'):
            self.sign(FakeDevice(piv=False))
        self.assertFalse(self.sig.exists())

    def test_should_read_the_key_from_the_slot_certificate_on_firmware_without_metadata(self):
        self.sign(FakeDevice(node_key()), FakeDevice(self.enrolled, metadata=False))

        self.assertTrue(self.sig.exists())

    def test_should_skip_an_empty_slot(self):
        self.sign(FakeDevice(), FakeDevice(self.enrolled))

        self.assertTrue(self.sig.exists())


@unittest.skipUnless(importlib.util.find_spec('cryptography'), 'needs the cryptography package of yubikey-manager')
@unittest.skipUnless(shutil.which('node'), 'needs node')
class DefaultVerifierTests(unittest.TestCase):
    def test_should_verify_p384_sha384_and_nothing_else(self):
        key = node_key()
        payload = b'{"optional":{"version":"5.2.5"}}'
        for digest, expected in [('sha384', True), ('sha256', False)]:
            der = node_sign(key, digest, payload)
            with self.subTest(digest):
                self.assertEqual(piv_sign.verify_p384(key['spki'], payload, der), expected)


if __name__ == '__main__':
    unittest.main()
