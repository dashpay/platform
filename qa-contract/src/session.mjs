import { setTimeout as delay } from 'node:timers/promises';
import { appCode, tierCode, categoryCode } from './codes.mjs';
import { check, checkLengths, command, context, fail, options, runCli } from './cli.mjs';
import { create, parseAttempt, recover, unknown } from './create-attempt.mjs';
import { replace, requireLive, requireOwned } from './lease.mjs';
import { catalogFor, getSession, liveScan, ownerScan, readBackSession, scanAll } from './scan.mjs';
import {
  compareCreated, describe, encodeIds, expiresAt, held, leaseState, overlaps, remaining, scopeIds, sessionResults,
} from './session-scope.mjs';
import { findAdmin, networkId } from './sdk.mjs';

const scopeOptions = ['app', 'tier', 'category', 'buildRef', 'ranOn'];
const commands = {
  start: [[...scopeOptions, 'agent', 'ids', 'limit', 'ttl', 'device', 'note'], ['remaining', 'force', 'dry-run']],
  heartbeat: [['session', 'current', 'ttl', 'note']],
  finish: [['session', 'status', 'note']],
  list: [['app'], ['all']],
  show: [['session']],
  remaining: [[...scopeOptions, 'include', 'session']],
  reconcile: [['attempt']],
};

function scope(values, network) {
  check(values.app && values.buildRef, 'Provide --app and --buildRef.');
  try {
    return {
      app: appCode(values.app), network: networkId(values.ranOn ?? network), buildRef: values.buildRef,
      ...(values.tier && { tier: tierCode(values.tier) }),
      ...(values.category && { category: categoryCode(values.category) }),
    };
  } catch (e) { fail(2, e.message); }
}

function integer(value, min, max, name) {
  const n = Number(value);
  check(Number.isInteger(n) && n >= min && n <= max, `--${name} must be an integer from ${min} to ${max}.`);
  return n;
}

function fresh(now) {
  return Number.isFinite(now) && Date.now() - now <= 600000;
}

function report(items, now) {
  return items.map(({ session: s, testIds }) => ({ session: describe(s, now), testIds }));
}

async function results(ctx, s, include) {
  const catalog = await catalogFor(ctx, s);
  const runs = await ownerScan(ctx, 'testRun', s.ownerId, s.createdAt);
  return sessionResults(catalog, s, runs.rows, include);
}

async function unclaimed(ctx, filter, catalog, include = []) {
  const runs = await scanAll(ctx, 'testRun', [['buildRef', '==', filter.buildRef]], '$createdAt');
  const { rows, now } = await liveScan(ctx);
  return remaining(catalog, filter, runs.rows, rows, now, include);
}

// Only a complete snapshot containing our own create can settle a race.
// A keyless reconciliation can identify the loser but cannot release it.
async function settle(ctx, recovered, auth) {
  const { doc, attempt } = recovered;
  const info = { exists: true, type: attempt.type, id: doc.id };
  const undecided = () => unknown(attempt, { ...info, claim: 'undecided' });
  const ended = () => fail(4, 'Session ended.', { ...info, claim: 'ended' });
  if (!held(doc, recovered.now)) ended();
  const end = performance.now() + (ctx.timeout ?? 30000);
  do {
    const { rows, now } = await liveScan(ctx).catch(undecided);
    const own = rows.find((s) => s.id === doc.id);
    if (own && fresh(now)) {
      if (!held(own, now)) ended();
      if (leaseState(own, now) !== 'live' || own.createdAt == null) undecided();
      const catalog = await catalogFor(ctx, own).catch(undecided);
      const { conflicts, warnings } = overlaps(catalog, own, rows, now);
      if (conflicts.some(({ session: s }) => s.createdAt == null)) undecided();
      const lost = !attempt.force && conflicts.some(({ session: s }) => compareCreated(s, own) < 0);
      if (lost) {
        const details = { ...info, claim: 'lost', conflicts: report(conflicts, now) };
        if (!auth) {
          fail(3, 'overlap', {
            ...details, command: `node src/session.mjs finish --session ${own.id} --status abandoned --network ${ctx.network}`,
          });
        }
        try {
          await replace(ctx, auth, own, { status: 'abandoned' });
        } catch {
          unknown(attempt, {
            ...info, expiresAt: expiresAt(own), claim: 'undecided',
            command: `node src/session.mjs show --session ${own.id} --network ${ctx.network}`,
          });
        }
        fail(3, 'overlap', details);
      }
      const alerts = report(attempt.force ? [...warnings, ...conflicts] : warnings, now);
      return auth ? { session: describe(own, now), warnings: alerts }
        : { ...info, claim: 'acquired', conflicts: [], warnings: alerts };
    }
    if (performance.now() >= end) break;
    await delay(1000);
  } while (performance.now() < end);
  undecided();
}

async function start(ctx, v) {
  check(v.agent, 'Provide --agent.');
  check(!v.ids || !(v.tier || v.category || v.remaining), '--ids cannot be combined with filters or --remaining.');
  check(!v.limit || v.remaining, '--limit requires --remaining.');
  const filter = scope(v, ctx.network);
  const ttlMinutes = integer(v.ttl ?? 30, 10, 480, 'ttl');
  const limit = integer(v.limit ?? 65535, 1, 65535, 'limit');
  const catalog = await catalogFor(ctx, filter);
  let ids = scopeIds(catalog, filter);
  if (v.ids) {
    const requested = v.ids.split(',').map((item) => item.trim());
    check(requested.every((id) => ids.includes(id)), 'Unknown test id for this app.');
    ids = [...new Set(requested)];
  } else if (v.remaining) {
    ids = (await unclaimed(ctx, filter, catalog)).remaining.slice(0, limit);
  }
  if (!ids.length) fail(1, 'No tests in scope.');
  const properties = {
    agent: v.agent, ...filter, ttlMinutes, status: 'active', plannedCount: ids.length,
    ...(v.device && { device: v.device }), ...(v.note && { note: v.note }),
  };
  if (v.ids || v.remaining) {
    delete properties.tier;
    delete properties.category;
    try { properties.testIds = encodeIds(ids); } catch (e) { fail(2, e.message); }
  }

  const { rows, now } = await liveScan(ctx);
  if (!fresh(now)) fail(1, 'Missing or stale block time. Check the node before starting.');
  const { conflicts, warnings } = overlaps(catalog, properties, rows, now);
  if (conflicts.length && !v.force) fail(3, 'overlap', { conflicts: report(conflicts, now) });
  const alerts = report([...warnings, ...conflicts], now);
  if (v['dry-run']) return { session: describe(properties, now), warnings: alerts };
  const auth = await ctx.auth();
  if (!await findAdmin(ctx.sdk, ctx.cfg.contractId, auth.ownerId)) fail(1, 'Only listed admins can start sessions.');
  const confirmed = await create(ctx, auth, 'testSession', properties, v.force);
  if (v.force) {
    const { doc, attempt } = confirmed;
    const undecided = () => unknown(attempt, { exists: true, id: doc.id, claim: 'undecided' });
    if (!held(doc, confirmed.now)) fail(4, 'Session ended.');
    const proof = await readBackSession(ctx, doc.id).catch(undecided);
    if (!proof.session || !fresh(proof.now) || proof.session.updatedAt == null) undecided();
    requireLive(proof.session, proof.now);
    return { session: describe(proof.session, proof.now), warnings: alerts };
  }
  return settle(ctx, confirmed, auth);
}

async function list(ctx, v) {
  let app;
  if (v.app) {
    try { app = appCode(v.app); } catch (e) { fail(2, e.message); }
  }
  let scan = await liveScan(ctx);
  if (v.all) {
    if (scan.now == null) fail(1, 'Missing block time.');
    scan = await scanAll(ctx, 'testSession', [['$updatedAt', '>=', scan.now - 86400000]],
      '$updatedAt', ['active', 'completed', 'abandoned']);
  }
  const { rows, now } = scan;
  const sessions = rows.filter((s) => (app == null || s.app === app)
    && (held(s, now) || (v.all && s.updatedAt >= now - 86400000)));
  return { now, sessions: sessions.map((s) => describe(s, now)) };
}

async function existing(ctx, name, v, include) {
  check(v.session, 'Provide --session.');
  const { session: s, now } = await getSession(ctx, v.session);
  if (!s) fail(4, 'Session not found.');
  if (name === 'show') return { session: describe(s, now), progress: (await results(ctx, s)).progress };
  if (name === 'remaining') return (await results(ctx, s, include)).available;

  const auth = await ctx.auth();
  requireOwned(s, auth);
  const changes = v.note ? { note: v.note } : {};
  const warnings = [];
  if (name === 'finish') {
    check(['completed', 'abandoned'].includes(v.status), 'Use --status completed or abandoned.');
    if (s.status === v.status) return { session: describe(s, now), warnings };
    if (s.status !== 'active') fail(4, 'Session already finished.');
    if (v.status === 'completed') {
      const { missing } = await results(ctx, s);
      if (missing.length) warnings.push({ missing });
    }
    changes.status = v.status;
  } else {
    requireLive(s, now);
    if (v.ttl) changes.ttlMinutes = integer(v.ttl, 10, 480, 'ttl');
    if (v.current) {
      check(scopeIds(await catalogFor(ctx, s), s).includes(v.current), 'Current test outside session scope.');
      changes.currentTestId = v.current;
    }
  }
  const updated = await replace(ctx, auth, s, changes);
  return { session: describe(updated.session, updated.now), warnings };
}

export function session([name, ...args], injected) {
  return command(async () => {
    check(Object.hasOwn(commands, name), `Expected one of ${Object.keys(commands).join(', ')}.`);
    const v = options(args, ...commands[name]);
    checkLengths('testSession', { ...v, currentTestId: v.current });
    const attempt = name === 'reconcile' ? parseAttempt(v.attempt) : null;
    const ctx = await context(injected, v, attempt);
    if (attempt) {
      const recovered = await recover(ctx, attempt);
      if (attempt.type === 'testSession') return settle(ctx, recovered);
      const { id, sessionId } = recovered.doc;
      return {
        exists: true, type: attempt.type, id, claim: null, lease: 'unknown', sessionId: sessionId ?? null,
        ...(sessionId && { command: `node src/session.mjs show --session ${sessionId} --network ${ctx.network}` }),
      };
    }
    if (name === 'list') return list(ctx, v);
    if (name === 'start') return start(ctx, v);
    if (name === 'remaining') {
      const include = v.include?.split(',') ?? [];
      check(include.every((item) => ['pass', 'fail', 'blocked', 'skipped'].includes(item)), 'Invalid --include.');
      if (v.session) return existing(ctx, name, v, include);
      const filter = scope(v, ctx.network);
      return unclaimed(ctx, filter, await catalogFor(ctx, filter), include);
    }
    return existing(ctx, name, v);
  });
}

await runCli(import.meta.url, session);
