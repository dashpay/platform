import { protocolVersion, releaseMetadata } from '../../../../scripts/release/release_metadata.mjs';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { execFileSync, spawnSync } from 'node:child_process';
import { generateKeyPairSync, sign, verify } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { generate, compareVersion, checkEntries, payloadFor, predecessor, resolveReleaseSeed, seedTrack, selectSeed, verifyPredecessorSeed } from '../../../../scripts/release/image_lock.mjs';
import {
  checkApproval, cosignVerifyArgs, images, reconcile, signWithDiskKey, signWithPiv,
} from '../../../../scripts/release/image_approvals.mjs';
import { firstParty } from '../../../../packages/dashmate/src/update/images/lock.js';

const repository = 'dashpay/drive';
const digest = `sha256:${'1'.repeat(64)}`;
const version = '5.2.5';
const payload = payloadFor(repository, digest, version);
const pairs = ['first', 'second'].map((id) => ({ id, ...generateKeyPairSync('ec', { namedCurve: 'secp384r1' }) }));
const scopes = new Map([[repository, { threshold: 2, trusted: pairs.map(({ id, publicKey: key }) => ({ id, key })) }]]);
const approvals = pairs.map(({ id: signer, privateKey }) => ({
  signer, payload, signature: sign('sha384', payload, privateKey).toString('base64'),
}));

test('patch and backport select the predecessor Core minor while a new minor follows the default', () => {
  const releases = ['5.1.6', '5.2.4', '5.3.1'];
  const seeds = { '5.1.6': '23.2.1', '5.2.4': '24.0.6', '5.3.1': '24.1.0' };
  const candidates = ['24.0.7', '24.1.2', '24.2.1'].map((v, i) => ({
    repository: 'dashpay/dashd', version: v, digest: `sha256:${String(i).repeat(64)}`,
  }));
  for (const [target, expected] of [['5.3.2', '24.1.2'], ['5.2.5', '24.0.7'], ['5.4.0', '24.2.1']]) {
    const prev = predecessor(target, releases);
    const seed = { version: seeds[prev] };
    const track = seedTrack(target, prev, seed, '24');
    assert.equal(selectSeed(candidates, track, '24.0.6', seed).version, expected);
  }
  assert.ok(compareVersion('24.1.0', '24.1.0-rc.1') > 0);
  assert.throws(() => selectSeed([], '24', '24.0.6'), /No versioned/);
});

test('a restored seed must still satisfy the release line, predecessor floor, protocol and exact tag', async () => {
  const previous = { previous: '5.2.4', prior: { version: '24.0.7', digest: `sha256:${'7'.repeat(64)}` } };
  const lock = { images: { core: { minimum: '24.0.6' } } };
  const deps = {
    history: () => previous,
protocolFor: () => 16,
    registry: async () => ({ manifest: async () => ({
      digest, document: { manifests: ['amd64', 'arm64'].map((architecture) => ({ platform: { os: 'linux', architecture } })) },
    }) }),
  };
  const restore = (v, d = digest) => resolveReleaseSeed('5.2.5', lock, { version: v, digest: d }, deps);
  assert.equal((await restore('24.0.8')).digest, digest);
  for (const v of ['24.1.0', '24.0.5', '24.0.6', '24.0.8-rc.1']) { await assert.rejects(restore(v), /versioned Core/); }
  await assert.rejects(restore('24.0.8', previous.prior.digest), /exact tag/);
  deps.protocolFor = (v) => (v === '5.2.5' ? 17 : 16);
  await assert.rejects(restore('24.0.8'), /protocol/);
});

test('checksum verification fails when a tag changes after the lock', async () => {
  const lock = { images: { drive_abci: { ref: `${repository}:${version}`, digest } } };
  const client = async () => ({ manifest: async () => ({ digest: `sha256:${'2'.repeat(64)}` }) });
  await assert.rejects(checkEntries(lock, client), /Tag changed/);
});

test('finalizer refuses a valid payload for a different digest than the package lock', async () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-approvals-'));
  try {
    const entry = { ref: `${repository}:${version}`, digest: `sha256:${'2'.repeat(64)}` };
    fs.writeFileSync(path.join(directory, 'image-lock.json'), JSON.stringify({ flavor: 'deb', images: { drive_abci: entry } }));
    fs.writeFileSync(path.join(directory, 'image-drive.payload'), payload);
    await assert.rejects(images(directory, version, 'plan', []), /payload and Debian lock differ/);
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

test('two finalizer runs in the workflow concurrency group retain each approved pair', async () => {
  const workflow = fs.readFileSync(new URL('../../../workflows/release-finalize.yml', import.meta.url), 'utf8');
  const attachJob = workflow.split('\n  attach:\n')[1].split('\n  finalize:\n')[0];
  assert.match(attachJob, /concurrency:\n +group: dashmate-cosign-\$\{\{ matrix\.repository \}\}-\$\{\{ matrix\.digest \}\}\n +cancel-in-progress: false/);
  const third = generateKeyPairSync('ec', { namedCurve: 'secp384r1' });
  const trusted = [...scopes.get(repository).trusted, { id: 'third', key: third.publicKey }];
  const approval = { signer: 'third', payload, signature: sign('sha384', payload, third.privateKey).toString('base64') };
  let stored = [];
  const fixture = {
    scopes: new Map([[repository, { threshold: 2, trusted }]]),
    write: true,
    readPairs: async () => [...stored],
    attach: async (pair) => {
      // An OCI attachment replaces the complete manifest after reading it.
      const updated = [...stored, pair];
      await new Promise((resolve) => { setImmediate(resolve); });
      stored = updated;
    },
    verifyCosign: async () => {},
  };
  let active = Promise.resolve();
  const submit = (run) => {
    active = active.then(() => reconcile(repository, digest, version, run, fixture));
    return active;
  };
  await Promise.all([submit(approvals), submit([approvals[1], approval])]);
  assert.deepEqual(stored.map((p) => p.signer), ['first', 'second', 'third']);
});

test('a removed Core key still identifies the predecessor track but cannot approve the next seed', () => {
  const core = 'dashpay/dashd';
  const raw = Buffer.from(JSON.stringify({
    critical: { type: 'cosign container image signature', identity: { 'docker-reference': core }, image: { 'docker-manifest-digest': digest } },
    optional: { version: '24.0.6' },
  }));
  const pair = { payload: raw, signature: sign('sha384', raw, pairs[0].privateKey).toString('base64') };
  const current = new Map([[core, { threshold: 1, trusted: [{ id: 'core', key: pairs[1].publicKey }] }]]);
  const prior = verifyPredecessorSeed(digest, pair, current, () => pairs[0].publicKey.export({ type: 'spki', format: 'pem' }));
  assert.equal(prior.version, '24.0.6');
  assert.equal(prior.eligible, false);
  assert.throws(() => verifyPredecessorSeed(digest, pair, current, () => pairs[1].publicKey.export({ type: 'spki', format: 'pem' })), /Invalid predecessor/);
});

test('interrupted attachment resumes by exact pair and repeated attachment preserves both signers', async () => {
  const stored = [];
  let interrupt = true;
  const services = {
    scopes,
    write: true,
    readPairs: async () => [...stored],
    attach: async (approval) => {
      if (interrupt && stored.length === 1) { throw new Error('interrupted'); }
      stored.push(approval);
    },
    verifyCosign: async (approval) => assert.ok(stored.includes(approval)
      || stored.some((p) => p.signature === approval.signature)),
  };
  await assert.rejects(reconcile(repository, digest, version, approvals, services), /interrupted/);
  interrupt = false;
  await reconcile(repository, digest, version, approvals, services);
  await reconcile(repository, digest, version, approvals, services);
  assert.equal(stored.length, 2);
  await assert.rejects(reconcile(repository, digest, version, approvals.slice(0, 1), services), /Insufficient/);
  await assert.rejects(reconcile(repository, digest, '5.2.6', approvals, services), /Insufficient/);
});

// Every first-party repository in one scope with the two fixture signers, as the
// release scopes will hold them once Platform signers are enrolled.
const releaseScopes = new Map(Object.values(firstParty).map((repo) => [repo, scopes.get(repository)]));
const passphrase = () => Buffer.from('fixture passphrase');
const encrypted = (privateKey, secret = 'fixture passphrase') => privateKey.export({
  type: 'pkcs8', format: 'pem', cipher: 'aes-256-cbc', passphrase: secret,
});

/**
 * A release directory as the signing script downloads it: a Debian lock naming
 * the three first-party images and the payload of each.
 */
function releaseDirectory() {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-image-sign-'));
  const entries = {};
  const missing = [];
  for (const [service, repo] of Object.entries(firstParty)) {
    const name = repo.split('/')[1];
    const imageDigest = `sha256:${String(missing.length + 3).repeat(64)}`;
    entries[service] = { ref: `${repo}:${version}`, digest: imageDigest };
    const file = path.join(directory, `image-${name}.payload`);
    fs.writeFileSync(file, payloadFor(repo, imageDigest, version));
    missing.push({
      repository: repo, digest: imageDigest, file, payload: fs.readFileSync(file), sig: path.join(directory, `image-${name}.first.cosig`),
    });
  }
  fs.writeFileSync(path.join(directory, 'image-lock.json'), JSON.stringify({ flavor: 'deb', images: entries }));
  const registry = async (repo) => ({
    manifest: async (tag) => {
      assert.equal(tag, version);
      return { digest: entries[Object.keys(firstParty).find((service) => firstParty[service] === repo)].digest };
    },
  });
  return { directory, missing, registry };
}

test('a disk key signs every missing image payload with ECDSA P-384 over SHA-384', () => {
  const { directory, missing } = releaseDirectory();
  try {
    const secret = passphrase();
    signWithDiskKey(encrypted(pairs[0].privateKey), secret, 'first', missing, releaseScopes);
    assert.ok(secret.every((byte) => byte === 0), 'the passphrase buffer is zeroed');
    for (const { repository: repo, payload: bytes, sig } of missing) {
      const signature = fs.readFileSync(sig, 'utf8');
      assert.doesNotMatch(signature, /\n/);
      assert.equal(fs.statSync(sig).mode & 0o777, 0o600);
      assert.ok(verify('sha384', bytes, pairs[0].publicKey, Buffer.from(signature, 'base64')));
      assert.ok(checkApproval(repo, 'first', bytes, signature, releaseScopes));
    }
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

test('a disk key is refused unless it is an encrypted, enrolled P-384 key of the signer', () => {
  const p256 = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const stranger = generateKeyPairSync('ec', { namedCurve: 'secp384r1' });
  for (const [name, pem, signer, error] of [
    ['an unencrypted key', pairs[0].privateKey.export({ type: 'pkcs8', format: 'pem' }), 'first', /encrypted PKCS#8/],
    ['a P-256 key', encrypted(p256.privateKey), 'first', /P-384/],
    ['an unenrolled key', encrypted(stranger.privateKey), 'first', /Unenrolled image key/],
    ["another signer's key", encrypted(pairs[1].privateKey), 'first', /Unenrolled image key/],
  ]) {
    const { directory, missing } = releaseDirectory();
    try {
      const secret = passphrase();
      assert.throws(() => signWithDiskKey(pem, secret, signer, missing, releaseScopes), error, name);
      assert.ok(secret.every((byte) => byte === 0), `${name}: the passphrase buffer is zeroed`);
      assert.deepEqual(missing.filter(({ sig }) => fs.existsSync(sig)), [], `${name}: nothing is written`);
    } finally {
      fs.rmSync(directory, { recursive: true });
    }
  }
});

test('a disk key with the wrong passphrase signs nothing', () => {
  const { directory, missing } = releaseDirectory();
  try {
    assert.throws(() => signWithDiskKey(encrypted(pairs[0].privateKey, 'other'), passphrase(), 'first', missing, releaseScopes));
    assert.deepEqual(missing.filter(({ sig }) => fs.existsSync(sig)), []);
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

test('signing reuses an approval already on the release and signs only the missing ones', async () => {
  const { directory, missing, registry } = releaseDirectory();
  try {
    const existing = sign('sha384', missing[0].payload, pairs[0].privateKey).toString('base64');
    fs.writeFileSync(missing[0].sig, existing);
    let asked;
    const signMissing = async (pending) => {
      asked = pending.map(({ repository: repo, sig }) => ({ repo, sig }));
      signWithDiskKey(encrypted(pairs[0].privateKey), passphrase(), 'first', pending, releaseScopes);
    };
    await images(directory, version, 'sign', ['first'], undefined, undefined, { registry, scopes: releaseScopes, signMissing });
    assert.deepEqual(asked, missing.slice(1).map(({ repository: repo, sig }) => ({ repo, sig })));
    assert.equal(fs.readFileSync(missing[0].sig, 'utf8'), existing);
    let called = false;
    await images(directory, version, 'sign', ['first'], undefined, undefined, {
      registry, scopes: releaseScopes, signMissing: async () => { called = true; },
    });
    assert.equal(called, false, 'a complete set of approvals is not signed again');
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

test('signing refuses an approval on the release that does not verify', async () => {
  const { directory, missing, registry } = releaseDirectory();
  try {
    fs.writeFileSync(missing[0].sig, sign('sha256', missing[0].payload, pairs[0].privateKey).toString('base64'));
    await assert.rejects(images(directory, version, 'sign', ['first'], undefined, undefined, {
      registry, scopes: releaseScopes, signMissing: async (pending) => signWithDiskKey(encrypted(pairs[0].privateKey), passphrase(), 'first', pending, releaseScopes),
    }), /Invalid image approval/);
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

/**
 * A stand-in for the Python of yubikey-manager running piv_sign.py: it records
 * its arguments and the key files, which are removed once it returns, and signs
 * each payload as the token would, with SHA-384, or with the digest given.
 */
function fakePivPython(bin, privateKey, algorithm = 'sha384') {
  const python = path.join(bin, 'python');
  fs.writeFileSync(python, `#!${process.execPath}
const fs = require('node:fs');
const crypto = require('node:crypto');
const args = process.argv.slice(2);
const keys = args.flatMap((arg, i) => (args[i - 1] === '--key' ? [fs.readFileSync(arg, 'utf8')] : []));
const stdin = process.env.RECORD_STDIN ? fs.readFileSync(0, 'utf8') : null;
fs.writeFileSync(${JSON.stringify(path.join(bin, 'calls.json'))}, JSON.stringify({ args, keys, stdin }));
const pairs = args.slice(2 + 2 * keys.length);
for (let i = 0; i < pairs.length; i += 2) {
  const signature = crypto.sign(${JSON.stringify(algorithm)}, fs.readFileSync(pairs[i]), ${JSON.stringify(privateKey.export({ type: 'pkcs8', format: 'pem' }))});
  fs.writeFileSync(pairs[i + 1], signature.toString('base64'), { flag: 'wx' });
}
`, { mode: 0o700 });
  return python;
}

test('a token signer gets the enrolled keys of the signer and every missing pair in one call', () => {
  const { directory, missing } = releaseDirectory();
  const bin = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-piv-'));
  try {
    signWithPiv('first', missing, releaseScopes, fakePivPython(bin, pairs[0].privateKey));
    const { args, keys } = JSON.parse(fs.readFileSync(path.join(bin, 'calls.json'), 'utf8'));
    assert.equal(args[0], '-I');
    assert.match(args[1], /piv_sign\.py$/);
    assert.equal(args[2], '--key');
    assert.deepEqual(keys, [pairs[0].publicKey.export({ type: 'spki', format: 'pem' })]);
    assert.deepEqual(args.slice(4), missing.flatMap(({ file, sig }) => [file, sig]));
    assert.equal(fs.existsSync(args[3]), false, 'the key files are removed');
    for (const { repository: repo, payload: bytes, sig } of missing) {
      assert.ok(checkApproval(repo, 'first', bytes, fs.readFileSync(sig, 'utf8'), releaseScopes));
    }
  } finally {
    fs.rmSync(directory, { recursive: true });
    fs.rmSync(bin, { recursive: true });
  }
});

test('a token signature that nodes would not accept is refused', () => {
  const { directory, missing } = releaseDirectory();
  const bin = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-piv-'));
  try {
    assert.throws(() => signWithPiv('first', missing, releaseScopes, fakePivPython(bin, pairs[0].privateKey, 'sha256')),
      /Invalid image approval/);
  } finally {
    fs.rmSync(directory, { recursive: true });
    fs.rmSync(bin, { recursive: true });
  }
});

test('the finalizer verifies with Cosign by SHA-384 and without a transparency log', () => {
  assert.deepEqual(cosignVerifyArgs('key.pub', version, 'docker.io/dashpay/drive@sha256:1'), [
    'verify', '--key', 'key.pub', '--signature-digest-algorithm', 'sha384', '--insecure-ignore-tlog=true',
    '-a', `version=${version}`, 'docker.io/dashpay/drive@sha256:1',
  ]);
});

test('the token signer never inherits the stdin that holds the SLH-DSA passphrase', () => {
  const { directory, missing } = releaseDirectory();
  const bin = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-piv-'));
  try {
    // A process of its own, so its stdin can hold what sign_dashmate_checksums.sh pipes in.
    const child = path.join(bin, 'child.mjs');
    fs.writeFileSync(child, `import fs from 'node:fs';
import { createPublicKey } from 'node:crypto';
import { signWithPiv } from ${JSON.stringify(new URL('../../../../scripts/release/image_approvals.mjs', import.meta.url).href)};
const { pending, pem, python } = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const trusted = [{ id: 'first', key: createPublicKey(pem) }];
const scopes = new Map(pending.map(({ repository: repo }) => [repo, { threshold: 2, trusted }]));
signWithPiv('first', pending.map((pair) => ({ ...pair, payload: fs.readFileSync(pair.file) })), scopes, python);
`);
    const spec = path.join(bin, 'spec.json');
    fs.writeFileSync(spec, JSON.stringify({
      pending: missing.map(({ repository: repo, file, sig }) => ({ repository: repo, file, sig })),
      pem: pairs[0].publicKey.export({ type: 'spki', format: 'pem' }),
      python: fakePivPython(bin, pairs[0].privateKey),
    }));
    execFileSync(process.execPath, [child, spec], {
      input: 'slh-dsa passphrase\n', env: { ...process.env, RECORD_STDIN: '1' }, timeout: 30000, stdio: ['pipe', 'ignore', 'inherit'],
    });
    assert.equal(JSON.parse(fs.readFileSync(path.join(bin, 'calls.json'), 'utf8')).stdin, '');
  } finally {
    fs.rmSync(directory, { recursive: true });
    fs.rmSync(bin, { recursive: true });
  }
});

// Cosign attaches a signature file byte for byte, and a registry annotation with a
// newline makes nodes drop every signature of that digest, so none is tolerated.
test('an approval with a trailing newline is refused before any key is used', async () => {
  const { directory, missing, registry } = releaseDirectory();
  try {
    fs.writeFileSync(missing[0].sig, `${sign('sha384', missing[0].payload, pairs[0].privateKey).toString('base64')}\n`);
    let called = false;
    await assert.rejects(images(directory, version, 'sign', ['first'], undefined, undefined, {
      registry, scopes: releaseScopes, signMissing: async () => { called = true; },
    }), /Invalid image signature encoding/);
    assert.equal(called, false);
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

test('an approval with a trailing newline is never attached to the registry', async () => {
  const { directory, missing, registry } = releaseDirectory();
  const bin = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-cosign-'));
  const cosign = process.env.COSIGN;
  try {
    for (const [index, signer] of ['first', 'second'].entries()) {
      for (const { payload: bytes, sig } of missing) {
        const file = sig.replace('.first.cosig', `.${signer}.cosig`);
        fs.writeFileSync(file, `${sign('sha384', bytes, pairs[index].privateKey).toString('base64')}\n`);
      }
    }
    process.env.COSIGN = path.join(bin, 'cosign');
    fs.writeFileSync(process.env.COSIGN, `#!/bin/sh\ntouch ${JSON.stringify(path.join(bin, 'called'))}\n`, { mode: 0o700 });
    const withSignatures = async (repo) => ({ ...(await registry(repo)), signatures: async () => [] });
    await assert.rejects(images(directory, version, 'attach', ['first', 'second'], undefined, undefined, {
      registry: withSignatures, scopes: releaseScopes,
    }), /Invalid image signature encoding/);
    assert.equal(fs.existsSync(path.join(bin, 'called')), false, 'cosign never ran');
  } finally {
    if (cosign === undefined) { delete process.env.COSIGN; } else { process.env.COSIGN = cosign; }
    fs.rmSync(directory, { recursive: true });
    fs.rmSync(bin, { recursive: true });
  }
});

const approvalsScript = fileURLToPath(new URL('../../../../scripts/release/image_approvals.mjs', import.meta.url));
const cli = (...args) => spawnSync(process.execPath, [approvalsScript, ...args], {
  encoding: 'utf8', input: '', timeout: 30000,
});

test('the command line dispatches each mode and refuses arguments it does not know', () => {
  const { directory, missing } = releaseDirectory();
  try {
    const ids = '["first"]';
    for (const [args, error] of [
      [['bogus', directory, version, ids], /Invalid image approval mode/],
      [['sign', directory, version, ids, '--image-key=key.pem', '--image-piv'], /Invalid image signing arguments/],
      [['sign', directory, version, '["first","second"]', '--image-piv'], /Invalid image signing arguments/],
      [['sign', directory, version, ids, '--image-foo'], /Invalid image signing mode/],
      // Past the argument checks, sign starts with the packages, which this directory lacks.
      [['sign', directory, version, ids], /Expected one Debian package per architecture/],
      [['sign', directory, version, ids, '--image-piv'], /Expected one Debian package per architecture/],
      // The repository and digest are the fifth and sixth arguments of the finalizer's modes.
      [['attach', directory, version, ids, 'dashpay/unknown', `sha256:${'3'.repeat(64)}`], /Unknown image repository/],
      [['attach', directory, version, ids, 'dashpay/drive', `sha256:${'9'.repeat(64)}`], /Finalizer matrix digest differs from lock/],
    ]) {
      const result = cli(...args);
      assert.notEqual(result.status, 0, args.join(' '));
      assert.match(result.stderr, error, args.join(' '));
    }
    // The first image differs, so the run stops before it asks a registry anything.
    fs.writeFileSync(missing[0].file, '{}');
    const plan = cli('plan', directory, version, '[]');
    assert.notEqual(plan.status, 0);
    assert.match(plan.stderr, /Published payload and Debian lock differ/);
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
});

// Docker Hub's stored credentials are gone: every job that pushes or attaches signs
// in with the OIDC connection, which issues a token only to the release environment.
test('the release workflows sign in to Docker Hub with OIDC and pass no stored Docker credential', () => {
  const workflow = (name) => fs.readFileSync(new URL(`../../../workflows/${name}`, import.meta.url), 'utf8');
  const finalize = workflow('release-finalize.yml');
  const attachJob = finalize.split('\n  attach:\n')[1].split('\n  finalize:\n')[0];
  assert.match(attachJob, /\n {4}environment: release\n/);
  assert.match(attachJob, /\n {4}permissions:\n(?: {6}[a-z-]+: [a-z]+\n)* {6}id-token: write\n/);
  assert.match(attachJob, /CONNECTION_ID: \$\{\{ vars\.DOCKERHUB_OIDC_CONNECTIONID \}\}/);
  assert.match(attachJob, /uses: docker\/login-action@8aa5831fb8d48d8f76594c7ddde61ae58019f550 # v4\.8\.0\n {8}with:\n {10}username: dashpay\n {8}env:\n {10}DOCKERHUB_OIDC_CONNECTIONID: \$\{\{ vars\.DOCKERHUB_OIDC_CONNECTIONID \}\}\n/);
  const finalizeJob = finalize.split('\n  finalize:\n')[1];
  assert.doesNotMatch(finalizeJob, /docker\/login-action/, 'the finalize job only reads Docker Hub');
  for (const name of ['release.yml', 'release-docker-image.yml', 'release-finalize.yml']) {
    assert.doesNotMatch(workflow(name), /DOCKERHUB_(?!OIDC_CONNECTIONID)[A-Z_]*/, `${name} names a stored Docker Hub secret`);
  }
});

test('release metadata checks all protocol declarations and exact attended versions', () => {
  const files = {
    'mod.rs': 'pub const LATEST_VERSION: ProtocolVersion = PROTOCOL_VERSION_17;',
    'protocol_version.rs': 'pub const PLATFORM_VERSIONS: &[PlatformVersion] = &[PLATFORM_V16, PLATFORM_V17,];',
    'v17.rs': 'pub const PROTOCOL_VERSION_17: ProtocolVersion = 17;\npub const PLATFORM_V17: PlatformVersion = PlatformVersion {\n    protocol_version: PROTOCOL_VERSION_17,\n};',
  };
  const read = (name) => files[path.basename(name)];
  assert.equal(protocolVersion(read), 17);
  for (const source of ['VERSION_17;', 'V17,', '= 17;', 'VERSION_17,']) {
    assert.throws(() => protocolVersion((name) => read(name)?.replace(source, source.replace('17', '18'))));
  }
  assert.equal(releaseMetadata('5.3.0', 17, ['5.2', '5.3.1']).toString(), '{"version":"5.3.0","protocolVersion":17}\n');
  for (const entry of ['5.3', '5.3.0']) {
    assert.equal(releaseMetadata('5.3.0', 17, [entry]).toString(), '{"version":"5.3.0","protocolVersion":17,"unattended":false}\n');
  }
});

test('a restored image bundle regenerates the exact signed metadata', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'release-metadata-'));
  const metadata = releaseMetadata(version, 17, ['5.2']);
  const seed = { digest, evidence: [{ payload: 'AA==', signature: 'seed' }] };
  const services = {
    metadataAt: () => metadata,
    resolveReleaseSeed: async () => seed,
    expandSeed: () => ({ seed }),
    checkEntries: async () => {},
  };
  try {
    const file = path.join(dir, 'dashmate-release.json');
    const build = () => generate(version, dir, [digest, digest, digest], services);
    await build();
    const lock = JSON.parse(fs.readFileSync(path.join(dir, 'image-lock.json')));
    assert.equal(lock.protocolVersion, 17);
    assert.equal(lock.unattended, false);
    assert.deepEqual(fs.readFileSync(file), metadata);
    fs.unlinkSync(file);
    await build();
    assert.deepEqual(fs.readFileSync(file), metadata);
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
});
