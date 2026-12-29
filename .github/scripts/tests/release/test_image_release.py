"""Exercise release image verification through the same Node implementation as the finalizer."""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from textwrap import dedent
import unittest
import runpy
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[4]


class ReleaseImages(unittest.TestCase):
    def test_repeated_signer_upload_reads_back_every_image_by_its_asset_id(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            assets = []
            for index, name in enumerate(('drive', 'rs-dapi', 'dashmate-helper'), 1):
                filename = f'image-{name}.alice.cosig'
                content = f'signature-{index}'
                (directory / filename).write_text(content)
                assets.append(dict(name=filename, id=index, state='uploaded', size=len(content)))
            gh = directory / 'gh'
            gh.write_text("""#!/bin/sh
set -eu
case "$*" in
  'api repos/dashpay/platform/releases/tags/v5.2.5 --jq .id') echo 100 ;;
  *'--slurp'*'--jq'*) exit 2 ;;
  'api --paginate --slurp repos/dashpay/platform/releases/100/assets?per_page=100')
    printf '%s' "$LISTING" ;;
  'api -H Accept: application/octet-stream repos/dashpay/platform/releases/assets/'*)
    printf 'signature-%s' "${4##*/}" ;;
  *) exit 1 ;;
esac
""")
            gh.chmod(0o755)
            env = dict(os.environ, PATH=f"{tmp}:{os.environ['PATH']}", LISTING=json.dumps([assets[:1], assets[1:]]))
            script = ROOT / 'scripts/release/sign_image_assets.sh'
            subprocess.run(['bash', script, 'upload', directory, 'v5.2.5', 'dashpay/platform', 'alice'],
                           check=True, env=env)
            for asset in assets:
                self.assertEqual((directory / asset['name']).read_bytes(),
                                 (directory / ('attached-' + asset['name'])).read_bytes())

    def test_release_seed_and_signature_rehearsal(self):
        subprocess.run(['node', '--test', Path(__file__).with_name('image_release.test.mjs')], check=True)

    def test_reentry_with_moved_image_fails_before_tag_write(self):
        with patch.object(sys, 'path', [str(ROOT / 'scripts/release'), *sys.path]):
            publish = runpy.run_path(str(ROOT / 'scripts/release/publish_image_index.py'))['publish']
        digest = 'sha256:' + '1' * 64
        calls = []
        def call(*cmd):
            calls.append(cmd)
            if cmd[:3] == ('gh', 'api', '--paginate'):
                return b'image-lock.json\n'
            if 'releases/tags/' in cmd[-1]:
                return b'{"id":1}'
            if cmd[:2] == ('gh', 'api'):
                return b'abc'
            if cmd[:3] == ('gh', 'release', 'download'):
                (Path(cmd[-1]) / 'image-lock.json').write_text(json.dumps(
                    {'images': {'drive_abci': {'ref': 'dashpay/drive:5.2.5', 'digest': digest}}}))
                return b''
            raise AssertionError(cmd)
        env = dict(RELEASE_TAG='v5.2.5', IMAGE_REPO='dashpay/drive', CARGO_PROFILE='release',
                   GITHUB_REF='refs/tags/v5.2.5', GITHUB_REPOSITORY='test/repo', GITHUB_SHA='abc')
        with patch.dict(publish.__globals__, out=call, index_digest=lambda _: 'sha256:' + '2' * 64):
            with self.assertRaisesRegex(ValueError, 'refusing to move'):
                publish(env)
        self.assertFalse(any(c[0] == 'docker' for c in calls))

    def test_partial_publish_cannot_move_an_exact_tag_before_the_lock_exists(self):
        with patch.object(sys, 'path', [str(ROOT / 'scripts/release'), *sys.path]):
            publish = runpy.run_path(str(ROOT / 'scripts/release/publish_image_index.py'))['publish']
        digest = 'sha256:' + '3' * 64
        written = []

        def call(*cmd):
            if cmd[:3] == ('gh', 'api', '--paginate'):
                return b''
            if 'releases/tags/' in cmd[-1]:
                return b'{"id":1}'
            if cmd[:2] == ('gh', 'api'):
                return b'abc'
            if '--metadata-file' in cmd:
                Path(cmd[cmd.index('--metadata-file') + 1]).write_text(json.dumps({'containerimage.descriptor': {'digest': digest}}))
                return b''
            if cmd[:4] == ('docker', 'buildx', 'imagetools', 'create'):
                written.append(cmd)
                return b''
            raise AssertionError(cmd)

        with tempfile.TemporaryDirectory() as tmp:
            for n in ('1', '2'):
                (Path(tmp) / (n * 64)).touch()
            repo = 'dashpay/drive'
            env = dict(RELEASE_TAG='v5.2.5', IMAGE_REPO=repo, CARGO_PROFILE='release',
                       GITHUB_REF='refs/tags/v5.2.5', GITHUB_REPOSITORY='test/repo', GITHUB_SHA='abc',
                       DIGEST_DIR_PATH=tmp, GITHUB_RUN_ID='10', GITHUB_RUN_ATTEMPT='2',
                       DOCKER_METADATA_OUTPUT_JSON=json.dumps({'tags': [repo + ':5.2.5']}))
            with patch.dict(publish.__globals__, out=call, index_digest=lambda ref, **kw: digest if '@' in ref else 'sha256:' + 'f' * 64):
                with self.assertRaisesRegex(ValueError, 'refusing to move'):
                    publish(env)
            self.assertFalse(written)

    def test_interrupted_metadata_upload_restores_exact_lock_seed_and_payloads(self):
        module = runpy.run_path(str(ROOT / 'scripts/release/image_lock_bundle.py'))
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp)
            dest = source / 'retry'
            dest.mkdir()
            for name in module['FILES']:
                (source / name).write_bytes(b'fixture:' + name.encode())
            module['bundle']('pack', source, 'v5.2.5', 'commit')
            file = module['ASSET']
            (dest / file).write_bytes((source / file).read_bytes())
            with self.assertRaisesRegex(ValueError, 'identity'):
                module['bundle']('restore', dest, 'v5.2.5', 'another-commit')
            module['bundle']('restore', dest, 'v5.2.5', 'commit')
            for name in module['FILES']:
                self.assertEqual((source / name).read_bytes(), (dest / name).read_bytes())

    def test_e2e_binds_pr_images_and_core_in_the_runner_lock(self):
        workflow = (ROOT / '.github/workflows/tests-dashmate.yml').read_text()
        step = workflow.split('      - name: Replace with pre-built images', 1)[1].split('      - name:', 1)[0]
        self.assertIn('REGISTRY: ${{ steps.registry.outputs.image_org }}', step)
        script = dedent(step.split('        run: |\n', 1)[1].split('        shell: bash', 1)[0])
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            package = root / 'packages/dashmate'
            package.mkdir(parents=True)
            lock = package / 'image-lock.json'
            lock.write_bytes((ROOT / 'packages/dashmate/image-lock.json').read_bytes())
            (package / 'package.json').write_text('{"version":"5.2.0-dev.5"}')
            docker = root / 'docker'
            docker.write_text("""#!/bin/sh
case "$1" in
  pull)
    ref=${2##*/}
    touch "started-$ref"
    for i in $(seq 1 100); do
      set -- started-*
      [ "$#" = 3 ] && break
      sleep 0.05
    done
    [ "$#" = 3 ] || exit 2
    touch "finished-$ref"
    [ "$ref" != "$FAIL_PULL" ] || exit 3
    ;;
  image)
    ref=${5%:*}
    set -- finished-*
    [ "$#" = 3 ] || exit 4
    printf '["%s@sha256:%064d"]' "$ref" 1
    ;;
  *) exit 1 ;;
esac
""")
            docker.chmod(0o755)
            image_org = 'ghcr.io/dashpay/platform/ci'
            env = dict(os.environ, PATH=f"{tmp}:{os.environ['PATH']}", REGISTRY=image_org, GITHUB_SHA='abc')
            original = lock.read_bytes()
            failed = subprocess.run(['bash', '-ec', script], cwd=root, env=dict(env, FAIL_PULL='rs-dapi:sha-abc'))
            self.assertEqual(failed.returncode, 3)
            self.assertEqual(lock.read_bytes(), original)
            self.assertEqual(len(list(root.glob('finished-*'))), 3)
            for marker in [*root.glob('started-*'), *root.glob('finished-*')]:
                marker.unlink()

            subprocess.run(['bash', '-ec', script], cwd=root, env=env, check=True)
            data = json.loads(lock.read_bytes())['images']
            for service, name in [('drive_abci', 'drive'), ('rs_dapi', 'rs-dapi'), ('dashmate_helper', 'dashmate-helper')]:
                self.assertEqual(data[service]['ref'], f'{image_org}/{name}:sha-abc')
                self.assertEqual(data[service]['digest'], 'sha256:' + '0' * 63 + '1')
            self.assertIn('dashpay/dashmate-helper:5.2.0-dev.5', data['dashmate_helper']['stock'])
            self.assertEqual(data['core']['override']['version'], '24.0.6')
