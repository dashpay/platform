import { randomBytes } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import { check, fail } from './cli.mjs';
import { ownerScan, unpack } from './scan.mjs';
import { requireKnownProtocolVersion } from './sdk.mjs';

export function parseAttempt(handle) {
  const fields = handle?.split(':') ?? [];
  const [version, network, contractId, type, ownerId, hex, nonce, time, mode] = fields;
  const identifier = /^[1-9A-HJ-NP-Za-km-z]{32,44}$/;
  check(fields.length === 9 && version === 'v1' && ['mainnet', 'testnet', 'local'].includes(network)
    && identifier.test(contractId) && identifier.test(ownerId) && ['testSession', 'testRun'].includes(type)
    && /^[a-f0-9]{64}$/.test(hex) && /^\d{1,13}$/.test(nonce) && BigInt(nonce) <= 0xffffffffffn
    && /^\d{1,15}$/.test(time) && ['normal', 'force'].includes(mode), 'Invalid --attempt handle.');
  return {
    handle, network, contractId, type, ownerId, entropy: Buffer.from(hex, 'hex'),
    nonceBefore: BigInt(nonce), time: Number(time), force: mode === 'force',
  };
}

async function readNonce(ctx, ownerId) {
  const { data, metadata } = await ctx.sdk.identities.contractNonceWithProof(ownerId, ctx.cfg.contractId);
  // High bits track skipped nonces. Only the low 40 bits are a counter.
  return { nonce: (data ?? 0n) & 0xffffffffffn, time: metadata.timeMs == null ? null : Number(metadata.timeMs) };
}

export function unknown(attempt, details = {}) {
  fail(5, 'unknown', {
    exists: null, attempt: attempt.handle,
    command: `node src/session.mjs reconcile --attempt ${attempt.handle}`, ...details,
  });
}

export async function recover(ctx, attempt, refusal) {
  const { type, ownerId, contractId, entropy, nonceBefore, time } = attempt;
  const end = performance.now() + (ctx.timeout ?? 60000);
  let readFailed = false;
  do {
    try {
      const pv = await requireKnownProtocolVersion(ctx.sdk, ctx.mod, ctx.network);
      const { nonce } = await readNonce(ctx, ownerId);
      const first = nonceBefore > 24n ? nonceBefore - 24n : 0n;
      const last = nonce + 1n;
      if (last < first || last - first >= 1000n) unknown(attempt);
      const ids = new Set();
      for (let i = first; i <= last; i++) {
        const bytes = ctx.mod.Document.generateId(type, ownerId, contractId, entropy, i, pv);
        ids.add(new ctx.mod.Identifier(bytes).toString());
      }
      const { rows, now } = await ownerScan(ctx, type, ownerId, time);
      const doc = rows.find((row) => ids.has(row.id));
      if (doc) return { doc, now, attempt };
    } catch (e) {
      if (e.exitCode === 5) throw e;
      readFailed = true;
    }
    if (performance.now() >= end) break;
    await delay(2000);
  } while (performance.now() < end);
  if (!readFailed && refusal >= 10000 && ![40204, 40100].includes(refusal)) {
    fail(1, `Create refused (code ${refusal}).`);
  }
  unknown(attempt);
}

export async function create(ctx, auth, type, properties, force = false) {
  const { ownerId, identityKey, signer } = auth;
  const { nonce, time } = await readNonce(ctx, ownerId);
  if (!Number.isSafeInteger(time)) fail(1, 'Missing nonce proof time.');
  const entropy = randomBytes(32);
  const contractId = ctx.cfg.contractId;
  const handle = ['v1', ctx.network, contractId, type, ownerId, entropy.toString('hex'),
    nonce, time, force ? 'force' : 'normal'].join(':');
  const attempt = parseAttempt(handle);
  const document = new ctx.mod.Document({
    dataContractId: contractId, documentTypeName: type, ownerId, properties, entropy: Uint8Array.from(entropy),
  });
  ctx.log(handle);
  try {
    const returned = await ctx.sdk.documents.create({ document, identityKey, signer });
    return { doc: unpack(returned), attempt };
  } catch (error) {
    // The SDK chooses the nonce at send time. Never reuse the placeholder id
    // or send another create, even if an identical run was recorded earlier.
    return recover(ctx, attempt, Number(error.code));
  }
}
