"""Attach the compatibility signature to the release whose manifest the build recorded."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

SCRIPT_DIR = Path(__file__).resolve().parent


def gh(*args):
    return subprocess.check_output(['gh', *args], timeout=60)


def image_approvals(directory, mode, tag, ids, env):
    cmd = ['node', SCRIPT_DIR / 'image_approvals.mjs', mode, directory, tag[1:], json.dumps(ids)]
    if mode == 'attach':
        cmd.extend([env['IMAGE_REPO'], env['IMAGE_DIGEST']])
    if mode == 'plan':
        return json.loads(subprocess.check_output(cmd, timeout=180))
    subprocess.run(cmd, check=True, timeout=600)


def finalize(env, gh=gh, verify=None, images=image_approvals):
    repo, tag, commit, digest = (env[k] for k in ('GITHUB_REPOSITORY', 'TAG', 'COMMIT', 'SUM'))
    release, asset, run = (env[k] for k in ('RELEASE_ID', 'ASSET_ID', 'BUILD_RUN'))
    if (not re.fullmatch(r'v\d+\.\d+\.\d+(?:-[\w.-]+)?', tag) or
            not re.fullmatch(r'[a-f0-9]{40}', commit) or not re.fullmatch(r'[a-f0-9]{64}', digest) or
            not all(re.fullmatch(r'[1-9]\d*', value) for value in (release, asset, run)) or
            env['GITHUB_REF'] != 'refs/tags/' + tag or env['GITHUB_SHA'] != commit):
        raise ValueError('Finalization requires the bound release tag, commit, asset and build run')
    base = 'repos/' + repo + '/'

    def api(endpoint):
        return json.loads(gh('api', base + endpoint))

    def assets():
        pages = json.loads(gh('api', '--paginate', '--slurp', base + f'releases/{release}/assets?per_page=100'))
        return {row['name']: row for page in pages for row in page}

    def download(row):
        if row['state'] != 'uploaded' or not 0 < row['size'] <= 16384:
            raise ValueError('Invalid release metadata asset')
        data = gh('api', '-H', 'Accept: application/octet-stream', base + f"releases/assets/{row['id']}")
        if len(data) != row['size'] or 'sha256:' + hashlib.sha256(data).hexdigest() != row['digest']:
            raise ValueError('Release asset bytes changed')
        return data

    def bound_assets():
        if (str(api('releases/tags/' + tag)['id']) != release or
                api('commits/refs/tags/' + tag)['sha'] != commit):
            raise ValueError('Release or tag changed')
        rows = assets()
        sums = rows['SHA256SUMS']
        if str(sums['id']) != asset or sums['digest'] != 'sha256:' + digest:
            raise ValueError('Release manifest changed')
        return rows

    rows = bound_assets()
    build = api('actions/runs/' + run)
    if (build['path'] != '.github/workflows/release.yml' or build['event'] != 'release'
            or build['head_sha'] != commit or build['head_branch'] != tag):
        raise ValueError('Wrong release build')
    jobs = json.loads(gh('api', '--paginate', '--slurp',
                         base + f"actions/runs/{run}/attempts/{build['run_attempt']}/jobs?per_page=100"))
    successful = [j for page in jobs for j in page['jobs']
                  if j['name'] == 'Release Dashmate checksums' and j['conclusion'] == 'success']
    if len(successful) != 1:
        raise ValueError('Missing successful checksums job')
    escape_option = ['--allow-escape-sequences'] if b'--allow-escape-sequences' in gh('api', '--help') else []
    log = gh('api', *escape_option, base + f"actions/jobs/{successful[0]['id']}/logs").decode()
    if re.findall(r'^\d{4}-\S+ SHA256SUMS attached: asset (\d+) sha256 ([0-9a-f]{64})\r?$', log, re.M) != [(asset, digest)]:
        raise ValueError('The build did not record this manifest')

    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        legacy = 'SHA256SUMS.asc'
        for name, row in rows.items():
            if name == legacy and row['state'] == 'starter' and row['size'] == 0:
                continue
            if name == 'SHA256SUMS' or name.startswith('SHA256SUMS.'):
                if not re.fullmatch(r'SHA256SUMS(?:\.(?:asc|[a-z0-9-]+\.(?:asc|slhdsa)))?', name):
                    raise ValueError('Unexpected release metadata name')
                (directory / name).write_bytes(download(row))
        if verify is None:
            approvals = json.loads(subprocess.check_output(
                ['node', SCRIPT_DIR / 'verify_dashmate_assets.mjs', 'approvals', directory], timeout=120))
        else:
            approvals = verify(directory)
        signer = approvals['signer']
        lock_digest = re.findall(r'^\d{4}-\S+ dashmate image lock: ([0-9a-f]{64})\r?$', log, re.M)
        if lock_digest != [rows['image-lock.json']['digest'].removeprefix('sha256:')]:
            raise ValueError('Image lock was not recorded by the checksums job')
        (directory / 'image-lock.json').write_bytes(download(rows['image-lock.json']))
        for image in ('drive', 'rs-dapi', 'dashmate-helper'):
            names = [f'image-{image}.payload', *(f'image-{image}.{i}.cosig' for i in approvals['approved'])]
            for name in names:
                (directory / name).write_bytes(download(rows[name]))
        mode = env.get('FINALIZE_MODE', 'readback')
        if mode not in ('plan', 'attach', 'readback'):
            raise ValueError('Unexpected finalization mode')
        matrix = images(directory, mode, tag, approvals['approved'], env)
        approved = (directory / f'SHA256SUMS.{signer}.asc').read_bytes()
        latest = bound_assets()
        evidence = lambda listing: {name: (row['id'], row['digest']) for name, row in listing.items()
                                    if (name.startswith('SHA256SUMS.') and name != legacy) or name.startswith('image-')}
        if evidence(latest) != evidence(rows):
            raise ValueError('Signer assets changed during verification')
        if mode == 'plan':
            with open(env['GITHUB_OUTPUT'], 'a', encoding='utf-8') as outputs:
                print('matrix=' + json.dumps(matrix, separators=(',', ':')), file=outputs)
            return
        if mode == 'attach':
            return
        existing = latest.get(legacy)
        if existing:
            if existing['state'] == 'uploaded' and download(existing) == approved:
                return
            if existing['state'] != 'starter' or existing['size'] != 0:
                raise ValueError('Compatibility asset differs; refusing to overwrite')
            confirmed = api(f"releases/assets/{existing['id']}")
            if (confirmed['state'], confirmed['size'], confirmed['name'], confirmed['id']) != ('starter', 0, legacy, existing['id']):
                raise ValueError('Placeholder changed')
            gh('api', '--method', 'DELETE', base + f"releases/assets/{existing['id']}")
        (directory / legacy).write_bytes(approved)
        gh('release', 'upload', tag, str(directory / legacy), '--repo', repo)
        if download(bound_assets()[legacy]) != approved:
            raise ValueError('Compatibility asset failed readback')


if __name__ == '__main__':
    finalize(os.environ)
