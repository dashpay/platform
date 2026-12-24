import { verify } from 'node:crypto';
import { SCOPED_REPOSITORIES } from './scopes.js';

// The one digest image signatures are made and checked with. Nothing in a payload,
// a signature or a source selects another.
export const IMAGE_SIGNATURE_DIGEST = 'sha384';
export const DIGEST = /^sha256:[0-9a-f]{64}$/;
export const VERSION = /^(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})(-(rc|beta|alpha|dev)\.(0|[1-9]\d{0,8}))?$/;
export const MAX_PAIRS = 32;
export const PAYLOAD_LIMIT = 8192;
const repositoryPattern = /^(?:(?:docker\.io|index\.docker\.io|registry-1\.docker\.io)\/)?([a-z0-9]+(?:[._-][a-z0-9]+)*(?:\/[a-z0-9]+(?:[._-][a-z0-9]+)*)+)$/;

export function decodeSignature(signature) {
  if (typeof signature !== 'string' || !signature.length || signature.length > 172) {
    throw new Error('Invalid image signature length');
  }
  const der = Buffer.from(signature, 'base64');
  if (der.length > 128 || der.toString('base64') !== signature) {
    throw new Error('Invalid image signature encoding');
  }
  return der;
}

export function parsePayload(bytes, repository, digest) {
  const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  const data = JSON.parse(text);
  // JSON.parse validates the syntax. Scan complete string tokens so escaped keys
  // compare by decoded value and structural characters inside strings stay inert.
  const objects = [];
  for (const [token] of text.matchAll(/"(?:\\[\s\S]|[^"\\])*"\s*:?|[{}]/g)) {
    if (token === '{') { objects.push(new Set()); }
    if (token === '}') { objects.pop(); }
    if (token.endsWith(':')) {
      const key = JSON.parse(token.slice(0, -1));
      if (objects.at(-1).has(key)) { throw new Error('Duplicate image payload key'); }
      objects.at(-1).add(key);
    }
  }
  const reference = data?.critical?.identity?.['docker-reference'];
  if (data?.critical?.type !== 'cosign container image signature'
    || typeof reference !== 'string' || repositoryPattern.exec(reference)?.[1] !== repository
    || !DIGEST.test(digest) || data.critical.image?.['docker-manifest-digest'] !== digest) {
    throw new Error('Image identity or digest mismatch');
  }
  const version = data.optional?.version;
  if (typeof version !== 'string' || !VERSION.test(version)) { throw new Error('Invalid signed image version'); }
  return version;
}

// A malformed or oversized source contributes no votes, including its valid prefix.
export function verifyImage(repository, digest, sources, scopes = SCOPED_REPOSITORIES) {
  const scope = scopes.get(repository);
  if (!scope || !DIGEST.test(digest)) { throw new Error('Unknown image scope or digest'); }
  const groups = new Map();
  const errors = [];
  for (const pairs of sources) {
    try {
      if (!Array.isArray(pairs) || pairs.length > MAX_PAIRS) { throw new Error('Too many signature pairs'); }
      const checked = pairs.map(({ payload, signature }) => {
        if (!Buffer.isBuffer(payload) || payload.length > PAYLOAD_LIMIT) { throw new Error('Image payload exceeds limit'); }
        decodeSignature(signature);
        return { payload, signature };
      });
      for (const { payload, signature } of checked) {
        const key = payload.toString('base64');
        if (!groups.has(key)) { groups.set(key, { payload, signatures: new Set() }); }
        groups.get(key).signatures.add(signature);
      }
    } catch (error) { errors.push(error.message); }
  }
  const candidates = [];
  for (const { payload, signatures } of groups.values()) {
    const ids = new Set();
    const proofs = new Set();
    for (const signature of signatures) {
      for (const { id, key } of scope.trusted) {
        if (!ids.has(id) && verify(IMAGE_SIGNATURE_DIGEST, payload, key, decodeSignature(signature))) {
          ids.add(id);
          proofs.add(signature);
        }
      }
    }
    if (ids.size >= scope.threshold) {
      try {
        const version = parsePayload(payload, repository, digest);
        candidates.push({
          repository,
          digest,
          version,
          signers: [...ids],
          evidence: [...proofs].map((signature) => ({ payload: payload.toString('base64'), signature })),
        });
      } catch (error) { errors.push(error.message); }
    }
  }
  return { candidates, errors };
}

export function hasImageConflict(candidates) {
  const versions = new Map();
  const digests = new Map();
  return candidates.some(({ repository, version, digest }) => {
    const v = JSON.stringify([repository, version]);
    const d = JSON.stringify([repository, digest]);
    if ((versions.has(v) && versions.get(v) !== digest)
      || (digests.has(d) && digests.get(d) !== version)) { return true; }
    versions.set(v, digest);
    digests.set(d, version);
    return false;
  });
}
