import { createPrivateKey, createPublicKey, sign } from 'node:crypto';
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { checkKnownAnswer, SPKI_PREFIX, RELEASE_CONTEXT, verifySlh } from '../../packages/dashmate/src/update/release/slhDsa.js';
import { parseManifest } from '../../packages/dashmate/src/update/release/manifest.js';
import { RELEASE_SIGNERS } from '../../packages/dashmate/src/update/release/policy.js';

export function assertNode(version = process.versions.node) {
  const [major, minor] = version.split('.').map(Number);
  if (!(major > 24 || (major === 24 && minor >= 8))) { throw new Error('Signing requires Node 24.8.0 or newer'); }
}

if (process.argv[1] && fs.existsSync(process.argv[1])
  && fs.realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  assertNode();
  checkKnownAnswer();
  const [manifestFile, id, privateFile, output] = process.argv.slice(2);
  const signer = RELEASE_SIGNERS.find((entry) => entry.id === id);
  if (!signer) { throw new Error('Unknown release signer'); }
  const manifest = fs.readFileSync(manifestFile);
  parseManifest(manifest);
  const pem = fs.readFileSync(privateFile, 'utf8');
  if (!pem.startsWith('-----BEGIN ENCRYPTED PRIVATE KEY-----')) { throw new Error('Expected encrypted PKCS#8 PEM'); }
  const passphrase = fs.readFileSync(0);
  const key = createPrivateKey({ key: pem, passphrase });
  passphrase.fill(0);
  const spki = createPublicKey(key).export({ format: 'der', type: 'spki' });
  if (spki.length !== 50 || !spki.subarray(0, 18).equals(SPKI_PREFIX)) { throw new Error('Unexpected release key type'); }
  const publicKey = spki.subarray(18).toString('hex');
  if (!signer.slhDsaSha2128s.includes(publicKey)) { throw new Error('Unenrolled release key'); }
  const signature = sign(null, manifest, { key, context: RELEASE_CONTEXT });
  const line = Buffer.from(`dashmate-sig-v1 slh-dsa-sha2-128s ${publicKey} ${signature.toString('base64')}\n`);
  if (!verifySlh(signer, line, manifest)) { throw new Error('SLH-DSA signature failed readback'); }
  fs.writeFileSync(output, line, { flag: 'wx', mode: 0o600 });
}
