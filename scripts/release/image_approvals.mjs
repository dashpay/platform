import fs from 'node:fs';
import path from 'node:path';
import { verify } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { firstParty, loadImageLock } from '../../packages/dashmate/src/update/images/lock.js';
import { registryClient } from '../../packages/dashmate/src/update/images/registry.js';
import { SCOPED_REPOSITORIES } from '../../packages/dashmate/src/update/images/scopes.js';
import { decodeSignature, hasImageConflict, verifyImage } from '../../packages/dashmate/src/update/images/verify.js';
import { payloadFor } from './image_lock.mjs';

const run = (command, args) => execFileSync(command, args, { stdio: ['inherit', 'inherit', 'inherit'] });
const script = (name) => fileURLToPath(new URL(name, import.meta.url));

export function checkApproval(repository, signer, payload, signature, scopes = SCOPED_REPOSITORIES) {
  const der = decodeSignature(signature);
  const enrolled = scopes.get(repository).trusted.find(({ id, key }) => id === signer && verify('sha256', payload, key, der));
  if (!enrolled) { throw new Error(`Invalid image approval by ${signer} for ${repository}`); }
  return enrolled.key;
}

export async function reconcile(repository, digest, version, approvals, {
  readPairs, attach, verifyCosign, write, scopes = SCOPED_REPOSITORIES,
}) {
  const approved = approvals.map((approval) => ({
    ...approval,
    key: checkApproval(repository, approval.signer, approval.payload, approval.signature, scopes),
  }));
  const thresholdMet = (pairs) => {
    const { candidates } = verifyImage(repository, digest, [pairs], scopes);
    return !hasImageConflict(candidates) && candidates.some((c) => c.version === version);
  };
  if (!thresholdMet(approved)) { throw new Error('Insufficient release image approvals'); }
  const contains = (pairs, a) => pairs.some((p) => p.payload.equals(a.payload) && p.signature === a.signature);
  if (write) {
    for (const approval of approved) {
      if (!contains(await readPairs(), approval)) { await attach(approval); }
    }
  }
  const pairs = await readPairs();
  if (!thresholdMet(pairs) || !approved.every((a) => contains(pairs, a))) { throw new Error('Registry approval readback failed'); }
  for (const approval of approved) { await verifyCosign(approval); }
}

export async function images(dir, version, action, ids, selected, expected) {
  const lock = JSON.parse(fs.readFileSync(path.join(dir, 'image-lock.json')));
  if (lock.flavor !== 'deb') { throw new Error('Expected Debian release lock'); }
  const matrix = [];
  for (const [service, repo] of Object.entries(firstParty)) {
    const { digest, ref } = lock.images[service];
    const name = repo.split('/')[1];
    const file = path.join(dir, `image-${name}.payload`);
    const payload = fs.readFileSync(file);
    if (ref !== `${repo}:${version}` || !payload.equals(payloadFor(repo, digest, version))) {
      throw new Error('Published payload and Debian lock differ');
    }
    if (selected && selected !== repo) { continue; }
    if (expected && expected !== digest) { throw new Error('Finalizer matrix digest differs from lock'); }
    const registry = await registryClient(repo);
    const checkTag = async () => {
      if ((await registry.manifest(version)).digest !== digest) { throw new Error(`Release tag changed for ${repo}`); }
    };
    await checkTag();
    const image = `docker.io/${repo}@${digest}`;
    const approvals = [];
    for (const signer of ids) {
      if (!/^[a-z0-9-]+$/.test(signer)) { throw new Error('Invalid signer id'); }
      const sig = path.join(dir, `image-${name}.${signer}.cosig`);
      if (action === 'sign' && !fs.existsSync(sig)) {
        run(process.env.COSIGN, ['sign', '--sk', '--slot', 'signature', '--upload=false', '--tlog-upload=true',
          '--payload', file, '--output-signature', sig, image]);
      }
      const signature = fs.readFileSync(sig, 'utf8').replace(/\n$/, '');
      checkApproval(repo, signer, payload, signature);
      approvals.push({ signer, payload, signature, sig });
    }
    if (action !== 'sign' && !verifyImage(repo, digest, [approvals]).candidates.some((c) => c.version === version)) {
      throw new Error('Insufficient distinct image approvals');
    }
    if (['attach', 'readback'].includes(action)) {
      await reconcile(repo, digest, version, approvals, {
        write: action === 'attach',
        readPairs: async () => {
          try { return await registry.signatures(digest); } catch (error) {
            if (error.status === 404) { return []; } throw error;
          }
        },
        attach: ({ sig }) => run(process.env.COSIGN, ['attach', 'signature', '--signature', sig, '--payload', file, image]),
        verifyCosign: ({ signer, key }) => {
          const pub = path.join(dir, `image-${name}.${signer}.pub`);
          fs.writeFileSync(pub, key.export({ type: 'spki', format: 'pem' }));
          run(process.env.COSIGN, ['verify', '--key', pub, '-a', `version=${version}`, image]);
        },
      });
      await checkTag();
    }
    matrix.push({ repository: repo, digest });
  }
  if (!matrix.length) { throw new Error('Unknown image repository'); }
  return matrix;
}

function checkPackages(dir) {
  const source = fs.readdirSync(dir);
  let first;
  for (const arch of ['amd64', 'arm64']) {
    const debs = source.filter((name) => name.endsWith(`_${arch}.deb`));
    if (debs.length !== 1) { throw new Error('Expected one Debian package per architecture'); }
    const dest = path.resolve(dir, arch);
    run('python3', [script('package_image_metadata.py'), path.join(dir, debs[0]), dest]);
    const state = loadImageLock(pathToFileURL(dest + path.sep));
    if (state.lock.flavor !== 'deb' || !fs.readFileSync(path.join(dest, 'image-lock.json')).equals(fs.readFileSync(path.join(dir, 'image-lock.json')))) {
      throw new Error('Package and release image locks differ');
    }
    const seedDir = path.join(dest, 'image-signatures/dashpay/dashd');
    for (const ext of ['payload', 'cosig']) {
      if (!fs.readFileSync(path.join(seedDir, `${state.seed.digest.slice(7)}.${ext}`)).equals(fs.readFileSync(path.join(dir, `image-core.${ext}`)))) {
        throw new Error('Packaged Core seed differs from published seed');
      }
    }
    if (first && first.digest !== state.seed.digest) { throw new Error('Packaged seeds differ'); }
    first = state.seed;
  }
  run('python3', [script('check_core_image.py'), first.version, first.digest]);
}

if (import.meta.main) {
  const [action, dir, version, signerIds, repo, digest] = process.argv.slice(2);
  if (!['sign', 'plan', 'attach', 'readback'].includes(action)) { throw new Error('Invalid image approval mode'); }
  if (action === 'sign') { checkPackages(dir); }
  const matrix = await images(dir, version, action, JSON.parse(signerIds), repo, digest);
  if (action === 'plan') { process.stdout.write(JSON.stringify({ include: matrix })); }
}
