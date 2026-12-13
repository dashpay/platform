import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import verifyRelease, { verifyAttached } from '../../packages/dashmate/src/update/release/verifyRelease.js';
import { verifyOpenPgp } from '../../packages/dashmate/src/update/release/openpgp.js';
import { RELEASE_SIGNERS } from '../../packages/dashmate/src/update/release/policy.js';
import { keyringDir } from './lint_release_keys.mjs';

export function verifyAssets(sourceDir, final, gpgv = '/usr/bin/gpgv') {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'release-verify-'));
  try {
    const manifest = fs.readFileSync(path.join(sourceDir, 'SHA256SUMS'));
    const signatures = new Map();
    for (const file of fs.readdirSync(sourceDir).filter((name) => name.startsWith('SHA256SUMS.'))) {
      if (file === 'SHA256SUMS.asc') { continue; }
      const match = /^SHA256SUMS\.([a-z0-9-]+)\.(asc|slhdsa)$/.exec(file);
      if (!match || !RELEASE_SIGNERS.some(({ id }) => id === match[1])) { throw new Error('Unexpected release signature'); }
      const pair = signatures.get(match[1]) ?? {};
      pair[match[2]] = fs.readFileSync(path.join(sourceDir, file));
      signatures.set(match[1], pair);
    }
    const verify = final ? verifyRelease : verifyAttached;
    const { approved } = verify(manifest, signatures, {
      directory,
      keyringDir,
      requireAll: true,
      openpgp: (signer, file, options) => verifyOpenPgp(signer, file, { ...options, gpgv }),
    });
    const legacy = RELEASE_SIGNERS.filter(({ id, legacyPublisher }) => legacyPublisher && approved.includes(id));
    const compatibility = path.join(sourceDir, 'SHA256SUMS.asc');
    if (fs.existsSync(compatibility)) {
      const existing = fs.readFileSync(compatibility);
      const signer = legacy.find(({ id }) => signatures.get(id).asc.equals(existing));
      if (!signer) { throw new Error('Mismatched compatibility signature'); }
      return signer.id;
    }
    if (final && !legacy.length) { throw new Error('No approved legacy publisher signer'); }
    return legacy[0]?.id;
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const [mode, value, gpgv] = process.argv.slice(2);
  if (mode === 'signer') {
    const signer = RELEASE_SIGNERS.find(({ openpgp }) => openpgp.includes(value));
    if (!signer) { throw new Error('No enrolled signer has this release primary'); }
    process.stdout.write(signer.id);
  } else if (mode === 'attached' || mode === 'final') {
    process.stdout.write(verifyAssets(value, mode === 'final', gpgv) ?? '');
  } else {
    throw new Error('Expected signer, attached or final');
  }
}
