// Submit a single testRun document (an append-only test-execution record).
//
// QA_IDENTITY_ID is whoever records the run: the contract owner or any identity
// the owner listed with admin.mjs. The run's $ownerId is that identity.
//
// Usage:
//   QA_IDENTITY_ID=... QA_PRIVATE_KEY=... node src/submit-run.mjs \
//     --testId CORE-05 --result pass --buildRef 45fdf33901 \
//     --device "iPhone 16 (iOS 18.2)" --evidence "txid:30010050…" --notes "..."
//
//   --result must be one of: pass | fail | blocked | skipped
//   --network defaults to $NETWORK (testnet). --blockerReason for blocked/skipped.
//   --ranOn names the network the test ran on when it is not the one the run is
//   recorded on: a devnet or local network run is recorded on the testnet QA
//   contract with `--ranOn devnet` or `--ranOn local`.

import { parseArgs } from 'node:util';
import { randomBytes } from 'node:crypto';
import {
  loadDotEnv, connect, loadOwnerAuth, readConfig, networkId, findAdmin, requireCurrentSchema,
} from './sdk.mjs';
import { appCode, DEFAULT_APP } from './codes.mjs';

const RESULTS = ['pass', 'fail', 'blocked', 'skipped'];

async function main() {
  loadDotEnv();
  const { values } = parseArgs({
    options: {
      testId: { type: 'string' },
      app: { type: 'string' },
      result: { type: 'string' },
      buildRef: { type: 'string' },
      network: { type: 'string' },
      ranOn: { type: 'string' },
      device: { type: 'string' },
      evidence: { type: 'string' },
      notes: { type: 'string' },
      blockerReason: { type: 'string' },
      force: { type: 'boolean', default: false },
    },
  });

  const appName = values.app || DEFAULT_APP;
  const app = appCode(appName);
  const testId = values.testId?.trim();
  const result = values.result?.trim().toLowerCase();
  const buildRef = values.buildRef?.trim();
  if (!testId || !result || !buildRef) {
    throw new Error('Required: --testId, --result, --buildRef.');
  }
  if (!RESULTS.includes(result)) {
    throw new Error(`--result must be one of: ${RESULTS.join(', ')} (got '${result}').`);
  }
  // A run can never be changed or deleted, so an empty --ranOn is refused
  // rather than read as "where the run is written".
  if (values.ranOn !== undefined && !values.ranOn.trim()) {
    throw new Error('--ranOn needs the network the test ran on (devnet, local or testnet).');
  }

  // --network selects the target network (so the connection, the loaded contract
  // config, and the stamped properties.network all agree), defaulting to $NETWORK.
  if (values.network?.trim()) process.env.NETWORK = values.network.trim();

  const { sdk, mod, network } = await connect();
  const cfg = readConfig(network);
  if (!cfg?.contractId) throw new Error(`No contract registered for ${network}. Run register.mjs first.`);
  requireCurrentSchema(cfg, network);
  const contractId = cfg.contractId;

  const { ownerId, signer, identityKey } = await loadOwnerAuth(sdk, mod, network);

  // The platform accepts a run only from an identity the contract owner listed
  // (testRun.ownerRefersTo). Say so here rather than let the create be refused
  // with a reference error, which would also cost the writer its fee. The read
  // can be a block behind, so a listing made seconds ago may not show yet.
  if (!await findAdmin(sdk, contractId, ownerId)) {
    throw new Error(`${ownerId} is not listed as an admin of ${contractId} on ${network}, so it cannot record runs. `
      + `Ask the contract owner (${cfg.ownerId ?? 'see contract-id file'}) to run: node src/admin.mjs add ${ownerId}. `
      + 'If it was listed a moment ago, run this again in a few seconds.');
  }

  // App lookups can never change, so a run filed under a code this contract
  // stores for another app stays wrong for good: refuse when codes.mjs and the
  // contract disagree.
  const appRes = await sdk.documents.query({
    dataContractId: contractId, documentTypeName: 'app', where: [['code', '==', app]], limit: 1,
  });
  let storedAppName;
  for (const d of appRes.values()) if (d) storedAppName = d.toJSON().name;
  if (storedAppName !== undefined && storedAppName.toLowerCase() !== appName.toLowerCase()) {
    throw new Error(`App code ${app} is stored as '${storedAppName}' on ${contractId}, but codes.mjs gives it to '${appName}'. `
      + 'Fix codes.mjs to match the contract; nothing was recorded.');
  }

  // testRun is immutable + non-deletable, so a typo'd testId would create a
  // permanent orphan. Require the matching (testId, app) testCase to exist first.
  if (!values.force) {
    const res = await sdk.documents.query({
      dataContractId: contractId,
      documentTypeName: 'testCase',
      where: [['testId', '==', testId], ['app', '==', app]],
      limit: 1,
    });
    let exists = false;
    for (const d of res.values()) if (d) exists = true;
    if (!exists) {
      throw new Error(`No testCase '${testId}' for app '${appName}' (code ${app}) on ${network}. `
        + 'Seed it first, or pass --force to record the run anyway.');
    }
  }

  // The QA contract lives on testnet, so a test run on a devnet or a local
  // network is recorded there and says where it ran through --ranOn.
  const ranOn = values.ranOn?.trim() || network;
  const properties = {
    testId, app, result, network: networkId(ranOn), buildRef,
  };
  if (values.device) properties.device = values.device;
  if (values.evidence) properties.evidence = values.evidence;
  if (values.notes) properties.notes = values.notes;
  if (values.blockerReason) properties.blockerReason = values.blockerReason;

  const { Document } = mod;
  const doc = new Document({
    ownerId,
    dataContractId: contractId,
    documentTypeName: 'testRun',
    properties,
    entropy: Uint8Array.from(randomBytes(32)),
  });

  console.log(`Submitting testRun: ${appName}/${testId} = ${result} (build ${buildRef}, ran on ${ranOn}) on ${network} ...`);
  await sdk.documents.create({ document: doc, identityKey, signer });
  console.log(`✅ testRun recorded for ${appName}/${testId} (${result}).`);
}

main().catch((e) => { console.error('submit-run failed:', e?.stack || e); process.exit(1); });
