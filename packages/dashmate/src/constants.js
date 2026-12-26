import path from 'path';
import fs from 'fs';
import url from 'url';

export const NETWORK_LOCAL = 'local';
export const NETWORK_DEVNET = 'devnet';
export const NETWORK_TESTNET = 'testnet';
export const NETWORK_MAINNET = 'mainnet';

export const NETWORKS = {
  NETWORK_LOCAL,
  NETWORK_DEVNET,
  NETWORK_TESTNET,
  NETWORK_MAINNET,
};

// Match Drive's desired protocol version for newly created chains.
export const DEFAULT_INITIAL_PROTOCOL_VERSION = 16;

export const PRESET_MAINNET = 'mainnet';
export const PRESET_TESTNET = 'testnet';
export const PRESET_LOCAL = 'local';

export const PRESETS = {
  PRESET_MAINNET,
  PRESET_TESTNET,
  PRESET_LOCAL,
};

export const NODE_TYPE_MASTERNODE = 'masternode';
export const NODE_TYPE_FULLNODE = 'fullnode';

export const LLMQ_TYPE_TEST = 'llmq_test';
export const LLMQ_TYPE_TEST_PLATFORM = 'llmq_test_platform';

export const QUORUM_TYPES = {
  LLMQ_TYPE_TEST: 100,
  LLMQ_TYPE_TEST_PLATFORM: 106,
};

export const MASTERNODE_COLLATERAL_AMOUNT = 1000;
export const HPMN_COLLATERAL_AMOUNT = 4000;

// Restart margin before a Core DKG session. Keep at most Core's WORK_DIFF_DEPTH
// (8): upcoming_dkgs only includes sessions whose work block is already mined.
export const MIN_BLOCKS_BEFORE_DKG = 6;

export const PACKAGE_ROOT_DIR = path.join(url.fileURLToPath(import.meta.url), '../..');
export const TEMPLATES_DIR = path.join(PACKAGE_ROOT_DIR, 'templates');

// The service files a command that changes Platform options only writes: all
// but Core's, which read no Platform option.
export const PLATFORM_ONLY_RENDER_SCOPE = { skipDirectories: ['core'] };

const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

export const DASHMATE_VERSION = version;
export const DASHMATE_HELPER_DOCKER_IMAGE = `dashpay/dashmate-helper:${version}`;

export const OUTPUT_FORMATS = {
  JSON: 'json',
  PLAIN: 'plain',
};

/**
 * ACME directory certificates are requested from.
 *
 * Let's Encrypt is the only public CA that issues certificates for IP
 * addresses over ACME, and Dashmate identifies a node by its external IP, so
 * this is the only value that obtains a publicly trusted certificate today.
 * It is configurable so an operator can rehearse against the staging directory
 * without spending the production failed-validation budget, and so a test can
 * point at a local ACME server.
 */
export const LETSENCRYPT_ACME_DIRECTORY_URL = 'https://acme-v02.api.letsencrypt.org/directory';

export const CONSENSUS_ENGINE_TENDERDASH = 'tenderdash';
export const CONSENSUS_ENGINE_EMBEDDED = 'embedded';
export const CONSENSUS_ENGINES = [
  CONSENSUS_ENGINE_TENDERDASH,
  CONSENSUS_ENGINE_EMBEDDED,
];
export const EMBEDDED_CONSENSUS_DOCKER_IMAGE = 'platform-consensus-drive:local';
export const EMBEDDED_CONSENSUS_DOCKER_BUILD_TARGET = 'platform-consensus-drive';

export const SSL_PROVIDERS = {
  ZEROSSL: 'zerossl',
  LETSENCRYPT: 'letsencrypt',
  FILE: 'file',
  SELF_SIGNED: 'self-signed',
};
