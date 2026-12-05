import { NETWORK_LOCAL } from '../../constants.js';
import { parseVersion } from '../../util/remoteInput.js';
import { PACKAGE_STATE } from '../../update/upgradePackage.js';
import { AUTO_UPDATE_STATE, readState } from '../../update/autoUpdateState.js';

export function getAutoUpdateStatus(config, homeDir) {
  const status = {
    mode: 'off', lastTickAt: null, outcome: null, newerOutsidePolicy: null, packageOutcome: null,
  };
  if (config.get('network') === NETWORK_LOCAL) {
    return status;
  }

  status.mode = config.get('dashmate.autoUpdate.mode') ?? 'off';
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
  const packageState = state.package?.packageState;
  return {
    ...status,
    ...(state.package?.outcome === 'failed' && Object.values(PACKAGE_STATE).includes(packageState)
      ? { packageState } : {}),
    lastTickAt: typeof state.lastTickAt === 'string' ? state.lastTickAt : null,
    outcome: configStatus?.outcome ?? null,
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
 */
export default function getOverviewScopeFactory(
  getCoreScope,
  getMasternodeScope,
  getPlatformScope,
  homeDir,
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
      const { drive, tenderdash } = await getPlatformScope(config);

      platform.drive = drive;
      platform.tenderdash = tenderdash;
    }

    return {
      network,
      core,
      platform,
      masternode,
      autoUpdate: getAutoUpdateStatus(config, homeDir),
    };
  }

  return getOverviewScope;
}
