import fs from 'fs';
import path from 'path';
import { PACKAGE_ROOT_DIR } from '../../../../src/constants.js';
import ContainerIsNotPresentError
  from '../../../../src/docker/errors/ContainerIsNotPresentError.js';
import DockerComposeError from '../../../../src/docker/errors/DockerComposeError.js';
import ServiceIsNotRunningError
  from '../../../../src/docker/errors/ServiceIsNotRunningError.js';
import providers from '../../../../src/status/providers.js';
import determineStatus from '../../../../src/status/determineStatus.js';
import getConfigMock from '../../../../src/test/mock/getConfigMock.js';
import getPlatformScopeFactory, {
  EMERGENCY_SWITCHES_DEADLINE_MS,
} from '../../../../src/status/scopes/platform.js';
import { DockerStatusEnum } from '../../../../src/status/enums/dockerStatus.js';
import { PortStateEnum } from '../../../../src/status/enums/portState.js';
import { ServiceStatusEnum } from '../../../../src/status/enums/serviceStatus.js';

describe('getPlatformScopeFactory', () => {
  describe('#getPlatformScope', () => {
    let mockRpcClient;
    let mockCreateRpcClient;
    let mockDetermineDockerStatus;
    let mockMNOWatchProvider;
    let mockFetch;
    let mockDockerCompose;
    let mockGetConnectionHost;

    let config;
    let httpPort;
    let httpService;
    let p2pPort;
    let p2pService;
    let rpcPort;
    let rpcService;

    let getPlatformScope;

    beforeEach(async function it() {
      mockRpcClient = {
        mnsync: this.sinon.stub(),
        getBlockchainInfo: this.sinon.stub(),
        getDeploymentInfo: this.sinon.stub(),
        masternode: this.sinon.stub(),
      };
      mockDockerCompose = {
        execCommand: this.sinon.stub(),
        getContainerIp: this.sinon.stub(),
        isNodeRunning: this.sinon.stub(),
        isServiceRunning: this.sinon.stub(),
      };
      mockCreateRpcClient = () => mockRpcClient;
      mockDetermineDockerStatus = this.sinon.stub(determineStatus, 'docker');
      mockMNOWatchProvider = this.sinon.stub(providers.mnowatch, 'checkPortStatus');

      mockFetch = this.sinon.stub(globalThis, 'fetch');
      mockGetConnectionHost = this.sinon.stub();

      config = getConfigMock(this.sinon);

      httpPort = config.get('platform.gateway.listeners.dapiAndDrive.port');
      httpService = `${config.get('externalIp')}:${httpPort}`;
      p2pPort = config.get('platform.drive.tenderdash.p2p.port');
      p2pService = `${config.get('externalIp')}:${p2pPort}`;
      rpcPort = config.get('platform.drive.tenderdash.rpc.port');
      rpcService = `127.0.0.1:${rpcPort}`;
      getPlatformScope = getPlatformScopeFactory(
        mockDockerCompose,
        mockCreateRpcClient,
        mockGetConnectionHost,
      );
    });

    it('should just work', async () => {
      mockDetermineDockerStatus.returns(DockerStatusEnum.running);
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.isServiceRunning.returns(true);
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci status').resolves({ exitCode: 0, out: '' });
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      // node_info app differs from the latest block so the expectation pins the live source
      const mockStatus = {
        node_info: {
          protocol_version: {
            p2p: '10',
            block: '14',
            app: '11',
          },
          version: '0',
          network: 'test',
          moniker: 'test',
        },
        application_info: {
          version: '999',
        },
        sync_info: {
          catching_up: false,
          latest_app_version: '3',
          latest_app_hash: 'DEADBEEF',
          latest_block_height: 1,
          latest_block_hash: 'DEADBEEF',
          latest_block_time: 1337,
        },
      };
      const mockNetInfo = { n_peers: 6, listening: true };

      const mockAbciInfo = {
        response: {
          version: '1.4.1',
          app_version: 4,
          last_block_height: 90,
          last_block_app_hash: 's0CySQxgRg96DrnJ7HCsql+k/Sk4JiT3y0psCaUI3TI=',
        },
      };

      const expectedScope = {
        platformActivation: 'Activated (at height 1337)',
        coreIsSynced: true,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: PortStateEnum.OPEN,
        p2pPortState: PortStateEnum.OPEN,
        tenderdash: {
          httpPortState: PortStateEnum.OPEN,
          p2pPortState: PortStateEnum.OPEN,
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          protocolVersion: 3,
          desiredProtocolVersion: 4,
          version: '0',
          listening: true,
          catchingUp: false,
          latestBlockHash: 'DEADBEEF',
          latestBlockHeight: 1,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: 1337,
          latestAppHash: 'DEADBEEF',
          peers: 6,
          moniker: 'test',
          network: 'test',
        },
        drive: {
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          version: '1.4.1',
        },
        emergencySwitches: null,
      };

      mockFetch
        .onFirstCall()
        .returns(Promise.resolve({ json: () => Promise.resolve(mockStatus) }))
        .onSecondCall()
        .returns(Promise.resolve({ json: () => Promise.resolve(mockNetInfo) }))
        .onThirdCall()
        .resolves({ json: () => Promise.resolve(mockAbciInfo) });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const scope = await getPlatformScope(config);

      expect(scope).to.deep.equal(expectedScope);
    });

    /**
     * Stub a healthy synced node so the protocol-version tests only vary
     * the version sources.
     *
     * @param {Object} options
     * @param {string} options.nodeInfoApp - node_info.protocol_version.app (process-start snapshot)
     * @param {number} options.abciAppVersion - abci_info app_version (installed/desired)
     * @param {*} [options.latestAppVersion] - /status sync_info.latest_app_version
     * @param {*} [options.witnessBase] - /status sync_info.witness_base
     * @param {*} [options.validatedBase] - /status sync_info.validated_base
     */
    function mockHealthyPlatform({
      nodeInfoApp, abciAppVersion, latestAppVersion, witnessBase, validatedBase,
    }) {
      mockDetermineDockerStatus.returns(DockerStatusEnum.running);
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.isServiceRunning.returns(true);
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci status').resolves({ exitCode: 0, out: '' });
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const mockStatus = {
        node_info: {
          protocol_version: {
            p2p: '10',
            block: '14',
            app: nodeInfoApp,
          },
          version: '0',
          network: 'test',
          moniker: 'test',
        },
        sync_info: {
          catching_up: false,
          latest_app_version: latestAppVersion,
          witness_base: witnessBase,
          validated_base: validatedBase,
          latest_app_hash: 'DEADBEEF',
          latest_block_height: 1,
          latest_block_hash: 'DEADBEEF',
          latest_block_time: 1337,
        },
      };
      const mockNetInfo = { n_peers: 6, listening: true };
      const mockAbciInfo = {
        response: {
          version: '1.4.1',
          app_version: abciAppVersion,
          last_block_height: 90,
          last_block_app_hash: 's0CySQxgRg96DrnJ7HCsql+k/Sk4JiT3y0psCaUI3TI=',
        },
      };

      mockFetch
        .onFirstCall()
        .resolves({ json: () => Promise.resolve(mockStatus) })
        .onSecondCall()
        .resolves({ json: () => Promise.resolve(mockNetInfo) })
        .onThirdCall()
        .resolves({ json: () => Promise.resolve(mockAbciInfo) });
    }

    [
      ['reported', '120', 110, 120, 110],
      ['omitted', undefined, undefined, null, null],
      ['zero', 0, '0', null, null],
      ['invalid', '120.5', '-110', null, null],
    ].forEach(([label, witnessBase, validatedBase, expectedWitness, expectedValidated]) => {
      it(`should handle ${label} witness and validated base heights`, async () => {
        mockHealthyPlatform({
          nodeInfoApp: '3', abciAppVersion: 4, witnessBase, validatedBase,
        });

        const { tenderdash } = await getPlatformScope(config);
        expect(tenderdash.witnessBase).to.equal(expectedWitness);
        expect(tenderdash.validatedBase).to.equal(expectedValidated);
      });
    });

    it('should fall back to node_info app version when status omits latest_app_version', async () => {
      mockHealthyPlatform({
        nodeInfoApp: '3',
        abciAppVersion: 4,
      });

      const scope = await getPlatformScope(config);

      expect(scope.tenderdash.protocolVersion).to.equal(3);
      expect(scope.tenderdash.desiredProtocolVersion).to.equal(4);
    });

    it('should fall back to node_info app version when latest_app_version is not a plain integer', async () => {
      // '3.5' would parseInt to 3 and mask the fallback; it must be rejected
      // whole. node_info is 2 here so a leaked prefix-parse (3) fails the test.
      mockHealthyPlatform({
        nodeInfoApp: '2',
        abciAppVersion: 4,
        latestAppVersion: '3.5',
      });

      const scope = await getPlatformScope(config);

      expect(scope.tenderdash.protocolVersion).to.equal(2);
      expect(scope.tenderdash.desiredProtocolVersion).to.equal(4);
    });

    it('should fall back to node_info app version when latest_app_version is not a primitive', async () => {
      // [3] would coerce to '3' via String(); non-primitives must be rejected.
      mockHealthyPlatform({
        nodeInfoApp: '2',
        abciAppVersion: 4,
        latestAppVersion: [3],
      });

      const scope = await getPlatformScope(config);

      expect(scope.tenderdash.protocolVersion).to.equal(2);
      expect(scope.tenderdash.desiredProtocolVersion).to.equal(4);
    });

    it('should fall back to node_info app version before the first block', async () => {
      mockHealthyPlatform({
        nodeInfoApp: '3',
        abciAppVersion: 4,
        latestAppVersion: '0',
      });

      const scope = await getPlatformScope(config);

      expect(scope.tenderdash.protocolVersion).to.equal(3);
      expect(scope.tenderdash.desiredProtocolVersion).to.equal(4);
    });

    it('should keep active consensus protocol distinct from newer desired version during rollout', async () => {
      // Consensus already activated 11, the installed
      // software supports 12, and node_info still snapshots pre-upgrade 10.
      mockHealthyPlatform({
        nodeInfoApp: '10',
        abciAppVersion: 12,
        latestAppVersion: '11',
      });

      const scope = await getPlatformScope(config);

      expect(mockFetch).to.have.been.calledThrice();
      expect(scope.tenderdash.protocolVersion).to.equal(11);
      expect(scope.tenderdash.desiredProtocolVersion).to.equal(12);
    });

    describe('emergency switches', () => {
      const emergencySwitchesCommand = 'drive-abci emergency-switches';
      const report = {
        protocolVersion: 16,
        blockHeight: 1234,
        blockTimeMs: 1800000000000,
        switches: [
          {
            emergencySwitch: 'stopTransfersToCore',
            id: 0,
            flippedEvonodes: 2,
            totalEvonodes: 4,
            pauseTiersFired: 2,
            pausedUntilMs: 1800021600000,
            offSinceMs: null,
            off: false,
            paused: true,
          },
        ],
      };

      beforeEach(() => {
        mockHealthyPlatform({
          nodeInfoApp: '16',
          abciAppVersion: 16,
          latestAppVersion: '16',
        });
      });

      it('should read where every switch stands from Drive', async () => {
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .resolves({ exitCode: 0, out: `${JSON.stringify(report)}\n` });

        const scope = await getPlatformScope(config);

        expect(scope.emergencySwitches).to.deep.equal(report);
      });

      it('should report the switches as not available when Drive cannot tell, below protocol version 16 or on a Drive without the command', async () => {
        // drive-abci exits non-zero when its gRPC server refuses the query, as it does below
        // protocol version 16, and when it has no such command
        const error = new DockerComposeError({
          exitCode: 1,
          out: '',
          err: 'can\'t request the emergency switches: status: InvalidArgument',
        });
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .rejects(error);

        const scope = await getPlatformScope(config);

        expect(scope.emergencySwitches).to.be.null();
        expect(scope.drive.serviceStatus).to.equal(ServiceStatusEnum.up);
      });

      it('should report the switches as not available when Drive prints no report', async () => {
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .resolves({ exitCode: 0, out: 'not json' });

        const scope = await getPlatformScope(config);

        expect(scope.emergencySwitches).to.be.null();
      });

      it('should read the switches even when Drive did not answer its status check', async () => {
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci status')
          .rejects(new DockerComposeError({ exitCode: 1, out: '', err: '' }));
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .resolves({ exitCode: 0, out: JSON.stringify(report) });

        const scope = await getPlatformScope(config);

        expect(scope.drive.serviceStatus).to.equal(ServiceStatusEnum.error);
        expect(scope.emergencySwitches).to.deep.equal(report);
      });

      it('should read the switches even when Core cannot be reached', async () => {
        mockRpcClient.mnsync.withArgs('status').throws(new Error('Core is down'));
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .resolves({ exitCode: 0, out: JSON.stringify(report) });

        const scope = await getPlatformScope(config);

        expect(scope.coreIsSynced).to.be.null();
        expect(scope.drive.serviceStatus).to.be.null();
        expect(scope.emergencySwitches).to.deep.equal(report);
      });

      it('should report the switches as not available when Docker Compose does not answer in time', async function it() {
        const clock = this.sinon.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
        // A stalled `compose ps` or `compose exec` never settles
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .returns(new Promise(() => {}));

        const scopePromise = getPlatformScope(config);
        await clock.tickAsync(EMERGENCY_SWITCHES_DEADLINE_MS);
        const scope = await scopePromise;

        expect(scope.emergencySwitches).to.be.null();
        expect(scope.drive.serviceStatus).to.equal(ServiceStatusEnum.up);
      });

      it('should report the switches as not available when the Drive container is not running', async () => {
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', emergencySwitchesCommand)
          .rejects(new ServiceIsNotRunningError(config.getName(), 'drive_abci'));

        const scope = await getPlatformScope(config);

        expect(scope.emergencySwitches).to.be.null();
      });
    });

    it('should return platform syncing when it is catching up', async () => {
      mockDetermineDockerStatus.returns(DockerStatusEnum.running);
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.isServiceRunning.returns(true);
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const mockStatus = {
        node_info: {
          protocol_version: {
            p2p: '10',
            block: '14',
            app: '3',
          },
          version: '0',
          network: 'test',
          moniker: 'test',
        },
        application_info: {
          version: '3',
        },
        sync_info: {
          catching_up: true,
          latest_app_version: '3',
          latest_app_hash: 'DEADBEEF',
          latest_block_height: 1337,
          latest_block_hash: 'DEADBEEF',
          latest_block_time: 1337,
        },
      };
      const mockNetInfo = { n_peers: 6, listening: true };

      const mockAbciInfo = {
        response: {
          version: '1.4.1',
          app_version: 4,
          last_block_height: 90,
          last_block_app_hash: 's0CySQxgRg96DrnJ7HCsql+k/Sk4JiT3y0psCaUI3TI=',
        },
      };

      const expectedScope = {
        platformActivation: 'Activated (at height 1337)',
        coreIsSynced: true,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: PortStateEnum.OPEN,
        p2pPortState: PortStateEnum.OPEN,
        tenderdash: {
          httpPortState: PortStateEnum.OPEN,
          p2pPortState: PortStateEnum.OPEN,
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.syncing,
          version: '0',
          protocolVersion: 3,
          desiredProtocolVersion: 4,
          listening: true,
          catchingUp: true,
          latestBlockHash: 'DEADBEEF',
          latestBlockHeight: 1337,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: 1337,
          latestAppHash: 'DEADBEEF',
          peers: 6,
          moniker: 'test',
          network: 'test',
        },
        drive: {
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          version: '1.4.1',
        },
        emergencySwitches: null,
      };

      mockFetch
        .onFirstCall()
        .returns(Promise.resolve({ json: () => Promise.resolve(mockStatus) }))
        .onSecondCall()
        .returns(Promise.resolve({ json: () => Promise.resolve(mockNetInfo) }))
        .onThirdCall()
        .resolves({ json: () => Promise.resolve(mockAbciInfo) });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const scope = await getPlatformScope(config);

      expect(scope).to.deep.equal(expectedScope);
    });

    it('should return empty scope if error during request to core', async () => {
      mockRpcClient.mnsync.withArgs('status').throws(new Error());
      mockDockerCompose.isServiceRunning.returns(true);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_tenderdash')
        .returns(DockerStatusEnum.running);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_abci')
        .returns(DockerStatusEnum.running);

      const expectedScope = {
        platformActivation: null,
        coreIsSynced: null,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: null,
        p2pPortState: null,
        tenderdash: {
          httpPortState: null,
          p2pPortState: null,
          dockerStatus: null,
          serviceStatus: null,
          version: null,
          protocolVersion: null,
          desiredProtocolVersion: null,
          listening: null,
          catchingUp: null,
          latestBlockHash: null,
          latestBlockHeight: null,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: null,
          latestAppHash: null,
          peers: null,
          moniker: null,
          network: null,
        },
        drive: {
          dockerStatus: null,
          serviceStatus: null,
          version: null,
        },
        emergencySwitches: null,
      };

      const scope = await getPlatformScope(config);

      expect(scope).to.deep.equal(expectedScope);
    });

    it('should return empty scope if core is not synced', async () => {
      mockDockerCompose.isServiceRunning.withArgs(config, 'drive_tenderdash').returns(true);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_tenderdash').returns(DockerStatusEnum.running);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_abci').returns(DockerStatusEnum.running);
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: false } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const expectedScope = {
        platformActivation: 'Activated (at height 1337)',
        coreIsSynced: false,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: null,
        p2pPortState: null,
        tenderdash: {
          httpPortState: null,
          p2pPortState: null,
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.wait_for_core,
          version: null,
          protocolVersion: null,
          desiredProtocolVersion: null,
          listening: null,
          catchingUp: null,
          latestBlockHash: null,
          latestBlockHeight: null,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: null,
          latestAppHash: null,
          peers: null,
          moniker: null,
          network: null,
        },
        drive: {
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.wait_for_core,
          version: '1.4.1',
        },
        emergencySwitches: null,
      };

      const scope = await getPlatformScope(config);

      expect(scope).to.deep.equal(expectedScope);
    });

    it('should return drive info if tenderdash is failed', async () => {
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.isServiceRunning
        .withArgs(config, 'drive_tenderdash')
        .returns(true);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_tenderdash')
        .returns(DockerStatusEnum.running);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_abci')
        .returns(DockerStatusEnum.running);
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const expectedScope = {
        platformActivation: 'Activated (at height 1337)',
        coreIsSynced: true,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: PortStateEnum.OPEN,
        p2pPortState: PortStateEnum.OPEN,
        tenderdash: {
          httpPortState: PortStateEnum.OPEN,
          p2pPortState: PortStateEnum.OPEN,
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.error,
          version: null,
          protocolVersion: null,
          desiredProtocolVersion: null,
          listening: null,
          catchingUp: null,
          latestBlockHash: null,
          latestBlockHeight: null,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: null,
          latestAppHash: null,
          peers: null,
          moniker: null,
          network: null,
        },
        drive: {
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          version: '1.4.1',
        },
        emergencySwitches: null,
      };

      const scope = await getPlatformScope(config);

      expect(scope).to.deep.equal(expectedScope);
    });

    it('should still return scope with tenderdash if drive is failed', async () => {
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.isServiceRunning
        .withArgs(config, 'drive_tenderdash')
        .returns(true);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_tenderdash')
        .returns(DockerStatusEnum.running);
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_abci')
        .throws(new ContainerIsNotPresentError('drive_abci'));
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));
      const error = new DockerComposeError({
        exitCode: 1,
      });
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').rejects(error);

      const mockStatus = {
        node_info: {
          protocol_version: {
            p2p: '10',
            block: '14',
            app: '3',
          },
          version: '0',
          network: 'test',
          moniker: 'test',
        },
        application_info: {
          version: '3',
        },
        sync_info: {
          catching_up: false,
          latest_app_version: '3',
          latest_app_hash: 'DEADBEEF',
          latest_block_height: 1,
          latest_block_hash: 'DEADBEEF',
          latest_block_time: 1337,
        },
      };
      const mockNetInfo = { n_peers: 6, listening: true };

      const mockAbciInfo = {
        response: {
          version: '1.4.1',
          app_version: 4,
          last_block_height: 90,
          last_block_app_hash: 's0CySQxgRg96DrnJ7HCsql+k/Sk4JiT3y0psCaUI3TI=',
        },
      };

      mockFetch
        .onFirstCall()
        .returns(Promise.resolve({ json: () => Promise.resolve(mockStatus) }))
        .onSecondCall()
        .returns(Promise.resolve({ json: () => Promise.resolve(mockNetInfo) }))
        .onThirdCall()
        .resolves({ json: () => Promise.resolve(mockAbciInfo) });

      const expectedScope = {
        platformActivation: 'Activated (at height 1337)',
        coreIsSynced: true,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: 'OPEN',
        p2pPortState: 'OPEN',
        tenderdash: {
          httpPortState: 'OPEN',
          p2pPortState: 'OPEN',
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          version: '0',
          protocolVersion: 3,
          desiredProtocolVersion: 4,
          listening: true,
          catchingUp: false,
          latestBlockHash: 'DEADBEEF',
          latestBlockHeight: 1,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: 1337,
          latestAppHash: 'DEADBEEF',
          peers: 6,
          moniker: 'test',
          network: 'test',
        },
        drive: {
          dockerStatus: DockerStatusEnum.not_started,
          serviceStatus: ServiceStatusEnum.stopped,
          version: null,
        },
        emergencySwitches: null,
      };

      const scope = await getPlatformScope(config);

      expect(scope).to.deep.equal(expectedScope);
    });

    describe('platform is disabled', () => {
      let debug;

      beforeEach(() => {
        debug = process.env.DEBUG;
        config.get.withArgs('platform.enable').returns(false);
      });

      afterEach(() => {
        if (debug === undefined) {
          delete process.env.DEBUG;
        } else {
          process.env.DEBUG = debug;
        }
      });

      [undefined, '1'].forEach((value) => {
        it(`should not query Core or Docker ${value ? 'with' : 'without'} DEBUG`, async function it() {
          this.sinon.stub(console, 'error');
          if (value) {
            process.env.DEBUG = value;
          } else {
            delete process.env.DEBUG;
          }

          const scope = await getPlatformScope(config);

          expect(scope.coreIsSynced).to.equal(null);
          expect(scope.drive.serviceStatus).to.equal(null);
          expect(mockRpcClient.mnsync).to.not.have.been.called();
          expect(mockDetermineDockerStatus).to.not.have.been.called();
          expect(mockDockerCompose.isServiceRunning).to.not.have.been.called();
          expect(mockDockerCompose.execCommand).to.not.have.been.called();
        });
      });
    });

    it('should have error service status in case FetchError to tenderdash', async () => {
      mockRpcClient.mnsync.returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockDockerCompose.isServiceRunning
        .withArgs(config, 'drive_tenderdash')
        .returns(true);
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci status').resolves({ exitCode: 0, out: '' });
      mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      mockDetermineDockerStatus.returns(DockerStatusEnum.running);
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));
      mockFetch.returns(Promise.reject(new Error('FetchError')));

      const expectedScope = {
        platformActivation: 'Activated (at height 1337)',
        coreIsSynced: true,
        httpPort,
        httpService,
        p2pPort,
        p2pService,
        rpcService,
        httpPortState: 'OPEN',
        p2pPortState: 'OPEN',
        tenderdash: {
          httpPortState: 'OPEN',
          p2pPortState: 'OPEN',
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.error,
          version: null,
          protocolVersion: null,
          desiredProtocolVersion: null,
          listening: null,
          catchingUp: null,
          latestBlockHash: null,
          latestBlockHeight: null,
          witnessBase: null,
          validatedBase: null,
          latestBlockTime: null,
          latestAppHash: null,
          peers: null,
          moniker: null,
          network: null,
        },
        drive: {
          dockerStatus: DockerStatusEnum.running,
          serviceStatus: ServiceStatusEnum.up,
          version: '1.4.1',
        },
        emergencySwitches: null,
      };

      const scope = await getPlatformScope(config);
      expect(scope).to.deep.equal(expectedScope);
    });

    describe('platform activation', () => {
      /**
       * Read a Core RPC answer recorded from an official Dash Core build on regtest with
       * testactivationheight=mn_rr@1000 and without -deprecatedrpc=softforks, at height 512
       * (before mn_rr) or 1112 (after it). Every call parses the file again, so a test may
       * change the answer it gets.
       *
       * @param {string} coreVersion
       * @param {string} name
       * @returns {{result: Object}}
       */
      function readCoreAnswer(coreVersion, name) {
        const file = path.join(PACKAGE_ROOT_DIR, 'test/fixtures/coreRpc', coreVersion, `${name}.json`);

        return { result: JSON.parse(fs.readFileSync(file, 'utf8')) };
      }

      beforeEach(() => {
        mockDockerCompose.isServiceRunning.withArgs(config, 'drive_tenderdash').returns(false);
        mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_abci')
          .returns(DockerStatusEnum.running);
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci status').resolves({ exitCode: 0, out: '' });
        mockDockerCompose.execCommand.withArgs(config, 'drive_abci', 'drive-abci version').resolves({ exitCode: 0, out: '1.4.1' });
      });

      [
        {
          height: 1112,
          platformActivation: 'Activated (at height 1000)',
          driveServiceStatus: ServiceStatusEnum.up,
        },
        {
          height: 512,
          platformActivation: 'Waiting for activation on height 1000',
          driveServiceStatus: ServiceStatusEnum.wait_for_activation,
        },
      ].forEach(({ height, platformActivation, driveServiceStatus }) => {
        it(`should report platform activation and status at height ${height} on Core v24, which by default no longer reports softforks in getblockchaininfo`, async () => {
          mockRpcClient.mnsync.withArgs('status').returns(readCoreAnswer('24.0.0-rc.3', 'mnsync-status'));
          mockRpcClient.getBlockchainInfo.returns(readCoreAnswer('24.0.0-rc.3', `getblockchaininfo-${height}`));
          mockRpcClient.getDeploymentInfo.returns(readCoreAnswer('24.0.0-rc.3', `getdeploymentinfo-${height}`));

          const scope = await getPlatformScope(config);

          expect(scope.platformActivation).to.equal(platformActivation);
          expect(scope.coreIsSynced).to.be.true();
          expect(scope.tenderdash.serviceStatus).to.equal(ServiceStatusEnum.stopped);
          expect(scope.drive).to.deep.equal({
            dockerStatus: DockerStatusEnum.running,
            serviceStatus: driveServiceStatus,
            version: '1.4.1',
          });
        });
      });

      it('should read platform activation from getblockchaininfo softforks on Core v23 without calling getdeploymentinfo', async () => {
        // Core v23 has no getdeploymentinfo and reports deployments only in getblockchaininfo softforks
        mockRpcClient.mnsync.withArgs('status').returns(readCoreAnswer('23.1.8', 'mnsync-status'));
        mockRpcClient.getBlockchainInfo.returns(readCoreAnswer('23.1.8', 'getblockchaininfo-1112'));

        const scope = await getPlatformScope(config);

        expect(scope.platformActivation).to.equal('Activated (at height 1000)');
        expect(scope.coreIsSynced).to.be.true();
        expect(scope.drive.serviceStatus).to.equal(ServiceStatusEnum.up);
        expect(mockRpcClient.getDeploymentInfo).to.not.have.been.called();
      });

      [
        {
          coreVersion: '23.1.8',
          getDeploymentInfoCalls: 0,
          mockDeployments: () => {
            const blockchainInfo = readCoreAnswer('23.1.8', 'getblockchaininfo-1112');
            delete blockchainInfo.result.softforks.mn_rr;
            mockRpcClient.getBlockchainInfo.returns(blockchainInfo);
          },
        },
        {
          coreVersion: '24.0.0-rc.3',
          getDeploymentInfoCalls: 1,
          mockDeployments: () => {
            const deploymentInfo = readCoreAnswer('24.0.0-rc.3', 'getdeploymentinfo-1112');
            delete deploymentInfo.result.deployments.mn_rr;
            mockRpcClient.getBlockchainInfo.returns(readCoreAnswer('24.0.0-rc.3', 'getblockchaininfo-1112'));
            mockRpcClient.getDeploymentInfo.returns(deploymentInfo);
          },
        },
      ].forEach(({ coreVersion, getDeploymentInfoCalls, mockDeployments }) => {
        it(`should return the empty platform scope instead of failing when Core ${coreVersion} reports no mn_rr deployment`, async () => {
          mockRpcClient.mnsync.withArgs('status').returns(readCoreAnswer(coreVersion, 'mnsync-status'));
          mockDeployments();

          const scope = await getPlatformScope(config);

          expect(scope.platformActivation).to.be.null();
          expect(scope.coreIsSynced).to.be.null();
          expect(scope.tenderdash.serviceStatus).to.be.null();
          expect(scope.drive).to.deep.equal({
            dockerStatus: null,
            serviceStatus: null,
            version: null,
          });
          expect(mockRpcClient.getDeploymentInfo.callCount).to.equal(getDeploymentInfoCalls);
        });
      });
    });

    it('should query drive_abci and skip drive-abci exec commands when embedded consensus is enabled', async () => {
      config.get.withArgs('platform.drive.tenderdash.engine').returns('embedded');
      mockDetermineDockerStatus.withArgs(mockDockerCompose, config, 'drive_abci')
        .returns(DockerStatusEnum.running);
      mockDockerCompose.isServiceRunning.withArgs(config, 'drive_abci').resolves(true);
      mockRpcClient.mnsync.withArgs('status').returns({ result: { IsSynced: true } });
      mockRpcClient.getBlockchainInfo.returns({
        result: {
          softforks: {
            mn_rr: { active: true, height: 1337 },
          },
        },
      });
      mockGetConnectionHost.withArgs(config, 'drive_abci', 'platform.drive.tenderdash.rpc.host')
        .resolves('127.0.0.1');
      mockMNOWatchProvider.returns(Promise.resolve('OPEN'));

      const mockStatus = {
        node_info: {
          protocol_version: { p2p: '10', block: '14', app: '16' },
          version: '2.0.0',
          network: 'dashmate_local_1',
          moniker: 'local_1',
        },
        sync_info: {
          catching_up: false,
          latest_app_version: '16',
          latest_app_hash: 'AABB',
          latest_block_height: '42',
          latest_block_hash: 'CCDD',
          latest_block_time: '2026-01-01T00:00:00Z',
        },
      };
      const mockNetInfo = { n_peers: '2', listening: true };
      const mockAbciInfo = {
        response: {
          version: '5.1.1',
          app_version: 16,
        },
      };

      mockFetch
        .withArgs(`http://127.0.0.1:${rpcPort}/status`)
        .resolves({ json: () => Promise.resolve(mockStatus) });
      mockFetch
        .withArgs(`http://127.0.0.1:${rpcPort}/net_info`)
        .resolves({ json: () => Promise.resolve(mockNetInfo) });
      mockFetch
        .withArgs(`http://127.0.0.1:${rpcPort}/abci_info`)
        .resolves({ json: () => Promise.resolve(mockAbciInfo) });

      const scope = await getPlatformScope(config);

      expect(mockDockerCompose.isServiceRunning).to.have.been.calledWithExactly(config, 'drive_abci');
      expect(mockDockerCompose.isServiceRunning).to.not.have.been.calledWith(config, 'drive_tenderdash');
      expect(mockDockerCompose.execCommand).to.not.have.been.called();
      expect(scope.tenderdash.serviceStatus).to.equal(ServiceStatusEnum.up);
      expect(scope.tenderdash.latestBlockHeight).to.equal('42');
      expect(scope.drive.serviceStatus).to.equal(ServiceStatusEnum.up);
      expect(scope.drive.version).to.equal('5.1.1');
      expect(scope.emergencySwitches).to.be.null();
    });
  });
});
