import fs from 'node:fs';
import semver from 'semver';
import { NETWORKS } from '../constants.js';
import { AUTO_UPDATE_MODES, resolveAutoUpdateMode } from './autoUpdatePolicy.js';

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
    || semver.lt(snapshot.configFormatVersion, '5.2.0-dev.9')) {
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
      const stored = options?.dashmate?.autoUpdate?.mode;
      const mode = resolveAutoUpdateMode(network, stored);
      const { abci, tenderdash } = options?.platform?.drive ?? {};
      if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(name)
        || !Object.values(NETWORKS).includes(network) || !AUTO_UPDATE_MODES.includes(mode)) {
        throw new Error('Invalid Dashmate config enrollment for automatic updates.');
      }
      return {
        getStored: (key) => ({
          'dashmate.autoUpdate.mode': stored ?? null,
          'platform.drive.abci.docker.image': abci?.docker?.image,
        }[key]),
        getName: () => name,
        get: (key) => ({
          network,
          'platform.enable': options?.platform?.enable,
          'platform.drive.abci.docker.build.enabled': abci?.docker?.build?.enabled,
          'platform.drive.tenderdash.genesis.chain_id': tenderdash?.genesis?.chain_id,
          'core.masternode.enable': options?.core?.masternode?.enable,
          'dashmate.autoUpdate.mode': mode,
        }[key]),
        options,
      };
    }),
  };
}
