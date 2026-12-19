"""Exercise the finalizer's release bindings and asset writes with an in-memory GitHub release."""
import hashlib
import json
from pathlib import Path
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
finalize = runpy.run_path(str(ROOT / 'scripts/release/finalize_dashmate.py'))['finalize']


class FinalizerTests(unittest.TestCase):
    def setUp(self):
        self.rows = {}
        self.blobs = {}
        self.writes = []
        self.tag = 'v5.2.1'
        self.commit = 'a' * 40
        self.add('SHA256SUMS', b'manifest')
        self.add('image-lock.json', b'lock')
        for image in ['drive', 'rs-dapi', 'dashmate-helper']:
            self.add(f'image-{image}.payload', b'payload')
            for signer in ['first', 'second']:
                self.add(f'image-{image}.{signer}.cosig', b'approval')
        self.add('SHA256SUMS.first.asc', b'first pgp')
        self.add('SHA256SUMS.first.slhdsa', b'first slh')
        self.env = dict(TAG=self.tag, COMMIT=self.commit, SUM=self.rows['SHA256SUMS']['digest'][7:],
                        GITHUB_REPOSITORY='test/repo', GITHUB_REF='refs/tags/' + self.tag, GITHUB_SHA=self.commit,
                        RELEASE_ID='30', ASSET_ID='1', BUILD_RUN='32')

    def add(self, name, data, state='uploaded'):
        number = max(self.blobs, default=0) + 1
        self.rows[name] = dict(id=number, name=name, state=state, size=len(data),
                               digest='sha256:' + hashlib.sha256(data).hexdigest())
        self.blobs[number] = data

    def second(self):
        self.add('SHA256SUMS.second.asc', b'second pgp')
        self.add('SHA256SUMS.second.slhdsa', b'second slh')

    def gh(self, *args):
        endpoint = args[-1].removeprefix('repos/test/repo/')
        if args[:2] == ('release', 'upload'):
            self.writes.append('upload')
            asset = Path(args[3])
            self.assertNotIn(asset.name, self.rows)
            self.add(asset.name, asset.read_bytes())
            return b''
        if endpoint.startswith('releases/assets/'):
            number = int(endpoint.split('/')[-1])
            row = next(row for row in self.rows.values() if row['id'] == number)
            if 'DELETE' in args:
                self.writes.append('delete')
                del self.rows[row['name']]
                return b''
            if 'Accept: application/octet-stream' in args:
                return self.blobs[number]
            return json.dumps(row).encode()
        if endpoint.startswith('releases/tags/'):
            result = {'id': 30}
        elif endpoint.startswith('commits/refs/tags/'):
            result = {'sha': self.commit}
        elif endpoint.startswith('releases/30/assets?'):
            result = [list(self.rows.values())]
        elif endpoint == 'actions/runs/32':
            result = dict(path='.github/workflows/release.yml', event='release', head_sha=self.commit,
                          head_branch=self.tag, run_attempt=1)
        elif endpoint.startswith('actions/runs/32/attempts/1/jobs?'):
            result = [{'jobs': [dict(id=33, name='Release Dashmate checksums', conclusion='success')]}]
        elif endpoint == 'actions/jobs/33/logs':
            return ('2026-12-13T12:00:00Z SHA256SUMS attached: asset 1 sha256 ' + self.env['SUM']
                    + '\n2026-12-13T12:00:00Z dashmate image lock: ' + hashlib.sha256(b'lock').hexdigest() + '\n').encode()
        elif endpoint == '--help':
            return b''
        else:
            self.fail(args)
        return json.dumps(result).encode()

    def run_finalizer(self):
        def verify(directory):
            for signer in ['first', 'second']:
                for scheme in ['asc', 'slhdsa']:
                    if not (directory / f'SHA256SUMS.{signer}.{scheme}').exists():
                        raise ValueError('Missing hybrid approval')
            return {'signer': 'first', 'approved': ['first', 'second']}
        finalize(self.env, self.gh, verify, images=lambda *_: None)

    def test_one_signer_cannot_attach_compatibility_asset(self):
        with self.assertRaisesRegex(ValueError, 'hybrid'):
            self.run_finalizer()
        self.assertEqual(self.writes, [])

    def test_second_run_reuses_existing_assets(self):
        self.second()
        self.run_finalizer()
        self.run_finalizer()
        self.assertEqual(self.writes, ['upload'])

    def test_partial_signer_upload_is_preserved_until_completion(self):
        self.add('SHA256SUMS.second.asc', b'second pgp')
        previous = dict(self.rows)
        with self.assertRaisesRegex(ValueError, 'hybrid'):
            self.run_finalizer()
        self.add('SHA256SUMS.second.slhdsa', b'second slh')
        self.run_finalizer()
        self.assertEqual(previous, {key: self.rows[key] for key in previous})
        self.assertEqual(self.writes, ['upload'])

    def test_empty_starter_is_confirmed_and_replaced(self):
        self.second()
        self.add('SHA256SUMS.asc', b'', 'starter')
        self.run_finalizer()
        self.assertEqual(self.writes, ['delete', 'upload'])

    def test_conflicting_nonempty_asset_is_preserved(self):
        self.second()
        self.add('SHA256SUMS.asc', b'different')
        with self.assertRaisesRegex(ValueError, 'differs'):
            self.run_finalizer()
        self.assertEqual(self.writes, [])

    def test_other_manifest_asset_id_is_refused(self):
        self.env['ASSET_ID'] = '2'
        with self.assertRaisesRegex(ValueError, 'manifest changed'):
            self.run_finalizer()
        self.assertEqual(self.writes, [])


@unittest.skipUnless(shutil.which('node'), 'needs node')
class ImageApprovalsContractTests(unittest.TestCase):
    """The finalizer's call of image_approvals.mjs, run for real against a release directory.

    Each case stops at a check that needs every argument in its place, before any registry is
    asked, so a change in the arguments' number or order on either side fails here.
    """

    VERSION = '5.2.5'

    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        program = """
            import fs from 'node:fs';
            import path from 'node:path';
            import { firstParty } from './packages/dashmate/src/update/images/lock.js';
            import { payloadFor } from './scripts/release/image_lock.mjs';
            const [dir, version] = process.argv.slice(1);
            const images = {};
            Object.entries(firstParty).forEach(([service, repo], i) => {
              const digest = `sha256:${String(i + 3).repeat(64)}`;
              images[service] = { ref: `${repo}:${version}`, digest };
              fs.writeFileSync(path.join(dir, `image-${repo.split('/')[1]}.payload`), payloadFor(repo, digest, version));
            });
            fs.writeFileSync(path.join(dir, 'image-lock.json'), JSON.stringify({ flavor: 'deb', images }));
        """
        subprocess.run(['node', '--input-type=module', '-e', program, str(self.dir), self.VERSION], cwd=ROOT, check=True)

    def image_approvals(self, mode, **env):
        program = ('import json, runpy, sys\n'
                   'approvals = runpy.run_path(sys.argv[1])["image_approvals"]\n'
                   'approvals(sys.argv[2], sys.argv[3], sys.argv[4], [], json.loads(sys.argv[5]))\n')
        return subprocess.run([sys.executable, '-c', program, str(ROOT / 'scripts/release/finalize_dashmate.py'),
                               str(self.dir), mode, 'v' + self.VERSION, json.dumps(env)],
                              capture_output=True, text=True, timeout=120, env=dict(os.environ))

    def test_attach_should_pass_the_repository_and_digest_of_the_matrix_entry(self):
        result = self.image_approvals('attach', IMAGE_REPO='dashpay/drive', IMAGE_DIGEST='sha256:' + '9' * 64)

        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Finalizer matrix digest differs from lock', result.stderr)

    def test_plan_should_read_the_release_directory_and_version(self):
        (self.dir / 'image-drive.payload').write_bytes(b'{}')

        result = self.image_approvals('plan')

        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Published payload and Debian lock differ', result.stderr)
