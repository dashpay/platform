import fs from 'node:fs';
import path from 'node:path';
import { Listr } from 'listr2';
import restartNodeTaskFactory from '../../../../src/listr/tasks/restartNodeTaskFactory.js';
import reindexNodeTaskFactory from '../../../../src/listr/tasks/reindexNodeTaskFactory.js';
import HomeDir from '../../../../src/config/HomeDir.js';
import ensureFileMountExistsFactory from '../../../../src/docker/ensureFileMountExistsFactory.js';
import startNodeTaskFactory from '../../../../src/listr/tasks/startNodeTaskFactory.js';
import getConfigMock from '../../../../src/test/mock/getConfigMock.js';

describe('restartNodeTask', () => {
  let config;
  let dockerCompose;
  let startNodeTask;
  let stopNodeTask;
  let buildServicesTask;
  let getConfigProfiles;
  let restartNodeTask;

  beforeEach(function it() {
    config = getConfigMock(this.sinon);
    config.get.withArgs('dashmate.helper.docker.build.enabled').returns(false);
    config.get.withArgs('platform.drive.abci.docker.build.enabled').returns(false);
    config.get.withArgs('platform.dapi.rsDapi.docker.build.enabled').returns(false);

    dockerCompose = {
      pullMissingImages: this.sinon.stub().resolves([]),
    };

    getConfigProfiles = this.sinon.stub().returns(['core', 'platform', 'platform-dapi-rs']);

    startNodeTask = this.sinon.stub().returns(new Listr([{ task: () => {} }]));
    stopNodeTask = this.sinon.stub().returns(new Listr([{ task: () => {} }]));
    buildServicesTask = this.sinon.stub().returns(new Listr([{ task: () => {} }]));

    restartNodeTask = restartNodeTaskFactory(
      startNodeTask,
      stopNodeTask,
      buildServicesTask,
      dockerCompose,
      getConfigProfiles,
    );
  });

  it('should not stop running services when a required image can not be pulled', async () => {
    dockerCompose.pullMissingImages.rejects(
      new Error('Failed to pull image dashpay/drive:4: no space left on device'),
    );

    await expect(restartNodeTask(config).run({}))
      .to.be.rejectedWith('no space left on device');

    expect(stopNodeTask).to.have.not.been.called();
    expect(startNodeTask).to.have.not.been.called();
  });

  it('should reject invalid mounts without stopping the node', async () => {
    startNodeTask.throws(new Error('Docker mount requires a regular file'));
    await expect(restartNodeTask(config).run({})).to.be.rejectedWith('requires a regular file');
    expect(stopNodeTask.called).to.equal(false);
  });

  function withLogMount(home, file) {
    config.get.withArgs('platform.enable').returns(false);
    config.get.withArgs('core.log.filePath').returns(file);
    config.getOptions.returns({ core: { log: { filePath: file } } });
    const start = startNodeTaskFactory(
      dockerCompose,
      null,
      null,
      null,
      buildServicesTask,
      null,
      ensureFileMountExistsFactory(),
      home,
      getConfigProfiles,
    );
    return restartNodeTaskFactory(start, stopNodeTask, buildServicesTask, dockerCompose, getConfigProfiles);
  }

  it('should reject a root log symlink before stopping Core', async function it() {
    this.sinon.stub(process, 'geteuid').returns(0);
    const home = HomeDir.createTemp();
    try {
      const target = home.joinPath('target');
      const link = home.joinPath('log');
      fs.writeFileSync(target, '');
      fs.symlinkSync(target, link);
      const restart = withLogMount(home, link);
      const error = await restart(config).run({}).catch((e) => e);
      expect(error.code).to.equal('ELOOP');
      expect(stopNodeTask.called).to.equal(false);
    } finally {
      home.remove();
    }
  });

  it('should allow a manual non-root restart with a symlinked regular log', async function it() {
    this.sinon.stub(process, 'geteuid').returns(process.getuid() || 1000);
    const home = HomeDir.createTemp();
    try {
      const target = home.joinPath('target');
      const link = home.joinPath('log');
      fs.writeFileSync(target, '', { mode: 0o600 });
      fs.symlinkSync(target, link);
      const restart = withLogMount(home, link);
      stopNodeTask.throws(new Error('Reached stop'));
      await expect(restart(config).run({})).to.be.rejectedWith('Reached stop');
      expect(fs.statSync(target).mode & 0o777).to.equal(0o666); // eslint-disable-line no-bitwise
    } finally {
      home.remove();
    }
  });

  [true, false].forEach((symlink) => {
    it(`should reject ${symlink ? 'a log symlink' : 'a log under a writable ancestor'} before an unattended non-root stop`, async function it() {
      this.sinon.stub(process, 'geteuid').returns(process.getuid() || 1000);
      const home = HomeDir.createTemp();
      try {
        const directory = fs.realpathSync(home.getPath());
        const target = path.join(directory, 'target');
        const link = path.join(directory, 'log');
        fs.writeFileSync(target, '', { mode: 0o600 });
        if (symlink) {
          fs.symlinkSync(target, link);
        } else {
          fs.chmodSync(directory, 0o777);
        }
        const restart = withLogMount(home, symlink ? link : target);
        await expect(restart(config, { noFollow: true }).run({}))
          .to.be.rejectedWith(symlink ? 'requires a trusted regular file' : 'has an untrusted directory');
        expect(stopNodeTask.called).to.equal(false);
        expect(fs.statSync(target).mode & 0o777).to.equal(0o600); // eslint-disable-line no-bitwise
      } finally {
        home.remove();
      }
    });
  });

  it('should keep the existing build and stop order when reindex uses restart', async function it() {
    config.get.withArgs('dashmate.helper.docker.build.enabled').returns(true);
    const writeConfig = this.sinon.stub();
    const start = this.sinon.stub();
    startNodeTask.returns(new Listr([{ task: start }]));
    const stopError = new Error('stop refused');
    stopNodeTask.throws(stopError);
    dockerCompose.isNodeRunning = this.sinon.stub().resolves(true);
    dockerCompose.pullMissingImages.rejects(new Error('registry unavailable'));
    const reindex = reindexNodeTaskFactory(
      dockerCompose,
      startNodeTask,
      restartNodeTask,
      null,
      null,
      null,
      () => 'reindex=1',
      null,
      writeConfig,
    );

    expect(await reindex(config).run({ isForce: true }).catch((error) => error)).to.equal(stopError);
    expect(writeConfig).to.have.been.calledBefore(buildServicesTask);
    expect(buildServicesTask).to.have.been.calledBefore(stopNodeTask);
    expect(dockerCompose.pullMissingImages).not.to.have.been.called();
    expect(startNodeTask).to.have.been.calledBefore(stopNodeTask);
    expect(start).not.to.have.been.called();
  });

  it('should make sure all images are present before stopping the node', async () => {
    await restartNodeTask(config).run({});

    expect(dockerCompose.pullMissingImages).to.have.been.calledOnce();
    expect(dockerCompose.pullMissingImages.firstCall.args[0]).to.equal(config);
    expect(dockerCompose.pullMissingImages.firstCall.args[1].profiles).to.deep.equal([]);
    expect(dockerCompose.pullMissingImages).to.have.been.calledBefore(stopNodeTask);
    expect(stopNodeTask).to.have.been.calledOnceWithExactly(config);
    expect(startNodeTask).to.have.been.calledOnceWithExactly(config);
  });

  it('should pass the last restart check to the stop task', async () => {
    const beforeStop = () => {};

    await restartNodeTask(config, { beforeStop }).run({});

    expect(stopNodeTask).to.have.been.calledOnceWithExactly(config, { beforeStop });
  });

  it('should not pull images of services a platform only restart leaves alone', async () => {
    await restartNodeTask(config).run({ platformOnly: true });

    expect(dockerCompose.pullMissingImages.firstCall.args[1].profiles)
      .to.deep.equal(['platform', 'platform-dapi-rs']);
  });

  it('should report pull progress while the node is still running', async () => {
    dockerCompose.pullMissingImages.callsFake(async (pullConfig, { onProgress }) => {
      onProgress('dashpay/drive:4: Downloading [====>  ] 12MB/45MB');

      return [];
    });

    const tasks = restartNodeTask(config);

    await tasks.run({});

    const [pullTask] = tasks.tasks.filter((task) => task.title === 'Pull missing images');

    expect(pullTask.output).to.equal('dashpay/drive:4: Downloading [====>  ] 12MB/45MB');
  });

  it('should title the stop step so listr renders what stopping prints and why it failed', () => {
    // listr's default renderer leaves out a subtree whose tasks all lack a
    // title, and with it a DKG wait's progress or a refused stop's reason.
    const stopTask = restartNodeTask(config).tasks
      .find((task) => task.title === 'Stop node');

    expect(stopTask).to.exist();
    expect(stopTask.hasTitle()).to.be.true();
  });
});
