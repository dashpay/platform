import fs from 'node:fs';
import { validProtocol } from '../release/metadata.js';
import { DIGEST, VERSION, verifyImage, PAYLOAD_LIMIT } from './verify.js';

export const firstParty = {
  drive_abci: 'dashpay/drive',
  rs_dapi: 'dashpay/rs-dapi',
  dashmate_helper: 'dashpay/dashmate-helper',
};

export function loadImageLock(directory = new URL('../../../', import.meta.url), scopes = undefined) {
  const lock = JSON.parse(fs.readFileSync(new URL('image-lock.json', directory)));
  if ((lock.protocolVersion !== undefined && !validProtocol(lock.protocolVersion))
    || (lock.unattended !== undefined && lock.unattended !== false)
    || lock.version !== 1 || !['deb', 'npm', 'helper'].includes(lock.flavor)
    || typeof lock.images?.core?.minimum !== 'string' || !VERSION.test(lock.images.core.minimum)) {
    throw new Error('Corrupt image lock');
  }
  const { override } = lock.images.core;
  if (override && (!VERSION.test(override.version) || !DIGEST.test(override.digest))) {
    throw new Error('Invalid Core override');
  }
  for (const [name, entry] of Object.entries(lock.images)) {
    if (name !== 'core' && (!DIGEST.test(entry.digest) || typeof entry.ref !== 'string')) { throw new Error(`Invalid lock entry ${name}`); }
  }
  if (lock.flavor !== 'deb') { return { lock, seed: null }; }
  for (const [name, repository] of Object.entries(firstParty)) {
    if (!lock.images[name]?.ref.startsWith(`${repository}:`)) { throw new Error(`Missing first-party lock for ${name}`); }
  }
  const folder = new URL('image-signatures/dashpay/dashd/', directory);
  const files = fs.readdirSync(folder).filter((file) => file.endsWith('.payload'));
  if (files.length !== 1) { throw new Error('Missing Core seed'); }
  const digest = `sha256:${files[0].slice(0, -8)}`;
  if (!DIGEST.test(digest)) { throw new Error('Invalid Core seed digest'); }
  const payload = fs.readFileSync(new URL(files[0], folder));
  const sigFile = new URL(`${digest.slice(7)}.cosig`, folder);
  if (payload.length > PAYLOAD_LIMIT || fs.statSync(sigFile).size > 1024) { throw new Error('Oversized Core seed'); }
  const signature = fs.readFileSync(sigFile, 'utf8').replace(/\n$/, '');
  const { candidates: [seed] } = verifyImage('dashpay/dashd', digest, [[{ payload, signature }]], scopes);
  if (!seed) { throw new Error('Core seed did not verify'); }
  return { lock, seed };
}
