import { createPublicKey, verify } from 'node:crypto';
import { createRequire } from 'node:module';
import { ascii, strictBase64 } from './manifest.js';

const vector = createRequire(import.meta.url)('./knownAnswer.json');

export const RELEASE_CONTEXT = Buffer.from('dashmate-release-sha256sums-v1', 'ascii');
export const SPKI_PREFIX = Buffer.from('3030300b0609608648016503040314032100', 'hex');

export function importSlhKey(hex) {
  return createPublicKey({ key: Buffer.concat([SPKI_PREFIX, Buffer.from(hex, 'hex')]), format: 'der', type: 'spki' });
}

export function checkKnownAnswer() {
  const key = importSlhKey(vector.publicKey);
  const message = Buffer.from(vector.message);
  const signature = strictBase64(vector.signature);
  const good = verify(null, message, { key, context: RELEASE_CONTEXT }, signature);
  const wrong = verify(null, message, { key, context: Buffer.from('wrong') }, signature);
  const absent = verify(null, message, key, signature);
  let rejectedString = false;
  try {
    verify(null, message, { key, context: RELEASE_CONTEXT.toString('ascii') }, signature);
  } catch (error) {
    rejectedString = error.code === 'ERR_INVALID_ARG_TYPE';
  }
  // eslint-disable-next-line no-bitwise
  signature[0] ^= 1;
  const corrupted = verify(null, message, { key, context: RELEASE_CONTEXT }, signature);
  if (!good || wrong || absent || !rejectedString || corrupted) {
    throw new Error('SLH-DSA release known-answer test failed');
  }
}

let checked = false;
export function verifySlh(signer, file, manifest) {
  if (!checked) {
    try {
      checkKnownAnswer();
    } catch (cause) {
      throw new Error('SLH-DSA release known-answer test failed. Check the bundled Node runtime.', { cause });
    }
    checked = true;
  }
  let match;
  let signature;
  try {
    match = /^dashmate-sig-v1 slh-dsa-sha2-128s ([0-9a-f]{64}) ([a-zA-Z0-9+/=]+)\n$/.exec(ascii(file));
    if (!match || !signer.slhDsaSha2128s.includes(match[1])) { return false; }
    signature = strictBase64(match[2]);
  } catch {
    return false;
  }
  return signature.length === 7856
    && verify(null, manifest, { key: importSlhKey(match[1]), context: RELEASE_CONTEXT }, signature);
}
