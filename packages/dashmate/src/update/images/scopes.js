import { createPublicKey } from 'node:crypto';

export const PLATFORM_COSIGN_SIGNERS = Object.freeze([]);
export const CORE_COSIGN_SIGNERS = Object.freeze([{
  id: 'pasta',
  keys: [{
    file: 'dashd.pub',
    primary: '29590362EC878A81FD3C202B52527BEDABE87984',
    pem: `-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE+qodyhPDFLYpj78mNYH0kNcUsS4k
9X0XX1N1dNMl3ByozB10F17bZBG+MiUgONooUy4kEJG2/KqkfiwxbDPFWw==
-----END PUBLIC KEY-----
`,
  }],
}]);

export const IMAGE_SCOPES = Object.freeze([
  {
    publisher: 'dashpay/platform',
    repositories: ['dashpay/drive', 'dashpay/rs-dapi', 'dashpay/dashmate-helper'],
    threshold: 2,
    signers: PLATFORM_COSIGN_SIGNERS,
  },
  {
    publisher: 'dashpay/dash',
    repositories: ['dashpay/dashd'],
    threshold: 1,
    signers: CORE_COSIGN_SIGNERS,
  },
]);

export function compileScopes(scopes, allowUnpopulated = false) {
  const keysSeen = new Set();
  const byRepository = new Map();
  for (const scope of scopes) {
    const { threshold, signers } = scope;
    const emptyPlatform = allowUnpopulated && scope.publisher === 'dashpay/platform' && !signers.length;
    if (!Number.isInteger(threshold) || threshold < 1
      || (threshold > signers.length && !emptyPlatform)) { throw new Error('Invalid image threshold'); }
    const ids = new Set();
    const trusted = [];
    for (const { id, keys } of signers) {
      if (!/^[a-z0-9-]+$/.test(id) || ids.has(id) || !keys.length) { throw new Error('Invalid image signer'); }
      ids.add(id);
      for (const { pem } of keys) {
        const key = createPublicKey(pem);
        if (key.asymmetricKeyType !== 'ec' || key.asymmetricKeyDetails.namedCurve !== 'prime256v1') {
          throw new Error('Expected an ECDSA P-256 public key');
        }
        const fingerprint = key.export({ format: 'der', type: 'spki' }).toString('hex');
        if (keysSeen.has(fingerprint)) { throw new Error('Duplicate image key'); }
        keysSeen.add(fingerprint);
        trusted.push({ id, key, fingerprint });
      }
    }
    for (const repository of scope.repositories) {
      if (byRepository.has(repository)) { throw new Error('Duplicate image repository'); }
      byRepository.set(repository, { trusted, threshold, publisher: scope.publisher });
    }
  }
  return byRepository;
}

export const SCOPED_REPOSITORIES = compileScopes(IMAGE_SCOPES, true);
