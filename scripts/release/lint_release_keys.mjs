import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { RELEASE_POLICY, RELEASE_SIGNERS, signerKeyrings, validateSigners } from '../../packages/dashmate/src/update/release/policy.js';

import { compileScopes, IMAGE_SCOPES } from '../../packages/dashmate/src/update/images/scopes.js';

const imageKeyDir = fileURLToPath(new URL('../../packages/dashmate/image-keys/', import.meta.url));

export const keyringDir = fileURLToPath(new URL('../../packages/dashmate/release-keys/', import.meta.url));

export function lintImageKeys(allowUnpopulated = false) {
  compileScopes(IMAGE_SCOPES, allowUnpopulated);
  const expected = [];
  for (const { publisher, signers } of IMAGE_SCOPES) {
    if (publisher === 'dashpay/platform' && RELEASE_SIGNERS.some(
      ({ id }) => !signers.some((signer) => signer.id === id),
    )) { throw new Error('Missing release signer image key'); }
    for (const { id, keys } of signers) {
      for (const { pem, file, primary } of keys) {
        const image = path.join(imageKeyDir, file);
        if (fs.readFileSync(image, 'utf8') !== pem) { throw new Error('Image key differs from pin'); }
        let ring;
        if (publisher === 'dashpay/dash') {
          ring = fileURLToPath(new URL('./core-keys/pasta.gpg', import.meta.url));
        } else {
          const signer = RELEASE_SIGNERS.find((entry) => entry.id === id);
          ring = path.join(keyringDir, signerKeyrings(signer).find((key) => key.primary === primary).name);
        }
        const status = execFileSync('gpgv', ['--status-fd', '1', '--keyring', ring, '--', `${image}.asc`, image], { encoding: 'utf8' });
        if (!status.split('\n').some((line) => line.startsWith('[GNUPG:] VALIDSIG ') && line.split(' ').at(-1) === primary)) {
          throw new Error('Image key tie has wrong primary');
        }
        expected.push(file, `${file}.asc`);
      }
    }
  }
  if (JSON.stringify(expected.sort()) !== JSON.stringify(fs.readdirSync(imageKeyDir).sort())) {
    throw new Error('Unexpected image key files');
  }
}

export function lintReleaseKeys(
  signers = RELEASE_SIGNERS,
  directory = keyringDir,
  now = new Date(),
  allowUnpopulated = false,
) {
  validateSigners(signers);
  if (signers.length < RELEASE_POLICY.threshold && !(allowUnpopulated && signers.length === 0)) {
    throw new Error(`At least ${RELEASE_POLICY.threshold} enrolled release signers are required.`);
  }
  const rings = signers.flatMap(signerKeyrings);
  const expected = rings.map(({ name }) => name).sort();
  const actual = fs.readdirSync(directory).filter((file) => file !== 'README.md').sort();
  if (JSON.stringify(expected) !== JSON.stringify(actual)) { throw new Error('Release keys differ from pinned signers'); }
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'release-key-lint-'));
  const cutoff = new Date(now);
  cutoff.setUTCMonth(cutoff.getUTCMonth() + 24);
  const seen = new Set();
  try {
    const inspect = (args, file) => execFileSync(
      'gpg',
      ['--batch', '--no-options', '--homedir', home, ...args, file],
      { env: { PATH: process.env.PATH, LC_ALL: 'C' }, encoding: 'utf8', timeout: 15000, maxBuffer: 262144 },
    );
    for (const { name, primary: expectedPrimary } of rings) {
      const file = path.join(directory, name);
      if (!fs.lstatSync(file).isFile() || ![0x98, 0x99, 0xc6].includes(fs.readFileSync(file)[0])) {
        throw new Error('Expected binary public keyring');
      }
      const packets = inspect(['--list-only', '--list-packets'], file);
      const tags = [...packets.matchAll(/^# off=\d+ ctb=[a-f0-9]+ tag=(\d+) /gm)].map((m) => Number(m[1]));
      if (tags.filter((tag) => tag === 6).length !== 1 || tags.some((tag) => ![2, 6, 13, 14, 17].includes(tag))) {
        throw new Error('Unexpected packet types in release keyring');
      }
      const rows = inspect(['--with-colons', '--show-keys'], file).split('\n').map((line) => line.split(':'));
      const primary = rows.filter(([type]) => type === 'pub');
      if (primary.length !== 1) { throw new Error('Expected one primary key'); }
      if (!rows.some((row) => ['pub', 'sub'].includes(row[0]) && row[11].includes('s'))) {
        throw new Error('Keyring has no signing key');
      }
      for (const [index, row] of rows.entries()) {
        if (!['pub', 'sub'].includes(row[0])) { continue; }
        const fingerprint = rows[index + 1];
        if (fingerprint?.[0] !== 'fpr' || seen.has(fingerprint[9])
          || (row[0] === 'pub' && expectedPrimary !== fingerprint[9])
          || ['r', 'e', 'd', 'i'].includes(row[1]) || (row[6] && !(Number(row[6]) * 1000 > cutoff.getTime()))
          || !['1', '19', '22'].includes(row[3]) || (row[3] === '1' && Number(row[2]) < 3072)
          || (row[0] === 'sub' && row[11] !== 's')) { throw new Error(`Unacceptable release key in ${name}`); }
        seen.add(fingerprint[9]);
      }
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const allow = args.length === 1 && args[0] === '--allow-unpopulated-signers';
  const tag = args.length === 1 && /^--release-tag=v\d+\.\d+\.\d+(-(alpha|beta|rc|dev)\.\d+)?$/.exec(args[0]);
  if (tag && !tag[1] && RELEASE_SIGNERS.length < RELEASE_POLICY.unattendedThreshold) {
    throw new Error('A final release requires two enrolled maintainers for unattended updates');
  }
  if (args.length && !allow && !tag) { throw new Error('Unknown keyring validation option'); }
  lintImageKeys(allow);
  lintReleaseKeys(RELEASE_SIGNERS, keyringDir, new Date(), allow);
}
