import getConfigMock from '../../../../src/test/mock/getConfigMock.js';
import getServicesScopeFactory from '../../../../src/status/scopes/services.js';

describe('getServicesScopeFactory', () => {
  describe('#getServicesScope', () => {
    let mockDockerCompose;

    let config;
    let getServiceList;
    let getServicesScope;

    beforeEach(async function it() {
      mockDockerCompose = { inspectService: this.sinon.stub() };
      mockDockerCompose.inspectServiceReplicas = async () => [await mockDockerCompose.inspectService()];

      config = getConfigMock(this.sinon);

      getServiceList = this.sinon.stub();

      getServiceList.returns([{ name: 'mock', title: 'Mock service', image: 'fakeImageId' }]);

      getServicesScope = getServicesScopeFactory(mockDockerCompose, getServiceList);
    });

    it('should just work', async () => {
      mockDockerCompose.inspectService.resolves({
        Id: 'fakeId',
        State: {
          Status: 'running',
        },
        Config: {
          Image: 'fakeImageId',
        },
      });

      const scope = await getServicesScope(config);

      for (const [, service] of Object.entries(scope)) {
        expect(service.containerId).to.be.equal('fakeId');
        expect(service.image).to.be.equal('fakeImageId');
        expect(service.status).to.be.equal('running');
      }
    });

    it('should report a stale second replica when the first is already running the prepared image', async () => {
      const instances = ['current', 'stale'].map((Image) => ({ Image, State: { Status: 'running' } }));
      mockDockerCompose.imageState = () => ({ pins: { mock: { imageId: 'current' } }, floors: {} });
      mockDockerCompose.inspectService.resolves(instances[0]);
      mockDockerCompose.inspectServiceReplicas = async () => instances;
      mockDockerCompose.getServiceReplicas = async () => ({ mock: 2 });
      const { mock } = await getServicesScope(config);
      expect(mock.restartNeeded).to.equal(true);
      expect(mock.runningImageIds).to.deep.equal(['current', 'stale']);
      instances.pop();
      expect((await getServicesScope(config)).mock.restartNeeded).to.equal(true);
    });

    it('should work if docker throws', async () => {
      mockDockerCompose.inspectService.throws();

      const scope = await getServicesScope(config);

      for (const [, service] of Object.entries(scope)) {
        expect(service.containerId).to.be.equal(null);
        expect(service.image).to.be.equal('fakeImageId');
        expect(service.status).to.be.equal(null);
      }
    });
  });
});
