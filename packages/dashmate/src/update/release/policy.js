// Enroll each hardware-token primary alongside its dedicated SLH-DSA public key.
// The matching binary public keyring is shipped in release-keys/<id>.gpg.
export const RELEASE_SIGNERS = Object.freeze([]);
export const RELEASE_POLICY = Object.freeze({
  threshold: 2,
  requiredSchemes: Object.freeze(['openpgp', 'slh-dsa-sha2-128s']),
});

export function validateSigners(signers) {
  const keys = new Set();
  const ids = new Set();
  for (const { id, openpgp, slhDsaSha2128s } of signers) {
    if (!/^[a-z0-9-]+$/.test(id) || ids.has(id) || !openpgp.length || !slhDsaSha2128s.length
      || !openpgp.every((key) => /^[A-F0-9]{40}$/.test(key))
      || !slhDsaSha2128s.every((key) => /^[a-f0-9]{64}$/.test(key))) {
      throw new Error('Invalid release signer');
    }
    ids.add(id);
    for (const key of [...openpgp, ...slhDsaSha2128s]) {
      if (keys.has(key)) { throw new Error('Duplicate release key'); }
      keys.add(key);
    }
  }
}
