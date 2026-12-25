import {
  AUTO_UPDATE_MODES, isStepAllowed, resolveAutoUpdateMode, waitHours,
} from '../../../src/update/autoUpdatePolicy.js';

describe('automatic update ladder', () => {
  it('should derive only absent modes from the network', () => {
    for (const network of ['mainnet', 'testnet', 'devnet', 'local', 'custom']) {
      for (const mode of [undefined, null, ...AUTO_UPDATE_MODES]) {
        expect(resolveAutoUpdateMode(network, mode)).to.equal(mode ?? (['mainnet', 'testnet'].includes(network) ? 'on-lock-in' : 'off'));
      }
    }
  });

  it('should require need and progress and cap only the package step', () => {
    const step = {
      from: '5.2.4', to: '5.3.1', running: 16, fromProtocol: 16, toProtocol: 17, nextEpoch: 17, ceiling: true,
    };
    const allowed = (overrides) => AUTO_UPDATE_MODES.filter((mode) => isStepAllowed(mode, { ...step, ...overrides }));
    expect(allowed({})).to.deep.equal(['on-lock-in', 'patches', 'all']);
    for (const change of [{ running: 17 }, { fromProtocol: 17 }, { toProtocol: 18 }, { nextEpoch: null }]) {
      expect(allowed(change)).to.deep.equal(['all']);
    }
    expect(allowed({ toProtocol: 18, ceiling: false })).to.have.length(3);
    expect(allowed({ unattended: false })).to.deep.equal([]);
    expect(allowed({ to: step.from, rebuild: true, toProtocol: 16 })).to.deep.equal(['patches', 'all']);
    expect(waitHours(step.from, '5.2.6')).to.equal(6);
    expect(waitHours(step.from, step.to)).to.equal(72);
  });

  it('should preserve ordering through complete ten-release histories with two lock-ins', () => {
    let seed = 431;
    const random = () => { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
    for (let trial = 0; trial < 100; trial++) {
      const releases = Array.from({ length: 10 }, (_, index) => ({
        to: `5.${2 + Math.floor(index / 3)}.${index}`,
        toProtocol: [16, 17, 17, 18][Math.floor(index / 3)],
        hour: Math.floor(random() * 120),
        unattended: random() > 0.2,
      }));
      const nodes = AUTO_UPDATE_MODES.map(() => ({ index: 0, seen: new Map() }));
      for (let hour = 0; hour <= 240; hour += 6) {
        const nextEpoch = hour < 36 ? 16 : 17 + Number(hour >= 108);
        nodes.forEach((node, i) => {
          const { to: from, toProtocol: running } = releases[node.index];
          for (const [index, release] of releases.entries()) {
            if (release.hour > hour || !isStepAllowed(AUTO_UPDATE_MODES[i], {
              ...release, from, running, fromProtocol: running, nextEpoch, ceiling: true,
            })) { continue; }
            if (!node.seen.has(index)) { node.seen.set(index, hour); }
            if (hour - node.seen.get(index) >= waitHours(from, release.to)) { nodes[i].index = index; }
          }
          if (i) { expect(node.index).to.be.at.least(nodes[i - 1].index); }
        });
      }
    }
  });
});
