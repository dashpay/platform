import test from 'node:test';
import assert from 'node:assert/strict';
import { loadSdkModule, schemaSha } from '../src/sdk.mjs';
import { session } from '../src/session.mjs';
import { submit } from '../src/submit-run.mjs';
import live from './fixtures/contract-v1.json' with { type: 'json' };

const mod = await loadSdkModule();
await mod.EvoSDK.getLatestVersionNumber();
const ownerId = live.ownerId;
const contractId = live.id;
const now = Date.now();
const metadata = { timeMs: BigInt(now), height: 10n };
const base = { app: 0, network: 1, buildRef: 'dev' };
const props = {
  ...base, agent: 'agent', ttlMinutes: 30, status: 'active', plannedCount: 2, device: 'phone', currentTestId: 'A',
};
const id = (n) => String(new mod.Identifier(new Uint8Array(32).fill(n)));
const row = (i, properties, extra) => ({
  id: id(i), ownerId, createdAt: BigInt(now), updatedAt: BigInt(now), revision: 1n, properties, ...extra,
});
const start = 'start --agent B --app SwiftExampleApp --buildRef dev';
const record = 'submit --testId A --result pass';
const mine = id(2);
const show = 'show --session ' + mine;
const finish = 'finish --session ' + mine + ' --status abandoned';
const run = record + ' --session ' + mine;

function setup() {
  const db = {
    testSession: [row(2, props)], testRun: [],
    testCase: ['A', 'B'].map((testId, i) => row(i, { app: 0, testId, tier: 0, category: 0 })),
  };
  const sent = [];
  const logs = [];
  const pages = [];
  const page = (q) => {
    pages.push(q);
    const rows = db[q.documentTypeName];
    const from = q.startAfter ? rows.findIndex((d) => d.id === String(q.startAfter)) + 1 : 0;
    return { data: new Map(rows.slice(from, from + q.limit).map((d) => [d.id, d])), metadata };
  };
  const documents = {
    query: ({ documentTypeName }) => documentTypeName === 'app' ? new Map() : new Map([[1, row(1, {})]]),
    queryWithProof: page,
    getWithProof: (_, type, key) => ({ data: db[type].find((d) => d.id === String(key)), metadata }),
    create: ({ document }) => {
      const doc = row(2, document.properties);
      db[document.documentTypeName].push(doc);
      return doc;
    },
    replace: ({ document }) => {
      db.testSession = db.testSession.map((s) => String(document.id) === s.id
        ? { ...s, properties: document.properties, revision: document.revision } : s);
    },
  };
  const identities = { contractNonceWithProof: () => ({ data: undefined, metadata }) };
  const ctx = {
    mod, sdk: {
      identities, documents, protocol: { versionUpgradeState: () => ({ currentProtocolVersion: 15 }) },
    },
    network: 'testnet', cfg: { contractId, ownerId, schemaSha: schemaSha() },
    auth: () => ({ ownerId }), timeout: 0, readBackDelay: 0, log: (s) => logs.push(s),
  };
  const exec = async (cmd) => {
    const args = cmd.split(' ');
    const action = args[0] === 'submit' ? submit : session;
    if (action === submit) args.shift();
    return action([...args, '--json'], ctx);
  };
  for (const name of ['create', 'replace']) {
    const send = documents[name];
    documents[name] = (args) => { sent.push(args.document); return send(args); };
  }
  function loseReply(nonce = 1n) {
    documents.create = ({ document }) => {
      sent.push(document);
      document.setIdForCreation(nonce, 15);
      db[document.documentTypeName].push(row(2, document.properties, { id: String(document.id) }));
      throw new Error('timeout');
    };
  }
  return { ctx, db, sent, page, pages, logs, documents, identities, exec, loseReply };
}

test('should read the last page before computing distinct in-scope progress and skip other owners', async () => {
  const { db, exec, pages, documents, page } = setup();
  const match = { ...base, sessionId: mine, result: 'pass', testId: 'A' };
  db.testSession[0].properties = { ...props, testIds: 'A,removed' };
  db.testRun = Array.from({ length: 100 }, (_, i) => row(i, { ...match, sessionId: id(9) }));
  db.testRun.push(row(101, match), row(102, { ...match, result: 'fail' }),
    row(103, match, { ownerId: id(9) }), row(104, { ...match, testId: 'B' }),
    row(105, { ...match, testId: 'removed' }), row(106, { ...match, network: 2 }));
  const { body } = await exec(show);
  assert.deepEqual(body.progress, { planned: 2, done: 1, pass: 0, fail: 1, blocked: 0, skipped: 0, outOfScope: 3 });
  assert.deepEqual(pages.find((q) => q.documentTypeName === 'testRun').where,
    [['$ownerId', '==', ownerId], ['$createdAt', '>=', now]]);
  documents.queryWithProof = (q) => {
    if (q.startAfter) throw new Error('failed page');
    return page(q);
  };
  assert.equal((await exec(show)).code, 1);
});

for (const change of ['renewal', 'deleted cursor']) {
  test(`should restart the session scan after a ${change} and use the raw cursor`, async () => {
    const { db, exec, documents, page, pages } = setup();
    db.testSession = Array.from({ length: 101 }, (_, i) => row(i, { ...props, app: i === 100 ? 0 : 1 }));
    let first = true;
    documents.queryWithProof = (q) => {
      const result = page(q);
      if (first && q.startAfter) {
        first = false;
        if (change === 'deleted cursor') throw new Error('cursor missing');
        return { ...result, metadata: { ...metadata, height: 11n } };
      }
      return result;
    };
    const { body } = await exec('list --app SwiftExampleApp');
    assert.deepEqual(body.sessions.map((s) => s.id), [id(100)]);
    assert.deepEqual(pages.map((q) => q.startAfter), [undefined, id(99), undefined, id(99)]);
  });
}

test('should restart a catalog scan when a tier edit moves a test before the cursor', async () => {
  const { db, documents, exec, page, pages } = setup();
  db.testCase = Array.from({ length: 101 }, (_, i) => row(i, { app: 0, testId: String(i), tier: 1 }));
  let height = metadata.height;
  documents.queryWithProof = (q) => {
    if (q.startAfter && height === metadata.height) {
      const moved = db.testCase.pop();
      moved.properties.tier = 0;
      db.testCase.unshift(moved);
      height++;
    }
    return { ...page(q), metadata: { ...metadata, height } };
  };
  const { body } = await exec('remaining --session ' + mine);
  assert.equal(body.remaining.length, 101);
  assert.ok(body.remaining.includes('100'));
  assert.deepEqual(pages.filter((q) => q.documentTypeName === 'testCase').map((q) => q.startAfter),
    [undefined, id(99), undefined, id(98)]);
});

test('should retain live leases when the local clock is ten hours ahead of the latest block', async (t) => {
  const { db, documents, exec, page, pages } = setup();
  const hour = 3600000;
  t.mock.timers.enable({ apis: ['Date'], now: now + 10 * hour });
  documents.queryWithProof = (q) => {
    const result = page(q);
    if (db.testSession[0].updatedAt <= q.where[1][2]) result.data.clear();
    return result;
  };
  const { body } = await exec('list');
  assert.deepEqual(pages.map((q) => q.where[1]), [
    ['$updatedAt', '>', now + hour], ['$updatedAt', '>', now - 9 * hour],
  ]);
  assert.deepEqual(body.sessions.map((s) => s.id), [mine]);
});

test('should include only the requested latest outcomes in session-scoped remaining tests', async () => {
  const { db, exec } = setup();
  const cmd = 'remaining --session ' + mine;
  const failed = { ...base, sessionId: mine, testId: 'A', result: 'fail' };
  db.testRun = [row(1, failed), row(2, { ...failed, testId: 'B' }), row(3, { ...failed, testId: 'B', result: 'pass' })];
  assert.deepEqual((await exec(cmd)).body.remaining, []);
  assert.deepEqual((await exec(cmd + ' --include fail')).body.remaining, ['A']);
  assert.equal((await exec(cmd + ' --include invalid')).code, 2);
});

for (const after of [false, true]) {
  test(`should stop after five failed scans ${after ? 'after' : 'before'} create`, async () => {
    const { db, sent, documents, page, exec } = setup();
    db.testSession = [];
    let failures = 0;
    documents.queryWithProof = (q) => {
      if (q.documentTypeName === 'testSession' && (!after || sent.length)) {
        failures++;
        throw new Error('cursor');
      }
      return page(q);
    };
    assert.equal((await exec(start)).code, after ? 5 : 1);
    assert.equal(failures, 5);
    assert.equal(sent.length, Number(after));
  });
}

test('should refuse stale starts, unknown or mixed ids, and keyless dry-run without sending', async () => {
  const { db, ctx, sent, exec, documents, page } = setup();
  ctx.auth = assert.fail;
  db.testSession = [];
  assert.equal((await exec(start + ' --remaining --limit 1 --dry-run')).body.session.scope.testIds, 'A');
  assert.equal((await exec(start + ' --ids bad')).code, 2);
  assert.equal((await exec(start + ' --ids A --tier Essential')).code, 2);
  documents.queryWithProof = (q) => ({ ...page(q), metadata: { ...metadata, timeMs: now - 610000 } });
  const stale = await exec(start);
  assert.equal(stale.code, 1);
  assert.match(stale.body.error, /Missing or stale block time/);
  assert.equal(sent.length, 0);
});

for (const [failure, code] of [[40100, 5], [40204, 5], [10422, 1], ['read', 5], ['timeout', 5]]) {
  test(`should never accept an identical previous run or resend after ${failure}`, async () => {
    const { db, exec, documents, identities } = setup();
    let creates = 0;
    documents.create = ({ document }) => {
      creates++;
      db.testRun.push(row(1, document.properties));
      if (failure === 'read') identities.contractNonceWithProof = () => { throw new Error('read'); };
      throw Object.assign(new Error('failed'), { code: failure === 'read' ? 10422 : failure });
    };
    const result = await exec(record + ' --buildRef dev');
    assert.equal(result.code, code);
    assert.equal(creates, 1);
    if (code === 5) assert.match(result.body.attempt, /^v1:testnet:/);
  });
}

for (const first of [true, false]) {
  test(`should recover by base58 id with ${first ? 'no stored nonce' : 'skip bits on both reads'} and reconcile keylessly`, async () => {
    const { identities, loseReply, db, ctx, exec, logs } = setup();
    if (!first) identities.contractNonceWithProof = () => ({ data: (1n << 48n) + 42n, metadata });
    loseReply(first ? 1n : 43n);
    const result = await exec(run);
    assert.equal(result.body.runId, db.testRun[0].id);
    const handle = logs.join(' ').match(/v1:[^ ]+:normal/)[0];
    assert.equal(handle.split(':')[6], first ? '0' : '42');
    ctx.auth = assert.fail;
    db.testSession = [];
    ctx.cfg.contractId = id(8);
    ctx.network = 'local';
    const { code, body } = await exec('reconcile --attempt ' + handle);
    assert.equal(code, 0);
    assert.equal(body.lease, 'unknown');
    assert.equal(body.id, result.body.runId);
    assert.match(logs.join(' '), /differ/);
  });
}

for (const [scenario, expected] of [
  ['lost', 3], ['won', 0], ['expired', 4], ['finished', 4], ['incomplete', 5], ['force', 0],
]) {
  test(`should reconcile a recovered session when ${scenario}`, async () => {
    const { db, exec, ctx, loseReply, logs, documents, page } = setup();
    db.testSession = [];
    loseReply();
    await exec(start + (scenario === 'force' ? ' --force' : ''));
    const handle = logs.join(' ').match(/v1:[^ ]+:(normal|force)/)[0];
    const own = db.testSession[0];
    if (scenario === 'expired') own.updatedAt = BigInt(now - 1800000);
    if (scenario === 'finished') own.properties.status = 'completed';
    if (scenario !== 'won') db.testSession.push(row(1, props, { createdAt: BigInt(now - 1) }));
    ctx.auth = assert.fail;
    documents.queryWithProof = (q) => {
      if (scenario === 'incomplete' && q.where[0][0] === 'status') throw new Error('cursor');
      return page(q);
    };
    const { code, body } = await exec('reconcile --attempt ' + handle);
    assert.equal(code, expected);
    assert.equal(body.exists, true);
    if (code === 3) assert.match(JSON.stringify(body), /finish --session .* --status abandoned/);
    if (code === 5) assert.equal(body.claim, 'undecided');
    if (scenario === 'force') assert.ok(body.warnings.length);
  });
}

for (const delta of [-1, 0, 1]) {
  test(`should settle partial overlap by time then id at offset ${delta}`, async () => {
    const { db, exec, documents, sent } = setup();
    db.testSession = [];
    const create = documents.create;
    documents.create = (args) => {
      db.testSession.push(row(1, { ...props, testIds: 'A' }, { createdAt: BigInt(now + delta) }));
      return create(args);
    };
    const result = await exec(start);
    assert.equal(result.code, delta > 0 ? 0 : 3);
    assert.equal(sent.length, delta > 0 ? 1 : 2);
    if (delta <= 0) assert.equal(db.testSession[1].properties.status, 'abandoned');
  });
}

for (const landed of [true, false]) {
  test(`should settle lost withdrawal via show and idempotent finish when landed=${landed}`, async () => {
    const { db, exec, documents, sent } = setup();
    db.testSession = [];
    const { create, replace, getWithProof } = documents;
    documents.create = (args) => {
      db.testSession.push(row(1, props));
      return create(args);
    };
    documents.replace = (args) => {
      if (landed) replace(args);
      documents.getWithProof = () => { throw new Error('unavailable'); };
      throw new Error('timeout');
    };
    const result = await exec(start);
    assert.equal(result.code, 5);
    assert.match(JSON.stringify(result.body), /show --session/);
    documents.getWithProof = getWithProof;
    documents.replace = replace;
    assert.equal((await exec(show)).body.session.status, landed ? 'abandoned' : 'active');
    const count = sent.length;
    assert.equal((await exec(finish)).code, 0);
    assert.equal(sent.length, count + Number(!landed));
    assert.equal((await exec(finish.replace('abandoned', 'completed'))).code, 4);
  });
}

for (const action of ['heartbeat', 'forced start']) {
  test(`should retry only the read after a confirmed ${action} when a node lags`, async () => {
    const { db, documents, exec, sent } = setup();
    const heartbeat = action === 'heartbeat';
    if (!heartbeat) db.testSession = [];
    const old = db.testSession[0];
    const read = documents.getWithProof;
    let reads = 0;
    documents.getWithProof = (...args) => {
      if (sent.length && ++reads === 1) return { data: old, metadata };
      return read(...args);
    };
    const { code, body } = await exec(heartbeat ? 'heartbeat --session ' + mine + ' --note renewed' : start + ' --force');
    assert.equal(code, 0);
    assert.equal(body.session.id, mine);
    if (heartbeat) assert.equal(body.session.note, 'renewed');
    assert.equal(reads, 2);
    assert.equal(sent.length, 1);
  });
}

test('should stop after five read retries without resending a confirmed replace', async () => {
  const { db, documents, exec, sent } = setup();
  const old = db.testSession[0];
  let reads = 0;
  documents.getWithProof = () => {
    if (sent.length) reads++;
    return { data: old, metadata };
  };
  const { code, body } = await exec(finish);
  assert.equal(code, 5);
  assert.match(body.command, /show --session/);
  assert.equal(reads, 6);
  assert.equal(sent.length, 1);
});

test('should renew with full properties, advance revision and clear only the current test', async () => {
  const { exec, sent } = setup();
  const { body } = await exec(run);
  assert.equal(body.runId, mine);
  assert.equal(body.lease, 'live');
  assert.equal(body.leaseRenewed, true);
  assert.deepEqual(sent[0].properties, { ...base, app: 0n, network: 1n, device: 'phone', testId: 'A', result: 'pass', sessionId: mine });
  assert.equal(sent[1].revision, 2n);
  const { currentTestId, ...expected } = props;
  assert.deepEqual(sent[1].properties, { ...expected, app: 0n, network: 1n, plannedCount: 2n, ttlMinutes: 30n });
});

for (const [reason, lease] of [
  ['expired', 'lost'], ['finished', 'lost'], ['10422', 'lost'], ['read', 'unknown'], ['replace', 'unknown'],
]) {
  test(`should keep a confirmed run successful after ${reason}`, async () => {
    const { db, documents, exec, sent } = setup();
    if (reason === 'expired') db.testSession[0].updatedAt = BigInt(now - 1800000);
    const create = documents.create;
    let attempts = 0;
    documents.create = (args) => {
      if (reason === 'read') documents.getWithProof = () => { throw new Error('read'); };
      if (reason === 'finished') db.testSession[0].properties = { ...props, status: 'completed' };
      return create(args);
    };
    documents.replace = () => {
      attempts++;
      throw Object.assign(new Error('replace'), { code: Number(reason) });
    };
    const { code, body } = await exec(run);
    assert.equal(code, 0);
    assert.equal(body.recorded, true);
    assert.equal(body.lease, lease);
    assert.equal(body.leaseRenewed, false);
    assert.equal(attempts, { replace: 2, 10422: 1 }[reason] ?? 0);
    assert.equal(sent.length, 1);
  });
}

test('should refuse conflicting run flags and unusable sessions without sending', async () => {
  const { db, sent, exec } = setup();
  for (const flag of ['--app Dashmate', '--ranOn mainnet', '--buildRef other']) {
    assert.equal((await exec(run + ' ' + flag)).code, 2);
  }
  db.testSession[0].ownerId = id(4);
  assert.equal((await exec(run)).code, 4);
  db.testSession = [];
  assert.equal((await exec(run)).code, 4);
  assert.equal(sent.length, 0);
});

test('should never attempt renewal after witnessing expiry even if a later read is stale', async () => {
  const { db, documents, sent, exec } = setup();
  db.testSession[0].updatedAt = BigInt(now - 1800000);
  const create = documents.create;
  documents.create = (options) => {
    db.testSession[0].updatedAt = BigInt(now);
    return create(options);
  };
  const { code, body } = await exec(run);
  assert.equal(code, 0);
  assert.equal(body.lease, 'lost');
  assert.equal(sent.length, 1);
});

test('should refuse an oversized agent and note before sending', async () => {
  const { db, exec, sent } = setup();
  db.testSession = [];
  assert.equal((await exec(start.replace('agent B', 'agent ' + 'x'.repeat(64)))).code, 2);
  assert.equal((await exec(start + ' --note ' + 'x'.repeat(513))).code, 2);
  assert.equal(sent.length, 0);
});

test('should renew once, confirm lost replace replies and refuse heartbeat at expiry', async () => {
  const { db, documents, exec, sent } = setup();
  const replace = documents.replace;
  documents.replace = (args) => { replace(args); throw new Error('timeout'); };
  const heartbeat = 'heartbeat --session ' + mine + ' --current B --ttl 10';
  const { body } = await exec(heartbeat);
  assert.equal(body.session.currentTestId, 'B');
  assert.equal(body.session.ttlMinutes, 10);
  db.testSession[0].updatedAt = BigInt(now - 600000);
  assert.equal((await exec(heartbeat)).code, 4);
  assert.equal(sent.length, 1);
  assert.deepEqual((await exec(finish.replace('abandoned', 'completed'))).body.warnings, [{ missing: ['A', 'B'] }]);
});

test('should refuse automatic recovery across more than 1000 possible nonces', async () => {
  const { identities, exec, documents } = setup();
  documents.create = () => {
    identities.contractNonceWithProof = () => ({ data: 1000n, metadata });
    throw Object.assign(new Error('refused'), { code: 10422 });
  };
  assert.equal((await exec(record + ' --buildRef dev')).code, 5);
});

test('should apply the winner check even when the SDK lost the create reply', async () => {
  const { db, exec, documents, loseReply } = setup();
  db.testSession = [];
  loseReply();
  const create = documents.create;
  documents.create = (args) => {
    db.testSession.push(row(1, props, { createdAt: BigInt(now - 10) }));
    return create(args);
  };
  assert.equal((await exec(start)).code, 3);
  assert.equal(db.testSession[1].properties.status, 'abandoned');
});

test('should report a lost lease if a competing finish won during renewal', async () => {
  const { documents, db, exec } = setup();
  documents.replace = () => {
    db.testSession[0] = row(2, { ...props, status: 'completed' }, { revision: 2n });
    throw new Error('revision conflict');
  };
  const { code, body } = await exec(run);
  assert.equal(code, 0);
  assert.equal(body.lease, 'lost');
});

test('should bypass arbitration only for an explicit forced start and report warnings', async () => {
  const { db, exec, sent } = setup();
  db.testSession = [row(1, props)];
  assert.equal((await exec(start)).code, 3);
  const { code, body } = await exec(start + ' --force');
  assert.equal(code, 0);
  assert.equal(body.warnings.length, 1);
  assert.equal(sent.length, 1);
});
