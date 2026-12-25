import { isDeepStrictEqual } from 'node:util';
import { fail } from './cli.mjs';
import { getSession, readBackSession } from './scan.mjs';
import { leaseState } from './session-scope.mjs';

export function requireOwned(s, auth) {
  if (!s || s.ownerId !== auth.ownerId) fail(4, 'Session not found or owned by another identity.');
}

export function requireLive(s, now) {
  const state = leaseState(s, now);
  if (state === 'unknown') fail(1, 'Missing lease time.');
  if (state !== 'live') fail(4, `Session is ${state}.`);
}

function fields({ id, ownerId, revision, createdAt, updatedAt, ...properties }) {
  return properties;
}

export async function replace(ctx, auth, stored, changes) {
  const { id, revision, ownerId } = stored;
  if (revision == null || revision < 1) fail(1, 'Missing stored session revision.');
  const properties = { ...fields(stored), ...changes };
  if (properties.currentTestId === undefined) delete properties.currentTestId;
  const next = BigInt(revision) + 1n;
  const uncertain = () => fail(5, 'unknown', {
    id, command: `node src/session.mjs show --session ${id} --network ${ctx.network}`,
  });

  for (let i = 0; i < 2; i++) {
    // The SDK treats revision 1 as a create. Send the full next revision.
    const document = new ctx.mod.Document({
      id, ownerId, revision: next, properties, dataContractId: ctx.cfg.contractId, documentTypeName: 'testSession',
    });
    let failed = false;
    try {
      await ctx.sdk.documents.replace({ document, identityKey: auth.identityKey, signer: auth.signer });
    } catch (e) {
      if (Number(e.code) === 10422) fail(4, 'Lease lost (10422).');
      failed = true;
    }
    const result = await (failed ? getSession(ctx, id) : readBackSession(ctx, id, next)).catch(uncertain);
    const { session, now } = result;
    if (session?.ownerId !== ownerId) uncertain();
    if (session.revision === next && isDeepStrictEqual(fields(session), properties)) return result;
    if (!changes.status && ['completed', 'abandoned', 'expired'].includes(leaseState(session, now))) {
      fail(4, 'Session finished or expired during renewal.');
    }
    if (!failed || i || session.revision !== revision) uncertain();
    requireOwned(session, auth);
    requireLive(session, now);
  }
}
