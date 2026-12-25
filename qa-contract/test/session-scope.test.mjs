import test from 'node:test';
import assert from 'node:assert/strict';
import {
  scopeIds, encodeIds, sameBuild, leaseState, overlaps, compareCreated, remaining,
} from '../src/session-scope.mjs';

const catalog = [
  { app: 0, testId: 'DC-11d', tier: 0, category: 0 },
  { app: 0, testId: 'A', tier: 0, category: 1 },
  { app: 0, testId: 'B', tier: 1, category: 0 },
  { app: 1, testId: 'C', tier: 0, category: 0 },
];
const base = { app: 0, network: 0, buildRef: 'abcdef0' };
const active = { ...base, id: 'A', status: 'active', ttlMinutes: 10, updatedAt: 1 };

test('should resolve app, tier, category, intersection and explicit ids including code zero', () => {
  const ids = (fields) => scopeIds(catalog, { ...base, ...fields });
  assert.deepEqual(ids({}), ['A', 'B', 'DC-11d']);
  assert.deepEqual(ids({ tier: 0 }), ['A', 'DC-11d']);
  assert.deepEqual(ids({ category: 0 }), ['B', 'DC-11d']);
  assert.deepEqual(ids({ tier: 0, category: 0 }), ['DC-11d']);
  assert.deepEqual(ids({ testIds: 'B,C', tier: 0 }), ['B']);
  assert.equal(encodeIds(['DC-11d', 'A', 'DC-11d']), 'A,DC-11d');
});

test('should count UTF-8 bytes up to and including 4096', () => {
  const ids = Array.from({ length: 128 }, (_, i) => String(i).padStart(31, 'x'));
  ids[0] = 'é'.repeat(16);
  assert.equal(Buffer.byteLength(encodeIds(ids)), 4096);
  ids[0] += 'x';
  assert.throws(() => encodeIds(ids), /split/);
});

test('should compare exact builds or hex prefixes of at least seven characters', () => {
  assert.ok(sameBuild('main', 'main'));
  assert.ok(sameBuild('abcdef01', 'abcdef0'));
  assert.ok(!sameBuild('abcdef', 'abcdef01'));
  assert.ok(!sameBuild('release', 'release1'));
});

test('should treat missing times as held and expire at the exact block boundary', () => {
  assert.equal(leaseState(active, 600000), 'live');
  assert.equal(leaseState(active, 600001), 'expired');
  assert.equal(leaseState(active, undefined), 'unknown');
  assert.equal(leaseState({ ...active, updatedAt: null }, 600001), 'unknown');
  assert.equal(overlaps(catalog, base, [active], null).conflicts.length, 1);
});

test('should separate conflicts from warnings and ignore self, other apps, networks and ended leases', () => {
  const claim = { ...base, id: 'B', tier: 0 };
  const result = overlaps(catalog, claim, [
    active, { ...active, id: 'B' }, { ...active, id: 'C', buildRef: 'dev' },
    { ...active, app: 1 }, { ...active, network: 1 }, { ...active, testIds: 'B' },
    { ...active, status: 'completed' }, { ...active, updatedAt: 0 },
  ], 600000);
  assert.deepEqual(result.conflicts, [{ session: active, testIds: ['A', 'DC-11d'] }]);
  assert.deepEqual(result.warnings.map((w) => w.session.id), ['C']);
});

test('should order by block time then plain base58 string order', () => {
  assert.ok(compareCreated({ createdAt: 1, id: 'z' }, { createdAt: 2, id: 'A' }) < 0);
  assert.ok(compareCreated({ createdAt: 1, id: 'Z' }, { createdAt: 1, id: 'a' }) < 0);
});

test('should include only the latest requested outcomes for the exact build across writers', () => {
  const run = { ...base, testId: 'A', result: 'pass', id: 'A', createdAt: 0 };
  const result = remaining([...catalog, { app: 0, testId: 'X', implStatus: '🚫' }], base,
    [run, { ...run, id: 'Z', result: 'fail' }, { ...run, testId: 'B', buildRef: 'abcdef01' },
      { ...run, testId: 'B', network: 2 }, { ...run, testId: 'B', app: 1 }],
    [{ ...active, agent: 'one', testIds: 'DC-11d' }], 10, ['fail']);
  assert.deepEqual(result, {
    remaining: ['A', 'B'], claimed: [{ testId: 'DC-11d', sessionId: 'A', agent: 'one' }], notImplemented: 1,
  });
});
