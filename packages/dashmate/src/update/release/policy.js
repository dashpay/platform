// Enroll each release primary alongside its dedicated SLH-DSA public key.
// Each primary has its own binary public keyring, including during rotation.
export const RELEASE_SIGNERS = Object.freeze([
  Object.freeze({
    id: 'shumkov',
    openpgp: Object.freeze(['19E460D55429A91B40E9E7C5EDBC0AA6BC1AA13C']),
    slhDsaSha2128s: Object.freeze(['9c7877d3798bd0ca2a53c90decd79cedd2e50bfb00e421cec36da2348f75a521']),
    legacyPublisher: true,
  }),
  Object.freeze({
    id: 'quantumexplorer',
    openpgp: Object.freeze(['B0A20A4A8B17CF3AF6130BC382C3D4027BF61617']),
    slhDsaSha2128s: Object.freeze(['da1d5b48889637cd215539748e6d5a85beb959739845819d20e99d3d3a4d621e']),
  }),
]);
export const RELEASE_POLICY = Object.freeze({
  threshold: 1,
  unattendedThreshold: 2,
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

export function signerKeyrings(signer) {
  return signer.openpgp.map((primary) => ({
    primary, name: signer.openpgp.length === 1 ? `${signer.id}.gpg` : `${signer.id}.${primary}.gpg`,
  }));
}
