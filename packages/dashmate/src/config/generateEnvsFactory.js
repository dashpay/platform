import os from 'os';
import path from 'path';
import { imageEnvs, serviceKey } from '../update/images/services.js';
import {
  DASHMATE_HELPER_DOCKER_IMAGE,
  EMBEDDED_CONSENSUS_DOCKER_BUILD_TARGET,
  NETWORK_LOCAL,
} from '../constants.js';
import convertObjectToEnvs from './convertObjectToEnvs.js';
import isEmbeddedConsensus, { getEmbeddedConsensusImage } from './isEmbeddedConsensus.js';

/**
 * Maps dashmate network name to Dash Core network name.
 * @param {string} network - dashmate network (local, devnet, testnet, mainnet)
 * @returns {string} Dash Core network name (regtest, devnet, testnet, mainnet)
 */
function getDashCoreNetwork(network) {
  if (network === NETWORK_LOCAL) {
    return 'regtest';
  }
  return network;
}

export function getComposeProjectName(projectId, name) {
  return `dashmate${projectId ? `_${projectId}` : ''}_${name}`;
}

/**
 * @param {ConfigFile} configFile
 * @param {HomeDir} homeDir
 * @param {getConfigProfiles} getConfigProfiles
 * @return {generateEnvs}
 */
export default function generateEnvsFactory(configFile, homeDir, getConfigProfiles) {
  /**
   * @typedef {function} generateEnvs
   * @param {Config} config
   * @returns {{
   * COMPOSE_DOCKER_CLI_BUILD: number,
   * CONFIG_NAME: string,
   * DOCKER_BUILDKIT: number,
   * COMPOSE_PROJECT_NAME: string,
   * COMPOSE_FILE: string,
   * COMPOSE_PATH_SEPARATOR: string,
   * }}
   */
  function generateEnvs(config, pins = {}) {
    const dynamicComposePath = homeDir.joinPath(
      config.getName(),
      'dynamic-compose.yml',
    );

    const isEmbedded = isEmbeddedConsensus(config);

    const dockerComposeFiles = ['docker-compose.yml'];

    if (isEmbedded && config.get('platform.enable')) {
      dockerComposeFiles.push('docker-compose.embedded_consensus.yml');
    }

    // After the engine's file, as it can have another command for the engine
    dockerComposeFiles.push(dynamicComposePath);

    const profiles = getConfigProfiles(config);

    if (config.get('dashmate.helper.docker.build.enabled')) {
      dockerComposeFiles.push('docker-compose.build.dashmate_helper.yml');
    }

    if (config.get('platform.enable')) {
      if (config.get('platform.drive.abci.docker.build.enabled')) {
        dockerComposeFiles.push(
          isEmbedded
            ? 'docker-compose.build.drive_embedded.yml'
            : 'docker-compose.build.drive_abci.yml',
        );
      }

      if (config.get('platform.dapi.rsDapi.docker.build.enabled')) {
        dockerComposeFiles.push('docker-compose.build.rs-dapi.yml');
      }
    }

    if (config.get('core.tor.enabled')) {
      dockerComposeFiles.push('docker-compose.tor.yml');
    }

    if (config.get('core.insight.enabled')) {
      let insightComposeFile = 'docker-compose.insight_api.yml';
      if (config.get('core.insight.ui.enabled')) {
        insightComposeFile = 'docker-compose.insight_ui.yml';
      }
      dockerComposeFiles.push(insightComposeFile);
    }

    if (config.get('platform.gateway.rateLimiter.enabled')) {
      dockerComposeFiles.push('docker-compose.rate_limiter.yml');

      if (config.get('platform.gateway.rateLimiter.metrics.enabled')) {
        dockerComposeFiles.push('docker-compose.rate_limiter.metrics.yml');
      }
    }

    const { uid, gid } = os.userInfo();

    let driveAbciMetricsUrl = '';
    if (config.get('platform.drive.abci.metrics.enabled')) {
      // IP and port inside container
      driveAbciMetricsUrl = 'http://0.0.0.0:29090';
    }

    const envs = {
      DASHMATE_HOME_DIR: homeDir.getPath(),
      LOCAL_UID: uid,
      LOCAL_GID: gid,
      COMPOSE_PROJECT_NAME: getComposeProjectName(configFile.getProjectId(), config.getName()),
      CONFIG_NAME: config.getName(),
      COMPOSE_FILE: dockerComposeFiles.join(':'),
      COMPOSE_PROFILES: profiles.join(','),
      COMPOSE_PATH_SEPARATOR: ':',
      DOCKER_BUILDKIT: 1,
      COMPOSE_DOCKER_CLI_BUILD: 1,
      DASHMATE_HELPER_DOCKER_IMAGE,
      PLATFORM_GATEWAY_RATE_LIMITER_REDIS_DOCKER_IMAGE: 'redis:alpine',
      PLATFORM_GATEWAY_RATE_LIMITER_METRICS_DISABLED: !config.get('platform.gateway.rateLimiter.metrics.enabled'),
      PLATFORM_DRIVE_ABCI_METRICS_URL: driveAbciMetricsUrl,
      DASH_CORE_NETWORK: getDashCoreNetwork(config.get('network')),
      ...convertObjectToEnvs(config.getOptions()),
    };

    for (const [service, pin] of Object.entries(pins)) {
      envs[imageEnvs[serviceKey(service, config)]] = pin.displayRef;
    }

    // NOTE: per-image docker `build.args` (`…docker.build.buildArgs`) are NOT
    // forwarded as env vars here. They are rendered directly into the per-config
    // `dynamic-compose.yml` as `build.args` entries (see
    // `templates/dynamic-compose.yml.dot`), which is the single source of truth.

    const configuredAccessLogPath = config.get('platform.dapi.rsDapi.logs.accessLogPath');
    const hasConfiguredPath = typeof configuredAccessLogPath === 'string'
      && configuredAccessLogPath.trim() !== '';

    const containerAccessLogDir = '/var/log/rs-dapi';
    let containerAccessLogPath = path.posix.join(containerAccessLogDir, 'access.log');
    let accessLogVolumeType = 'volume';
    let accessLogVolumeSource = 'rs-dapi-access-logs';

    envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_HOST_PATH = '';
    envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_HOST_DIR = '';

    if (hasConfiguredPath) {
      const homeDirPath = homeDir.getPath();

      const hostAccessLogPath = path.isAbsolute(configuredAccessLogPath)
        ? configuredAccessLogPath
        : path.resolve(homeDirPath, configuredAccessLogPath);

      const hostAccessLogDir = path.dirname(hostAccessLogPath);
      const hostAccessLogFile = path.basename(hostAccessLogPath);

      containerAccessLogPath = path.posix.join(containerAccessLogDir, hostAccessLogFile);
      accessLogVolumeType = 'bind';
      accessLogVolumeSource = hostAccessLogDir;

      envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_HOST_PATH = hostAccessLogPath;
      envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_HOST_DIR = hostAccessLogDir;
    }

    envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_CONTAINER_DIR = containerAccessLogDir;
    envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_CONTAINER_PATH = containerAccessLogPath;
    envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_VOLUME_TYPE = accessLogVolumeType;
    envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_VOLUME_SOURCE = accessLogVolumeSource;

    if (hasConfiguredPath) {
      envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_PATH = containerAccessLogPath;
    } else {
      envs.PLATFORM_DAPI_RS_DAPI_LOGS_ACCESS_LOG_PATH = '';
    }

    if (
      config.has('platform.dapi.rsDapi.metrics.enabled')
      && !config.get('platform.dapi.rsDapi.metrics.enabled')
    ) {
      envs.PLATFORM_DAPI_RS_DAPI_METRICS_PORT = '0';
    }

    if (isEmbedded) {
      envs.PLATFORM_DRIVE_TENDERDASH_COMPOSE_PROFILE = 'platform-tenderdash';
      envs.PLATFORM_DAPI_RS_DAPI_DEPENDS_ON = 'drive_abci';
      if (!pins.drive_abci) {
        envs.PLATFORM_DRIVE_ABCI_DOCKER_IMAGE = getEmbeddedConsensusImage(config);
      }

      const configuredTarget = config.get('platform.drive.abci.docker.build.target');
      envs.PLATFORM_DRIVE_EMBEDDED_DOCKER_BUILD_TARGET = !configuredTarget || configuredTarget === 'drive-abci'
        ? EMBEDDED_CONSENSUS_DOCKER_BUILD_TARGET
        : configuredTarget;
    }

    return envs;
  }

  return generateEnvs;
}
