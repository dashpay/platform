import {
  CONSENSUS_ENGINE_EMBEDDED,
  EMBEDDED_CONSENSUS_DOCKER_IMAGE,
} from '../constants.js';
import { DERIVED_DEFAULTS } from './derivedDefaults.js';

/**
 * Whether the config opts into the exploratory embedded Rust consensus engine.
 *
 * @param {Config} config
 * @return {boolean}
 */
export default function isEmbeddedConsensus(config) {
  if (typeof config?.has === 'function' && !config.has('platform.drive.tenderdash.engine')) {
    return false;
  }

  try {
    return config.get('platform.drive.tenderdash.engine') === CONSENSUS_ENGINE_EMBEDDED;
  } catch {
    return false;
  }
}

/**
 * Docker image to use for the embedded consensus engine.
 *
 * Uses the locally built tag when building from sources or when the operator left
 * `platform.drive.abci.docker.image` at the stock Drive default; keeps any explicit
 * custom image the operator configured.
 *
 * @param {Config} config
 * @return {string}
 */
export function getEmbeddedConsensusImage(config) {
  if (config.get('platform.drive.abci.docker.build.enabled')) {
    return EMBEDDED_CONSENSUS_DOCKER_IMAGE;
  }

  const configuredImage = config.get('platform.drive.abci.docker.image');
  const stockDriveImage = DERIVED_DEFAULTS['platform.drive.abci.docker.image']();

  if (configuredImage && configuredImage !== stockDriveImage) {
    return configuredImage;
  }

  return EMBEDDED_CONSENSUS_DOCKER_IMAGE;
}
