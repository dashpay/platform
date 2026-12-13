import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { generateKeyPairSync, sign } from 'node:crypto';
import { DASHMATE_VERSION } from '../../../src/constants.js';
import { compileScopes } from '../../../src/update/images/scopes.js';
import { resolveServiceImages } from '../../../src/update/images/resolve.js';
import { loadImageLock, firstParty } from '../../../src/update/images/lock.js';
import { commitImageState, readImageState } from '../../../src/update/images/state.js';
import { verifyImage } from '../../../src/update/images/verify.js';

const repository = 'dashpay/dashd';
const hash = (n) => `sha256:${String(n).repeat(64)}`;
const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
const scope = {
  publisher: 'dashpay/dash',
  repositories: [repository],
  threshold: 1,
  signers: [{ id: 'core', keys: [{ pem: publicKey.export({ format: 'pem', type: 'spki' }) }] }],
};
const scopes = compileScopes([scope]);
function signed(version, digest) {
  const payload = Buffer.from(JSON.stringify({
    critical: {
      type: 'cosign container image signature',
      identity: { 'docker-reference': repository },
      image: { 'docker-manifest-digest': digest },
    },
    optional: { version },
  }));
  const signature = sign('sha256', payload, privateKey).toString('base64');
  return verifyImage(repository, digest, [[{ payload, signature }]], scopes).candidates[0];
}

describe('service image resolution', () => {
  let directory;
  let state;
  let imagePackage;
  const seed = signed('24.0.6', hash(1));
  const newer = signed('24.0.7', hash(2));
  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-images-'));
    const images = { core: { minimum: '24.0.6' } };
    for (const [name, repo] of Object.entries(firstParty)) { images[name] = { ref: `${repo}:5.2.0`, digest: hash(5) }; }
    fs.writeFileSync(path.join(directory, 'image-lock.json'), JSON.stringify({ version: 1, flavor: 'deb', images }));
    const folder = path.join(directory, 'image-signatures/dashpay/dashd');
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(path.join(folder, `${hash(1).slice(7)}.payload`), Buffer.from(seed.evidence[0].payload, 'base64'));
    fs.writeFileSync(path.join(folder, `${hash(1).slice(7)}.cosig`), seed.evidence[0].signature);
    imagePackage = loadImageLock(pathToFileURL(`${directory}/`), scopes);
    state = readImageState(path.join(directory, 'pins'), scopes);
  });
  afterEach(() => fs.rmSync(directory, { recursive: true, force: true }));
  async function resolve(ref, discover, network, allowed = false) {
    const options = { core: { docker: { image: ref, allowUnverified: allowed } } };
    const config = { get: () => 'mainnet', getOptions: () => options, getStoredOptions: () => options };
    return (await resolveServiceImages(config, {
      services: [{ name: 'core', image: ref }], discover, state, scopes, imagePackage, network,
    })).core;
  }
  const track = `${repository}:24`;
  it('should start from the packaged Core seed and apply offline without checking signatures', async () => {
    let calls = 0;
    const network = async () => { calls += 1; return { available: true, candidates: [newer] }; };
    for (const mode of ['start', 'apply']) {
      assert.equal((await resolve(track, mode, network)).digest, seed.digest);
    }
    assert.equal(calls, 0);
    const selected = await resolve(track, 'update', network);
    assert.deepEqual(state.floors, {});
    commitImageState(path.join(directory, 'pins'), state, { core: selected });
    assert.equal(state.floors[`${repository}:final`], newer.version);
    assert.equal((await resolve(track, 'apply', network)).digest, newer.digest);
    assert.equal(calls, 1);
  });
  it('should keep a verified image when signatures disappear or the registry goes offline', async () => {
    state.pins.core = { ...newer, authority: 'signature' };
    for (const available of [true, false]) {
      const selected = await resolve(track, 'update', async () => ({ available, candidates: [] }), true);
      assert.equal(selected.digest, newer.digest);
    }
  });
  it('should refuse a signed rollback and a release candidate on a final track even with the flag', async () => {
    state.floors[`${repository}:final`] = newer.version;
    for (const candidate of [seed, signed('24.0.8-rc.1', hash(3))]) {
      await assert.rejects(resolve(track, 'update', async () => ({ candidates: [candidate] }), true), /track, minimum or floor/);
    }
  });
  it('should refuse an unsigned Core tag below minimum and distinguish unsigned from unavailable', async () => {
    imagePackage.seed = null;
    const none = async () => ({ available: true, candidates: [] });
    await assert.rejects(resolve(`${repository}:23`, 'update', none, true), /below the Core minimum/);
    await assert.rejects(resolve(track, 'update', async () => ({ available: false, candidates: [] }), true));
    await assert.rejects(resolve(track, 'update', none));
    assert.equal((await resolve(track, 'update', none, true)).authority, 'unverified');
  });
  it('should accept authenticated publisher bytes when the registry signs malformed data or is offline', async function it() {
    imagePackage.seed = null;
    const pair = newer.evidence[0];
    const payload = Buffer.from(pair.payload, 'base64');
    const get = this.sinon.stub(globalThis, 'fetch');
    for (const broken of ['malformed', 'offline']) {
      get.callsFake(async (url) => {
        const { hostname, pathname } = new URL(url);
        if (hostname === 'auth.docker.io') {
          if (broken === 'offline') { throw new Error('Registry offline'); }
          return Response.json({ token: 'fixture' });
        }
        if (hostname === 'raw.githubusercontent.com') {
          return new Response(pathname.endsWith('.payload') ? payload : pair.signature);
        }
        return new Response('Invalid signature manifest', { status: 200 });
      });
      const selected = await resolve(`${repository}@${newer.digest}`, 'update');
      assert.equal(selected.digest, newer.digest);
      assert.equal(selected.authority, 'signature');
    }
  });

  it('should keep a threshold-met candidate when the other source returns invalid signature encoding', async () => {
    imagePackage.seed = null;
    const selected = await resolve(track, 'update', async () => ({
      available: false, refused: true, candidates: [newer], configuredDigest: newer.digest,
    }));
    assert.equal(selected.digest, newer.digest);
  });

  it('should reject numeric custom Core tags below the minimum despite allowUnverified', async () => {
    for (const tag of ['23-devpr1', '24.0.5-debug']) {
      await assert.rejects(resolve(`${repository}:${tag}`, 'update', async () => ({ available: true, candidates: [] }), true), /minimum/);
    }
  });

  it('should retain the held image and explain a floating tag rollback', async () => {
    state.pins.core = { ...newer, authority: 'signature' };
    state.floors[`${repository}:final`] = newer.version;
    const result = await resolve(track, 'update', async () => ({ available: true, candidates: [seed], configuredDigest: seed.digest }));
    assert.equal(result.digest, newer.digest);
    assert.match(result.note, /floor/);
  });

  it('should validate a manually prepared unsigned tag offline only while policy and config still match', async () => {
    const ref = `${repository}:24-debug`;
    const absent = async () => ({ available: true, candidates: [] });
    state.pins.core = await resolve(ref, 'update', absent, true);
    const blocked = async () => { throw new Error('unexpected lookup'); };
    assert.equal((await resolve(ref, 'prepared', blocked, true)).pullRef, ref);
    await assert.rejects(resolve(ref, 'prepared', blocked));
    await assert.rejects(resolve(`${repository}:24-other`, 'prepared', blocked, true));
  });

  it('should use the installed npm version when a derived image is explicitly allowed unsigned', async () => {
    const options = { platform: { drive: { abci: { docker: { image: null, allowUnverified: true } } } } };
    const config = { get: () => 'local', getOptions: () => options, getStoredOptions: () => options };
    const { drive_abci: pin } = await resolveServiceImages(config, {
      services: [{ name: 'drive_abci', image: 'dashpay/drive:5' }],
imagePackage: loadImageLock(),
      network: async () => ({ available: true, candidates: [] }),
    });
    assert.equal(pin.displayRef, `dashpay/drive:${DASHMATE_VERSION}`);
    assert.equal(pin.pullRef, pin.displayRef);
  });

  it('should preserve explicit digests when a package override names another digest', async () => {
    imagePackage.lock.images.core.override = { version: newer.version, digest: hash(3) };
    const network = async () => ({ available: true, candidates: [newer] });
    for (const name of [repository, `${repository}:24.0.7`]) {
      assert.equal((await resolve(`${name}@${newer.digest}`, 'update', network)).digest, newer.digest);
      assert.equal((await resolve(`${name}@${hash(3)}`, 'apply', network)).authority, 'override');
    }
    assert.equal((await resolve(track, 'apply', network)).authority, 'override');
  });
  it('should remove stale evidence and reset the scope floor after key removal', async () => {
    const pin = await resolve(track, 'update', async () => ({ available: true, candidates: [newer] }));
    const file = path.join(directory, 'pins');
    commitImageState(file, state, { core: pin });
    const changed = new Map([[repository, { trusted: [], threshold: 1 }]]);
    assert.deepEqual(readImageState(file, changed).pins, {});
    assert.deepEqual(readImageState(file, changed).floors, {});
  });
  it('should discover the exact installed Platform release on a cold npm start and reuse it offline', async () => {
    const repo = 'dashpay/drive';
    const second = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
    const trusted = compileScopes([{
      repositories: [repo],
      threshold: 2,
      signers: [...scope.signers, { id: 'second', keys: [{ pem: second.publicKey.export({ format: 'pem', type: 'spki' }) }] }],
    }]);
    const payload = Buffer.from(JSON.stringify({
      critical: {
        type: 'cosign container image signature',
identity: { 'docker-reference': repo },
        image: { 'docker-manifest-digest': hash(4) },
      },
      optional: { version: DASHMATE_VERSION },
    }));
    const pairs = [privateKey, second.privateKey].map((key) => ({ payload, signature: sign('sha256', payload, key).toString('base64') }));
    const { candidates } = verifyImage(repo, hash(4), [pairs], trusted);
    const options = { platform: { drive: { abci: { docker: { image: null } } } } };
    const config = { get: () => 'mainnet', getOptions: () => options, getStoredOptions: () => options };
    const args = {
      services: [{ name: 'drive_abci', image: `${repo}:5` }],
      imagePackage: loadImageLock(),
      scopes: trusted,
      state,
      network: async (r, reference) => {
        assert.equal(reference.tag, DASHMATE_VERSION);
        return { available: true, candidates };
      },
    };
    const pins = await resolveServiceImages(config, args);
    assert.equal(pins.drive_abci.digest, hash(4));
    commitImageState(path.join(directory, 'pins'), state, pins);
    let contacted = false;
    const warm = await resolveServiceImages(config, { ...args, network: async () => { contacted = true; } });
    assert.equal(warm.drive_abci.digest, hash(4));
    assert.equal(contacted, false);
  });
  it('should fail closed on a deb missing its seed', () => {
    fs.rmSync(path.join(directory, 'image-signatures'), { recursive: true });
    assert.throws(() => loadImageLock(pathToFileURL(`${directory}/`), scopes));
  });
});
