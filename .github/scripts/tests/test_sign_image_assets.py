"""Tests for the sign step of scripts/release/sign_image_assets.sh.

GitHub, Node and the Python of yubikey-manager are stand-ins: the test checks
which signing mode reaches image_approvals.mjs, and that an image key's
passphrase is asked for only when an approval is missing and reaches the signer
on stdin alone.
"""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / 'scripts/release/sign_image_assets.sh'
IMAGES = ['drive', 'rs-dapi', 'dashmate-helper']

GH_STUB = r'''#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
assets = json.loads(open(os.environ['ASSETS']).read())
if args[:2] == ['api', 'repos/dashpay/platform/releases/tags/v5.2.5']:
    print(1)
elif args[:3] == ['api', '--paginate', '--slurp']:
    print(json.dumps([[{k: v for k, v in asset.items() if k != 'body'} for asset in assets]]))
elif args[:2] == ['api', '-H']:
    asset_id = int(args[3].rsplit('/', 1)[1])
    sys.stdout.write(next(asset['body'] for asset in assets if asset['id'] == asset_id))
else:
    sys.exit('unexpected gh ' + ' '.join(args))
'''

# Records what image_approvals.mjs would get: its arguments, stdin and the
# Python it is told to run piv_sign.py with.
NODE_STUB = '''#!/bin/sh
printf '%s\\n' "$@" > "$RECORD/args"
printf '%s' "${DASHMATE_PIV_PYTHON:-}" > "$RECORD/python"
if [ -n "${REAL_NODE:-}" ]; then
  exec "$REAL_NODE" "$@"
fi
cat > "$RECORD/stdin"
'''


@unittest.skipUnless(shutil.which('jq') and shutil.which('node'), 'needs jq and node')
class SignImageAssetsTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.bin = self.tmp / 'bin'
        self.bin.mkdir()
        for name, body in [('gh', GH_STUB), ('node', NODE_STUB)]:
            (self.bin / name).write_text(body)
            (self.bin / name).chmod(0o755)
        self.record = self.tmp / 'record'
        self.record.mkdir()
        self.dir = self.tmp / 'release'
        self.dir.mkdir()

    def release(self, signed):
        files = {'image-lock.json': '{}', 'image-core.payload': '{}', 'image-core.cosig': 'c2ln'}
        for image in IMAGES:
            files[f'image-{image}.payload'] = '{}'
            if image in signed:
                files[f'image-{image}.first.cosig'] = 'c2ln'
        assets = [dict(name=name, state='uploaded', size=len(body), id=i, body=body)
                  for i, (name, body) in enumerate(files.items(), 1)]
        (self.tmp / 'assets.json').write_text(json.dumps(assets))

    def python(self, exit_code):
        python = self.tmp / 'python'
        python.write_text(f'#!/bin/sh\nexit {exit_code}\n')
        python.chmod(0o755)
        return str(python)

    def run_sign(self, *mode, stdin='secret\n', **env):
        env = dict(os.environ, PATH=f'{self.bin}{os.pathsep}{os.environ["PATH"]}', ASSETS=str(self.tmp / 'assets.json'),
                   RECORD=str(self.record), **env)
        return subprocess.run(['/bin/bash', str(SCRIPT), 'sign', str(self.dir), 'v5.2.5', 'dashpay/platform', 'first', *mode],
                              input=stdin, capture_output=True, text=True, env=env)

    def recorded(self, name):
        path = self.record / name
        return path.read_text() if path.exists() else None

    def test_should_reuse_every_approval_without_asking_for_a_key(self):
        self.release(IMAGES)

        result = self.run_sign('--image-key=/nonexistent.pem')

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.recorded('args').splitlines()[1:],
                         ['sign', str(self.dir), '5.2.5', '["first"]'])

    def test_should_pass_the_image_key_passphrase_on_stdin_only(self):
        self.release(IMAGES[:1])

        result = self.run_sign('--image-key=/keys/image.pem')

        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.recorded('args')
        self.assertEqual(args.splitlines()[-1], '--image-key=/keys/image.pem')
        self.assertNotIn('secret', args)
        self.assertEqual(self.recorded('stdin'), 'secret')
        self.assertEqual(self.recorded('python'), '')

    def test_should_sign_on_a_token_with_the_python_that_has_yubikey_manager(self):
        self.release(IMAGES[1:])
        python = self.python(0)

        result = self.run_sign('--image-piv', DASHMATE_PIV_PYTHON=python)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.recorded('args').splitlines()[-1], '--image-piv')
        self.assertEqual(self.recorded('python'), python)

    def test_should_refuse_a_python_without_yubikey_manager(self):
        self.release([])

        result = self.run_sign('--image-piv', DASHMATE_PIV_PYTHON=self.python(1))

        self.assertEqual(result.returncode, 1)
        self.assertIn('cannot import yubikey-manager', result.stderr)
        self.assertIsNone(self.recorded('args'))

    def test_should_call_image_approvals_with_arguments_it_accepts(self):
        # The real image_approvals.mjs parses what the shell passes and goes on to check the
        # packages, which this directory lacks; an argument it did not accept would stop it first.
        key = self.tmp / 'image.pem'
        key.write_text('stands in for an encrypted image key\n')
        for signed, mode in [(IMAGES, ()), (IMAGES[:1], (f'--image-key={key}',)), (IMAGES[1:], ('--image-piv',))]:
            with self.subTest(mode=mode):
                self.release(signed)
                for name in IMAGES:
                    (self.dir / f'image-{name}.first.cosig').unlink(missing_ok=True)

                result = self.run_sign(*mode, REAL_NODE=shutil.which('node'), DASHMATE_PIV_PYTHON=self.python(0))

                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn('Expected one Debian package per architecture', result.stderr)
                self.assertNotIn('Invalid image', result.stderr)

    def test_should_refuse_a_missing_approval_without_a_signing_mode(self):
        self.release(IMAGES[:2])

        result = self.run_sign()

        self.assertEqual(result.returncode, 2)
        self.assertIn('--image-key=<encrypted-pem> or --image-piv', result.stderr)
        self.assertIsNone(self.recorded('args'))


if __name__ == '__main__':
    unittest.main()
