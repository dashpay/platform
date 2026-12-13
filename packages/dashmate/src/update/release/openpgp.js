import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { signerKeyrings } from './policy.js';
import { ascii, strictBase64 } from './manifest.js';

export function detachedPacket(armor) {
  const block = /^-----BEGIN PGP SIGNATURE-----\r?\n(?:[A-Za-z][A-Za-z0-9-]*: [ -~]*\r?\n)*\r?\n((?:[A-Za-z0-9+/]+={0,2}\r?\n)+)(?:=[A-Za-z0-9+/]{4}\r?\n)?-----END PGP SIGNATURE-----$/.exec(ascii(armor).trim());
  if (!block) { throw new Error('Expected one detached signature armor block'); }
  const packet = strictBase64(block[1].replace(/[\r\n]/g, ''));
  let header = 2;
  let size = packet[1];
  if (packet[0] === 0xc2) {
    if (size === 255) {
      size = packet.readUInt32BE(2);
      header = 6;
    } else if (size >= 224) {
      throw new Error('Partial signature packet');
    } else if (size >= 192) {
      size = (size - 192) * 256 + packet[2] + 192;
      header = 3;
    }
  } else if ([0x88, 0x89, 0x8a].includes(packet[0])) {
    const lengthBytes = 2 ** (packet[0] - 0x88);
    size = packet.readUIntBE(1, lengthBytes);
    header = lengthBytes + 1;
  } else {
    throw new Error('Expected detached signature packet');
  }
  if (!size || header + size !== packet.length) { throw new Error('Invalid detached signature length'); }
  return packet;
}

export function validStatus(stdout, signer) {
  const rows = stdout.split('\n').filter((line) => line.startsWith('[GNUPG:] '))
    .map((line) => line.slice(9).split(' '));
  const forbidden = ['BADSIG', 'ERRSIG', 'EXPSIG', 'EXPKEYSIG', 'REVKEYSIG', 'NO_PUBKEY', 'KEYEXPIRED', 'KEYREVOKED', 'SIGEXPIRED'];
  if (rows.some(([tag]) => forbidden.includes(tag))
    || !['NEWSIG', 'GOODSIG', 'VALIDSIG'].every((tag) => rows.filter(([name]) => name === tag).length === 1)) { return false; }
  const args = rows.find(([tag]) => tag === 'VALIDSIG');
  return args.length === 11 && signer.openpgp.includes(args[10]) && ['8', '9', '10'].includes(args[8])
    && args[9] === '00' && args[4] === '0' && args[5] === '4' && ['1', '19', '22'].includes(args[7]);
}

function assertKeyring(file) {
  if (!path.isAbsolute(file)) { throw new Error('Expected absolute keyring path'); }
  for (let entry = file; ; entry = path.dirname(entry)) {
    const stat = fs.lstatSync(entry);
    // eslint-disable-next-line no-bitwise
    if ((entry === file ? !stat.isFile() : !stat.isDirectory()) || stat.uid !== 0 || (stat.mode & 0o022)) {
      throw new Error('Unsafe release keyring path');
    }
    if (entry === '/') { break; }
  }
}

export function verifyOpenPgp(signer, armor, { directory, keyringDir, manifestFile, gpgv = '/usr/bin/gpgv' }) {
  let packet;
  try {
    packet = detachedPacket(armor);
  } catch {
    return false;
  }
  try {
    fs.accessSync(gpgv, fs.constants.X_OK);
  } catch (cause) {
    throw new Error('Cannot execute gpgv. Install the gpgv package and retry.', { cause });
  }
  const rings = signerKeyrings(signer).map(({ name }) => path.resolve(keyringDir, name));
  for (const ring of rings) {
    fs.accessSync(ring, fs.constants.R_OK);
    if (process.getuid() === 0) { assertKeyring(ring); }
  }
  const home = fs.mkdtempSync(path.join(directory, 'gpgv-'));
  try {
    const signature = path.join(directory, `${signer.id}.sig`);
    fs.writeFileSync(signature, packet, { mode: 0o600, flag: 'wx' });
    const stdout = execFileSync('/usr/bin/env', [
      '-i', 'PATH=/usr/sbin:/usr/bin:/sbin:/bin', 'LC_ALL=C', gpgv,
      '--homedir', home, ...rings.flatMap((ring) => ['--keyring', ring]), '--status-fd', '1', '--', signature, manifestFile,
    ], { cwd: '/', env: {}, encoding: 'utf8', maxBuffer: 32768, timeout: 10000, stdio: ['ignore', 'pipe', 'pipe'] });
    return validStatus(stdout, signer);
  } catch (error) {
    if ([126, 127].includes(error.status) || error.code === 'ENOENT') {
      throw new Error('Cannot execute gpgv. Install the gpgv package and retry.', { cause: error });
    }
    if (error.status === 1 || (error.status === 2 && /^\[GNUPG:\] (ERRSIG|NO_PUBKEY|NODATA) /m.test(error.stdout))) { return false; }
    throw error;
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
}
