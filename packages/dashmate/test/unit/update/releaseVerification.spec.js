import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { generateKeyPairSync, sign, verify } from 'node:crypto';
import { createRequire } from 'node:module';
import { detachedPacket, validStatus, verifyOpenPgp } from '../../../src/update/release/openpgp.js';
import { parseManifest } from '../../../src/update/release/manifest.js';
import { checkKnownAnswer, importSlhKey, RELEASE_CONTEXT, verifySlh } from '../../../src/update/release/slhDsa.js';
import verifyRelease from '../../../src/update/release/verifyRelease.js';
import { validateSigners } from '../../../src/update/release/policy.js';
import { samePinnedImage } from '../../../src/update/pinnedImage.js';
import { inspectRunningVersion } from '../../../src/update/autoUpdatePhases.js';
import { probeUpdatedNode } from '../../../src/update/restartUpdatedNode.js';
import { probeHelperRestarted, readHelperImageVersion } from '../../../src/update/probeActivationState.js';

const vector = createRequire(import.meta.url)('../../../src/update/release/knownAnswer.json');

const signer = { id: 'alice', openpgp: ['A'.repeat(40)], slhDsaSha2128s: [vector.publicKey] };
const manifest = Buffer.from(`${'a'.repeat(64)}  dashmate_5.2.1-1_arm64.deb\n`);
const status = `[GNUPG:] NEWSIG\n[GNUPG:] GOODSIG key\n[GNUPG:] VALIDSIG sub date time 0 4 0 1 8 00 ${signer.openpgp[0]}\n`;
const armor = (packet) => `-----BEGIN PGP SIGNATURE-----\n\n${Buffer.from(packet).toString('base64')}\n-----END PGP SIGNATURE-----\n`;

describe('release verification', () => {
  for (const [name, invalid] of [
    ['expired key', `${status}[GNUPG:] EXPKEYSIG key`],
    ['revoked key', `${status}[GNUPG:] REVKEYSIG key`],
    ['wrong primary', status.replace(signer.openpgp[0], 'F'.repeat(40))],
    ['SHA-1', status.replace('1 8 00', '1 2 00')],
    ['class 01', status.replace('8 00', '8 01')],
  ]) {
    it(`should reject ${name}`, () => assert.equal(validStatus(invalid, signer), false));
  }
  it('should refuse the same pinned key under different signer ids', () => {
    assert.throws(() => validateSigners([signer, { ...signer, id: 'bob' }]), /Duplicate release key/);
  });
  it('should accept a single valid gpgv status', () => assert.ok(validStatus(status, signer)));
  const packet = [0xc2, 1, 4];
  for (const [name, invalid] of [
    ['clearsigned input', `-----BEGIN PGP SIGNED MESSAGE-----\n${armor(packet)}`],
    ['inline-signed input', armor([0xcb, 1, 1, ...packet])],
    ['two armor blocks', armor(packet).repeat(2)],
    ['two signature packets', armor([...packet, ...packet])],
  ]) {
    it(`should reject ${name}`, () => assert.throws(() => detachedPacket(Buffer.from(invalid))));
  }
  it('should reject an oversized manifest', () => assert.throws(() => parseManifest(Buffer.alloc(16385))));
  it('should reject an entry for another version', () => assert.equal(parseManifest(manifest).has('dashmate_5.3.0-1_arm64.deb'), false));
  it('should require the correct architecture', () => assert.equal(parseManifest(manifest).has('dashmate_5.2.1-1_amd64.deb'), false));
  it('should verify a known signature and reject wrong context, absent context and corruption', checkKnownAnswer);
  it('should throw on a string context', () => assert.throws(() => verify(null, manifest, {
    key: importSlhKey(vector.publicKey), context: 'dashmate-release-sha256sums-v1',
  }, Buffer.from(vector.signature, 'base64')), { code: 'ERR_INVALID_ARG_TYPE' }));
  it('should reject a truncated SLH-DSA signature', () => assert.equal(verifySlh(
    signer,
    Buffer.from(`dashmate-sig-v1 slh-dsa-sha2-128s ${vector.publicKey} AQ==\n`),
    manifest,
  ), false));
  for (const [name, ids, sufficient] of [
    ['no valid signers', [], false],
    ['one valid hybrid signer', ['alice'], true],
    ['two signatures from one signer counted once', ['alice', 'alice'], true],
    ['two distinct hybrid signers', ['alice', 'bob'], true],
  ]) {
    it(`should ${sufficient ? 'accept' : 'reject'} ${name}`, () => {
      const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'release-test-'));
      try {
        const signatures = new Map();
        const signers = [...new Set(ids)].map((id, index) => {
          const { privateKey, publicKey } = generateKeyPairSync('slh-dsa-sha2-128s');
          const hex = publicKey.export({ format: 'der', type: 'spki' }).subarray(18).toString('hex');
          for (const ignored of ids.filter((value) => value === id)) {
            const signature = sign(null, manifest, { key: privateKey, context: RELEASE_CONTEXT });
            signatures.set(ignored, {
              asc: Buffer.from('sig'),
              slhdsa: Buffer.from(
                `dashmate-sig-v1 slh-dsa-sha2-128s ${hex} ${signature.toString('base64')}\n`,
              ),
            });
          }
          return { id, openpgp: [String(index).repeat(40)], slhDsaSha2128s: [hex] };
        });
        const run = () => verifyRelease(manifest, signatures, { directory, signers, openpgp: () => true });
        if (sufficient) { assert.deepEqual(run().approved, [...new Set(ids)]); }
        else { assert.throws(run, /Insufficient/); }
      } finally {
        fs.rmSync(directory, { recursive: true });
      }
    });
  }
  for (const scheme of ['openpgp', 'slhDsa']) {
    it(`should propagate ${scheme} verifier environment failures`, () => {
      const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'release-test-'));
      try {
        const fail = () => { throw new Error(scheme === 'openpgp' ? 'Unsafe release keyring path' : 'SLH-DSA known-answer test failed'); };
        const pair = { asc: Buffer.from('signature'), slhdsa: Buffer.from('signature') };
        assert.throws(() => verifyRelease(manifest, new Map([[signer.id, pair]]), {
          directory, signers: [signer], openpgp: () => true, [scheme]: fail,
        }), (error) => error.verifierUnavailable && /keyring path|known-answer/.test(error.message));
      } finally {
        fs.rmSync(directory, { recursive: true });
      }
    });
  }
  it('should name the gpgv package when the system verifier is missing', () => {
    assert.throws(() => verifyOpenPgp(signer, Buffer.from(armor(packet)), {
      gpgv: '/missing-gpgv-test', directory: os.tmpdir(), keyringDir: os.tmpdir(),
    }), /Install the gpgv package/);
  });
  it('should reject a signer with only one of two schemes', () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'release-test-'));
    try {
      assert.throws(() => verifyRelease(manifest, new Map([[signer.id, { asc: Buffer.from('sig') }]]), {
        directory, signers: [signer], openpgp: () => true,
      }), /Insufficient/);
    } finally {
      fs.rmSync(directory, { recursive: true });
    }
  });
  it('should read the version before a digest and compare normalized pinned repositories', () => {
    const digest = `sha256:${'a'.repeat(64)}`;
    const tagged = `docker.io/dashpay/dashmate-helper:5.2.1@${digest}`;
    assert.equal(readHelperImageVersion(tagged), '5.2.1');
    assert.ok(samePinnedImage(tagged, `dashpay/dashmate-helper@${digest}`));
    assert.ok(!samePinnedImage(tagged, `other/helper@${digest}`));
  });
  it('should recognize tagged digest references during planning, activation and restart probes', async () => {
    const digest = `sha256:${'b'.repeat(64)}`;
    const reference = `docker.io/dashpay/dashmate-helper:5.2.1@${digest}`;
    const expected = `dashpay/dashmate-helper@${digest}`;
    const running = ['core', 'dashmate_helper'].map((service) => ({
      Service: service, State: 'running', Image: reference, Labels: { 'com.docker.compose.service': service },
    }));
    const compose = {
      getContainersList: async () => running,
      getServiceReplicas: async () => ({ core: 1, dashmate_helper: 1 }),
    };
    const config = { get: () => 'testnet', getName: () => 'testnet' };
    assert.equal((await inspectRunningVersion(running)).version, '5.2.1');
    const activation = await probeHelperRestarted(config, { dockerCompose: compose, expectedHelperImage: expected });
    assert.equal(activation.runningImage, reference);
    assert.equal((await probeUpdatedNode(config, {}, compose, [], expected)).state, 'up-to-date');
  });
});
