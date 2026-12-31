import test from 'node:test';
import assert from 'node:assert/strict';
import live from './fixtures/contract-v1.json' with { type: 'json' };
import { loadSchema, requireCurrentSchema, loadDpp, keyMatches } from '../src/sdk.mjs';
import { proposal, validateUpdate } from '../src/contract-update.mjs';
import { update } from '../src/update.mjs';

const dpp = await loadDpp();
const next = () => proposal(live, loadSchema());

test('should preserve the v1 types and accept the appended schemas at PV15', () => {
  const proposed = next();
  assert.equal(proposed.version, 2);
  assert.deepEqual(validateUpdate(dpp, live, proposed, 15).errors, []);
  const { testSession, ...schemas } = proposed.documentSchemas;
  assert.equal(schemas.testRun.properties.sessionId.position, 9);
  delete schemas.testRun.properties.sessionId;
  assert.deepEqual(schemas, live.documentSchemas);
  assert.throws(() => requireCurrentSchema({ schemaSha: 'old' }), /update.mjs/);
});

for (const [name, code, mutate] of [
  ['unchanged version', 10212, (c) => { c.version = 1; }],
  ['required session', 10276, (_, s) => s.testRun.required.push('sessionId')],
  ['new run index', 10217, (_, s) => s.testRun.indices.push({ name: 'session', properties: [{ sessionId: 'asc' }] })],
  ['position gap', 10411, (_, s) => { s.testRun.properties.sessionId.position = 10; }],
  ['descending index', 10101, (_, s) => { s.testSession.indices[0].properties[0].status = 'desc'; }],
  ['long indexed string', 10205, (_, s) => { s.testSession.properties.status.maxLength = 64; }],
  ['misspelled keyword', 10101, (_, s) => { s.testSession.documentMutable = true; }],
  ['removed type', 40212, (_, s) => { delete s.tier; }],
  ['removed lease rule', 10246, (_, s) => { delete s.testSession.propertyConstraints; }],
]) {
  test(`should refuse ${name} with ${code}`, () => {
    const current = code === 10246 ? next() : live;
    const candidate = proposal(current, loadSchema());
    mutate(candidate, candidate.documentSchemas);
    assert.ok(validateUpdate(dpp, current, candidate, 15).errors.some((e) => e.code === code));
  });
}

const start = 1700000000000;
const minute = 60000;
for (const [label, elapsed, allowed, ttl = 30, requested = ttl, status = 'active', oldStatus = 'active'] of [
  ['create', null, true], ['early renewal', 29.9 * minute, true],
  ['last millisecond', 30 * minute - 1, true], ['expiry', 30 * minute, false],
  ['one ms late', 30 * minute + 1, false], ['one minute late', 31 * minute, false],
  ['late extension', 31 * minute, false, 30, 480], ['extension', minute, true, 30, 480],
  ['long lease', 479 * minute, true, 480], ['late finish', 31 * minute, true, 30, 30, 'completed'],
  ['reopening', minute, false, 30, 30, 'active', 'completed'],
]) {
  test(`should ${allowed ? 'allow' : 'refuse'} ${label} under the committed lease rule`, (t) => {
    t.mock.timers.enable({ apis: ['Date'], now: start + (elapsed ?? 0) });
    const contract = dpp.DataContract.fromJSON(next(), true, 15);
    const options = { dataContractId: live.id, ownerId: live.ownerId, documentTypeName: 'testSession' };
    const properties = { agent: 'qa', app: 0, network: 1, plannedCount: 1, buildRef: 'dev' };
    const stored = new dpp.Document({ ...options, properties: { ...properties, status: oldStatus, ttlMinutes: ttl } });
    stored.updatedAt = BigInt(start);
    stored.createdAt = BigInt(start);
    const write = new dpp.Document({
      ...options, id: stored.id, revision: elapsed === null ? 1n : 2n,
      properties: { ...properties, status, ttlMinutes: requested },
    });
    const violation = contract.checkDocumentPropertyConstraints(write, elapsed === null ? null : stored);
    assert.equal(violation == null, allowed);
  });
}

function setup() {
  const key = { keyId: 1, purpose: 'AUTHENTICATION', securityLevel: 'CRITICAL', data: 'aa' };
  const auth = { ownerId: live.ownerId, identityKey: key, privateKey: { getPublicKey: () => ({ toHex: () => 'aa' }) } };
  const calls = [];
  const ctx = {
    sdk: {
      protocol: { versionUpgradeState: () => ({ currentProtocolVersion: 15 }) },
      contracts: {
        fetchWithProof: () => ({ metadata: { protocolVersion: 15 }, data: { toJSON: () => live } }),
        update: () => calls.push('send'),
      },
      identities: { fetch: () => ({ balance: 1n, publicKeys: [key] }) },
    },
    mod: { ...dpp, EvoSDK: { getLatestVersionNumber: () => 15 } },
    network: 'testnet', cfg: { contractId: live.id, ownerId: live.ownerId }, timeout: 0,
    save: (cfg) => calls.push(cfg.version), auth: () => { calls.push('auth'); return auth; },
  };
  return { ctx, calls, auth };
}

test('should dry run without loading a key, writing a file or sending', async () => {
  const { ctx, calls } = setup();
  await update(ctx, false);
  assert.deepEqual(calls, []);
});

for (const invalid of [{ securityLevel: 'HIGH' }, { data: 'bb' }, { disabledAt: 1n }, { purpose: 'TRANSFER' }]) {
  test(`should reject an unsuitable or mismatched explicit key (${Object.keys(invalid)}) before sending`, async () => {
    const { ctx, auth, calls } = setup();
    auth.identityKey = { ...auth.identityKey, ...invalid };
    await assert.rejects(update(ctx, true), /CRITICAL.*1/);
    assert.deepEqual(calls, ['auth']);
  });
}

test('should only save after proved read-back even on a lost reply and repair without a signer', async () => {
  const { ctx, calls } = setup();
  await assert.rejects(update(ctx, true), { exitCode: 5 });
  assert.deepEqual(calls, ['auth', 'send']);
  ctx.sdk.contracts.update = () => {
    ctx.sdk.contracts.fetchWithProof = () => ({ metadata: { protocolVersion: 15 }, data: { toJSON: next } });
    throw new Error('timeout');
  };
  await update(ctx, true);
  await update(ctx, false);
  await update(ctx, true);
  assert.deepEqual(calls, ['auth', 'send', 'auth', 2, 2]);
});

test('should compare SDK public key bytes even when the key id was selected explicitly', () => {
  const privateKey = { getPublicKey: () => ({ toBytes: () => Uint8Array.of(170) }) };
  assert.ok(keyMatches({ data: 'aa' }, privateKey));
  assert.ok(!keyMatches({ data: 'bb' }, privateKey));
});

test('should read immutable v1 runs with v2 and round-trip a session identifier', () => {
  const v1 = dpp.DataContract.fromJSON(live, true, 15);
  const v2 = dpp.DataContract.fromJSON(next(), true, 15);
  for (const contract of [v1, v2]) {
    const run = new dpp.Document({
      ownerId: live.ownerId, dataContractId: live.id, documentTypeName: 'testRun',
      properties: {
        testId: 'A', app: 0, network: 1, buildRef: 'dev', result: 'pass',
        ...(contract === v2 && { sessionId: new dpp.Identifier(live.id) }),
      },
    });
    run.createdAt = 1n;
    run.revision = null; // Stored immutable documents have no revision.
    const decoded = dpp.Document.fromBytes(run.toBytes(contract, 15), v2, 'testRun', 15);
    assert.deepEqual(decoded.properties, { ...run.properties, network: 1 });
  }
});

test('should repair a proved current marker while an unknown version is being voted on', async () => {
  const { ctx, calls } = setup();
  ctx.sdk.protocol.versionUpgradeState = () => ({ currentProtocolVersion: 15, nextProtocolVersion: 16 });
  await assert.rejects(update(ctx, true), /voting/);
  ctx.sdk.contracts.fetchWithProof = () => ({ metadata: { protocolVersion: 15 }, data: { toJSON: next } });
  await update(ctx, true);
  assert.deepEqual(calls, [2]);
});
