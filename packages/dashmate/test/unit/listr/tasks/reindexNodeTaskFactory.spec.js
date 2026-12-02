import { Listr } from 'listr2';
import reindexNodeTaskFactory from '../../../../src/listr/tasks/reindexNodeTaskFactory.js';
import restartNodeTaskFactory from '../../../../src/listr/tasks/restartNodeTaskFactory.js';
import getConfigMock from '../../../../src/test/mock/getConfigMock.js';

describe('reindexNodeTask', () => {
  ['restart preflight', 'start', 'start setup'].forEach((failure) => {
    it(`should restore dash.conf when ${failure} fails`, async function it() {
      const running = failure === 'restart preflight';
      const config = getConfigMock(this.sinon);
      config.options = {};
      let dashConf = 'server=1';
      const writeConfigs = (name, files) => { dashConf = files['core/dash.conf']; };
      const fail = () => {
        expect(dashConf).to.include('reindex=1');
        throw new Error('image unavailable');
      };
      const dockerCompose = {
        isNodeRunning: async () => running,
        pullMissingImages: this.sinon.spy(fail),
      };
      const start = this.sinon.stub().returns(new Listr([{ task: fail }]));
      if (failure === 'start setup') {
        start.callsFake(fail);
      }
      const stop = this.sinon.stub();
      const restart = restartNodeTaskFactory(start, stop, null, dockerCompose, () => []);
      const reindex = reindexNodeTaskFactory(
        dockerCompose,
        start,
        restart,
        null,
        null,
        null,
        (path, options) => (options.reindex ? 'server=1\nreindex=1' : 'server=1'),
        () => ({ 'core/dash.conf': 'server=1' }),
        writeConfigs,
      );

      await expect(reindex(config).run({ isForce: true })).to.be.rejectedWith('image unavailable');
      expect(dockerCompose.pullMissingImages.callCount).to.equal(running ? 1 : 0);
      expect(start.callCount).to.equal(running ? 0 : 1);
      expect(stop).not.to.have.been.called();
      expect(dashConf).to.equal('server=1');
    });
  });
});
