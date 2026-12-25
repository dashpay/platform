// A confirmed run is permanent. Lease renewal is a separate, best-effort write.
import { appCode, APP_BY_CODE, DEFAULT_APP } from './codes.mjs';
import { check, checkLengths, command, context, fail, options, runCli } from './cli.mjs';
import { create } from './create-attempt.mjs';
import { replace, requireOwned, requireLive } from './lease.mjs';
import { getSession } from './scan.mjs';
import { scopeIds } from './session-scope.mjs';
import { findAdmin, networkId } from './sdk.mjs';

async function renew(ctx, auth, initial, testId) {
  const id = initial.session.id;
  try {
    // Expiry is final even if a subsequent proof comes from an older block.
    requireLive(initial.session, initial.now);
    const { session, now } = await getSession(ctx, id);
    requireOwned(session, auth);
    requireLive(session, now);
    const changes = session.currentTestId === testId ? { currentTestId: undefined } : {};
    const confirmed = await replace(ctx, auth, session, changes);
    requireLive(confirmed.session, confirmed.now);
    return { leaseRenewed: true, lease: 'live', reason: null };
  } catch (error) {
    return {
      leaseRenewed: false, lease: error.exitCode === 4 ? 'lost' : 'unknown',
      reason: `Stop testing. Check node src/session.mjs show --session ${id} --network ${ctx.network}. Do not resubmit.`,
    };
  }
}

async function checkCatalog(ctx, properties, session, force) {
  const { app, testId } = properties;
  const query = (documentTypeName, where) => ctx.sdk.documents.query({
    dataContractId: ctx.cfg.contractId, documentTypeName, where, limit: 1,
  });
  // An immutable run filed under a code for another app stays wrong forever.
  const apps = await query('app', [['code', '==', app]]);
  for (const doc of apps.values()) {
    if (doc && doc.properties.name.toLowerCase() !== APP_BY_CODE[app]?.toLowerCase()) {
      fail(1, 'Stored app name differs from codes.mjs. Check the app code before recording.');
    }
  }
  if (force) return;
  const cases = await query('testCase', [['testId', '==', testId], ['app', '==', app]]);
  const found = [...cases.values()].find(Boolean);
  if (!found) fail(1, 'No matching testCase for this app. Seed it first or use --force.');
  if (session) {
    const { tier, category } = found.properties;
    const candidate = { app, testId, tier: Number(tier), category: Number(category) };
    check(scopeIds([candidate], session).length, 'Test outside session scope. Use --force to record anyway.');
  }
}

export function submit(args, injected) {
  return command(async () => {
    const v = options(args, [
      'testId', 'app', 'result', 'buildRef', 'ranOn', 'device', 'evidence', 'notes', 'blockerReason', 'session',
    ], ['force']);
    const result = v.result?.toLowerCase();
    check(v.testId && (v.buildRef || v.session), 'Provide --testId and either --session or --buildRef.');
    check(['pass', 'fail', 'blocked', 'skipped'].includes(result), 'Use --result pass, fail, blocked or skipped.');
    checkLengths('testRun', v);
    const ctx = await context(injected, v);
    const auth = await ctx.auth();
    const initial = v.session ? await getSession(ctx, v.session) : null;
    const session = initial?.session;
    if (v.session) {
      requireOwned(session, auth);
      if (session.status !== 'active') fail(4, 'Session finished.');
    }
    let app;
    let network;
    try {
      app = v.app ? appCode(v.app) : session?.app ?? appCode(DEFAULT_APP);
      network = v.ranOn ? networkId(v.ranOn) : session?.network ?? networkId(ctx.network);
    } catch (e) { fail(2, e.message); }
    const buildRef = v.buildRef ?? session?.buildRef;
    check(!session || (session.app === app && session.network === network && session.buildRef === buildRef),
      'Explicit app, build or run network conflicts with the session.');
    if (!await findAdmin(ctx.sdk, ctx.cfg.contractId, auth.ownerId)) {
      fail(1, 'Only listed admins can record runs. Ask the contract owner to add this identity with admin.mjs.');
    }
    const properties = { testId: v.testId, app, network, buildRef, result };
    for (const field of ['device', 'evidence', 'notes', 'blockerReason']) {
      if (v[field]) properties[field] = v[field];
    }
    await checkCatalog(ctx, properties, session, v.force);
    if (session) {
      properties.sessionId = new ctx.mod.Identifier(session.id);
      if (!v.device && session.device) properties.device = session.device;
    }
    const { doc } = await create(ctx, auth, 'testRun', properties, v.force);
    const recorded = { recorded: true, runId: doc.id, sessionId: session?.id ?? null };
    if (!session) return recorded;
    return { ...recorded, ...await renew(ctx, auth, initial, v.testId) };
  });
}

await runCli(import.meta.url, submit);
