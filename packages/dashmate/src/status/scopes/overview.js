import { inactiveReason } from '../../update/autoUpdateScheduler.js';
import { configChainId, validObservation } from '../../update/probeLockIn.js';
import { NETWORK_LOCAL } from '../../constants.js';
import { parseVersion } from '../../util/remoteInput.js';
import { PACKAGE_STATE } from '../../update/upgradePackage.js';
import { AUTO_UPDATE_STATE, getRecoveryMessage, INTERRUPTED_RESTART, readState } from '../../update/autoUpdateState.js';

export function getAutoUpdateStatus(config, homeDir) {
  const status = {
    isDefault: config.getStored ? config.getStored('dashmate.autoUpdate.mode') === null : !config.get('dashmate.autoUpdate.mode'),
    inactive: null,
    lockIn: null,
    mode: 'off',
    lastTickAt: null,
    outcome: null,
    newerOutsidePolicy: null,
    packageOutcome: null,
  };
  const local = config.get('network') === NETWORK_LOCAL;
  if (!local) { status.mode = config.get('dashmate.autoUpdate.mode') ?? 'off'; }
  let state = {};
  try {
    if (homeDir) {
      state = readState(homeDir.joinPath(AUTO_UPDATE_STATE));
    }
  } catch {
    return { ...status, outcome: 'unreadable' };
  }
  const name = config.getName?.();
  const configStatus = Object.hasOwn(state.configs ?? {}, name) ? state.configs[name] : null;
  if (local && configStatus?.outcome !== INTERRUPTED_RESTART) { return status; }
  const observation = state.lockIn?.[name];
  if (validObservation(observation) && observation.network === config.get('network')
    && observation.chainId === configChainId(config)) {
    status.lockIn = observation;
  }
  const packageState = state.package?.packageState;
  const interrupted = configStatus?.outcome === INTERRUPTED_RESTART;
  const deferred = state.deferredBeforeConfigChecks === true && state.outcome === 'deferred';
  return {
    ...status,
    ...(configStatus?.reason && { reason: configStatus.reason }),
    ...(configStatus?.chainNextEpoch && { chainNextEpoch: configStatus.chainNextEpoch }),
    ...(state.package?.version && { version: state.package.version }),
    ...(state.package?.blocker && { blocker: state.package.blocker }),
    ...(state.package?.approved !== undefined && { approved: state.package.approved }),
    ...(state.installedVersion && { installedVersion: state.installedVersion }),
    ...(state.package?.outcome === 'failed' && Object.values(PACKAGE_STATE).includes(packageState)
      ? { packageState } : {}),
    lastTickAt: typeof state.lastTickAt === 'string' ? state.lastTickAt : null,
    outcome: deferred && !interrupted ? 'deferred' : (configStatus?.outcome ?? null),
    ...(deferred && typeof state.message === 'string' ? { message: state.message } : {}),
    ...(interrupted
      ? { recoveryMessage: getRecoveryMessage(name, {
        stopped: configStatus.stopped === true,
        coreRunning: configStatus.coreRunning,
        masternode: config.get('core.masternode.enable') === true,
      }) } : {}),
    packageOutcome: state.package?.outcome ?? null,
    newerOutsidePolicy: parseVersion(state.newerOutsidePolicy),
  };
}

/**
 * @returns {getOverviewScopeFactory}
 * @param getCoreScope {getCoreScope}
 * @param getMasternodeScope {getMasternodeScope}
 * @param getPlatformScope {getPlatformScope}
 * @param homeDir {HomeDir}
 * @param dockerCompose {DockerCompose}
 */
export default function getOverviewScopeFactory(
  getCoreScope,
  getMasternodeScope,
  getPlatformScope,
  homeDir,
  dockerCompose,
) {
  /**
   * Get overview status scope
   *
   * @typedef {Promise} getOverviewScope
   * @param {Config} config
   * @returns {Promise<Object>}
   */
  async function getOverviewScope(config) {
    const masternodeEnabled = config.get('core.masternode.enable');

    const {
      serviceStatus, dockerStatus, verificationProgress,
      blockHeight, sizeOnDisk, version, network,
    } = await getCoreScope(config);

    const core = {
      network,
      version,
      dockerStatus,
      serviceStatus,
      verificationProgress,
      blockHeight,
      sizeOnDisk,
    };

    const masternode = {
      enabled: masternodeEnabled,
      proTxHash: null,
      nodeState: null,
      state: null,
    };

    const platform = {
      enabled: config.get('platform.enable'),
      tenderdash: null,
      emergencySwitches: null,
    };

    if (masternodeEnabled) {
      const {
        state, proTxHash, nodeState,
      } = await getMasternodeScope(config);

      masternode.state = state;
      masternode.proTxHash = proTxHash;
      masternode.nodeState = nodeState;
    }

    if (config.get('platform.enable')) {
      const { drive, tenderdash, emergencySwitches } = await getPlatformScope(config);

      platform.drive = drive;
      platform.tenderdash = tenderdash;
      platform.emergencySwitches = emergencySwitches ?? null;
    }

    const autoUpdate = getAutoUpdateStatus(config, homeDir);
    if (autoUpdate.mode !== 'off') { autoUpdate.inactive = await inactiveReason(config, homeDir); }
    if (autoUpdate.outcome === INTERRUPTED_RESTART && dockerCompose) {
      try {
        const containers = await dockerCompose.getContainersList(config, { signal: AbortSignal.timeout(5000) });
        const running = containers.filter(({ State, Labels }) => State === 'running'
          && Labels?.['com.docker.compose.oneoff']?.toLowerCase() !== 'true');
        autoUpdate.recoveryMessage = getRecoveryMessage(config.getName(), {
          stopped: running.length === 0,
          coreRunning: running.some(({ Service }) => Service === 'core'),
          masternode: masternodeEnabled,
        });
      } catch {
        // Keep the previous observation if the daemon cannot answer.
      }
    }

    return {
      network,
      core,
      platform,
      masternode,
      autoUpdate,
    };
  }

  return getOverviewScope;
}
