"""Sign dashmate image payloads with the P-384 key in YubiKey PIV slot 9C.

Run under the Python of the signer's yubikey-manager installation, in isolated
mode (-I). The arguments are the signer's enrolled image keys as PEM files and
pairs of a payload path and a signature path:

    piv_sign.py --key KEY.pem [--key KEY.pem ...] PAYLOAD SIGNATURE [PAYLOAD SIGNATURE ...]

The token is chosen by its key: every attached YubiKey's slot 9C public key is
read without a PIN, and exactly one must hold an enrolled key. A key whose PIV
application is disabled holds none. Where the firmware reports slot metadata,
the slot must hold an ECCP384 key with a PIN policy of ONCE or ALWAYS and a
touch policy of ALWAYS or CACHED; firmware before 5.3 reports none, and the
script then warns that it could not check them. The PIN is read once, from the
terminal and never from stdin. Each payload is signed with ECDSA over SHA-384,
after a touch unless a CACHED touch is still fresh, is verified with the slot's
public key, and is written as base64 DER without a newline to a file this
script creates. Nodes check each signature again.

yubikey-manager and cryptography are imported only where a token is opened or a
signature verified, so the rest of the script runs without them.
"""

import argparse
import base64
import contextlib
import getpass
import os
import sys
import warnings
from dataclasses import dataclass
from pathlib import Path

PAYLOAD_LIMIT = 8192
# The DER SubjectPublicKeyInfo of an EC key on secp384r1 with an uncompressed point
# starts with these bytes and is 120 bytes long; dashmate accepts no other encoding.
P384_SPKI_PREFIX = bytes.fromhex('3076301006072a8648ce3d020106052b8104002203620004')
P384_SPKI_LENGTH = 120
BUSY_HINT = 'If another program holds the token, `gpgconf --kill scdaemon` releases it.'
# On slot 9C a DEFAULT touch policy means no touch, so only explicit policies pass.
PIN_POLICIES = ('ONCE', 'ALWAYS')
TOUCH_POLICIES = ('ALWAYS', 'CACHED')


class PivSignError(Exception):
    pass


@dataclass(frozen=True)
class Slot:
    """What PIV slot 9C of a token holds. The key type and policies are None on
    firmware that has no metadata command, where the key comes from the slot certificate."""
    spki: bytes | None
    key_type: str | None
    pin_policy: str | None
    touch_policy: str | None


def read_enrolled(paths):
    """The SPKI DER of each enrolled PEM public key; each must be an uncompressed P-384 key."""
    keys = []
    for path in paths:
        lines = Path(path).read_text(encoding='ascii').strip().splitlines()
        if len(lines) < 3 or lines[0] != '-----BEGIN PUBLIC KEY-----' or lines[-1] != '-----END PUBLIC KEY-----':
            raise PivSignError(f'{path} is not a PEM public key')
        spki = base64.b64decode(''.join(lines[1:-1]), validate=True)
        if len(spki) != P384_SPKI_LENGTH or not spki.startswith(P384_SPKI_PREFIX):
            raise PivSignError(f'{path} is not an uncompressed ECDSA P-384 public key')
        keys.append(spki)
    return keys


def read_pairs(paths):
    """The payload bytes and signature path of each pair, checked before any token is touched."""
    pairs = []
    for payload_path, sig_path in zip(paths[::2], paths[1::2]):
        payload = Path(payload_path).read_bytes()
        if len(payload) > PAYLOAD_LIMIT:
            raise PivSignError(f'{payload_path} is larger than {PAYLOAD_LIMIT} bytes')
        if os.path.lexists(sig_path):
            raise PivSignError(f'{sig_path} exists already')
        pairs.append((payload, sig_path))
    return pairs


def select_token(tokens, enrolled):
    """The one token whose slot 9C holds an enrolled key, and that slot."""
    if not tokens:
        raise PivSignError('No YubiKey is attached')
    matches = []
    errors = []
    for token in tokens:
        try:
            slot = token.read_slot()
        except PivSignError as error:
            errors.append(str(error))
            continue
        if slot.spki in enrolled:
            matches.append((token, slot))
    if len(matches) > 1:
        raise PivSignError('More than one attached YubiKey holds an enrolled image key: '
                           + ', '.join(str(token.serial) for token, _ in matches))
    if not matches:
        raise PivSignError(' '.join(['No attached YubiKey holds an enrolled image key in PIV slot 9C.', *errors]))
    token, slot = matches[0]
    if slot.key_type is None:
        print(f'Warning: YubiKey {token.serial} reports no slot metadata, so the PIN and touch policies of '
              'PIV slot 9C could not be checked.', file=sys.stderr)
    elif (slot.key_type != 'ECCP384' or slot.pin_policy not in PIN_POLICIES
          or slot.touch_policy not in TOUCH_POLICIES):
        raise PivSignError(f'PIV slot 9C of YubiKey {token.serial} must hold an ECCP384 key that needs the PIN '
                           f'and a touch (key {slot.key_type}, PIN {slot.pin_policy}, touch {slot.touch_policy})')
    return token, slot


def write_exclusive(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'wb') as output:
        output.write(data)


def sign_pairs(token, slot, pairs, pin, verify):
    with token.session() as session:
        for payload, sig_path in pairs:
            session.verify_pin(pin)
            print(f'Touch YubiKey {token.serial} to sign {sig_path}...', flush=True)
            der = session.sign(payload)
            if not verify(slot.spki, payload, der):
                raise PivSignError(f'The signature for {sig_path} did not verify with the slot 9C key')
            write_exclusive(sig_path, base64.b64encode(der))


def verify_p384(spki, payload, der):
    """ECDSA P-384 over SHA-384, with the cryptography package yubikey-manager brings."""
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec

    key = serialization.load_der_public_key(spki)
    try:
        key.verify(der, payload, ec.ECDSA(hashes.SHA384()))
    except InvalidSignature:
        return False
    return True


class YubiKeyToken:
    """One attached YubiKey, opened over PC/SC only when it is asked something."""

    def __init__(self, device, serial):
        self.device = device
        self.serial = serial

    def connect(self):
        from yubikit.core.smartcard import SmartCardConnection

        try:
            return self.device.open_connection(SmartCardConnection)
        except Exception as error:
            raise PivSignError(f'Could not open YubiKey {self.serial}: {error}. {BUSY_HINT}') from error

    def read_slot(self):
        from cryptography.hazmat.primitives import serialization
        from yubikit.core import ApplicationNotAvailableError, NotSupportedError
        from yubikit.core.smartcard import ApduError
        from yubikit.piv import SLOT, PivSession

        def spki(key):
            return key.public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)

        with self.connect() as connection:
            try:
                piv = PivSession(connection)
            except ApplicationNotAvailableError:
                # PIV is disabled on this key, so it holds no image key.
                return Slot(None, None, None, None)
            try:
                metadata = piv.get_slot_metadata(SLOT.SIGNATURE)
                return Slot(spki(metadata.public_key), metadata.key_type.name, metadata.pin_policy.name,
                            metadata.touch_policy.name)
            except NotSupportedError:
                pass
            except ApduError:
                return Slot(None, None, None, None)
            try:
                certificate = piv.get_certificate(SLOT.SIGNATURE)
            except ApduError:
                return Slot(None, None, None, None)
            return Slot(spki(certificate.public_key()), None, None, None)

    @contextlib.contextmanager
    def session(self):
        from cryptography.hazmat.primitives import hashes
        from yubikit.piv import KEY_TYPE, SLOT, PivSession

        class Session:
            def __init__(self, piv):
                self.piv = piv

            def verify_pin(self, pin):
                self.piv.verify_pin(pin)

            def sign(self, payload):
                return self.piv.sign(SLOT.SIGNATURE, KEY_TYPE.ECCP384, payload, hashes.SHA384())

        with self.connect() as connection:
            yield Session(PivSession(connection))


def open_yubikeys():
    try:
        from ykman.device import list_all_devices
        from yubikit.core.smartcard import SmartCardConnection
    except ImportError as error:
        raise PivSignError('Run this with the Python of yubikey-manager, e.g. "$(brew --prefix ykman)/libexec/bin/python" '
                           '-I, or install it with `pip install yubikey-manager`') from error
    return [YubiKeyToken(device, info.serial) for device, info in list_all_devices([SmartCardConnection])]


def read_pin():
    """The PIV PIN, from the terminal. Without one getpass falls back to stdin, which can hold
    the SLH-DSA passphrase the signing script was given, so that is refused instead."""
    with warnings.catch_warnings():
        warnings.simplefilter('error', getpass.GetPassWarning)
        try:
            return getpass.getpass('PIV PIN: ')
        except getpass.GetPassWarning as error:
            raise PivSignError('The PIV PIN can only be entered on a terminal; run the signing script from one') from error


def main(argv=None, open_tokens=open_yubikeys, read_pin=read_pin, verify=verify_p384):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n', 1)[0])
    parser.add_argument('--key', action='append', required=True, help='an enrolled image public key (PEM)')
    parser.add_argument('paths', nargs='+', metavar='PAYLOAD SIGNATURE')
    args = parser.parse_args(argv)
    if len(args.paths) % 2:
        parser.error('expected pairs of a payload and a signature path')
    enrolled = read_enrolled(args.key)
    pairs = read_pairs(args.paths)
    token, slot = select_token(open_tokens(), enrolled)
    sign_pairs(token, slot, pairs, read_pin(), verify)


if __name__ == '__main__':
    try:
        main()
    except PivSignError as error:
        sys.exit(f'piv_sign: {error}')
