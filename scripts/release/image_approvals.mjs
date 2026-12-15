import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  createPrivateKey, createPublicKey, sign, verify,
} from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { firstParty, loadImageLock } from '../../packages/dashmate/src/update/images/lock.js';
import { registryClient } from '../../packages/dashmate/src/update/images/registry.js';
import { imageKeyFingerprint, SCOPED_REPOSITORIES } from '../../packages/dashmate/src/update/images/scopes.js';
import {
  decodeSignature, hasImageConflict, IMAGE_SIGNATURE_DIGEST, verifyImage,
} from '../../packages/dashmate/src/update/images/verify.js';
import { payloadFor } from './image_lock.mjs';

const run = (command, args, stdin = 'inherit') => execFileSync(command, args, { stdio: [stdin, 'inherit', 'inherit'] });
const script = (name) => fileURLToPath(new URL(name, import.meta.url));

export function checkApproval(repository, signer, payload, signature, scopes = SCOPED_REPOSITORIES) {
  const der = decodeSignature(signature);
  const enrolled = scopes.get(repository).trusted.find(({ id, key }) => id === signer
    && verify(IMAGE_SIGNATURE_DIGEST, payload, key, der));
  if (!enrolled) { throw new Error(`Invalid image approval by ${signer} for ${repository}`); }
  return enrolled.key;
}

export const cosignVerifyArgs = (pub, version, image) => ['verify', '--key', pub,
  '--signature-digest-algorithm', IMAGE_SIGNATURE_DIGEST, '--insecure-ignore-tlog=true', '-a', `version=${version}`, image];

// The enrolled image keys of one signer across the repositories of the pending pairs.
function enrolledKeys(signer, pending, scopes) {
  const keys = new Map();
  for (const { repository } of pending) {
    for (const { id, key, fingerprint } of scopes.get(repository).trusted) {
      if (id === signer) { keys.set(fingerprint ?? imageKeyFingerprint(key), key); }
    }
  }
  return keys;
}

// Each signature goes to a file that must not exist yet, as base64 DER without a
// newline, only after the code nodes run accepts it.
function writeApproval({ repository, payload, sig }, signer, signature, scopes) {
  checkApproval(repository, signer, payload, signature, scopes);
  fs.writeFileSync(sig, signature, { flag: 'wx', mode: 0o600 });
}

/**
 * Sign the pending image payloads with an encrypted PKCS#8 P-384 key on disk.
 *
 * The passphrase buffer is zeroed once the key is decrypted, or refused.
 *
 * @param {string} pem
 * @param {Buffer} passphrase
 * @param {string} signer
 * @param {{repository: string, payload: Buffer, sig: string}[]} pending
 * @param {Map} [scopes]
 */
export function signWithDiskKey(pem, passphrase, signer, pending, scopes = SCOPED_REPOSITORIES) {
  let key;
  try {
    if (!pem.startsWith('-----BEGIN ENCRYPTED PRIVATE KEY-----')) { throw new Error('Expected an encrypted PKCS#8 PEM image key'); }
    key = createPrivateKey({ key: pem, passphrase });
  } finally {
    passphrase.fill(0);
  }
  const fingerprint = imageKeyFingerprint(createPublicKey(key));
  if (!enrolledKeys(signer, pending, scopes).has(fingerprint)) { throw new Error(`Unenrolled image key for ${signer}`); }
  for (const pair of pending) {
    writeApproval(pair, signer, sign(IMAGE_SIGNATURE_DIGEST, pair.payload, key).toString('base64'), scopes);
  }
}

/**
 * Sign the pending image payloads on the signer's YubiKey: one run of
 * piv_sign.py, so one PIN entry; the token asks for a touch as its slot's touch
 * policy says. It gets the signer's enrolled keys to select the token by, and
 * writes each signature itself.
 *
 * piv_sign.py gets no stdin: the signing script's stdin can hold the SLH-DSA
 * passphrase, and the PIN is read from the terminal only.
 *
 * @param {string} signer
 * @param {{repository: string, file: string, payload: Buffer, sig: string}[]} pending
 * @param {Map} [scopes]
 * @param {string} [python] - the Python of the signer's yubikey-manager
 */
export function signWithPiv(signer, pending, scopes = SCOPED_REPOSITORIES, python = process.env.DASHMATE_PIV_PYTHON) {
  if (!python) { throw new Error('DASHMATE_PIV_PYTHON is not set'); }
  const keys = [...enrolledKeys(signer, pending, scopes).values()];
  if (!keys.length) { throw new Error(`No enrolled image key for ${signer}`); }
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-image-keys-'));
  try {
    const files = keys.map((key, i) => {
      const file = path.join(tmp, `${signer}-${i}.pem`);
      fs.writeFileSync(file, key.export({ type: 'spki', format: 'pem' }), { flag: 'wx', mode: 0o600 });
      return file;
    });
    run(python, ['-I', script('piv_sign.py'), ...files.flatMap((file) => ['--key', file]),
      ...pending.flatMap(({ file, sig }) => [file, sig])], 'ignore');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  for (const pair of pending) {
    checkApproval(pair.repository, signer, pair.payload, fs.readFileSync(pair.sig, 'utf8'), scopes);
  }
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

export async function images(dir, version, action, ids, selected, expected, {
  registry: openRegistry = registryClient, scopes = SCOPED_REPOSITORIES, signMissing,
} = {}) {
  const lock = JSON.parse(fs.readFileSync(path.join(dir, 'image-lock.json')));
  if (lock.flavor !== 'deb') { throw new Error('Expected Debian release lock'); }
  const entries = [];
  const pending = [];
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
    const registry = await openRegistry(repo);
    const checkTag = async () => {
      if ((await registry.manifest(version)).digest !== digest) { throw new Error(`Release tag changed for ${repo}`); }
    };
    await checkTag();
    for (const signer of ids) {
      if (!/^[a-z0-9-]+$/.test(signer)) { throw new Error('Invalid signer id'); }
      const sig = path.join(dir, `image-${name}.${signer}.cosig`);
      // An approval already on the release is reused, and checked before any key is used.
      // Its bytes are what Cosign attaches, so a trailing newline is refused, not trimmed.
      if (fs.existsSync(sig)) {
        checkApproval(repo, signer, payload, fs.readFileSync(sig, 'utf8'), scopes);
      } else if (action === 'sign') {
        pending.push({
          repository: repo, digest, file, payload, sig, signer,
        });
      }
    }
    entries.push({
      repo, digest, name, file, payload, registry, checkTag,
    });
  }
  if (pending.length) {
    if (!signMissing) { throw new Error('Image approvals are missing and no image signing key was given'); }
    await signMissing(pending);
  }
  const matrix = [];
  for (const {
    repo, digest, name, file, payload, registry, checkTag,
  } of entries) {
    const image = `docker.io/${repo}@${digest}`;
    const approvals = [];
    for (const signer of ids) {
      const sig = path.join(dir, `image-${name}.${signer}.cosig`);
      const signature = fs.readFileSync(sig, 'utf8');
      checkApproval(repo, signer, payload, signature, scopes);
      approvals.push({
        signer, payload, signature, sig,
      });
    }
    if (action !== 'sign' && !verifyImage(repo, digest, [approvals], scopes).candidates.some((c) => c.version === version)) {
      throw new Error('Insufficient distinct image approvals');
    }
    if (['attach', 'readback'].includes(action)) {
      await reconcile(repo, digest, version, approvals, {
        scopes,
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
          run(process.env.COSIGN, cosignVerifyArgs(pub, version, image));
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
  const [action, dir, version, signerIds, ...rest] = process.argv.slice(2);
  if (!['sign', 'plan', 'attach', 'readback'].includes(action)) { throw new Error('Invalid image approval mode'); }
  let options = {};
  let [repo, digest] = rest;
  if (action === 'sign') {
    [repo, digest] = [];
    const [mode, extra] = rest;
    const ids = JSON.parse(signerIds);
    if (extra !== undefined || (mode !== undefined && ids.length !== 1)) { throw new Error('Invalid image signing arguments'); }
    if (mode?.startsWith('--image-key=')) {
      // The passphrase is all of stdin, read before any check runs a child process.
      const pem = fs.readFileSync(mode.slice('--image-key='.length), 'utf8');
      const passphrase = fs.readFileSync(0);
      // Zeroed by the signer, or here when nothing turned out to need signing.
      process.on('exit', () => passphrase.fill(0));
      options = { signMissing: async (pending) => signWithDiskKey(pem, passphrase, ids[0], pending) };
    } else if (mode === '--image-piv') {
      options = { signMissing: async (pending) => signWithPiv(ids[0], pending) };
    } else if (mode !== undefined) {
      throw new Error('Invalid image signing mode');
    }
    checkPackages(dir);
  }
  const matrix = await images(dir, version, action, JSON.parse(signerIds), repo, digest, options);
  if (action === 'plan') { process.stdout.write(JSON.stringify({ include: matrix })); }
}
