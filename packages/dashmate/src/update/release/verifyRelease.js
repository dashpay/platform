import fs from 'node:fs';
import path from 'node:path';
import { parseManifest } from './manifest.js';
import { verifyOpenPgp } from './openpgp.js';
import { verifySlh } from './slhDsa.js';
import { RELEASE_POLICY, RELEASE_SIGNERS, validateSigners } from './policy.js';

export function verifyAttached(manifest, signatures, {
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
    try {
      const checks = {
        openpgp: pair.asc && openpgp(signer, pair.asc, { directory, keyringDir, manifestFile }),
        'slh-dsa-sha2-128s': pair.slhdsa && verifySlh(signer, pair.slhdsa, manifest),
      };
      if (requireAll && ((pair.asc && !checks.openpgp) || (pair.slhdsa && !checks['slh-dsa-sha2-128s']))) {
        throw new Error('Invalid attached release signature');
      }
      if (RELEASE_POLICY.requiredSchemes.every((scheme) => checks[scheme])) { approved.push(signer.id); }
    } catch (error) {
      if (requireAll) { throw error; }
      // Other signers can still meet the threshold when this signer has expired or rotated.
    }
  }
  return { files, approved };
}

export default function verifyRelease(manifest, signatures, options) {
  const { files, approved } = verifyAttached(manifest, signatures, options);
  if (approved.length < RELEASE_POLICY.threshold) { throw new Error('Insufficient hybrid release signatures'); }
  return { files, approved };
}
