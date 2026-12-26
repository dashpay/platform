import fs from 'fs';
import { Listr } from 'listr2';
import path from 'path';
import { Observable } from 'rxjs';
import { NETWORK_LOCAL } from '../../constants.js';
import assertEmbeddedConsensusAllowed from '../../config/assertEmbeddedConsensusAllowed.js';
import { assertTrustedConfiguredLogs } from '../../update/rootApplyHome.js';
import isServiceBuildRequired from '../../util/isServiceBuildRequired.js';

/**
 *
 * @param {DockerCompose} dockerCompose
 * @param {waitForCorePeersConnected} waitForCorePeersConnected
 * @param {waitForMasternodesSync} waitForMasternodesSync
 * @param {createRpcClient} createRpcClient
 * @param {buildServicesTask} buildServicesTask
 * @param {getConnectionHost} getConnectionHost
 * @param {ensureFileMountExists} ensureFileMountExists
 * @param {HomeDir} homeDir
 * @param {getConfigProfiles} getConfigProfiles
 * @param {syncConsensusEngineDataTask} [syncConsensusEngineDataTask]
 * @return {startNodeTask}
 */
export default function startNodeTaskFactory(
  dockerCompose,
  waitForCorePeersConnected,
  waitForMasternodesSync,
  createRpcClient,
  buildServicesTask,
  getConnectionHost,
  ensureFileMountExists,
  homeDir,
  getConfigProfiles,
  syncConsensusEngineDataTask = undefined,
) {
  function selectPlatformProfiles(config, options) {
    return getConfigProfiles(config, options)
      .filter((profile) => profile.startsWith('platform'));
  }

  /**
   * @typedef {startNodeTask}
   * @param {Config} config
   * @return {Object}
   */
  function startNodeTask(config, { noFollow = false } = {}) {
    if (noFollow) {
      assertTrustedConfiguredLogs(homeDir.getPath(), config.getOptions());
    }
    const prepareLogFile = (file) => ensureFileMountExists(file, 0o666, ...(noFollow ? [{ noFollow }] : []));

    const isMinerEnabled = config.get('core.miner.enable');

    if (isMinerEnabled === true && config.get('network') !== NETWORK_LOCAL) {
      throw new Error(`'core.miner.enable' option only works with local network. Your network is ${config.get('network')}.`);
    }

    assertEmbeddedConsensusAllowed(config);

    const coreLogFilePath = config.get('core.log.filePath');
    if (coreLogFilePath !== null) {
      prepareLogFile(coreLogFilePath);
    }

    // Check Drive log files are created
    if (config.get('platform.enable')) {
      // Ensure log files for Drive are created
      const loggers = config.get('platform.drive.abci.logs');
      Object.values(loggers)
        .filter((logger) => logger.destination !== 'stdout' && logger.destination !== 'stderr')
        .forEach((logger) => {
          prepareLogFile(logger.destination);
        });

      // Ensure access log files for Gateway are created
      config.get('platform.gateway.log.accessLogs')
        .filter((log) => log.type === 'file')
        .forEach((log) => {
          prepareLogFile(log.path);
        });

      // Ensure tenderdash log file is created
      const tenderdashLogFilePath = config.get('platform.drive.tenderdash.log.path');
      if (tenderdashLogFilePath !== null) {
        prepareLogFile(tenderdashLogFilePath);
      }

      const configuredAccessLogPath = config.get('platform.dapi.rsDapi.logs.accessLogPath');
      const hasConfiguredAccessLogPath = typeof configuredAccessLogPath === 'string'
        && configuredAccessLogPath.trim() !== '';

      if (hasConfiguredAccessLogPath) {
        const hostAccessLogPath = path.isAbsolute(configuredAccessLogPath)
          ? configuredAccessLogPath
          : path.resolve(homeDir.getPath(), configuredAccessLogPath);

        prepareLogFile(hostAccessLogPath);
      }

      // The gateway TLS private key must not be readable by other users on the host.
      // Keys obtained before this was enforced keep their original permissions until
      // they are replaced, so they are restricted here on every start. This covers
      // POSIX hosts: Windows keeps file access in ACLs, which chmod does not change
      const privateKeyFilePath = homeDir.joinPath(
        config.getName(),
        'platform',
        'gateway',
        'ssl',
        'private.key',
      );

      if (fs.existsSync(privateKeyFilePath)) {
        try {
          // Only the group and world bits are dropped, so an owner that
          // hardened the key further keeps what it chose
          // eslint-disable-next-line no-bitwise
          fs.chmodSync(privateKeyFilePath, fs.statSync(privateKeyFilePath).mode & 0o700);
        } catch (e) {
          // Failing to restrict the key must not prevent the node from starting
          // eslint-disable-next-line no-console
          console.warn(`Can't restrict access to ${privateKeyFilePath}: ${e.message}`);
        }
      }
    }

    return new Listr([
      {
        title: 'Check node is not started',
        enabled: (ctx) => !ctx.isForce,
        task: async (ctx) => {
          const profiles = ctx.platformOnly ? selectPlatformProfiles(config) : [];

          if (await dockerCompose.isNodeRunning(config, { profiles })) {
            throw new Error('Running services detected. Please ensure all services are stopped for this config before starting');
          }
        },
      },
      {
        title: 'Check core is started',
        enabled: (ctx) => ctx.platformOnly === true,
        task: async () => {
          if (!await dockerCompose.isServiceRunning(config, 'core')) {
            throw new Error('Platform services depend on Core and can\'t be started without it. Please run "dashmate start" without "--platform" flag');
          }
        },
      },
      {
        enabled: (ctx) => !ctx.skipBuildServices
          && isServiceBuildRequired(config),
        task: () => buildServicesTask(config),
      },
      {
        enabled: () => Boolean(syncConsensusEngineDataTask)
          && syncConsensusEngineDataTask.isSyncNeeded(config),
        task: () => syncConsensusEngineDataTask(config),
      },
      {
        title: 'Remove legacy DAPI stack',
        enabled: () => config.get('platform.enable'),
        task: async () => {
          const legacyServiceNames = ['dapi_api', 'dapi_core_streams'];

          for (const serviceName of legacyServiceNames) {
            try {
              await dockerCompose.rm(config, {
                serviceNames: [serviceName],
                force: true,
              });
            } catch (e) {
              if (!/No such service/i.test(e.message)) {
                throw e;
              }
            }
          }
        },
      },
      {
        title: 'Start services',
        task: async (ctx) => {
          const isMasternode = config.get('core.masternode.enable');
          if (isMasternode) {
            // Check operatorPrivateKey is set
            config.get('core.masternode.operator.privateKey', true);
          }

          const profiles = ctx.platformOnly ? selectPlatformProfiles(config) : [];

          const pins = ctx.imagePins?.get(config.getName());
          await dockerCompose.up(config, { profiles, ...(pins && { pins }) });
        },
      },
      {
        title: 'Force nodes to sync',
        enabled: () => config.get('network') === NETWORK_LOCAL,
        task: async () => {
          const rpcClient = createRpcClient({
            port: config.get('core.rpc.port'),
            user: 'dashmate',
            pass: config.get('core.rpc.users.dashmate.password'),
            host: await getConnectionHost(config, 'core', 'core.rpc.host'),
          });

          return new Observable(async (observer) => {
            await waitForMasternodesSync(
              rpcClient,
              (verificationProgress) => {
                observer.next(`${(verificationProgress * 100).toFixed(2)}% complete`);
              },
            );

            observer.complete();

            return this;
          });
        },
      },
    ]);
  }

  return startNodeTask;
}
