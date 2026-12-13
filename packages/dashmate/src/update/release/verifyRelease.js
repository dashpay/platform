import fs from 'node:fs';
import path from 'node:path';
import { parseManifest } from './manifest.js';
import { verifyOpenPgp } from './openpgp.js';
import { verifySlh } from './slhDsa.js';
import { RELEASE_POLICY, RELEASE_SIGNERS, validateSigners } from './policy.js';

export default function verifyRelease(manifest, signatures, {
  directory, keyringDir = '/usr/lib/dashmate/release-keys', signers = RELEASE_SIGNERS,
  openpgp = verifyOpenPgp, requireAll = false,
}) {
  validateSigners(signers);
  const files = parseManifest(manifest);
  const manifestFile = path.join(directory, 'SHA256SUMS');
  fs.writeFileSync(manifestFile, manifest, { mode: 0o600, flag: 'wx' });
  const approved = [];
  for (const signer of signers) {
    const pair = signatures.get(signer.id);
    if (!pair) { continue; }
    const pgp = pair.asc && openpgp(signer, pair.asc, { directory, keyringDir, manifestFile });
    const slh = pair.slhdsa && verifySlh(signer, pair.slhdsa, manifest);
    if (requireAll && ((pair.asc && !pgp) || (pair.slhdsa && !slh))) { throw new Error('Invalid attached release signature'); }
    if (pgp && slh) { approved.push(signer.id); }
  }
  if (approved.length < RELEASE_POLICY.threshold) { throw new Error('Insufficient hybrid release signatures'); }
  return { files, approved };
}
