import fs from 'node:fs';
import HomeDir from '../../../src/config/HomeDir.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../configs/defaults/getLocalConfigFactory.js';
import detectSingleNodeQuorumSupport from '../../../src/core/quorum/detectSingleNodeQuorumSupport.js';
import DockerCompose from '../../../src/docker/DockerCompose.js';
import reindexNodeTaskFactory from '../../../src/listr/tasks/reindexNodeTaskFactory.js';
import startCoreFactory from '../../../src/core/startCoreFactory.js';
import writeWalletCoreConfig from '../../../src/core/writeWalletCoreConfig.js';
import renderTemplateFactory from '../../../src/templates/renderTemplateFactory.js';
import MintCommand from '../../../src/commands/wallet/mint.js';
import generateToAddressTaskFactory from '../../../src/listr/tasks/wallet/generateToAddressTaskFactory.js';

describe('single-node Core', () => {
  let homeDir;
  let config;
  let compose;
  let probe;
  let update;
  const chain = { profile: 'rotation', coreVersion: '24.1.0-rc1', imageId: 'old' };
  const pins = { core: { imageId: 'new', pullRef: 'local/dashd:single-node', platform: 'linux/arm64' } };

  beforeEach(function setup() {
    homeDir = HomeDir.createTemp();
    config = getLocalConfigFactory(getBaseConfigFactory(homeDir))();
    config.set('core.miner.enable', true);
    config.set('core.local.chain', chain);
    update = this.sinon.spy((change) => change({ getConfig: () => config }));
    compose = new DockerCompose(null, null, homeDir, null, null, null, { update });
    this.sinon.stub(compose, 'throwErrorIfNotInstalled').resolves();
    this.sinon.stub(compose, 'isServiceRunning').resolves(false);
    this.sinon.stub(compose, 'prepareImages').resolves({ pins });
    probe = this.sinon.stub(compose, 'probeLocalCore').resolves({ profile: 'legacy', coreVersion: '24.1.0' });
  });

  afterEach(() => homeDir.remove());

  for (const [version, flags, profile] of [
    ['24.0.6', '', 'legacy'],
    ['24.1.0-rc1', '', 'legacy'],
    ['24.1.0', '-llmqtestv17params', 'legacy'],
    ['24.1.0', '-dip0024quorumsheight', 'legacy'],
    ['24.1.0', '-llmqtestv17params -dip0024quorumsheight', 'rotation'],
  ]) {
    it(`should select ${profile} on ${version} with ${flags}`, async () => {
      const run = async (cmd, args) => {
        expect(cmd).to.equal('docker');
        expect(args.slice(0, -1)).to.deep.equal(['run', '--rm', '--pull=never', '--platform', 'linux/arm64', 'local/dashd:single-node', 'dashd']);
        return { stdout: args.at(-1) === '-help-debug' ? `-llmqtestparams ${flags}` : `Dash Core version v${version}` };
      };
      expect(await detectSingleNodeQuorumSupport(pins.core, run)).to.deep.equal({ profile, coreVersion: version });
    });
  }

  it('should reject a failed container or unrelated help', async () => {
    await expect(detectSingleNodeQuorumSupport(pins.core, async () => { throw new Error('offline'); })).to.be.rejectedWith(/offline/);
    await expect(detectSingleNodeQuorumSupport(pins.core, async () => ({ stdout: 'unknown' }))).to.be.rejectedWith(/help/);
  });

  it('should skip a Platform-only, unchanged or unrecorded pin', async () => {
    await compose.guardLocalCore(config, {});
    await compose.guardLocalCore(config, { core: chain });
    config.set('core.local.chain', { profile: null, imageId: null, coreVersion: null });
    await compose.guardLocalCore(config, pins);
    expect(probe).not.to.have.been.called();
  });

  it('should check profile support after a reset cleared the image record', async () => {
    config.set('core.local.chain', { profile: 'rotation', coreVersion: null, imageId: null });
    await expect(compose.up(config, { pins })).to.be.rejectedWith(/rotation is unavailable.*--hard/);
    probe.resolves({ profile: 'rotation', coreVersion: '24.1.0' });
    await compose.guardLocalCore(config, pins);
    expect(config.get('core.local.chain')).to.deep.equal({ profile: 'rotation', imageId: 'new', coreVersion: '24.1.0' });
  });

  it('should record the image while a reset has not yet saved the cleared record', async function test() {
    // A group reset clears the record in memory and saves it when it ends
    const stored = getLocalConfigFactory(getBaseConfigFactory(homeDir))();
    stored.set('core.local.chain', chain);
    const resetting = new DockerCompose(null, null, homeDir, null, null, null, {
      update: (change) => change({ getConfig: () => stored }),
    });
    this.sinon.stub(resetting, 'probeLocalCore').resolves({ profile: 'rotation', coreVersion: '24.1.0' });
    config.set('core.local.chain', { profile: 'rotation', coreVersion: null, imageId: null });
    await resetting.guardLocalCore(config, pins);
    const record = { profile: 'rotation', imageId: 'new', coreVersion: '24.1.0' };
    expect(config.get('core.local.chain')).to.deep.equal(record);
    expect(stored.get('core.local.chain')).to.deep.equal(record);
  });

  it('should guard direct starts, prepared group restarts and one-off wallets before launch', async () => {
    await expect(compose.up(config)).to.be.rejectedWith(/old.*new.*--hard/);
    await expect(compose.up(config, { pins })).to.be.rejectedWith(/old.*new.*--hard/);
    await expect(compose.runService(config, 'core')).to.be.rejectedWith(/old.*new.*--hard/);
    expect(update).not.to.have.been.called();
  });

  it('should reject crossing 24.1 in either direction including RCs, and save compatible pins', async () => {
    config.set('core.local.chain', { ...chain, profile: 'legacy', coreVersion: '24.0.6' });
    probe.resolves({ profile: 'rotation', coreVersion: '24.1.0-rc1' });
    await expect(compose.guardLocalCore(config, pins)).to.be.rejectedWith(/group reset/);
    config.set('core.local.chain', { ...chain, profile: 'legacy' });
    probe.resolves({ profile: 'legacy', coreVersion: '24.0.6' });
    await expect(compose.guardLocalCore(config, pins)).to.be.rejectedWith(/group reset/);
    probe.resolves({ profile: 'rotation', coreVersion: '24.2.0' });
    await compose.guardLocalCore(config, pins);
    expect(update).to.have.been.calledOnce();
    expect(config.get('core.local.chain')).to.deep.equal({ profile: 'legacy', imageId: 'new', coreVersion: '24.2.0' });
  });

  it('should check only profile support before replacing chain data and leave the old pin intact', async () => {
    probe.resolves({ profile: 'rotation', coreVersion: '24.0.6' });
    await compose.guardLocalCore(config, pins, { reset: true });
    expect(probe).to.have.been.calledOnce();
    expect(update).not.to.have.been.called();
    expect(config.get('core.local.chain')).to.deep.equal(chain);
    probe.resolves({ profile: 'legacy', coreVersion: '24.1.0' });
    await expect(compose.guardLocalCore(config, pins, { reset: true })).to.be.rejectedWith(/--hard/);
  });

  it('should refuse an incompatible image when mint is the first command after a change', async () => {
    fs.mkdirSync(homeDir.joinPath('local', 'core'), { recursive: true });
    const start = startCoreFactory(null, null, null, compose, null, null, homeDir, renderTemplateFactory());
    const mint = generateToAddressTaskFactory(start);
    const error = await new MintCommand().runWithDependencies({ amount: 50 }, { verbose: true }, mint, config)
      .catch((e) => e);
    expect(error.getError().message).to.match(/old.*new.*--hard/);
    expect(fs.existsSync(homeDir.joinPath('local', 'core', 'dash.wallet.conf'))).to.equal(false);
    expect(update).not.to.have.been.called();
  });

  it('should refuse reindex before writing the temporary configuration', async function test() {
    const write = this.sinon.spy();
    const task = reindexNodeTaskFactory(compose, null, null, null, null, null, renderTemplateFactory(), null, write);
    await expect(task(config).run({ isForce: true })).to.be.rejectedWith(/--hard/);
    expect(write).not.to.have.been.called();
  });

  [[0o600, 0o022], [0o644, 0o077]].forEach(([mode, umask]) => {
    it(`should give the wallet config the mode ${mode.toString(8)} of the node config`, () => {
      const dir = homeDir.joinPath('local', 'core');
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(`${dir}/dash.conf`, 'normal');
      fs.chmodSync(`${dir}/dash.conf`, mode);
      const previous = process.umask(umask);
      try {
        const file = writeWalletCoreConfig(config, homeDir, renderTemplateFactory());
        // eslint-disable-next-line no-bitwise
        expect(fs.statSync(file).mode & 0o777).to.equal(mode);
      } finally {
        process.umask(previous);
      }
    });
  });

  it('should not leave a partial wallet config behind when writing it fails', function test() {
    const dir = homeDir.joinPath('local', 'core');
    fs.mkdirSync(dir, { recursive: true });
    const write = fs.writeFileSync;
    this.sinon.stub(fs, 'writeFileSync').callsFake((file, data, options) => {
      write(file, 'partial', options);
      throw new Error('disk full');
    });
    expect(() => writeWalletCoreConfig(config, homeDir, renderTemplateFactory())).to.throw('disk full');
    expect(fs.existsSync(`${dir}/dash.wallet.conf`)).to.equal(false);
  });

  [null, 'operator'].forEach((key) => {
    it(`should isolate the wallet with key ${key}, including on failure`, async function test() {
      if (key) { config.set('core.masternode.operator.privateKey', '1'.repeat(64)); }
      const dir = homeDir.joinPath('local', 'core');
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(`${dir}/dash.conf`, 'normal');
      const wallet = `${dir}/dash.wallet.conf`;
      // A process exit during startup can leave the previous wallet file in place.
      fs.writeFileSync(wallet, 'interrupted');
      const run = this.sinon.stub(compose, 'runService').callsFake(async (node, name, args, opts) => {
        expect(args).to.include.members(['-conf=/dash.wallet.conf', '-allowignoredconf=1', '--disablewallet=0']);
        expect(opts).to.include(`${wallet}:/dash.wallet.conf:ro`);
        expect(fs.readFileSync(wallet, 'utf8')).not.to.include('interrupted');
        expect(fs.readFileSync(wallet, 'utf8')).not.to.include('masternodeblsprivkey=');
        return {};
      });
      const start = startCoreFactory(() => ({ setTimeout() {} }), async () => {}, null, compose, async () => 'localhost', null, homeDir, renderTemplateFactory());
      await start(config, { wallet: true });
      expect(fs.existsSync(wallet)).to.equal(false);
      run.rejects(new Error('failed'));
      await expect(start(config, { wallet: true })).to.be.rejectedWith(/failed/);
      expect(fs.existsSync(wallet)).to.equal(false);
      expect(fs.readFileSync(`${dir}/dash.conf`, 'utf8')).to.equal('normal');
      expect(config.get('core.masternode.enable')).to.equal(true);
      config.set('core.miner.enable', false);
      await expect(start(config, { wallet: true })).to.be.rejectedWith(/masternode/);
    });
  });

  [null, 'timeout', 'invalid commitment'].forEach((failure) => {
    it(`should hand the wallet off to a fresh signer and clean up on ${failure || 'success'}`, async function test() {
      const wallet = { stop: this.sinon.stub().resolves() };
      const signer = { stop: this.sinon.stub().resolves(), getRpcClient: () => 'rpc' };
      const start = this.sinon.stub();
      start.onFirstCall().resolves(wallet);
      start.onSecondCall().resolves(signer);
      const mint = generateToAddressTaskFactory(start, async () => ({ address: 'recipient', privateKey: 'secret' }), async () => {}, null, async () => {});
      const sync = this.sinon.stub().resolves();
      const refresh = this.sinon.stub().resolves();
      if (failure) { refresh.rejects(new Error(failure)); }
      const output = this.sinon.stub(process.stdout, 'write').returns(true);
      const result = new MintCommand().runWithDependencies(
        { amount: 50 },
        { verbose: true },
        mint,
        config,
        start,
        sync,
        refresh,
      );
      if (failure) {
        const error = await result.catch((e) => e);
        expect(error.getError().message).to.match(/50 DASH were minted to recipient.*Do not mint again/);
      } else {
        await result;
      }
      expect(wallet.stop.firstCall.calledBefore(start.secondCall)).to.equal(true);
      expect(start.secondCall.args).to.deep.equal([config, { wallet: false }]);
      expect(sync).to.have.been.calledWith('rpc');
      expect(refresh).to.have.been.calledWith(signer, 'rotation', false);
      expect(signer.stop).to.have.been.calledOnce();
      const log = output.args.flat().join('');
      expect(log.match(/Address:/g)).to.have.length(1);
      expect(log.match(/Private key:/g)).to.have.length(1);
    });
  });
});
