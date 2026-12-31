import { createPublicKey } from 'node:crypto';

// The DER SubjectPublicKeyInfo of every image key starts with these bytes: an EC key
// on secp384r1 with its point uncompressed. Node also reads compressed, hybrid and
// explicit-parameter encodings of one point as secp384r1 and exports each
// differently, so only this one encoding is accepted, and the SPKI then
// identifies one key.
const P384_SPKI_PREFIX = Buffer.from('3076301006072a8648ce3d020106052b8104002203620004', 'hex');
const P384_SPKI_LENGTH = 120;

/**
 * The fingerprint of an image key: its SPKI as hex. Throws unless it is an
 * uncompressed ECDSA P-384 public key, since crypto.verify would otherwise
 * verify with an RSA or a P-256 key just the same.
 *
 * @param {KeyObject} key
 * @return {string}
 */
export function imageKeyFingerprint(key) {
  const spki = key.type === 'public' && key.asymmetricKeyType === 'ec'
    && key.asymmetricKeyDetails.namedCurve === 'secp384r1'
    ? key.export({ format: 'der', type: 'spki' })
    : null;
  if (spki?.length !== P384_SPKI_LENGTH || !spki.subarray(0, P384_SPKI_PREFIX.length).equals(P384_SPKI_PREFIX)) {
    throw new Error('Expected an uncompressed ECDSA P-384 public key');
  }
  return spki.toString('hex');
}

export const PLATFORM_COSIGN_SIGNERS = Object.freeze([{
  id: 'shumkov',
  keys: [{
    file: 'shumkov.pub',
    primary: 'A7BB9428CE76EF67E0FC8C1E527AE59445ED1340',
    pem: `-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEIu2CIPx8v0OvQPidwUhGMNz+hFWiqQFB
f11v5KodUQ9Ct22XPape+xjEkiPNSGNLsgwRvV3/Bk2D4yrQuYZgcMNt23o/7M3N
cQKAlKPr8LWrXt+pYFZFKBgFjZ0UNGTl
-----END PUBLIC KEY-----
`,
  }, {
    file: 'shumkov-2.pub',
    primary: 'A7BB9428CE76EF67E0FC8C1E527AE59445ED1340',
    pem: `-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEoeTa/HEI12LHM0Z2Tu9WKcOwWtggWxRd
DZrZN3BICSNuo+U53FQ+nGLDBcDwsaE4r7ntX66IfTcsJZnL0XJ7xWj1JEOUYOJR
oEjI/sbAY1OSB9tuU9uzIiDjTv0qyiQr
-----END PUBLIC KEY-----
`,
  }],
}, {
  id: 'quantumexplorer',
  keys: [{
    file: 'quantumexplorer.pub',
    primary: 'B0A20A4A8B17CF3AF6130BC382C3D4027BF61617',
    pem: `-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEPek09lm6o3Gz9KOg4vFkljEb9FSEeECI
D0/3y3PB/Wl3h+e4BL4IpsYCQxmTCmE8u8dgi+V9SXPEqyzxa55Y3exPp1gmavHl
WC5G2TJwE1tLLZ3MLCodmewRqvoK+Ugh
-----END PUBLIC KEY-----
`,
  }],
}]);
export const CORE_COSIGN_SIGNERS = Object.freeze([{
  id: 'pasta',
  keys: [{
    file: 'dashd.pub',
    primary: '29590362EC878A81FD3C202B52527BEDABE87984',
    pem: `-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEcI5Fd9vw8blZC2u9SAz9n464WrzEn32d
YZQ1pz2Mhd2w2jUeI2TKoGRq1fJd873vNR09S/f7McAy58S3fah4JehFVzTUmCF0
Dg1E5AJtjhrwzTnxQ3bxC+l8cyF4Xc85
-----END PUBLIC KEY-----
`,
  }],
}]);

export const IMAGE_SCOPES = Object.freeze([
  {
    publisher: 'dashpay/platform',
    repositories: ['dashpay/drive', 'dashpay/rs-dapi', 'dashpay/dashmate-helper'],
    threshold: 1,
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
        const fingerprint = imageKeyFingerprint(key);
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
