import { setTimeout as delay } from 'node:timers/promises';

const number = (value) => value == null ? null : Number(value);

export function unpack(doc) {
  if (!doc) return null;
  const fields = Object.fromEntries(Object.entries(doc.properties)
    .map(([key, value]) => [key, typeof value === 'bigint' ? Number(value) : value]));
  return {
    ...fields, id: String(doc.id), ownerId: String(doc.ownerId),
    createdAt: number(doc.createdAt), updatedAt: number(doc.updatedAt), revision: doc.revision,
  };
}

// A replace can move a session or test case past a cursor. Discard the entire scan on
// height changes or cursor failures, including pages for earlier statuses.
export async function scanAll({ sdk, cfg }, type, where, order, statuses) {
  const mutable = type === 'testSession' || type === 'testCase';
  for (let attempt = 1; ; attempt++) {
    const rows = [];
    let height;
    let now;
    try {
      for (const status of statuses ?? [null]) {
        let startAfter;
        for (;;) {
          const { data, metadata } = await sdk.documents.queryWithProof({
            dataContractId: cfg.contractId, documentTypeName: type,
            where: status ? [['status', '==', status], ...where] : where,
            orderBy: [[order, 'asc']], limit: 100, ...(startAfter && { startAfter }),
          });
          height ??= metadata.height;
          if (mutable && (height == null || metadata.height !== height)) throw new Error('Inconsistent scan height.');
          now = number(metadata.timeMs);
          const page = [...data.values()];
          if (page.some((doc) => !doc)) throw new Error('Missing document in page.');
          rows.push(...page.map(unpack));
          if (page.length < 100) break;
          const cursor = String(page.at(-1).id);
          if (cursor === startAfter) throw new Error('Cursor did not advance.');
          startAfter = cursor;
        }
      }
      return { rows, now };
    } catch (error) {
      if (!mutable || attempt === 5) throw error;
    }
  }
}

export function ownerScan(ctx, type, ownerId, since) {
  if (since == null) throw new Error('Missing creation time.');
  return scanAll(ctx, type, [['$ownerId', '==', ownerId], ['$createdAt', '>=', since]], '$createdAt');
}

export async function getSession(ctx, id) {
  const { data, metadata } = await ctx.sdk.documents.getWithProof(ctx.cfg.contractId, 'testSession', id);
  return { session: unpack(data), now: number(metadata.timeMs) };
}

// A confirmed write may not yet be visible on the node serving the read.
// Only wait for visibility here. Never repeat the write.
export async function readBackSession(ctx, id, minRevision = 1n) {
  for (let retry = 0; retry <= 5; retry++) {
    if (retry) await delay(ctx.readBackDelay ?? 1000);
    const proof = await getSession(ctx, id);
    if (proof.session?.revision >= minRevision) return proof;
  }
  throw new Error('Confirmed session revision not yet visible.');
}

export async function liveScan(ctx) {
  const hour = 3600000;
  const scan = (time) => scanAll(ctx, 'testSession', [['$updatedAt', '>', time - 9 * hour]], '$updatedAt', ['active']);
  const result = await scan(Date.now());
  // The nine-hour window covers eight-hour leases plus one hour of clock skew.
  if (result.now != null && Date.now() - result.now > hour) return scan(result.now);
  return result;
}

export async function catalogFor(ctx, scope) {
  const where = [['app', '==', scope.app]];
  const field = !scope.testIds && scope.tier == null && scope.category != null ? 'category' : 'tier';
  if (!scope.testIds && scope[field] != null) where.push([field, '==', scope[field]]);
  const { rows } = await scanAll(ctx, 'testCase', where, field);
  return rows;
}
