import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { generateKeyPairSync, sign } from 'node:crypto';
import { compareVersion, checkEntries, payloadFor, predecessor, resolveReleaseSeed, seedTrack, selectSeed, verifyPredecessorSeed } from '../../../scripts/release/image_lock.mjs';
import { images, reconcile } from '../../../scripts/release/image_approvals.mjs';

const repository = 'dashpay/drive';
const digest = `sha256:${'1'.repeat(64)}`;
const version = '5.2.5';
const payload = payloadFor(repository, digest, version);
const pairs = ['first', 'second'].map((id) => ({ id, ...generateKeyPairSync('ec', { namedCurve: 'prime256v1' }) }));
const scopes = new Map([[repository, { threshold: 2, trusted: pairs.map(({ id, publicKey: key }) => ({ id, key })) }]]);
const approvals = pairs.map(({ id: signer, privateKey }) => ({
  signer, payload, signature: sign('sha256', payload, privateKey).toString('base64'),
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
  const workflow = fs.readFileSync(new URL('../../workflows/release-finalize.yml', import.meta.url), 'utf8');
  const attachJob = workflow.split('\n  attach:\n')[1].split('\n  finalize:\n')[0];
  assert.match(attachJob, /concurrency:\n +group: dashmate-cosign-\$\{\{ matrix\.repository \}\}-\$\{\{ matrix\.digest \}\}\n +cancel-in-progress: false/);
  const third = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const trusted = [...scopes.get(repository).trusted, { id: 'third', key: third.publicKey }];
  const approval = { signer: 'third', payload, signature: sign('sha256', payload, third.privateKey).toString('base64') };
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
  const pair = { payload: raw, signature: sign('sha256', raw, pairs[0].privateKey).toString('base64') };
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
