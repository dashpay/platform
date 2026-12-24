import fs from 'node:fs';
import HomeDir from '../../../../src/config/HomeDir.js';
import { describeAutoUpdate } from '../../../../src/commands/status/index.js';
import { AUTO_UPDATE_STATE, getRecoveryMessage, writeState } from '../../../../src/update/autoUpdateState.js';
import getOverviewScopeFactory, { getAutoUpdateStatus } from '../../../../src/status/scopes/overview.js';
import { DockerStatusEnum } from '../../../../src/status/enums/dockerStatus.js';
import { ServiceStatusEnum } from '../../../../src/status/enums/serviceStatus.js';
import { MasternodeStateEnum } from '../../../../src/status/enums/masternodeState.js';

describe('getOverviewScopeFactory', () => {
  it('should recommend recovery commands that match the state of Core and its sidecars', () => {
    expect(getRecoveryMessage('testnet', { stopped: true })).to.include('dashmate start --config testnet');
    expect(getRecoveryMessage('testnet', { coreRunning: true, masternode: true }))
      .to.include('dashmate restart --safe --config testnet');
    expect(getRecoveryMessage('testnet', { coreRunning: false }))
      .to.include('dashmate stop --config testnet && dashmate start --config testnet');
  });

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

      expect(scope.autoUpdate).to.deep.equal({
        mode: 'off',
        lastTickAt: null,
        outcome: null,
        newerOutsidePolicy: null,
        packageOutcome: null,
        isDefault: true,
        inactive: null,
        lockIn: null,
      });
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

describe('auto-update status', () => {
  it('should put recovery first and explain inactive and pending defaults', () => {
    const status = { mode: 'on-lock-in', isDefault: true, inactive: 'no timer is enabled' };
    expect(describeAutoUpdate(status)).to.equal('on-lock-in (default) · inactive: no timer is enabled');
    expect(describeAutoUpdate({ ...status, recoveryMessage: 'recover' })).to.match(/^recover/);
    expect(describeAutoUpdate({
      ...status,
      inactive: null,
      lockIn: { latest: 16, nextEpoch: 17 },
      packageOutcome: 'awaiting-signatures',
      version: '5.3.0',
      approved: 1,
    })).to.include('protocol 17 is locked in, Dashmate 5.3.0 has 1 of 2 signatures');
  });

  it('should explain a manual release even during lock-in', () => {
    const message = describeAutoUpdate({
      mode: 'on-lock-in',
      lockIn: { latest: 16, nextEpoch: 17 },
      packageOutcome: 'manual-only',
      blocker: 'dashmate_node',
      version: '5.3.0',
    });
    expect(message).to.include('Dashmate 5.3.0 must be installed by hand');
  });

  it('should expose the policy, last tick, outcome and newer release in the overview', () => {
    const home = HomeDir.createTemp();
    try {
      const lastTickAt = new Date(Date.now() - 3 * 3600000 - 1000).toISOString();
      writeState(home.joinPath(AUTO_UPDATE_STATE), {
        lastTickAt,
        outcome: 'up-to-date',
        newerOutsidePolicy: '6.0.0',
        package: { outcome: 'up-to-date' },
        configs: { node: { outcome: 'up-to-date' } },
      });
      const config = {
        getName: () => 'node', get: (key) => ({ network: 'mainnet', 'dashmate.autoUpdate.mode': 'patches' }[key]),
      };
      const status = getAutoUpdateStatus(config, home);
      expect(status).to.deep.equal({
        isDefault: false,
        inactive: null,
        lockIn: null,
        mode: 'patches',
        lastTickAt,
        outcome: 'up-to-date',
        newerOutsidePolicy: '6.0.0',
        packageOutcome: 'up-to-date',
      });
      expect(describeAutoUpdate(status)).to.equal('patches · last check 3h ago (up to date) · 6.0.0 is outside this policy');
    } finally {
      home.remove();
    }
  });

  it('should report the selected config result and hide other configs on local networks', () => {
    const home = HomeDir.createTemp();
    try {
      writeState(home.joinPath(AUTO_UPDATE_STATE), {
        lastTickAt: '2026-01-01T05:00:00.000Z',
        outcome: 'interrupted-restart',
        newerOutsidePolicy: '6.0.0',
        package: { outcome: 'unknown' },
        configs: {
          broken: { outcome: 'interrupted-restart' },
          healthy: { outcome: 'up-to-date' },
        },
      });
      const config = (name, network) => ({
        getName: () => name, get: (key) => ({ network, 'dashmate.autoUpdate.mode': 'patches' }[key]),
      });
      const healthy = getAutoUpdateStatus(config('healthy', 'testnet'), home);
      expect(healthy).to.include({ outcome: 'up-to-date', packageOutcome: 'unknown' });
      expect(describeAutoUpdate(healthy)).not.to.include('dashmate start');
      const moved = getAutoUpdateStatus(config('broken', 'local'), home);
      expect(describeAutoUpdate(moved)).to.include('dashmate restart');
      const local = getAutoUpdateStatus(config('local', 'local'), home);
      expect(local).to.include({ mode: 'off', lastTickAt: null, outcome: null, newerOutsidePolicy: null });
    } finally {
      home.remove();
    }
  });

  it('should show an unreadable status for malformed outcome data', () => {
    const home = HomeDir.createTemp();
    try {
      fs.writeFileSync(home.joinPath(AUTO_UPDATE_STATE), '{"outcome":7}');
      const config = { get: () => 'patches', getName: () => 'node' };
      expect(describeAutoUpdate(getAutoUpdateStatus(config, home))).to.include('unreadable');
    } finally {
      home.remove();
    }
  });
});
