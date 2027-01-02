import fs from 'fs';
import { expect } from 'chai';
import {
  CONSENSUS_ENGINE_EMBEDDED,
  CONSENSUS_ENGINE_TENDERDASH,
  EMBEDDED_CONSENSUS_DOCKER_IMAGE,
} from '../../../../../src/constants.js';
import HomeDir from '../../../../../src/config/HomeDir.js';
import getBaseConfigFactory from '../../../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../../../configs/defaults/getLocalConfigFactory.js';
import syncConsensusEngineDataTaskFactory, {
  getHostEmbeddedMarkerPath,
} from '../../../../../src/listr/tasks/platform/syncConsensusEngineDataTaskFactory.js';

describe('syncConsensusEngineDataTaskFactory', () => {
  let homeDir;
  let config;
  let docker;
  let container;
  let volumeInspect;
  let generateEnvs;
  let syncConsensusEngineDataTask;

  beforeEach(function beforeEach() {
    homeDir = HomeDir.createTemp();
    const getBaseConfig = getBaseConfigFactory(homeDir);
    config = getLocalConfigFactory(getBaseConfig)();

    container = {
      start: this.sinon.stub().resolves(),
      wait: this.sinon.stub().resolves({ StatusCode: 0 }),
      logs: this.sinon.stub().resolves(Buffer.from('')),
      remove: this.sinon.stub().resolves(),
    };
    volumeInspect = this.sinon.stub().resolves({ Name: 'dashmate_local_drive_tenderdash' });
    docker = {
      getVolume: this.sinon.stub().returns({ inspect: volumeInspect }),
      createContainer: this.sinon.stub().resolves(container),
    };
    generateEnvs = this.sinon.stub().returns({
      COMPOSE_PROJECT_NAME: 'dashmate_local',
      PLATFORM_DRIVE_TENDERDASH_DOCKER_IMAGE: 'dashpay/tenderdash:3',
    });

    syncConsensusEngineDataTask = syncConsensusEngineDataTaskFactory(
      docker,
      generateEnvs,
      homeDir,
    );
  });

  afterEach(() => {
    homeDir.remove();
  });

  it('should not be needed for ordinary tenderdash nodes', () => {
    expect(syncConsensusEngineDataTask.isSyncNeeded(config)).to.be.false();
  });

  it('should skip running a migration container when the tenderdash volume does not exist yet', async () => {
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    volumeInspect.rejects(Object.assign(new Error('no such volume'), { statusCode: 404 }));

    expect(syncConsensusEngineDataTask.isSyncNeeded(config)).to.be.true();

    await syncConsensusEngineDataTask(config).run();

    expect(docker.createContainer).to.not.have.been.called();
    expect(fs.existsSync(getHostEmbeddedMarkerPath(homeDir, config))).to.be.true();
  });

  it('should let the engine use an existing tenderdash volume and leave the import to it', async () => {
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);

    await syncConsensusEngineDataTask(config).run();

    expect(docker.getVolume).to.have.been.calledOnceWithExactly('dashmate_local_drive_tenderdash');
    expect(docker.createContainer).to.have.been.calledOnce();

    const createOpts = docker.createContainer.firstCall.firstArg;
    expect(createOpts.Image).to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);
    expect(createOpts.Cmd[0]).to.include('chmod -R g+rwX /tenderdash/data');
    expect(createOpts.Cmd[0]).to.not.include('platform-consensus-drive export');
    expect(createOpts.HostConfig.Binds).to.include('dashmate_local_drive_tenderdash:/tenderdash');
    expect(container.start).to.have.been.calledOnce();
    expect(container.wait).to.have.been.calledOnce();
    expect(container.remove).to.have.been.calledOnceWithExactly({ force: true });
    expect(fs.readFileSync(getHostEmbeddedMarkerPath(homeDir, config), 'utf8').trim())
      .to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);
  });

  it('should run export once using the recorded embedded image when switching back to tenderdash', async () => {
    const customImage = 'registry.example.com/platform-consensus-drive:dev';
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    config.set('platform.drive.abci.docker.image', customImage);

    await syncConsensusEngineDataTask(config).run();

    // Operator switches back to tenderdash and resets drive image to stock default.
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_TENDERDASH);
    config.set('platform.drive.abci.docker.image', null);

    expect(syncConsensusEngineDataTask.isSyncNeeded(config)).to.be.true();

    await syncConsensusEngineDataTask(config).run();

    expect(docker.createContainer).to.have.been.calledThrice();
    const reindexOpts = docker.createContainer.thirdCall.firstArg;
    expect(reindexOpts.Image).to.equal('dashpay/tenderdash:3');
    expect(reindexOpts.User).to.equal('');
    expect(reindexOpts.Cmd[0]).to.include('--start-height "$first" --end-height "$last"');
    const exportOpts = docker.createContainer.secondCall.firstArg;
    expect(exportOpts.Image).to.equal(customImage);
    expect(exportOpts.Cmd[0]).to.include('/usr/bin/platform-consensus-drive export --home /tenderdash');
    expect(fs.existsSync(getHostEmbeddedMarkerPath(homeDir, config))).to.be.false();

    // Subsequent tenderdash starts do not need syncing anymore.
    expect(syncConsensusEngineDataTask.isSyncNeeded(config)).to.be.false();
  });

  it('should keep asking for an export until one succeeds, and report why it did not', async () => {
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    await syncConsensusEngineDataTask(config).run();

    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_TENDERDASH);
    container.wait.resolves({ StatusCode: 1 });
    container.logs.resolves(Buffer.from('stop it after the next block'));

    await expect(syncConsensusEngineDataTask(config).run())
      .to.be.rejectedWith(/failed with exit code 1[\s\S]*stop it after the next block/);

    expect(container.remove).to.have.been.calledTwice();
    expect(syncConsensusEngineDataTask.isSyncNeeded(config)).to.be.true();
  });

  it('should start without the index of transactions and try it again', async function run() {
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    await syncConsensusEngineDataTask(config).run();

    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_TENDERDASH);
    container.wait.onSecondCall().resolves({ StatusCode: 0 });
    container.wait.onThirdCall().resolves({ StatusCode: 1 });
    const write = this.sinon.stub(process.stderr, 'write');
    await syncConsensusEngineDataTask(config).run();
    write.restore();

    expect(write).to.have.been.calledWithMatch('index lacks transactions');
    expect(syncConsensusEngineDataTask.isSyncNeeded(config)).to.be.true();
  });

  it('should remember the image that has the engine when another one cannot start', async () => {
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    await syncConsensusEngineDataTask(config).run();

    config.set('platform.drive.abci.docker.image', 'registry.example.com/drive:plain');
    container.wait.resolves({ StatusCode: 1 });
    container.logs.resolves(Buffer.from('this image does not have the embedded consensus engine'));

    await expect(syncConsensusEngineDataTask(config).run())
      .to.be.rejectedWith(/does not have the embedded consensus engine/);
    expect(fs.readFileSync(getHostEmbeddedMarkerPath(homeDir, config), 'utf8').trim())
      .to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);
  });
});
