import fs from 'node:fs';
import semver from 'semver';
import { NETWORKS } from '../constants.js';
import { AUTO_UPDATE_MODES } from './autoUpdatePolicy.js';

export default function readAutoUpdateConfigs(homeDir) {
  let snapshot;
  try {
    snapshot = JSON.parse(fs.readFileSync(homeDir.joinPath('config.json'), 'utf8'));
  } catch (error) {
    if (error.code !== 'ENOENT') {
      throw error;
    }
    return { configs: [] };
  }

  // Only a format that persisted enrollment can opt in. Some older migrations
  // move files, so even probing enrollment must avoid the config repository.
  if (semver.valid(snapshot?.configFormatVersion) === null
    || semver.lt(snapshot.configFormatVersion, '5.2.0-dev.1')) {
    return { configs: [] };
  }
  const { configs, projectId } = snapshot;
  if (!configs || typeof configs !== 'object' || Array.isArray(configs)
    || (projectId !== undefined && (typeof projectId !== 'string' || !/^[a-f0-9]{8}$/.test(projectId)))) {
    throw new Error('Invalid Dashmate config snapshot for automatic updates.');
  }

  return {
    projectId,
    configs: Object.entries(configs).map(([name, options]) => {
      const network = options?.network;
      const mode = options?.dashmate?.autoUpdate?.mode ?? 'off';
      if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(name)
        || !Object.values(NETWORKS).includes(network) || !AUTO_UPDATE_MODES.includes(mode)) {
        throw new Error('Invalid Dashmate config enrollment for automatic updates.');
      }
      return {
        getName: () => name,
        get: (key) => ({
          network,
          'core.masternode.enable': options?.core?.masternode?.enable,
          'dashmate.autoUpdate.mode': mode,
        }[key]),
        options,
      };
    }),
  };
}
