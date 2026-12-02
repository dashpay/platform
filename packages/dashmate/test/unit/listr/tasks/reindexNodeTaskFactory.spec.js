import { Listr } from 'listr2';
import ReindexCommand from '../../../../src/commands/core/reindex.js';
import GroupReindexCommand from '../../../../src/commands/group/core/reindex.js';
import reindexNodeTaskFactory from '../../../../src/listr/tasks/reindexNodeTaskFactory.js';
import restartNodeTaskFactory from '../../../../src/listr/tasks/restartNodeTaskFactory.js';
import startNodeTaskFactory from '../../../../src/listr/tasks/startNodeTaskFactory.js';
import getConfigMock from '../../../../src/test/mock/getConfigMock.js';

describe('reindexNodeTask', () => {
  let config;
  let docker;
  let build;
  let stop;
  let writes;
  let reindex;
  let failure;

  beforeEach(function beforeEach() {
    config = getConfigMock(this.sinon);
    config.options = {};
    config.get.withArgs('platform.enable').returns(false);
    config.get.withArgs('core.log.filePath').returns(null);
    config.get.withArgs('dashmate.helper.docker.build.enabled').returns(true);
    failure = new TypeError('image unavailable');
    writes = this.sinon.spy();
    build = this.sinon.stub().resolves();
    stop = this.sinon.stub().resolves();
    docker = {
      isNodeRunning: this.sinon.stub().resolves(true),
      pullMissingImages: this.sinon.stub().resolves(),
      up: this.sinon.stub().rejects(failure),
    };
    const buildTasks = () => new Listr([{ task: build }]);
    const start = startNodeTaskFactory(docker, null, null, null, buildTasks, null, null, null, () => []);
    const restart = restartNodeTaskFactory(start, () => new Listr([{ task: stop }]), buildTasks, docker, () => []);
    reindex = reindexNodeTaskFactory(
      docker,
      start,
      restart,
      null,
      null,
      null,
      (path, options) => (options.reindex ? 'reindex=1' : 'reindex=0'),
      () => ({ 'core/dash.conf': 'reindex=0' }),
      (name, files) => writes(files['core/dash.conf']),
    );
  });

  function run() {
    return reindex(config).run({ isForce: true });
  }

  it('should leave dash.conf untouched throughout a pending pull and after its rejection', async () => {
    let entered;
    const pulling = new Promise((resolve) => { entered = resolve; });
    let rejectPull;
    docker.pullMissingImages.callsFake(() => new Promise((resolve, reject) => {
      rejectPull = reject;
      entered();
    }));
    const result = run().catch((error) => error);
    await pulling;
    const countDuringPull = writes.callCount;
    rejectPull(failure);
    const error = await result;
    expect(countDuringPull).to.equal(0);
    expect(writes).not.to.have.been.called();
    expect(stop).not.to.have.been.called();
    expect(docker.up).not.to.have.been.called();
    expect(error).to.equal(failure);
  });

  ['build', 'stop'].forEach((phase) => {
    it(`should leave dash.conf untouched when ${phase} fails`, async () => {
      (phase === 'build' ? build : stop).rejects(failure);
      const error = await run().catch((e) => e);
      expect(writes).not.to.have.been.called();
      expect(docker.up).not.to.have.been.called();
      expect(error).to.equal(failure);
    });
  });

  [true, false].forEach((running) => {
    it(`should write reindex only at launch and preserve the start error (running=${running})`, async () => {
      docker.isNodeRunning.resolves(running);
      const { stack } = failure;
      const error = await run().catch((e) => e);
      expect(writes.args).to.deep.equal([['reindex=1'], ['reindex=0']]);
      expect(build.firstCall.calledBefore(writes.firstCall)).to.equal(true);
      if (running) {
        expect(stop.firstCall.calledBefore(writes.firstCall)).to.equal(true);
      }
      expect(writes.firstCall.calledImmediatelyBefore(docker.up.firstCall)).to.equal(true);
      expect(error).to.equal(failure);
      expect(error.stack).to.equal(stack);
    });
  });

  it('should preserve a synchronous start setup error without changing dash.conf', async () => {
    docker.isNodeRunning.resolves(false);
    config.get.withArgs('core.miner.enable').throws(failure);
    expect(await run().catch((e) => e)).to.equal(failure);
    expect(writes).not.to.have.been.called();
  });

  [false, true].forEach((group) => {
    it(`should print the restoration failure on stderr for ${group ? 'group' : 'single-node'} reindex`, async function it() {
      const stderr = this.sinon.stub(process.stderr, 'write').returns(true);
      writes = this.sinon.stub();
      writes.withArgs('reindex=0').throws(new Error('read-only directory'));
      const flags = { force: true };
      const command = group
        ? new GroupReindexCommand().runWithDependencies({}, flags, reindex, null, docker, null, [config], () => {})
        : new ReindexCommand().runWithDependencies({}, flags, config, reindex, () => {});
      const error = await command.catch((e) => e);
      expect(error.getError()).to.be.instanceOf(AggregateError);
      expect(stderr).to.have.been.calledWithExactly(`${error.getError().message}\n`);
    });
  });

  it('should report both the start and restore errors', async function it() {
    const restoreError = new Error('config directory is read-only');
    writes = this.sinon.stub();
    writes.withArgs('reindex=0').throws(restoreError);
    const error = await run().catch((e) => e);
    expect(error).to.be.instanceOf(AggregateError);
    expect(error.errors).to.deep.equal([failure, restoreError]);
    expect(error.message).to.include(failure.message).and.include(restoreError.message);
  });
});
