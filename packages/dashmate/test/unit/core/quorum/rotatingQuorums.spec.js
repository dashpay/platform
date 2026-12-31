import enableRotatingQuorumsTaskFactory from '../../../../src/listr/tasks/setup/local/enableRotatingQuorumsTaskFactory.js';
import {
  applyRotatingQuorums,
  getRegistrationHeight,
  hasRotatingQuorums,
} from '../../../../src/core/quorum/rotatingQuorums.js';
import getBaseConfigFactory from '../../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../../configs/defaults/getLocalConfigFactory.js';
import HomeDir from '../../../../src/config/HomeDir.js';
import renderServiceTemplatesFactory from '../../../../src/templates/renderServiceTemplatesFactory.js';
import renderTemplateFactory from '../../../../src/templates/renderTemplateFactory.js';

const ROTATING = 'llmq_test_dip0024';

const TYPES = [
  { type: 100, name: 'llmq_test', indices: [0], size: 3, minedFrom: 10 },
  { type: 102, name: 'llmq_test_v17', indices: [0], size: 3, minedFrom: 10 },
  { type: 106, name: 'llmq_test_platform', indices: [0], size: 3, minedFrom: 10 },
  { type: 103, name: ROTATING, indices: [0, 1], size: 4, minedFrom: 12 },
];

const hashAt = (height) => `hash-${height}`;

/**
 * A network of Core nodes in which every DKG works, unless `change` alters what
 * a node answers. Commitments are mined only when the miner already has them.
 */
function createNetwork({
  nodeCount = 4, start = 928, types = TYPES, change = () => {},
} = {}) {
  let height = start;
  const mined = Object.fromEntries(types.map(({ name }) => [name, []]));
  const visited = [];

  const commitmentsAt = (tip) => {
    const cycle = Math.floor(tip / 24) * 24;

    // The nodes were not running when this cycle started
    if (cycle <= start) { return []; }

    return types.flatMap(({ type, name, indices }) => indices
      .filter((index) => tip - cycle - index >= 10 && tip - cycle <= 18)
      .map((index) => ({
        llmqType: type,
        name,
        quorumIndex: index,
        quorumHash: hashAt(cycle + index),
        signersCount: 3,
      })));
  };

  const dkgStatus = (node) => {
    const cycle = Math.floor(height / 24) * 24;
    const session = [];
    const quorumConnections = [];

    types.forEach(({ name, indices, size }) => indices.forEach((index) => {
      const blocks = height - cycle - index;
      const isMember = node >= 1 && node <= size;

      quorumConnections.push({
        llmqType: name,
        quorumIndex: index,
        quorumConnections: isMember ? [{ connected: true }, { connected: true }] : [],
      });

      if (isMember && blocks >= 0) {
        session.push({
          llmqType: name,
          quorumIndex: index,
          status: {
            quorumHash: hashAt(cycle + index),
            phase: Math.min(Math.floor(blocks / 2) + 1, 6),
            receivedContributions: size,
            receivedPrematureCommitments: size,
          },
        });
      }
    }));

    return { session, quorumConnections, minableCommitments: node === 0 ? commitmentsAt(height) : [] };
  };

  // Node 0 is the seed, which mines and is no masternode
  const coreServices = Array.from({ length: nodeCount + 1 }, (_, node) => {
    const rpcClient = {
      getBlockCount: async () => ({ result: height }),
      getBlockHash: async (at) => ({ result: hashAt(at) }),
      waitForBlockHeight: async () => ({ result: { height, hash: hashAt(height) } }),
      masternode: async () => {
        const result = { state: 'READY' };
        change({ node, height, command: 'masternode', result });
        return { result };
      },
      quorum: async (command) => {
        const result = command === 'list' ? structuredClone(mined) : dkgStatus(node);
        change({ node, height, command, result });
        return { result };
      },
    };

    return {
      getConfig: () => ({ get: () => node !== 0 }),
      getRpcClient: () => rpcClient,
    };
  });

  const mineBlock = async () => {
    const { result: { minableCommitments } } = await coreServices[0].getRpcClient().quorum('dkgstatus');
    height += 1;
    visited.push(height);

    minableCommitments.forEach(({ name, quorumHash }) => {
      const { minedFrom } = types.find((type) => type.name === name);
      if (height % 24 >= minedFrom && !mined[name].includes(quorumHash)) {
        mined[name].unshift(quorumHash);
      }
    });
  };

  const generateBlocks = async (coreService, count) => {
    expect(coreService).to.equal(coreServices[0]);

    for (let i = 0; i < count; i += 1) {
      await mineBlock();
    }
  };

  const enableRotatingQuorums = enableRotatingQuorumsTaskFactory(generateBlocks);

  return {
    mined,
    visited,
    getHeight: () => height,
    run: (timeouts = { connections: 0, step: 0 }) => (
      enableRotatingQuorums(coreServices[0], coreServices, timeouts)
    ),
  };
}

describe('rotating quorums of a local network', () => {
  let homeDir;
  let config;

  beforeEach(() => {
    homeDir = HomeDir.createTemp();
    config = getLocalConfigFactory(getBaseConfigFactory(homeDir))();
  });

  afterEach(() => homeDir.remove());

  it('should need four masternodes, not counting the seed', () => {
    const node = (isMasternode) => ({ get: () => isMasternode });
    const group = (masternodes) => [...Array(masternodes).fill(node(true)), node(false)];

    expect(hasRotatingQuorums([node(true)])).to.equal(false);
    expect(hasRotatingQuorums(group(3))).to.equal(false);
    expect(hasRotatingQuorums(group(4))).to.equal(true);
    expect(hasRotatingQuorums(group(5))).to.equal(true);
  });

  it('should use the rotating quorum for InstantSend in Core and in Drive', () => {
    applyRotatingQuorums(config);

    const dashConf = renderServiceTemplatesFactory(renderTemplateFactory())(config)['core/dash.conf'];

    expect(dashConf).to.include(`llmqtestinstantsenddip0024=${ROTATING}`);
    expect(config.get('platform.drive.abci.instantLock.quorum')).to.deep.equal({
      llmqType: 103, dkgInterval: 24, activeSigners: 2, rotation: true,
    });
  });

  it('should render only options that the stock Core image knows', () => {
    applyRotatingQuorums(config);

    const dashConf = renderServiceTemplatesFactory(renderTemplateFactory())(config)['core/dash.conf'];

    // Core 24.0 refuses to start with these
    expect(dashConf).to.not.match(/^dip0024quorumsheight=/m);
    expect(dashConf).to.not.match(/^llmqtest.*params=/m);
  });

  [4, 5, 20].forEach((masternodeCount) => {
    it(`should register ${masternodeCount} masternodes before the first cycle that gives members`, () => {
      // Three blocks for each registration, and two until Core counts it as confirmed
      const confirmedAt = getRegistrationHeight(masternodeCount) + 3 * masternodeCount + 2;

      // Members of the quorums at 936 come from the cycles 864, 888, 912 and 936,
      // each chosen 8 blocks before the cycle starts
      expect(confirmedAt).to.be.at.most(864 - 8);
    });
  });
});

describe('enableRotatingQuorumsTask', () => {
  [4, 5].forEach((nodeCount) => {
    it(`should form every quorum type in the first cycle with ${nodeCount} masternodes`, async () => {
      const network = createNetwork({ nodeCount });

      await network.run();

      expect(network.mined).to.deep.equal({
        llmq_test: ['hash-936'],
        llmq_test_v17: ['hash-936'],
        llmq_test_platform: ['hash-936'],
        [ROTATING]: ['hash-937', 'hash-936'],
      });
      // Mined in block 948, able to sign 8 blocks later
      expect(network.getHeight()).to.equal(956);
    });
  });

  it('should work with a Core that does not run llmq_test_v17', async () => {
    const network = createNetwork({ types: TYPES.filter(({ type }) => type !== 102) });

    await network.run();

    expect(network.mined[ROTATING]).to.have.length(2);
  });

  it('should ask whether every masternode is ready one block before the DKG', async () => {
    const heights = [];
    const network = createNetwork({
      change: ({
        node, height, command, result,
      }) => {
        if (command === 'masternode' && node === 4) {
          heights.push(height);
          Object.assign(result, { state: 'WAITING_FOR_PROTX' });
        }
      },
    });

    await expect(network.run()).to.be.rejectedWith(/masternodes to be ready/);
    expect(heights).to.deep.equal([935, 959, 983]);
    expect(network.getHeight()).to.equal(983);
  });

  [
    ['a member has no DKG session', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 2) { result.session.splice(0); }
    }, /DKG phase 1 of llmq_test index 0/],
    ['only the second rotating quorum is short of a member', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 4) {
        Object.assign(result, { session: result.session.filter((s) => s.quorumIndex !== 1) });
      }
    }, /DKG phase 1 of llmq_test_dip0024 index 1/],
    ['a member is not connected to another one', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 1) {
        Object.assign(result.quorumConnections[0].quorumConnections[0], { connected: false });
      }
    }, /DKG phase 1 of llmq_test index 0/],
    ['a session belongs to an earlier DKG', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 1 && result.session[0]) {
        Object.assign(result.session[0].status, { quorumHash: 'old' });
      }
    }, /DKG phase 1 of llmq_test index 0/],
    ['a contribution is missing', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 3 && result.session[0]) {
        Object.assign(result.session[0].status, { receivedContributions: 2 });
      }
    }, /DKG phase 2 of llmq_test index 0/],
    ['a premature commitment is missing', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 3 && result.session[0]) {
        Object.assign(result.session[0].status, { receivedPrematureCommitments: 2 });
      }
    }, /DKG phase 5 of llmq_test index 0/],
    ['the miner has only an empty commitment', ({ node, command, result }) => {
      if (command === 'dkgstatus' && node === 0) {
        result.minableCommitments.forEach((commitment) => { Object.assign(commitment, { signersCount: 0 }); });
      }
    }, /Final commitments of llmq_test, llmq_test_v17, llmq_test_platform/],
  ].forEach(([reason, change, message]) => {
    it(`should give up after three cycles and say why when ${reason}`, async () => {
      const network = createNetwork({ change });

      await expect(network.run()).to.be.rejectedWith(message);

      // It tried the cycles 936, 960 and 984 and stopped before Platform's first Core height
      expect(network.visited).to.include.members([936, 960, 984]);
      expect(network.getHeight()).to.be.below(1000);
    });
  });

  it('should give members longer to connect than to finish a later step', async () => {
    let answers = 0;
    const network = createNetwork({
      change: ({ node, command, result }) => {
        if (command === 'dkgstatus' && node === 1 && answers < 2) {
          answers += 1;
          Object.assign(result.quorumConnections[0].quorumConnections[0], { connected: false });
        }
      },
    });

    // No later step may wait at all, so only the connections can use the time
    await network.run({ connections: 5000, step: 0 });

    expect(network.mined[ROTATING]).to.deep.equal(['hash-937', 'hash-936']);
  });

  it('should form the quorums in the next cycle after a failed one', async () => {
    const network = createNetwork({
      change: ({
        node, height, command, result,
      }) => {
        if (command === 'dkgstatus' && node === 1 && height < 960) { result.session.splice(0); }
      },
    });

    await network.run();

    expect(network.mined[ROTATING].slice(0, 2)).to.deep.equal(['hash-961', 'hash-960']);
    expect(network.getHeight()).to.equal(980);
  });

  it('should not hide an RPC error behind another cycle', async () => {
    const network = createNetwork({
      change: ({ command }) => {
        if (command === 'dkgstatus') { throw new Error('connection refused'); }
      },
    });

    await expect(network.run()).to.be.rejectedWith('connection refused');
    expect(network.getHeight()).to.be.below(960);
  });

  it('should refuse to start when it is too late for Platform', async () => {
    const network = createNetwork({ start: 984 });

    await expect(network.run()).to.be.rejectedWith(/height 984 is too late/);
    expect(network.getHeight()).to.equal(984);
  });
});
