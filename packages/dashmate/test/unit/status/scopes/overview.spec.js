import getOverviewScopeFactory from '../../../../src/status/scopes/overview.js';
import { DockerStatusEnum } from '../../../../src/status/enums/dockerStatus.js';
import { ServiceStatusEnum } from '../../../../src/status/enums/serviceStatus.js';
import { MasternodeStateEnum } from '../../../../src/status/enums/masternodeState.js';

describe('getOverviewScopeFactory', () => {
  describe('#getOverviewScope', () => {
    let mockGetCoreScope;
    let mockGetPlatformScope;
    let mockGetMasternodeScope;

    let config;
    let getOverviewScope;

    beforeEach(async function it() {
      mockGetCoreScope = this.sinon.stub();
      mockGetMasternodeScope = this.sinon.stub();
      mockGetPlatformScope = this.sinon.stub();

      config = {
        get: this.sinon.stub(),
        toEnvs: this.sinon.stub(),
      };

      getOverviewScope = getOverviewScopeFactory(
        mockGetCoreScope,
        mockGetMasternodeScope,
        mockGetPlatformScope,
      );
    });

    it('should just work', async () => {
      const mockCoreScope = {
        version: 'v1.2.3',
        dockerStatus: DockerStatusEnum.running,
        serviceStatus: ServiceStatusEnum.up,
        blockHeight: 1337,
        verificationProgress: 1,
        sizeOnDisk: 1,
      };

      const mockMasternodeScope = {
        state: MasternodeStateEnum.READY,
        poSePenalty: 0,
        lastPaidHeight: 100,
        lastPaidTime: '23 days ago',
        paymentQueuePosition: null,
        nextPaymentTime: 'in 1 day',
      };

      const mockPlatformScope = {
        coreIsSynced: true,
        tenderdash: {
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          version: null,
          catchingUp: null,
          latestBlockHeight: null,
          latestAppHash: null,
          latestBlockTime: null,
          peers: null,
          network: null,
        },
      };

      mockGetCoreScope.returns(mockCoreScope);
      mockGetPlatformScope.returns(mockPlatformScope);
      mockGetMasternodeScope.returns(mockMasternodeScope);

      const scope = await getOverviewScope(config);

      expect(scope.core.version).to.be.equal(mockCoreScope.version);
      expect(scope.core.dockerStatus).to.be.equal(mockCoreScope.dockerStatus);
      expect(scope.core.dockerStatus).to.be.equal(mockCoreScope.dockerStatus);
    });

    it('should pass the emergency switches of the platform scope through', async () => {
      config.get.withArgs('platform.enable').returns(true);
      config.get.withArgs('core.masternode.enable').returns(false);

      const emergencySwitches = {
        protocolVersion: 16,
        blockHeight: 1234,
        blockTimeMs: 1800000000000,
        switches: [],
      };

      mockGetCoreScope.returns({});
      mockGetPlatformScope.returns({
        tenderdash: { serviceStatus: ServiceStatusEnum.up },
        drive: { serviceStatus: ServiceStatusEnum.up },
        emergencySwitches,
      });

      const scope = await getOverviewScope(config);

      expect(scope.platform.emergencySwitches).to.deep.equal(emergencySwitches);
    });

    it('should leave the emergency switches empty when platform is disabled', async () => {
      config.get.withArgs('platform.enable').returns(false);
      config.get.withArgs('core.masternode.enable').returns(false);

      mockGetCoreScope.returns({});

      const scope = await getOverviewScope(config);

      expect(scope.platform.emergencySwitches).to.be.null();
    });

    it('should not load if masternode or platform disabled ', async () => {
      config.get.withArgs('platform.enable').returns(false);
      config.get.withArgs('core.masternode.enable').returns(false);
      config.get.withArgs('network').returns('mainnet');

      const mockCoreScope = {
        version: 'v1.2.3',
        dockerStatus: DockerStatusEnum.running,
        serviceStatus: ServiceStatusEnum.up,
        blockHeight: 1337,
        verificationProgress: 1,
        sizeOnDisk: 1,
      };

      mockGetCoreScope.returns(mockCoreScope);

      const scope = await getOverviewScope(config);

      expect(mockGetMasternodeScope.notCalled).to.be.true();
      expect(scope.masternode.state).to.be.equal(null);
      expect(scope.masternode.proTxHash).to.be.equal(null);
      expect(scope.masternode.nodeState).to.be.equal(null);

      expect(mockGetPlatformScope.notCalled).to.be.true();
      expect(scope.platform.tenderdash).to.be.equal(null);
    });
  });
});
