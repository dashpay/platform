import assert from 'node:assert/strict';
import { createPublicKey, generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { firstParty, loadImageLock } from '../../../src/update/images/lock.js';
import { compileScopes, IMAGE_SCOPES } from '../../../src/update/images/scopes.js';
import { IMAGE_SIGNATURE_DIGEST, verifyImage } from '../../../src/update/images/verify.js';
import { registryClient, sha256 } from '../../../src/update/images/registry.js';

const repository = 'dashpay/drive';
const digest = `sha256:${'1'.repeat(64)}`;
const keys = [1, 2, 3].map(() => generateKeyPairSync('ec', { namedCurve: 'secp384r1' }));
const scope = {
  ...IMAGE_SCOPES[0],
  signers: keys.map(({ publicKey }, i) => ({
    id: `signer${i}`, keys: [{ pem: publicKey.export({ type: 'spki', format: 'pem' }) }],
  })),
};
const scopes = compileScopes([scope, IMAGE_SCOPES[1]]);
const twoSignerScopes = compileScopes([{ ...scope, threshold: 2 }, IMAGE_SCOPES[1]]);
function statement(ref = repository, hash = digest, optional = { version: '1.2.3' }) {
  return JSON.stringify({
    critical: {
      identity: { 'docker-reference': ref },
      image: { 'docker-manifest-digest': hash },
      type: 'cosign container image signature',
    },
    optional,
  });
}
function pair(raw, index, options = {}) {
  const payload = Buffer.from(raw);
  const { digest: algorithm = 'sha384', dsaEncoding = 'der', mangle = (der) => der } = options;
  const der = sign(algorithm, payload, { key: keys[index].privateKey, dsaEncoding });
  return { payload, signature: mangle(der).toString('base64') };
}
const check = (pairs, activeScopes = scopes) => verifyImage(repository, digest, [pairs], activeScopes);
const scopeWith = (publicKey) => ({
  ...scope,
  threshold: 1,
  signers: [{ id: 'other', keys: [{ pem: publicKey.export({ type: 'spki', format: 'pem' }) }] }],
});

/**
 * The SubjectPublicKeyInfo of a P-384 key with its point in compressed form: Node
 * reads it as secp384r1 too, so only the encoding tells it from the canonical one.
 */
function compressedP384(publicKey) {
  const spki = publicKey.export({ format: 'der', type: 'spki' });
  const point = spki.subarray(spki.length - 97);
  const compressed = Buffer.concat([Buffer.from([2 + (point[96] % 2)]), point.subarray(1, 49)]);
  const der = Buffer.concat([Buffer.from('3046301006072a8648ce3d020106052b81040022033200', 'hex'), compressed]);
  return createPublicKey({ key: der, format: 'der', type: 'spki' });
}

/**
 * The SubjectPublicKeyInfo of a P-384 key with its point in hybrid form (0x06 or
 * 0x07 and both coordinates): as long as the canonical encoding, other bytes.
 */
function hybridP384(publicKey) {
  const der = Buffer.from(publicKey.export({ format: 'der', type: 'spki' }));
  der[23] = 6 + (der[119] % 2);
  return createPublicKey({ key: der, format: 'der', type: 'spki' });
}

// Everything of an explicit-parameter P-384 SubjectPublicKeyInfo before the point:
// the curve's prime, coefficients, generator and order in place of its name.
const EXPLICIT_P384_PREFIX = Buffer.from('308201cc3082016406072a8648ce3d020130820157020101303c06072a8648ce3d0101023100'
  + 'fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff307b0430'
  + 'fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000fffffffc0430'
  + 'b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef031500'
  + 'a335926aa319a27a1d00896a6773a4827acdac73046104aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e0'
  + '82542a385502f25dbf55296c3a545e3872760ab73617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8'
  + 'c00a60b1ce1d7e819d7a431d7c90ea0e5f023100ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372d'
  + 'df581a0db248b0a77aecec196accc52973020101036200', 'hex');

/** The same P-384 key with its curve given by explicit parameters. */
function explicitP384(publicKey) {
  const point = publicKey.export({ format: 'der', type: 'spki' }).subarray(23);
  return createPublicKey({ key: Buffer.concat([EXPLICIT_P384_PREFIX, point]), format: 'der', type: 'spki' });
}

describe('image signatures', () => {
  for (const [name, raw] of [
    ['missing version', statement(repository, digest, null)],
    ['invalid version grammar', statement(repository, digest, { version: '01.2.3' })],
    ['array version', statement(repository, digest, { version: ['1.2.3'] })],
    ['ten-digit component', statement(repository, digest, { version: '1000000000.0.1' })],
    ['escaped duplicate key', statement().replace('"version":', '"ve\\u0072sion":0,"version":')],
    ['uppercase host', statement(`Docker.io/${repository}`)],
    ['non-ASCII host', statement(`döcker.io/${repository}`)],
    ['tagged reference', statement(`${repository}:1.2.3`)],
    ['wrong repository', statement('dashpay/rs-dapi')],
    ['wrong scope', statement('dashpay/dashd')],
    ['wrong digest', statement(repository, `sha256:${'2'.repeat(64)}`)],
    ['oversized payload', statement().padEnd(8193)],
  ]) {
    it(`should reject ${name}`, () => {
      const result = check([pair(raw, 0), pair(raw, 1)]);
      assert.equal(result.candidates.length, 0);
      assert.equal(result.errors.length, 1);
    });
  }
  it('should accept a single enrolled Platform signer', () => {
    assert.deepEqual(check([pair(statement(), 0)]).candidates[0].signers, ['signer0']);
  });
  it('should accept distinct signers of identical bytes', () => {
    assert.deepEqual(check([pair(statement(), 0), pair(statement(), 1)]).candidates[0].signers, ['signer0', 'signer1']);
  });
  it('should count repeated layers from one signer once against a threshold of two', () => {
    assert.equal(check(Array(9).fill(pair(statement(), 0)), twoSignerScopes).candidates.length, 0);
  });
  it('should refuse a whole oversized source', () => {
    const result = check([...Array(32).fill(pair(statement(), 0)), pair(statement(), 1)]);
    assert.equal(result.candidates.length, 0);
    assert.equal(result.errors.length, 1);
  });
  it('should reject noncanonical base64', () => {
    const signed = pair(statement(), 1);
    signed.signature += ' ';
    const result = check([signed, pair(statement(), 0)]);
    assert.equal(result.candidates.length, 0);
    assert.equal(result.errors.length, 1);
  });
  it('should keep votes for one-byte-different payloads separate', () => {
    assert.equal(check([pair(statement(), 0), pair(`${statement()} `, 1)], twoSignerScopes).candidates.length, 0);
  });
  it('should never parse a payload below threshold', () => {
    assert.deepEqual(check([pair('{', 0)], twoSignerScopes), { candidates: [], errors: [] });
  });
  it('should reject a key from another scope', () => {
    assert.equal(verifyImage('dashpay/dashd', digest, [[pair(statement('dashpay/dashd'), 0)]], scopes).candidates.length, 0);
    assert.throws(() => compileScopes([scope, { ...IMAGE_SCOPES[1], signers: scope.signers }]), /Duplicate image key/);
  });
  // The same crypto.verify call would verify with any of these keys, so each is
  // refused when the scopes load rather than when a signature arrives.
  for (const [name, publicKey] of [
    ['an RSA key', generateKeyPairSync('rsa', { modulusLength: 2048 }).publicKey],
    ['a P-256 key', generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).publicKey],
    ['a P-384 key in compressed form', compressedP384(keys[0].publicKey)],
    ['a P-384 key in hybrid form', hybridP384(keys[0].publicKey)],
    ['a P-384 key with explicit curve parameters', explicitP384(keys[0].publicKey)],
  ]) {
    it(`should reject ${name} at load`, () => {
      if (name.includes('P-384')) {
        // Node reads each of these as secp384r1, so only the encoding check can refuse it.
        assert.equal(publicKey.asymmetricKeyDetails.namedCurve, 'secp384r1');
      }
      assert.throws(() => compileScopes([scopeWith(publicKey)]), /Expected an uncompressed ECDSA P-384 public key/);
    });
  }
  it('should accept the canonical form of a key whose compressed form it refuses', () => {
    assert.equal(compileScopes([scopeWith(keys[0].publicKey)]).get(repository).trusted.length, 1);
  });
  it('should sign and verify image payloads with SHA-384', () => {
    assert.equal(IMAGE_SIGNATURE_DIGEST, 'sha384');
  });
  // Each refused encoding is OpenSSL's verdict inside crypto.verify, so a Node or
  // OpenSSL that loosens it breaks this test, not the threshold.
  for (const [name, options] of [
    ['a signature made over SHA-256', { digest: 'sha256' }],
    ['a DER signature with a long-form length', {
      mangle: (der) => Buffer.concat([Buffer.from([0x30, 0x81, der[1]]), der.subarray(2)]),
    }],
    ['a DER signature with a trailing byte', { mangle: (der) => Buffer.concat([der, Buffer.from([0])]) }],
    ['a raw r||s signature', { dsaEncoding: 'ieee-p1363' }],
  ]) {
    it(`should count no signer for ${name}`, () => {
      assert.deepEqual(check([pair(statement(), 1, options)]), { candidates: [], errors: [] });
    });
  }
  // Core signed these in 2024 and 2025 with a P-256 key that is no longer pinned.
  const directory = new URL('../../fixtures/images/', import.meta.url);
  for (const file of fs.readdirSync(directory)) {
    it(`should not authenticate retired P-256 Core signature ${file.slice(0, 8)}`, () => {
      const hash = `sha256:${file.slice(0, 64)}`;
      const payload = Buffer.from(statement('index.docker.io/dashpay/dashd', hash, null));
      const signature = fs.readFileSync(new URL(file, directory), 'utf8').trimEnd();
      const result = verifyImage('dashpay/dashd', hash, [[{ payload, signature }]]);
      assert.deepEqual(result, { candidates: [], errors: [] });
    });
  }
  const live = new URL('../../fixtures/image-seed/', import.meta.url);
  const liveDigest = 'sha256:89d7f16dc4f8b17ddf6b25b695d28adc15d51a8c95f30c670f1e0ffefd412e65';
  it('should authenticate the live Core 24.0.6 signature under the pinned key', () => {
    const payload = fs.readFileSync(new URL(`${liveDigest.slice(7)}.payload`, live));
    const signature = fs.readFileSync(new URL(`${liveDigest.slice(7)}.cosig`, live), 'utf8');
    const { candidates, errors } = verifyImage('dashpay/dashd', liveDigest, [[{ payload, signature }]]);
    assert.deepEqual(errors, []);
    assert.deepEqual(candidates.map(({ version, signers }) => ({ version, signers })), [
      { version: '24.0.6', signers: ['pasta'] },
    ]);
  });
  it('should load the live Core 24.0.6 signature as the seed of a Debian package', () => {
    const packageDir = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-seed-'));
    try {
      const images = { core: { minimum: '24.0.6' } };
      for (const [name, repo] of Object.entries(firstParty)) { images[name] = { ref: `${repo}:5.2.0`, digest }; }
      fs.writeFileSync(path.join(packageDir, 'image-lock.json'), JSON.stringify({ version: 1, flavor: 'deb', images }));
      const folder = path.join(packageDir, 'image-signatures/dashpay/dashd');
      fs.mkdirSync(folder, { recursive: true });
      for (const ext of ['payload', 'cosig']) {
        fs.copyFileSync(new URL(`${liveDigest.slice(7)}.${ext}`, live), path.join(folder, `${liveDigest.slice(7)}.${ext}`));
      }
      const { seed } = loadImageLock(pathToFileURL(`${packageDir}/`));
      assert.deepEqual([seed.digest, seed.version, seed.signers], [liveDigest, '24.0.6', ['pasta']]);
    } finally {
      fs.rmSync(packageDir, { recursive: true, force: true });
    }
  });
  const signed = pair(statement(), 0);
  const layer = {
    digest: sha256(signed.payload),
size: signed.payload.length,
    mediaType: 'application/vnd.dev.cosign.simplesigning.v1+json',
    annotations: { 'dev.cosignproject.cosign/signature': signed.signature },
  };
  const r2 = 'docker-images-prod.6aa30f8b08e16409b46e0173d6de2f56.r2.cloudflarestorage.com';
  const redirecting = (location, secondHop = false) => async (target, options) => {
    const url = new URL(target);
    assert.equal(options.redirect, 'manual');
    if (url.hostname === 'auth.docker.io') { return Response.json({ token: 'token' }); }
    if (url.hostname === 'registry-1.docker.io') {
      assert.equal(options.headers.Authorization, 'Bearer token');
      return url.pathname.includes('/manifests/') ? Response.json({ layers: [layer] })
        : new Response(null, { status: 307, headers: { location } });
    }
    assert.equal(url.href, location);
    assert.equal(options.headers, undefined);
    return secondHop ? Response.redirect(`https://${url.hostname}/again`, 307) : new Response(signed.payload);
  };
  for (const host of ['production.cloudfront.docker.com', 'production.cloudflare.docker.com', r2]) {
    it(`should accept one blob redirect to ${host} without auth`, async () => {
      const client = await registryClient(repository, redirecting(`https://${host}/object?X-Amz-Signature=secret`));
      assert.deepEqual(await client.signatures(digest), [signed]);
    });
  }
  it('should reject a second redirect', async () => {
    const client = await registryClient(repository, redirecting('https://cloud.docker.com/object', true));
    await assert.rejects(client.signatures(digest), /HTTP 307/);
  });
  for (const [name, location, rejected] of [
    ['a foreign blob host', 'https://docker.com.example.org/object', 'docker.com.example.org'],
    ['another R2 account', 'https://docker-images-prod.00000000000000000000000000000000.r2.cloudflarestorage.com/object',
      'docker-images-prod.00000000000000000000000000000000.r2.cloudflarestorage.com'],
    ['a name under the R2 blob host', `https://evil.${r2}/object`, `evil.${r2}`],
    ['a name ending in the R2 blob host', `https://evil-${r2}/object`, `evil-${r2}`],
    ['a private address', 'https://127.0.0.1/object', '127.0.0.1'],
    ['a plaintext redirect', `http://${r2}/object`, r2],
    ['a redirect to another port', `https://${r2}:8443/object`, `${r2}:8443`],
    ['a redirect carrying credentials', `https://user:password@${r2}/object`, r2],
  ]) {
    it(`should reject ${name} and name only its host`, async () => {
      const client = await registryClient(repository, redirecting(`${location}?X-Amz-Signature=secret`));
      await assert.rejects(client.signatures(digest), { message: `Invalid registry blob redirect to ${rejected}` });
    });
  }
});
