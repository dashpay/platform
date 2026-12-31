import createPackagePolicy from '../../../src/update/packagePolicy.js';

describe('shared package decision', () => {
  const installed = { version: '5.2.0', protocolVersion: 16 };
  const row = {
    mode: 'on-lock-in', network: 'testnet', chainId: 'a', lockInApplies: true, lockIn: { latest: 16, nextEpoch: 17 },
  };
  const release = { version: '5.3.0', protocolVersion: 17 };
  it('should require an open lock-in on each participating chain and each node’s own answer', () => {
    for (const other of [{ lockIn: null }, { lockIn: { latest: 17, nextEpoch: 17 } },
      ...['b', null].map((chainId) => ({ chainId, lockIn: { latest: 16, nextEpoch: 16 } }))]) {
      expect(createPackagePolicy([row, { ...row, ...other }], installed)).to.equal(null);
    }
    expect(createPackagePolicy([row], release)).to.equal(null);
    const policy = createPackagePolicy([row, { ...row, lockIn: { latest: 16, nextEpoch: 16 } }], installed);
    expect(policy.permits(release)).to.equal(true);
    expect(policy.permits({ ...release, protocolVersion: 18 })).to.equal(false);
  });

  it('should respect a Core-only patches vote despite another node needing a new minor', () => {
    const core = { mode: 'patches', project: 'dashmate_core', lockInApplies: false };
    const policy = createPackagePolicy([row, core], installed);
    expect(policy.scope).to.equal('patch');
    expect(policy.scopeBlocker).to.equal('dashmate_core');
    expect(policy.permits(release)).to.equal(false);
    expect(createPackagePolicy([row], installed).permits(release)).to.equal(true);
  });
});
