import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import createPackagePolicy from '../../packages/dashmate/src/update/packagePolicy.js';
import { configuredPackage, runVerifiedTransaction } from '../../packages/dashmate/src/update/installVerifiedPackage.js';
import { defaultRunCommand } from '../../packages/dashmate/src/update/resolveUpdateCandidate.js';
import { RELEASE_CONTEXT } from '../../packages/dashmate/src/update/release/slhDsa.js';

// The disposable container serves both the signed apt repository and GitHub release paths over TLS.
const [work, assets, release, previous, ...primaries] = process.argv.slice(2);
const manifest = fs.readFileSync(path.join(assets, 'SHA256SUMS'));
const signers = primaries.map((primary, i) => {
  const id = `signer-${i}`;
  const { privateKey, publicKey } = generateKeyPairSync('slh-dsa-sha2-128s');
  const key = publicKey.export({ format: 'der', type: 'spki' }).subarray(18).toString('hex');
  const signature = sign(null, manifest, { key: privateKey, context: RELEASE_CONTEXT }).toString('base64');
  fs.writeFileSync(path.join(assets, `SHA256SUMS.${id}.slhdsa`), `dashmate-sig-v1 slh-dsa-sha2-128s ${key} ${signature}\n`);
  return { id, openpgp: [primary], slhDsaSha2128s: [key] };
});
// The apt hook's fixture verifier reads the same signers.
fs.writeFileSync(path.join(work, 'signers.json'), JSON.stringify(signers));
const options = {
  mode: 'unattended',
  policy: createPackagePolicy([{ mode: 'patches' }], { version: '1.0.0', protocolVersion: 1 }),
  assertLock() {},
  authorize: () => ({ assertHeld() {}, release() {} }),
};
const observations = path.join(work, 'releases.json');
let refreshed;
async function tick(outcome, healthy) {
  refreshed = undefined;
  const result = await runVerifiedTransaction(options, fs.mkdtempSync(path.join(work, 'tick-')), {
    signers,
    stateDir: work,
    run: async (file, args, settings) => {
      if (args[0] !== 'update') { return defaultRunCommand(file, args, settings); }
      refreshed = false;
      const output = await defaultRunCommand(file, args, settings);
      refreshed = true;
      return output;
    },
  });
  assert.equal(refreshed, healthy);
  assert.equal(result.outcome, outcome, JSON.stringify(result));
}
const second = path.join(assets, 'SHA256SUMS.signer-1.asc');
fs.renameSync(second, second + '.held');
await tick('awaiting-signatures', true);
fs.renameSync(second + '.held', second);
await tick('soaking', true);
const state = JSON.parse(fs.readFileSync(observations));
assert.equal(Object.keys(state.approvals).length, 1);
Object.values(state.approvals)[0].since -= 49 * 3600000;
fs.writeFileSync(observations, JSON.stringify(state));
await tick('upgraded', true);
assert.equal(fs.readFileSync('/usr/share/dashmate-fixture/payload', 'utf8'), 'verified\n');
execFileSync('/usr/bin/dpkg', ['-i', previous]);
// Keep cached indexes and dependency archives available while refresh fails.
for (const name of ['InRelease', 'Release']) { fs.renameSync(path.join(release, name), path.join(release, `${name}.offline`)); }
await tick('upgraded', false);
const receipt = path.join(work, 'package-install.json');
const current = await configuredPackage(undefined, receipt);
assert.equal(current.version, '1.0.1-1');
assert.equal(fs.existsSync(receipt), false);
assert.equal(fs.readFileSync('/usr/share/dashmate-fixture/payload', 'utf8'), 'verified\n');
execFileSync('/usr/bin/dpkg', ['--unpack', path.join(assets, `dashmate_1.0.1-1_${current.arch}.deb`)]);
await assert.rejects(configuredPackage(undefined, receipt), /fully configured/);
