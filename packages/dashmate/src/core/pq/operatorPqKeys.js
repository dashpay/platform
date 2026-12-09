import callCorePq from './callCorePq.js';
import CorePqError from './CorePqError.js';
import { PQ_OPERATOR_ROLES, PQ_OPERATOR_ROLE_NAMES } from './pqOperatorRoles.js';

/**
 * Core's name for each of the operator's keys in its key RPCs
 */
const CORE_ROLE_NAMES = {
  [PQ_OPERATOR_ROLES.OPERATOR]: 'operator',
  [PQ_OPERATOR_ROLES.OPERATOR_BLS24]: 'operatorBls24',
};

// Whole bytes in hex
const HEX = /^(?:[0-9a-f]{2})+$/i;

/**
 * @param {string} role - one of PQ_OPERATOR_ROLES
 * @return {string}
 */
function getCoreRoleName(role) {
  if (!Object.hasOwn(CORE_ROLE_NAMES, role)) {
    throw new TypeError(`Unknown operator key role: ${role}`);
  }

  return CORE_ROLE_NAMES[role];
}

/**
 * A seed or a masternode must be given: without a seed, `protx pq_keygen`
 * draws a new random key instead of failing. The value is never quoted.
 *
 * @param {*} value
 * @param {string} name
 */
function assertGiven(value, name) {
  if (typeof value !== 'string' || value.length === 0) {
    throw new TypeError(`${name} must be a non-empty string`);
  }
}

/**
 * Read a hex field of Core's answer. Lower case is how dashmate stores and
 * compares keys. A field that is not hex is named, never quoted.
 *
 * @param {Object} result
 * @param {string} field
 * @param {string} rpc - how the answer is named
 * @return {string}
 */
function readHex(result, field, rpc) {
  const value = result?.[field];

  if (typeof value !== 'string' || !HEX.test(value)) {
    throw new CorePqError(`Core answered ${rpc} with an unexpected ${field}`);
  }

  return value.toLowerCase();
}

/**
 * Make a new key for the operator: Core draws a seed and returns it with the
 * key's public parts. Nothing is stored in Core.
 *
 * @param {RpcClient} rpcClient - with callWithParams (see createRpcClient)
 * @param {string} role - one of PQ_OPERATOR_ROLES
 * @return {Promise<{ seed: string, publicKey: string, keyId: string }>}
 */
export async function generateOperatorPqKey(rpcClient, role) {
  const result = await callCorePq(
    rpcClient,
    'protx',
    'pq_keygen',
    [getCoreRoleName(role)],
    `Core could not generate the ${PQ_OPERATOR_ROLE_NAMES[role]}`,
    { redactResponse: true },
  );

  return {
    seed: readHex(result, 'seed', 'protx pq_keygen'),
    publicKey: readHex(result, 'publicKey', 'protx pq_keygen'),
    keyId: readHex(result, 'keyId', 'protx pq_keygen'),
  };
}

/**
 * The public key and the identifier of the operator's key made from a seed
 *
 * @param {RpcClient} rpcClient - with callWithParams (see createRpcClient)
 * @param {string} role - one of PQ_OPERATOR_ROLES
 * @param {string} seed - 32 bytes in hex
 * @return {Promise<{ publicKey: string, keyId: string }>}
 */
export async function getOperatorPqPublicKey(rpcClient, role, seed) {
  assertGiven(seed, 'seed');

  const result = await callCorePq(
    rpcClient,
    'protx',
    'pq_keygen',
    [getCoreRoleName(role), seed],
    `Core could not read the ${PQ_OPERATOR_ROLE_NAMES[role]} from its seed`,
    { redactResponse: true },
  );

  return {
    publicKey: readHex(result, 'publicKey', 'protx pq_keygen'),
    keyId: readHex(result, 'keyId', 'protx pq_keygen'),
  };
}

/**
 * The BLS24-509 secret and public key made from a seed. Core takes the
 * secret key at start, while every key RPC takes the seed.
 *
 * @param {RpcClient} rpcClient - with callWithParams (see createRpcClient)
 * @param {string} seed - in hex
 * @return {Promise<{ privateKey: string, publicKey: string }>}
 */
export async function deriveBls24SecretKey(rpcClient, seed) {
  assertGiven(seed, 'seed');

  const result = await callCorePq(
    rpcClient,
    'bls24',
    'fromseed',
    [seed],
    'Core could not derive the BLS24-509 secret key from its seed',
    { redactResponse: true },
  );

  return {
    privateKey: readHex(result, 'secret', 'bls24 fromseed'),
    publicKey: readHex(result, 'public', 'bls24 fromseed'),
  };
}

/**
 * The proof that the holder of the operator's key registers it for this
 * masternode. A proof is valid on one network and for one masternode only.
 *
 * @param {RpcClient} rpcClient - with callWithParams (see createRpcClient)
 * @param {string} role - one of PQ_OPERATOR_ROLES
 * @param {string} seed - 32 bytes in hex
 * @param {string} proTxHash - the masternode's registration
 * @return {Promise<{ publicKey: string, keyId: string, proof: string }>}
 */
export async function createOperatorPqProof(rpcClient, role, seed, proTxHash) {
  assertGiven(seed, 'seed');
  assertGiven(proTxHash, 'proTxHash');

  const result = await callCorePq(
    rpcClient,
    'protx',
    'pq_pop',
    [getCoreRoleName(role), seed, proTxHash],
    `Core could not make the proof of possession of the ${PQ_OPERATOR_ROLE_NAMES[role]}`,
    { redactResponse: true },
  );

  return {
    publicKey: readHex(result, 'publicKey', 'protx pq_pop'),
    keyId: readHex(result, 'keyId', 'protx pq_pop'),
    proof: readHex(result, 'pop', 'protx pq_pop'),
  };
}
