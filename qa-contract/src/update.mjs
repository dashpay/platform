import { isDeepStrictEqual, parseArgs } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import {
  connect, keyMatches, loadDotEnv, loadDpp, loadOwnerAuth, loadSchema,
  readConfig, requireKnownProtocolVersion, schemaSha, writeConfig,
} from './sdk.mjs';
import { describeUpdate, proposal, validateUpdate } from './contract-update.mjs';

function suitable(key) {
  return key?.purpose === 'AUTHENTICATION' && key.securityLevel === 'CRITICAL' && key.disabledAt == null;
}

export async function update({
  sdk, mod, network, cfg = readConfig(network), timeout = 60000,
  save = writeConfig, auth = () => loadOwnerAuth(sdk, mod, network),
}, broadcast = false) {
  if (!cfg?.contractId) throw new Error('Missing contract-id file.');
  const fetch = () => sdk.contracts.fetchWithProof(cfg.contractId);
  const { data: contract, metadata } = await fetch();
  if (!contract) throw new Error('Contract not found.');
  const live = contract.toJSON(metadata.protocolVersion);
  if (live.id !== cfg.contractId || live.ownerId !== cfg.ownerId || live.config.readonly) {
    throw new Error('Contract id or owner mismatch, or contract is read-only.');
  }
  const schemas = loadSchema();
  const marker = { documentTypes: Object.keys(schemas), schemaSha: schemaSha() };
  function record(verified) {
    save({
      ...cfg, ...marker, version: verified.version,
      updatedAt: new Date(verified.updatedAt ?? Date.now()).toISOString(),
    }, network);
  }

  if (isDeepStrictEqual(live.documentSchemas, schemas)) {
    console.log('Contract already up to date.');
    if (cfg.version !== live.version || cfg.schemaSha !== marker.schemaSha
      || !isDeepStrictEqual(cfg.documentTypes, marker.documentTypes) || cfg.updatedAt === undefined) {
      console.log('The contract-id file is behind. Use --broadcast to repair it without sending.');
      if (broadcast) record(live);
    }
    return;
  }

  const pv = await requireKnownProtocolVersion(sdk, mod, network, { andUpcoming: true });
  if (pv < 14) throw new Error('The QA schema requires protocol version 14 or later.');
  if (pv !== metadata.protocolVersion) throw new Error('Protocol changed during the read. Repeat the dry run.');
  const next = proposal(live, schemas);
  console.log(`${network} PV${pv}, ${live.id}, version ${live.version} -> ${next.version}`);
  const { errors, bytes } = validateUpdate(await loadDpp(), live, next, pv);
  console.log('validateUpdate errors', errors.map(({ code, message }) => ({ code, message })));
  if (errors.length) throw new Error('Contract validation failed.');
  const { added, fee } = describeUpdate(live, next);
  const owner = await sdk.identities.fetch(cfg.ownerId);
  if (!owner) throw new Error('Contract owner not found.');
  console.log(`Added: ${added.join(', ')}. Serialized size: ${bytes} bytes.`);
  console.log(`Estimated fee: ${fee} Dash plus storage. Owner balance: ${owner.balance} credits.`);
  if (!broadcast) {
    console.log('Dry run only. Nothing sent or written.');
    return;
  }

  let credentials;
  try { credentials = await auth(); } catch { /* report public key ids only */ }
  const { ownerId, signer, identityKey, privateKey } = credentials ?? {};
  if (ownerId !== live.ownerId || !suitable(identityKey) || !keyMatches(identityKey, privateKey)) {
    const ids = owner.publicKeys.filter(suitable).map((key) => key.keyId ?? key.id);
    throw new Error(`Use the owner's matching enabled AUTHENTICATION/CRITICAL key (id: ${ids.join(', ') || 'none'}).`);
  }
  const dataContract = mod.DataContract.fromJSON(next, true, pv);
  try {
    await sdk.contracts.update({ dataContract, identityKey, signer });
  } catch {
    console.error('Update reply failed. Checking the contract with proof.');
  }
  const end = performance.now() + timeout;
  do {
    let verified;
    try {
      const proof = await fetch();
      verified = proof.data?.toJSON(proof.metadata.protocolVersion);
    } catch { /* retry the read only */ }
    if (verified?.version === next.version && verified.id === live.id && verified.ownerId === live.ownerId
      && isDeepStrictEqual(verified.documentSchemas, schemas)) {
      record(verified);
      console.log('Verified update and saved contract-id file.');
      return;
    }
    if (performance.now() >= end) break;
    await delay(2000);
  } while (performance.now() < end);
  throw Object.assign(new Error('Update unconfirmed. Run node src/update.mjs before trying again.'), { exitCode: 5 });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  loadDotEnv();
  try {
    const { values } = parseArgs({ options: { broadcast: { type: 'boolean' } } });
    await update(await connect(), values.broadcast);
  } catch (e) {
    console.error(e.message);
    process.exitCode = e.exitCode ?? 1;
  }
}
