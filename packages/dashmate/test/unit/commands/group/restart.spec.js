import { Parser } from '@oclif/core';
import { Listr } from 'listr2';
import HomeDir from '../../../../src/config/HomeDir.js';
import GroupRestartCommand from '../../../../src/commands/group/restart.js';
import DockerCompose from '../../../../src/docker/DockerCompose.js';
import getConfigMock from '../../../../src/test/mock/getConfigMock.js';

describe('Group restart command', () => {
  let configGroup;
  let dockerCompose;
  let stopNodeTask;
  let startGroupNodesTask;
  let buildServicesTask;
  let command;

  beforeEach(function it() {
    configGroup = [getConfigMock(this.sinon), getConfigMock(this.sinon)];
    configGroup.forEach((config, index) => {
      config.get.withArgs('group').returns('local');
      config.getName.returns(`local_${index}`);
    });

    dockerCompose = {
      pullMissingImages: this.sinon.stub().resolves([]),
    };

    stopNodeTask = this.sinon.stub().resolves();
    startGroupNodesTask = this.sinon.stub().resolves();
    buildServicesTask = this.sinon.stub().resolves();

    command = new GroupRestartCommand();
  });

  /**
   * @return {Promise<void>}
   */
  function run() {
    return command.runWithDependencies(
      {},
      { verbose: false, safe: false },
      dockerCompose,
      stopNodeTask,
      startGroupNodesTask,
      buildServicesTask,
      configGroup,
      () => {},
    );
  }

  /**
   * Ask one node of the group to build Drive from local sources, the way a
   * development group is configured
   *
   * @param {Config} config
   */
  function buildDriveFromSources(config) {
    config.get.withArgs('platform.enable').returns(true);
    config.get.withArgs('platform.drive.abci.docker.build.enabled').returns(true);
  }

  it('should refuse an incompatible prepared image before stopping the miner', async function test() {
    configGroup = [configGroup[0]];
    // A reset leaves the profile without an image record
    configGroup[0].get.withArgs('core.local.chain.profile').returns('rotation');
    configGroup[0].get.withArgs('core.local.chain.imageId').returns(null);
    const pins = { core: { imageId: 'next' } };
    dockerCompose.pullMissingImages.callsFake(async (_, { prepared }) => prepared.set(configGroup[0].getName(), pins));
    dockerCompose.guardLocalCore = this.sinon.stub().rejects(new Error('incompatible'));
    const error = await run().catch((e) => e);
    expect(error.getError().message).to.equal('incompatible');
    expect(dockerCompose.guardLocalCore).to.have.been.calledWithExactly(configGroup[0], pins);
    expect(stopNodeTask).not.to.have.been.called();
  });

  it('should not stop any node when a required image can not be pulled', async () => {
    dockerCompose.pullMissingImages
      .rejects(new Error('Failed to pull image dashpay/drive:4: no space left on device'));

    const error = await run().then(() => null, (e) => e);

    expect(error, 'restart must fail instead of stopping the group').to.not.equal(null);

    // The command hides the reason behind MuteOneLineError for the CLI output
    expect(error.getError().message).to.include('no space left on device');

    expect(stopNodeTask).to.have.not.been.called();
    expect(startGroupNodesTask).to.have.not.been.called();
  });

  it('should make sure images of every node are present before stopping the first one', async () => {
    await run();

    expect(dockerCompose.pullMissingImages).to.have.been.calledOnceWith(configGroup);
    expect(dockerCompose.pullMissingImages).to.have.been.calledBefore(stopNodeTask);
    expect(stopNodeTask).to.have.been.calledTwice();
    expect(startGroupNodesTask).to.have.been.calledOnce();
  });

  // An image built from local sources is in no registry, so pulling cannot
  // confirm it. Leaving the build to the group start runs it after every node
  // has been stopped, which is the outage this command exists to avoid.
  it('should build local images before stopping the first node', async () => {
    const [buildConfig] = configGroup;

    buildDriveFromSources(buildConfig);

    await run();

    expect(buildServicesTask).to.have.been.calledOnceWith(buildConfig);
    expect(buildServicesTask).to.have.been.calledBefore(stopNodeTask);
  });

  // Nothing makes the members of a group build the same services: each node's
  // own configuration decides which of its images come from local sources
  it('should build the local images of every node that builds any before stopping the first one', async () => {
    const [drive, rsDapi] = configGroup;

    buildDriveFromSources(drive);
    rsDapi.get.withArgs('platform.enable').returns(true);
    rsDapi.get.withArgs('platform.dapi.rsDapi.docker.build.enabled').returns(true);

    await run();

    expect(buildServicesTask).to.have.been.calledTwice();
    expect(buildServicesTask).to.have.been.calledWith(drive);
    expect(buildServicesTask).to.have.been.calledWith(rsDapi);
    expect(buildServicesTask.secondCall.calledBefore(stopNodeTask.firstCall)).to.be.true();
  });

  // A development group copies one config to every node, and the images it builds
  // are tagged by the config, so each node would only rebuild the same images
  it('should build images that several nodes share only once', async () => {
    configGroup.forEach(buildDriveFromSources);

    await run();

    expect(buildServicesTask).to.have.been.calledOnce();
  });

  // The nodes share one local image per service, so only one of two different
  // builds could exist, and some node would run an image it was not configured for
  it('should not stop any node when two nodes build the same image differently', async () => {
    configGroup.forEach(buildDriveFromSources);
    configGroup[0].get.withArgs('platform.drive.abci.docker.build').returns({ enabled: true, target: 'drive-abci' });
    configGroup[1].get.withArgs('platform.drive.abci.docker.build').returns({ enabled: true, target: 'drive-abci-debug' });

    const error = await run().then(() => null, (e) => e);

    expect(error, 'restart must fail instead of stopping the group').to.not.equal(null);
    // Reported like every other restart failure
    expect(error.getError().message).to.include('build the drive image differently');

    expect(buildServicesTask).to.have.not.been.called();
    expect(stopNodeTask).to.have.not.been.called();
  });

  describe('with different local builds on two members', () => {
    const drive = 'drive:local';
    const helper = 'dashmate-helper:local';
    const core = 'example/core:test';
    let homeDir;
    afterEach(() => homeDir?.remove());
    let first;
    let last;
    let images;
    let completedInspections;
    let pull;

    beforeEach(function it() {
      this.sinon.stub(process, 'env').value({ ...process.env, DOCKER_DEFAULT_PLATFORM: '' });
      [first, last] = configGroup;
      homeDir = HomeDir.createTemp();
      configGroup.forEach((config) => { config.get.withArgs('network').returns('local'); });
      first.get.withArgs('dashmate.helper.docker.build.enabled').returns(true);
      buildDriveFromSources(last);

      images = new Set();
      completedInspections = [];
      const services = new Map([
        [first, [
          { image: drive, profiles: [] },
          {
            image: 'dashpay/dashmate-helper:5', localBuildImage: helper, isBuiltLocally: true, profiles: [],
          },
        ]],
        [last, [
          {
            image: drive, localBuildImage: drive, isBuiltLocally: true, profiles: [],
          },
          { image: core, profiles: [] },
        ]],
      ]);
      const docker = {
        getImage: (image) => ({
          inspect: async () => {
            await new Promise((resolve) => { setImmediate(resolve); });
            if (!images.has(image)) {
              throw Object.assign(new Error('missing image'), { statusCode: 404 });
            }
            completedInspections.push(image);
            return { Id: image, Os: 'linux', Architecture: 'arm64' };
          },
        }),
      };
      pull = this.sinon.stub().callsFake(async (image) => { images.add(image); });
      docker.info = async () => ({ OSType: 'linux', Architecture: 'arm64' });
      docker.modem = {
        dial: (opts, cb) => docker.getImage(decodeURIComponent(opts.path.split('/')[2]))
          .inspect().then((value) => cb(null, value), cb),
      };
      for (const list of services.values()) {
        for (const [index, service] of list.entries()) { service.name = `service${index}`; }
      }
      dockerCompose = new DockerCompose(docker, null, homeDir, null, (c) => services.get(c), pull);
      this.sinon.stub(dockerCompose, 'throwErrorIfNotInstalled').resolves();

      buildServicesTask.withArgs(first).callsFake(async () => {
        await new Promise((resolve) => { setImmediate(resolve); });
        images.add(helper);
      });
      buildServicesTask.withArgs(last).callsFake(async () => {
        await new Promise((resolve) => { setImmediate(resolve); });
        images.add(drive);
      });
    });

    it('should build every selected member and inspect all images before stopping', async () => {
      stopNodeTask.callsFake(() => {
        expect(completedInspections).to.include.members([drive, helper, core]);
      });

      await run();

      expect(buildServicesTask).to.have.been.calledTwice();
      expect(buildServicesTask).to.have.been.calledWith(first);
      expect(buildServicesTask).to.have.been.calledWith(last);
      expect(pull).to.have.been.calledOnceWith(core);
      expect(stopNodeTask.firstCall.firstArg).to.equal(last);
      expect(stopNodeTask.secondCall.firstArg).to.equal(first);
    });

    [helper, drive].forEach((missing) => {
      it(`should abort before any pull or stop if ${missing} is missing after the build`, async () => {
        if (missing === helper) {
          buildServicesTask.withArgs(first).resolves();
        } else {
          buildServicesTask.withArgs(last).resolves();
        }

        const error = await run().then(() => null, (e) => e);

        expect(error, 'restart must fail').to.not.equal(null);
        expect(error.getError().message).to.include(missing);
        expect(buildServicesTask).to.have.been.calledTwice();
        expect(pull).to.not.have.been.called();
        expect(stopNodeTask).to.not.have.been.called();
        expect(startGroupNodesTask).to.not.have.been.called();
      });
    });
  });

  it('should not stop any node when a local image can not be built', async () => {
    buildDriveFromSources(configGroup[0]);

    buildServicesTask.rejects(new Error('failed to solve: process did not complete'));

    const error = await run().then(() => null, (e) => e);

    expect(error, 'restart must fail instead of stopping the group').to.not.equal(null);
    expect(error.getError().message).to.include('failed to solve');

    expect(stopNodeTask).to.have.not.been.called();
    expect(startGroupNodesTask).to.have.not.been.called();
  });

  // The group start builds the same images itself, and a second build would
  // make every restart of a development group pay for the whole build twice
  it('should tell the group start the images are already built', async function it() {
    buildDriveFromSources(configGroup[0]);

    let observedSkipBuildServices;

    startGroupNodesTask = this.sinon.stub().callsFake(() => new Listr([{
      task: (ctx) => {
        observedSkipBuildServices = ctx.skipBuildServices;
      },
    }]));

    await run();

    expect(observedSkipBuildServices).to.be.true();
  });

  it('should not build anything for a group that uses released images', async () => {
    await run();

    expect(buildServicesTask).to.have.not.been.called();
  });

  async function parseSafe(argv) {
    const { flags } = await Parser.parse(argv, { flags: GroupRestartCommand.flags });

    return flags.safe;
  }

  it('should parse --safe so the restart waits for a safe DKG window', async () => {
    expect(await parseSafe(['--safe'])).to.equal(true);
    expect(await parseSafe(['-s'])).to.equal(true);
  });

  it('should not wait for a DKG window by default', async () => {
    expect(await parseSafe([])).to.equal(false);
  });
});
