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

// A replace can move a session past a cursor. Discard the entire scan on
// height changes or cursor failures, including pages for earlier statuses.
export async function scanAll({ sdk, cfg }, type, where, order, statuses) {
  const mutable = type === 'testSession';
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

export function liveScan(ctx) {
  return scanAll(ctx, 'testSession', [['$updatedAt', '>', Date.now() - 9 * 3600000]], '$updatedAt', ['active']);
}

export async function catalogFor(ctx, scope) {
  const where = [['app', '==', scope.app]];
  const field = !scope.testIds && scope.tier == null && scope.category != null ? 'category' : 'tier';
  if (!scope.testIds && scope[field] != null) where.push([field, '==', scope[field]]);
  const { rows } = await scanAll(ctx, 'testCase', where, field);
  return rows;
}
