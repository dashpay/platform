import { NETWORK_MAINNET, NETWORK_TESTNET } from '../constants.js';
import renderConfigFlag from '../util/renderConfigFlag.js';
import isEmbeddedConsensus from './isEmbeddedConsensus.js';

const PUBLIC_NETWORKS = [NETWORK_MAINNET, NETWORK_TESTNET];

/**
 * Refuse the exploratory embedded consensus engine for masternodes and validators
 * on mainnet and testnet. Full nodes on public networks and validators on local
 * and devnet networks are allowed.
 *
 * @param {Config} config
 */
export default function assertEmbeddedConsensusAllowed(config) {
  if (!config.get('platform.enable') || !isEmbeddedConsensus(config)) {
    return;
  }

  const network = config.get('network');
  if (!PUBLIC_NETWORKS.includes(network)) {
    return;
  }

  const isMasternode = config.get('core.masternode.enable');
  const isValidator = config.get('platform.drive.tenderdash.mode') === 'validator';
  if (!isMasternode && !isValidator) {
    return;
  }

  const name = config.getName();
  const flag = renderConfigFlag(name);
  const problem = `the embedded consensus engine is exploratory and cannot run a masternode or validator on ${network}`;
  const remedy = `Switch back to Tenderdash:\n  dashmate config set platform.drive.tenderdash.engine tenderdash ${flag}`;

  const error = new Error(`Cannot start Platform of ${name}: ${problem}.\n${remedy}`);
  error.problem = problem;
  error.remedy = remedy;

  throw error;
}
