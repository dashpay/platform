import { APP_BY_CODE, CATEGORY_BY_CODE, TIER_BY_CODE } from './codes.mjs';

export function scopeIds(catalog, scope) {
  const ids = scope.testIds == null ? null : new Set(scope.testIds.split(','));
  return catalog.filter((c) => c.app === scope.app && (ids ? ids.has(c.testId)
    : (scope.tier == null || scope.tier === c.tier)
      && (scope.category == null || scope.category === c.category)))
    .map((c) => c.testId).sort();
}

export function encodeIds(ids) {
  const value = [...new Set(ids)].sort().join(',');
  if (Buffer.byteLength(value) > 4096) throw new Error('Over 4096 bytes. Use --tier/--category or split the list.');
  return value;
}

export function sameBuild(a, b) {
  const hex = /^[a-f0-9]{7,}$/i;
  return a === b || (hex.test(a) && hex.test(b)
    && (a.toLowerCase().startsWith(b.toLowerCase()) || b.toLowerCase().startsWith(a.toLowerCase())));
}

export function expiresAt(s) {
  return s.updatedAt == null ? null : Number(s.updatedAt) + Number(s.ttlMinutes) * 60000;
}

export function leaseState(s, now) {
  if (s.status !== 'active') return s.status;
  const end = expiresAt(s);
  if (!Number.isFinite(end) || !Number.isFinite(now)) return 'unknown';
  return now < end ? 'live' : 'expired';
}

export const held = (s, now) => ['live', 'unknown'].includes(leaseState(s, now));

export function compareCreated(a, b) {
  return a.createdAt - b.createdAt || (a.id === b.id ? 0 : a.id < b.id ? -1 : 1);
}

export function overlaps(catalog, scope, sessions, now) {
  const ids = new Set(scopeIds(catalog, scope));
  const conflicts = [];
  const warnings = [];
  for (const session of sessions) {
    if (session.id === scope.id || session.network !== scope.network
      || session.app !== scope.app || !held(session, now)) continue;
    const testIds = scopeIds(catalog, session).filter((id) => ids.has(id));
    if (testIds.length) {
      const target = sameBuild(scope.buildRef, session.buildRef) ? conflicts : warnings;
      target.push({ session, testIds });
    }
  }
  return { conflicts, warnings };
}

function remember(latest, run) {
  const prev = latest.get(run.testId);
  if (!prev || compareCreated(prev, run) < 0) latest.set(run.testId, run);
}

function matches(run, s) {
  return run.app === s.app && run.network === s.network && run.buildRef === s.buildRef;
}

function available(catalog, scope, latest, include, claims = []) {
  const result = { remaining: [], claimed: [], notImplemented: 0 };
  const unavailable = new Set(catalog.filter((c) => c.app === scope.app && c.implStatus?.includes('🚫'))
    .map((c) => c.testId));
  for (const testId of scopeIds(catalog, scope)) {
    if (unavailable.has(testId)) { result.notImplemented++; continue; }
    if (latest.has(testId) && !include.includes(latest.get(testId).result)) continue;
    const claim = claims.find((item) => item.testIds.includes(testId));
    if (claim) result.claimed.push({ testId, sessionId: claim.session.id, agent: claim.session.agent });
    else result.remaining.push(testId);
  }
  return result;
}

export function remaining(catalog, scope, runs, sessions, now, include = []) {
  const latest = new Map();
  for (const run of runs) if (matches(run, scope)) remember(latest, run);
  return available(catalog, scope, latest, include, overlaps(catalog, scope, sessions, now).conflicts);
}

export function sessionResults(catalog, s, runs, include = []) {
  const ids = new Set(scopeIds(catalog, s));
  const latest = new Map();
  const progress = { planned: s.plannedCount, done: 0, pass: 0, fail: 0, blocked: 0, skipped: 0, outOfScope: 0 };
  for (const run of runs) {
    if (run.ownerId !== s.ownerId || run.sessionId !== s.id) continue;
    if (!matches(run, s) || !ids.has(run.testId)) progress.outOfScope++;
    else remember(latest, run);
  }
  progress.done = latest.size;
  for (const run of latest.values()) progress[run.result]++;
  return { progress, missing: [...ids].filter((id) => !latest.has(id)), available: available(catalog, s, latest, include) };
}

export function describe(s, now) {
  return {
    id: s.id ?? null, ownerId: s.ownerId ?? null, agent: s.agent, app: APP_BY_CODE[s.app] ?? s.app,
    network: ['mainnet', 'testnet', 'devnet', 'regtest'][s.network], buildRef: s.buildRef,
    status: s.status, state: leaseState(s, now),
    scope: {
      tier: TIER_BY_CODE[s.tier] ?? s.tier ?? null, category: CATEGORY_BY_CODE[s.category] ?? s.category ?? null,
      testIds: s.testIds ?? null,
    },
    plannedCount: s.plannedCount, currentTestId: s.currentTestId ?? null, device: s.device ?? null,
    note: s.note ?? null, startedAt: s.createdAt ?? null, heartbeatAt: s.updatedAt ?? null,
    expiresAt: expiresAt(s), ttlMinutes: s.ttlMinutes,
  };
}
