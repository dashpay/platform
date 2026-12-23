import { PortStateEnum } from '../enums/portState.js';
import DockerComposeError from '../../docker/errors/DockerComposeError.js';
import providers from '../providers.js';
import { DockerStatusEnum } from '../enums/dockerStatus.js';
import { ServiceStatusEnum } from '../enums/serviceStatus.js';
import determineStatus from '../determineStatus.js';
import ContainerIsNotPresentError from '../../docker/errors/ContainerIsNotPresentError.js';
import ServiceIsNotRunningError from '../../docker/errors/ServiceIsNotRunningError.js';
import isEmbeddedConsensus from '../../config/isEmbeddedConsensus.js';
import { parseEmergencySwitchReport } from '../emergencySwitches.js';

/**
 * How long the status waits for the emergency switches. Drive bounds its own read at 5 s, but
 * the Docker Compose calls around it (`compose ps`, `compose exec`) have no deadline of their
 * own, and a stalled one must not keep the status from printing.
 */
export const EMERGENCY_SWITCHES_DEADLINE_MS = 10000;

function parsePositiveInteger(value) {
  // Tenderdash serializes 64-bit integers as decimal strings. Accept only
  // plain integers that JavaScript can represent without losing precision.
  if (typeof value !== 'string' && typeof value !== 'number') {
    return null;
  }

  if (!/^\d+$/.test(String(value).trim())) {
    return null;
  }

  const parsed = Number(value);

  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null;
}

/**
 * @returns {getPlatformScopeFactory}
 * @param {DockerCompose} dockerCompose
 * @param {createRpcClient} createRpcClient
 * @param {getConnectionHost} getConnectionHost
 */
export default function getPlatformScopeFactory(
  dockerCompose,
  createRpcClient,
  getConnectionHost,
) {
  async function getCoreInfo(config) {
    const rpcClient = createRpcClient({
      port: config.get('core.rpc.port'),
      user: 'dashmate',
      pass: config.get('core.rpc.users.dashmate.password'),
      host: await getConnectionHost(config, 'core', 'core.rpc.host'),
    });

    const [mnSync, blockchainInfo] = await Promise.all([
      rpcClient.mnsync('status'),
      rpcClient.getBlockchainInfo(),
    ]);

    // Core v24 omits softforks from getblockchaininfo unless started with
    // -deprecatedrpc=softforks and reports them in getdeploymentinfo. Core v23 has no
    // getdeploymentinfo, so softforks is read first.
    const deployments = blockchainInfo.result.softforks
      ?? (await rpcClient.getDeploymentInfo()).result?.deployments;

    const mnRR = deployments?.mn_rr;

    // getPlatformScope reads the mn_rr deployment outside its try, so a missing or malformed
    // deployment has to fail here, where it is handled as unavailable Core info.
    if (typeof mnRR?.active !== 'boolean' || !Number.isInteger(mnRR.height)) {
      throw new Error(`Core did not report a valid mn_rr deployment: ${JSON.stringify(mnRR)}`);
    }

    const {
      result: {
        IsSynced: isSynced,
      },
    } = mnSync;

    return { isSynced, mnRRSoftFork: mnRR };
  }

  async function getTenderdashInfo(config, isCoreSynced, mnRRSoftFork) {
    const info = {
      p2pPortState: null,
      httpPortState: null,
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
    };
    const consensusService = isEmbeddedConsensus(config) ? 'drive_abci' : 'drive_tenderdash';

    try {
      if (!(await dockerCompose.isServiceRunning(config, consensusService))) {
        info.dockerStatus = DockerStatusEnum.not_started;
        info.serviceStatus = ServiceStatusEnum.stopped;

        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.error('Platform (tenderdash) is not running');
        }

        return info;
      }

      const dockerStatus = await determineStatus.docker(dockerCompose, config, consensusService);
      const serviceStatus = determineStatus.platform(dockerStatus, isCoreSynced, mnRRSoftFork);

      info.dockerStatus = dockerStatus;
      info.serviceStatus = serviceStatus;
    } catch (e) {
      // eslint-disable-next-line no-console
      console.error('Could not query docker for container status', e);

      return info;
    }

    // Collecting platform data fails if Tenderdash is waiting for core to sync
    if (info.serviceStatus === ServiceStatusEnum.up) {
      const portStatusResult = await Promise.allSettled([
        providers.mnowatch.checkPortStatus(config.get('platform.gateway.listeners.dapiAndDrive.port'), config.get('externalIp'))
          .catch(() => PortStateEnum.ERROR),
        providers.mnowatch.checkPortStatus(config.get('platform.drive.tenderdash.p2p.port'), config.get('externalIp'))
          .catch(() => PortStateEnum.ERROR),
      ]);
      const [httpPortState, p2pPortState] = portStatusResult.map((result) => (result.status === 'fulfilled' ? result.value : null));

      info.httpPortState = httpPortState;
      info.p2pPortState = p2pPortState;

      try {
        const tenderdashHost = await getConnectionHost(
          config,
          consensusService,
          'platform.drive.tenderdash.rpc.host',
        );

        const port = config.get('platform.drive.tenderdash.rpc.port');

        const [
          tenderdashStatusResponse,
          tenderdashNetInfoResponse,
          tenderdashAbciInfoResponse,
        ] = await Promise.all([
          fetch(`http://${tenderdashHost}:${port}/status`),
          fetch(`http://${tenderdashHost}:${port}/net_info`),
          fetch(`http://${tenderdashHost}:${port}/abci_info`),
        ]);

        const [tenderdashStatus, tenderdashNetInfo, tenderdashAbciInfo] = await Promise.all([
          tenderdashStatusResponse.json(),
          tenderdashNetInfoResponse.json(),
          tenderdashAbciInfoResponse.json(),
        ]);

        const { version, network, moniker } = tenderdashStatus.node_info;

        const catchingUp = tenderdashStatus.sync_info.catching_up;
        const latestBlockHeight = tenderdashStatus.sync_info.latest_block_height;
        const latestBlockTime = tenderdashStatus.sync_info.latest_block_time;
        const latestBlockHash = tenderdashStatus.sync_info.latest_block_hash;
        const latestAppHash = tenderdashStatus.sync_info.latest_app_hash;

        const platformPeers = parseInt(tenderdashNetInfo.n_peers, 10);
        const { listening } = tenderdashNetInfo;

        if (catchingUp) {
          info.serviceStatus = ServiceStatusEnum.syncing;
        }

        info.version = version;
        // Tenderdash GET RPC responses are unwrapped (writeHTTPResponse sends
        // the bare result). node_info.protocol_version.app is snapshotted at
        // process start, so it is a fallback for older nodes and before block one.
        const activeProtocolVersion = parsePositiveInteger(
          tenderdashStatus.sync_info.latest_app_version,
        );
        const nodeInfoProtocolVersion = parsePositiveInteger(
          tenderdashStatus.node_info.protocol_version?.app,
        );

        info.protocolVersion = activeProtocolVersion ?? nodeInfoProtocolVersion;
        // abci_info app_version reflects the installed software's desired/supported version.
        info.desiredProtocolVersion = tenderdashAbciInfo.response.app_version;
        info.listening = listening;
        info.latestBlockHeight = latestBlockHeight;
        info.witnessBase = parsePositiveInteger(tenderdashStatus.sync_info.witness_base);
        info.validatedBase = parsePositiveInteger(tenderdashStatus.sync_info.validated_base);
        info.latestBlockTime = latestBlockTime;
        info.latestBlockHash = latestBlockHash;
        info.latestAppHash = latestAppHash;
        info.catchingUp = catchingUp;
        info.peers = platformPeers;
        info.moniker = moniker;
        info.network = network;
      } catch (e) {
        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.error('Could not retrieve status from tenderdash RPC', e);
        }

        info.serviceStatus = ServiceStatusEnum.error;
      }
    }

    return info;
  }

  const getDriveInfo = async (config, isCoreSynced, mnRRSoftFork) => {
    const info = {
      dockerStatus: null,
      serviceStatus: null,
      version: null,
    };

    try {
      info.dockerStatus = await determineStatus.docker(dockerCompose, config, 'drive_abci');
    } catch (e) {
      if (e instanceof ContainerIsNotPresentError) {
        info.dockerStatus = DockerStatusEnum.not_started;
      } else {
        throw e;
      }
    }

    info.serviceStatus = determineStatus.platform(info.dockerStatus, isCoreSynced, mnRRSoftFork);

    if (isEmbeddedConsensus(config)) {
      if (info.serviceStatus === ServiceStatusEnum.up) {
        try {
          const rpcHost = await getConnectionHost(
            config,
            'drive_abci',
            'platform.drive.tenderdash.rpc.host',
          );
          const rpcPort = config.get('platform.drive.tenderdash.rpc.port');
          const abciInfoResponse = await fetch(`http://${rpcHost}:${rpcPort}/abci_info`);
          if (abciInfoResponse.ok === false) {
            throw new Error(`Unexpected /abci_info HTTP status: ${abciInfoResponse.status}`);
          }
          const abciInfo = await abciInfoResponse.json();

          if (!abciInfo?.response) {
            throw new Error('Unexpected /abci_info response payload');
          }

          info.version = abciInfo.response.version ?? null;
        } catch {
          info.serviceStatus = ServiceStatusEnum.error;
        }
      }

      return info;
    }

    // Get Drive status to make sure it's responding
    if (info.serviceStatus === ServiceStatusEnum.up) {
      try {
        await dockerCompose.execCommand(
          config,
          'drive_abci',
          'drive-abci status',
        );
      } catch (e) {
        if (e instanceof DockerComposeError
          && e.dockerComposeExecutionResult
          && e.dockerComposeExecutionResult.exitCode !== 0) {
          info.serviceStatus = ServiceStatusEnum.error;
        } else {
          throw e;
        }
      }
    }

    try {
      const driveVersionResult = await dockerCompose.execCommand(
        config,
        'drive_abci',
        'drive-abci version',
      );

      info.version = driveVersionResult.out.trim();
    } catch (e) {
      // Throw an error if it's not a Drive issue
      if (!(e instanceof DockerComposeError
        && e.dockerComposeExecutionResult
        && e.dockerComposeExecutionResult.exitCode !== 0)
          && !(e instanceof ServiceIsNotRunningError)) {
        throw e;
      }
    }

    return info;
  };

  /**
   * Where every emergency switch stands, read by Drive from its own gRPC server
   *
   * @param {Config} config
   * @returns {Promise<EmergencySwitchReport|null>} null when Drive could not tell: it is down
   *   or not answering, its version has no such command, or the network is below protocol
   *   version 16. Never rejects.
   */
  async function getEmergencySwitches(config) {
    if (isEmbeddedConsensus(config)) {
      return null;
    }

    // An async function, so a synchronous throw also lands in the catch below
    const read = (async () => {
      const result = await dockerCompose.execCommand(
        config,
        'drive_abci',
        'drive-abci emergency-switches',
      );

      return parseEmergencySwitchReport(result?.out);
    })();

    let deadline;
    const giveUp = new Promise((resolve) => {
      deadline = setTimeout(() => {
        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.error(`Drive did not report the emergency switches within ${EMERGENCY_SWITCHES_DEADLINE_MS} ms`);
        }

        resolve(null);
      }, EMERGENCY_SWITCHES_DEADLINE_MS);
    });

    try {
      return await Promise.race([read, giveUp]);
    } catch (e) {
      // A status command does not fail because one of its parts is not available
      if (process.env.DEBUG) {
        // eslint-disable-next-line no-console
        console.error('Could not read the emergency switches from Drive', e);
      }

      return null;
    } finally {
      clearTimeout(deadline);
    }
  }

  /**
   * Get platform status scope
   *
   * @typedef {Promise} getPlatformScope
   * @param {Config} config
   * @returns {Promise<Object>}
   */
  async function getPlatformScope(config) {
    const httpPort = config.get('platform.gateway.listeners.dapiAndDrive.port');
    const httpService = config.get('externalIp') ? `${config.get('externalIp')}:${httpPort}` : null;
    const p2pPort = config.get('platform.drive.tenderdash.p2p.port');
    const p2pService = config.get('externalIp') ? `${config.get('externalIp')}:${p2pPort}` : null;
    const rpcHost = config.get('platform.drive.tenderdash.rpc.host');
    const rpcPort = config.get('platform.drive.tenderdash.rpc.port');
    const rpcService = `${rpcHost}:${rpcPort}`;

    // Drive answers from its own state without Core, so the switches are read even while Core
    // is down or syncing, alongside everything else. Drive bounds the read in time.
    const emergencySwitchesPromise = config.get('platform.enable')
      ? getEmergencySwitches(config)
      : Promise.resolve(null);

    const scope = {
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

    if (!config.get('platform.enable')) {
      if (process.env.DEBUG) {
        // eslint-disable-next-line no-console
        console.error('Platform is not supported for this node type and network');

        return scope;
      }
    }

    let coreInfo;

    try {
      coreInfo = await getCoreInfo(config);

      scope.coreIsSynced = coreInfo.isSynced;

      if (!coreInfo.isSynced) {
        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.error('Platform status is not available until masternode state is \'READY\'');
        }
      }
    } catch (e) {
      if (process.env.DEBUG) {
        // eslint-disable-next-line no-console
        console.error('Could not get sync status and platform activation from Core', e);
      }
    }

    if (coreInfo) {
      const { mnRRSoftFork } = coreInfo;

      if (mnRRSoftFork.active) {
        scope.platformActivation = `Activated (at height ${mnRRSoftFork.height})`;
      } else {
        scope.platformActivation = `Waiting for activation on height ${mnRRSoftFork.height}`;
      }

      const [tenderdash, drive] = await Promise.all([
        getTenderdashInfo(config, scope.coreIsSynced, coreInfo.mnRRSoftFork),
        getDriveInfo(config, scope.coreIsSynced, coreInfo.mnRRSoftFork),
      ]);

      if (tenderdash) {
        scope.tenderdash = tenderdash;

        scope.httpPortState = tenderdash.httpPortState;
        scope.p2pPortState = tenderdash.p2pPortState;
      }

      if (drive) {
        scope.drive = drive;
      }
    }

    scope.emergencySwitches = await emergencySwitchesPromise;

    return scope;
  }

  return getPlatformScope;
}
