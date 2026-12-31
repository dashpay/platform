import { Listr } from 'listr2';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../configs/defaults/getLocalConfigFactory.js';
import HomeDir from '../../../src/config/HomeDir.js';
import ConfigFile from '../../../src/config/configFile/ConfigFile.js';
import getLocalSeedConfig from '../../../src/config/getLocalSeedConfig.js';
import setupLocalPresetTaskFactory from '../../../src/listr/tasks/setup/setupLocalPresetTaskFactory.js';
import configureTenderdashTaskFactory from '../../../src/listr/tasks/setup/local/configureTenderdashTaskFactory.js';
import configureCoreTaskFactory, { collateralFunding } from '../../../src/listr/tasks/setup/local/configureCoreTaskFactory.js';

describe('local topology', () => {
  for (const [nodeCount, enableTor] of [[1, undefined], [1, true], [3, undefined], [4, undefined]]) {
    it(`should configure ${nodeCount} nodes with Tor setting ${enableTor}`, async () => {
      const home = HomeDir.createTemp();
      const base = getBaseConfigFactory(home);
      const local = getLocalConfigFactory(base);
      const configs = new ConfigFile([base(), local()], '5.2.0-dev.10');
      const noop = () => new Listr([]);
      const setup = setupLocalPresetTaskFactory(
        configs,
        noop,
        noop,
        configureTenderdashTaskFactory(),
        async () => '127.0.0.1',
        null,
        home,
        { throwErrorIfNotInstalled: async () => {} },
      );
      const { configGroup } = await setup().run({
        nodeCount, enableTor, debugLogs: false, minerInterval: '10s',
      });
      const single = nodeCount === 1;
      expect(configGroup).to.have.length(single ? 1 : nodeCount + 1);
      const miners = configGroup.filter((n) => n.get('core.miner.enable'));
      expect(miners).to.have.length(1);
      const [miner] = miners;
      expect(miner.getName()).to.equal(single ? 'local_1' : 'local_seed');
      expect(miner.get('core.masternode.enable')).to.equal(single);
      expect(miner.get('platform.enable')).to.equal(single);
      expect(miner.get('core.indexes')).to.include('address');
      expect(miner.get('platform.quorumList.enabled')).to.equal(true);
      expect(miner.get('core.tor.enabled')).to.equal(enableTor ?? !single);
      expect(collateralFunding(configGroup)).to.equal(single ? 4100 : 4000 * (nodeCount + 1));
      if (single) { expect(miner.get('platform.drive.tenderdash.genesis.consensus_params.validator.threshold')).to.equal(100); }
      home.remove();
    });
  }
});

describe('local seed', () => {
  const node = (name, mining) => ({ getName: () => name, get: () => mining });

  it('should stay the dedicated node of a group when its miner is disabled', () => {
    const group = [node('local_1', false), node('local_seed', false)];
    expect(getLocalSeedConfig(group)).to.equal(group[1]);
  });

  it('should be the only node of a one-node group, whether or not it mines', () => {
    const group = [node('local_1', false)];
    expect(getLocalSeedConfig(group)).to.equal(group[0]);
  });
});

describe('local Core setup', () => {
  it('should keep the profile across reset and record the probed image only after the first round', async function test() {
    const home = HomeDir.createTemp();
    const node = getLocalConfigFactory(getBaseConfigFactory(home))();
    node.set('core.miner.enable', true);
    node.set('core.local.chain.profile', 'legacy');
    let tip = 901;
    const rpc = {
      createWallet: async () => {},
      getBlockCount: async () => ({ result: tip }),
      spork: async () => ({ result: {} }),
      sporkupdate: async () => {},
      masternodelist: async () => ({ result: { node: 'ENABLED' } }),
    };
    const service = () => ({
      getConfig: () => node,
      getRpcClient: () => rpc,
      stop: this.sinon.stub().resolves(),
    });
    const wallet = service();
    const signer = service();
    const start = this.sinon.stub();
    start.onFirstCall().resolves(wallet);
    start.onSecondCall().resolves(signer);
    const round = this.sinon.spy(async (core, profile, first, hash) => {
      expect(core).to.equal(signer);
      expect(hash).to.equal('registered');
      expect(profile).to.equal('legacy');
      expect(node.get('core.local.chain.imageId')).to.equal(first ? null : 'new');
      if (first) {
        tip = 954;
      } else {
        expect(tip).to.equal(1014);
      }
    });
    const configure = configureCoreTaskFactory(
      () => {},
      start,
      async (core, n) => { tip += n; },
      null,
      () => new Listr([]),
      () => new Listr([{ task: (ctx) => { ctx.proTxHash = 'registered'; } }]),
      async () => ({ privateKey: '1'.repeat(64) }),
      null,
      async () => {},
      { markAsChanged() {} },
      {
        prepareImages: async () => ({ pins: { core: { imageId: 'new', displayRef: 'test' } } }),
        probeLocalCore: async () => ({ profile: 'rotation', coreVersion: '24.1.0' }),
      },
      round,
    );
    await new Listr([{ task: () => configure([node]) }], { renderer: 'silent' }).run({});
    expect(round).to.have.been.calledTwice();
    expect(signer.stop).to.have.been.calledOnce();
    expect(node.get('core.local.chain')).to.deep.equal({ profile: 'legacy', imageId: 'new', coreVersion: '24.1.0' });
    home.remove();
  });

  for (const nodeCount of [3, 4, 5]) {
    const rotating = nodeCount >= 4;

    it(`should set up ${nodeCount} masternodes ${rotating ? 'with' : 'without'} the rotating quorum`, async function test() {
      const home = HomeDir.createTemp();
      const createConfig = getLocalConfigFactory(getBaseConfigFactory(home));
      const group = Array.from({ length: nodeCount + 1 }, (_, i) => {
        const node = createConfig();
        const isSeed = i === nodeCount;
        node.name = isSeed ? 'local_seed' : `local_${i + 1}`;
        node.set('core.masternode.enable', !isSeed);
        node.set('core.miner.enable', isSeed);
        node.set('externalIp', '127.0.0.1');
        return node;
      });
      const seed = group.at(-1);

      let tip = 140;
      const steps = [];
      // The masternodes learn about a new spork a moment after the seed
      let answersWithoutSporks = 0;
      const start = this.sinon.spy(async (config) => {
        const rpc = {
          createWallet: async () => {},
          getBlockCount: async () => ({ result: tip }),
          waitForBlockHeight: async () => ({ result: { height: tip, hash: `hash-${tip}` } }),
          spork: async () => {
            if (config !== seed && steps.includes('sporks') && answersWithoutSporks > 0) {
              answersWithoutSporks -= 1;
              return { result: {} };
            }
            if (config !== seed && !steps.includes('spork wait')) { steps.push('spork wait'); }
            return { result: steps.includes('sporks') ? { SPORK_17_QUORUM_DKG_ENABLED: 0 } : {} };
          },
          sporkupdate: async () => {
            if (!steps.includes('sporks')) { steps.push('sporks'); answersWithoutSporks = 3; }
          },
          masternodelist: async () => ({ result: { node: 'ENABLED' } }),
        };
        return { getConfig: () => config, getRpcClient: () => rpc, stop: async () => {} };
      });
      const registrations = [];
      const enableCoreQuorums = this.sinon.spy(() => { steps.push('quorums'); });
      const enableRotatingQuorums = this.sinon.spy(async () => { steps.push('quorums'); });

      const configure = configureCoreTaskFactory(
        () => {},
        start,
        async (core, n) => { tip += n; },
        null,
        () => new Listr([]),
        () => new Listr([{ task: () => { tip += 3; registrations.push(tip); } }]),
        async () => ({ privateKey: '1'.repeat(64) }),
        enableCoreQuorums,
        async () => { if (!steps.includes('started')) { steps.push(`started at ${tip}`, 'started'); } },
        { markAsChanged() {} },
        {},
        null,
        enableRotatingQuorums,
      );
      await new Listr([{ task: () => configure(group) }], { renderer: 'silent' }).run({});

      expect(registrations).to.have.length(nodeCount);
      expect(steps.filter((step) => !step.startsWith('started'))).to.deep.equal(['sporks', 'spork wait', 'quorums']);
      expect(answersWithoutSporks).to.equal(0);
      expect(enableCoreQuorums.callCount).to.equal(rotating ? 0 : 1);
      expect(enableRotatingQuorums.callCount).to.equal(rotating ? 1 : 0);
      expect(tip).to.be.above(1000);

      if (rotating) {
        const [seedService, services] = enableRotatingQuorums.firstCall.args;
        expect(seedService.getConfig()).to.equal(seed);
        expect(services).to.have.length(nodeCount + 1);
        // Core counts the last one as confirmed two blocks later, and picks
        // members for the cycle at 864 from the masternodes confirmed at 856
        expect(registrations.at(-1) + 2).to.be.at.most(856);
        // The nodes start only after the cycles that give the first members
        expect(steps).to.include('started at 928');
      } else {
        expect(registrations[0]).to.be.above(901);
      }

      group.forEach((node) => {
        expect(node.get('core.local.llmq.instantSend')).to.equal(rotating ? 'llmq_test_dip0024' : 'llmq_test_instantsend');
        expect(node.get('platform.drive.abci.instantLock.quorum.llmqType')).to.equal(rotating ? 103 : 104);
        expect(node.get('platform.drive.abci.instantLock.quorum.rotation')).to.equal(rotating);
      });

      home.remove();
    });
  }
});
