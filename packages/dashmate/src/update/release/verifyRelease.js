import fs from 'node:fs';
import path from 'node:path';
import { parseManifest } from './manifest.js';
import { verifyOpenPgp } from './openpgp.js';
import { verifySlh } from './slhDsa.js';
import { RELEASE_POLICY, RELEASE_SIGNERS, validateSigners } from './policy.js';

export function verifyAttached(manifest, signatures, {
  directory, keyringDir = '/usr/lib/dashmate/release-keys', signers = RELEASE_SIGNERS,
  openpgp = verifyOpenPgp, slhDsa = verifySlh, requireAll = false,
}) {
  validateSigners(signers);
  const files = parseManifest(manifest);
  const manifestFile = path.join(directory, 'SHA256SUMS');
  fs.writeFileSync(manifestFile, manifest, { mode: 0o600, flag: 'wx' });
  const approved = [];
  for (const signer of signers) {
    const pair = signatures.get(signer.id);
    if (!pair) { continue; }
    let checks;
    try {
      checks = {
        openpgp: pair.asc && openpgp(signer, pair.asc, { directory, keyringDir, manifestFile }),
        'slh-dsa-sha2-128s': pair.slhdsa && slhDsa(signer, pair.slhdsa, manifest),
      };
    } catch (error) {
      throw Object.assign(error, { verifierUnavailable: true });
    }
    if (requireAll && ((pair.asc && !checks.openpgp) || (pair.slhdsa && !checks['slh-dsa-sha2-128s']))) {
      throw new Error('Invalid attached release signature');
    }
    if (RELEASE_POLICY.requiredSchemes.every((scheme) => checks[scheme])) { approved.push(signer.id); }
  }
  return { files, approved };
}

export default function verifyRelease(manifest, signatures, options) {
  const { threshold = RELEASE_POLICY.threshold } = options;
  if (!Number.isSafeInteger(threshold) || threshold < RELEASE_POLICY.threshold) { throw new Error('Invalid signature threshold'); }
  const { files, approved } = verifyAttached(manifest, signatures, options);
  if (approved.length < threshold) {
    throw Object.assign(new Error('Insufficient hybrid release signatures'), {
      code: 'INSUFFICIENT_SIGNATURES', approved, required: threshold,
    });
  }
  return { files, approved };
}
