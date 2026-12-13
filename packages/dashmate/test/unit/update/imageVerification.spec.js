import assert from 'node:assert/strict';
import { generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import { compileScopes, IMAGE_SCOPES } from '../../../src/update/images/scopes.js';
import { verifyImage } from '../../../src/update/images/verify.js';
import { registryClient, sha256 } from '../../../src/update/images/registry.js';

const repository = 'dashpay/drive';
const digest = `sha256:${'1'.repeat(64)}`;
const keys = [1, 2, 3].map(() => generateKeyPairSync('ec', { namedCurve: 'prime256v1' }));
const scope = {
  ...IMAGE_SCOPES[0],
  signers: keys.map(({ publicKey }, i) => ({
    id: `signer${i}`, keys: [{ pem: publicKey.export({ type: 'spki', format: 'pem' }) }],
  })),
};
const scopes = compileScopes([scope, IMAGE_SCOPES[1]]);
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
function pair(raw, index) {
  const payload = Buffer.from(raw);
  return { payload, signature: sign('sha256', payload, keys[index].privateKey).toString('base64') };
}
const check = (pairs) => verifyImage(repository, digest, [pairs], scopes);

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
  it('should accept distinct signers of identical bytes', () => {
    assert.deepEqual(check([pair(statement(), 0), pair(statement(), 1)]).candidates[0].signers, ['signer0', 'signer1']);
  });
  it('should ignore nine layers from one signer', () => {
    assert.equal(check(Array(9).fill(pair(statement(), 0))).candidates.length, 0);
  });
  it('should refuse a whole oversized source', () => {
    assert.equal(check([...Array(32).fill(pair(statement(), 0)), pair(statement(), 1)]).errors.length, 1);
  });
  it('should reject noncanonical base64', () => {
    const signed = pair(statement(), 1);
    signed.signature += ' ';
    assert.equal(check([signed, pair(statement(), 0)]).errors.length, 1);
  });
  it('should keep votes for one-byte-different payloads separate', () => {
    assert.equal(check([pair(statement(), 0), pair(`${statement()} `, 1)]).candidates.length, 0);
  });
  it('should never parse a payload signed by only one Platform signer', () => {
    assert.deepEqual(check([pair('{', 0)]), { candidates: [], errors: [] });
  });
  it('should reject a key from another scope', () => {
    assert.equal(verifyImage('dashpay/dashd', digest, [[pair(statement('dashpay/dashd'), 0)]], scopes).candidates.length, 0);
    assert.throws(() => compileScopes([scope, { ...IMAGE_SCOPES[1], signers: scope.signers }]), /Duplicate image key/);
  });
  it('should reject an RSA key at load', () => {
    const { publicKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
    assert.throws(() => compileScopes([{ ...scope,
threshold: 1,
signers: [{
      id: 'rsa', keys: [{ pem: publicKey.export({ type: 'spki', format: 'pem' }) }],
    }] }]), /P-256/);
  });
  const directory = new URL('../../fixtures/images/', import.meta.url);
  for (const file of fs.readdirSync(directory)) {
    it(`should authenticate historical Core signature ${file.slice(0, 8)} and reject its absent version`, () => {
      const hash = `sha256:${file.slice(0, 64)}`;
      const payload = Buffer.from(statement('index.docker.io/dashpay/dashd', hash, null));
      const signature = fs.readFileSync(new URL(file, directory), 'utf8').trimEnd();
      const result = verifyImage('dashpay/dashd', hash, [[{ payload, signature }]]);
      assert.deepEqual(result, { candidates: [], errors: ['Invalid signed image version'] });
    });
  }
  const signed = pair(statement(), 0);
  const layer = {
    digest: sha256(signed.payload),
size: signed.payload.length,
    mediaType: 'application/vnd.dev.cosign.simplesigning.v1+json',
    annotations: { 'dev.cosignproject.cosign/signature': signed.signature },
  };
  for (const [name, host, secondHop] of [
    ['accept one CDN redirect without auth', 'production.cloudfront.docker.com', false],
    ['reject a foreign blob host', 'docker.com.example.org', false],
    ['reject a second redirect', 'cloud.docker.com', true],
  ]) {
    it(`should ${name}`, async () => {
      const request = async (target, options) => {
        const url = new URL(target);
        assert.equal(options.redirect, 'manual');
        if (url.hostname === 'auth.docker.io') { return Response.json({ token: 'token' }); }
        if (url.hostname === 'registry-1.docker.io') {
          assert.equal(options.headers.Authorization, 'Bearer token');
          return url.pathname.includes('/manifests/') ? Response.json({ layers: [layer] })
            : Response.redirect(`https://${host}/object`, 307);
        }
        assert.ok(url.hostname.endsWith('.docker.com'));
        assert.equal(options.headers, undefined);
        return secondHop ? Response.redirect(`https://${host}/again`, 307) : new Response(signed.payload);
      };
      const client = await registryClient(repository, request);
      if (name.startsWith('accept')) { assert.deepEqual(await client.signatures(digest), [signed]); } else {
        await assert.rejects(client.signatures(digest), /redirect|307/);
      }
    });
  }
});
