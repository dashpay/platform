import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import verifyRelease, { verifyAttached } from '../../packages/dashmate/src/update/release/verifyRelease.js';
import { METADATA_LIMIT } from '../../packages/dashmate/src/update/release/manifest.js';
import { verifyOpenPgp } from '../../packages/dashmate/src/update/release/openpgp.js';
import { RELEASE_SIGNERS } from '../../packages/dashmate/src/update/release/policy.js';
import { keyringDir } from './lint_release_keys.mjs';

function readMetadata(file) {
  // eslint-disable-next-line no-bitwise
  const fd = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile() || stat.size > METADATA_LIMIT) { throw new Error('Invalid release metadata size'); }
    const bytes = Buffer.alloc(METADATA_LIMIT + 1);
    let count = 0;
    while (count < bytes.length) {
      const size = fs.readSync(fd, bytes, count, bytes.length - count);
      if (size === 0) { break; }
      count += size;
    }
    if (count !== stat.size) { throw new Error('Release metadata changed during verification'); }
    return bytes.subarray(0, count);
  } finally {
    fs.closeSync(fd);
  }
}

export function verifyAssets(sourceDir, final, gpgv = '/usr/bin/gpgv', withApprovals = false) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'release-verify-'));
  try {
    const manifest = readMetadata(path.join(sourceDir, 'SHA256SUMS'));
    const signatures = new Map();
    for (const file of fs.readdirSync(sourceDir).filter((name) => name.startsWith('SHA256SUMS.'))) {
      if (file === 'SHA256SUMS.asc') { continue; }
      const match = /^SHA256SUMS\.([a-z0-9-]+)\.(asc|slhdsa)$/.exec(file);
      if (!match || !RELEASE_SIGNERS.some(({ id }) => id === match[1])) { throw new Error('Unexpected release signature'); }
      const pair = signatures.get(match[1]) ?? {};
      pair[match[2]] = readMetadata(path.join(sourceDir, file));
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
      const existing = readMetadata(compatibility);
      const signer = legacy.find(({ id }) => signatures.get(id).asc.equals(existing));
      if (!signer) { throw new Error('Mismatched compatibility signature'); }
      return withApprovals ? { signer: signer.id, approved } : signer.id;
    }
    if (final && !legacy.length) { throw new Error('No approved legacy publisher signer'); }
    return withApprovals ? { signer: legacy[0]?.id, approved } : legacy[0]?.id;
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
  } else if (mode === 'approvals') {
    process.stdout.write(JSON.stringify(verifyAssets(value, true, gpgv, true)));
  } else if (mode === 'attached' || mode === 'final') {
    process.stdout.write(verifyAssets(value, mode === 'final', gpgv) ?? '');
  } else {
    throw new Error('Expected signer, attached or final');
  }
}
