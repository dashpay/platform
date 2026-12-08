import CorePqError from './CorePqError.js';

// Whole bytes in hex
const HEX = /^(?:[0-9a-f]{2})+$/i;

/**
 * @param {Object} object
 * @param {string} field
 * @param {string} source - how the answer and the object in it are named
 * @return {string|null} the field, in lower case, or null when it is absent
 */
function readOptionalHex(object, field, source) {
  const value = object[field];

  if (value === undefined) {
    return null;
  }

  if (typeof value !== 'string' || !HEX.test(value)) {
    throw new CorePqError(`Core answered ${source} with an unexpected ${field}`);
  }

  return value.toLowerCase();
}

/**
 * @param {Object} object
 * @param {string} field
 * @param {string} source - how the answer and the object in it are named
 * @return {number|null} the field, or null when it is absent
 */
function readOptionalHeight(object, field, source) {
  const value = object[field];

  if (value === undefined) {
    return null;
  }

  if (!Number.isInteger(value) || value < 0) {
    throw new CorePqError(`Core answered ${source} with an unexpected ${field}`);
  }

  return value;
}

/**
 * @param {*} value
 * @return {boolean}
 */
function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * @typedef {Object} PqChainState
 * @property {string|null} ownerKeyId - the owner's lattice key
 * @property {string|null} votingKeyId - the voting lattice key
 * @property {string|null} operatorKeyId - the operator's ML-DSA-65 key
 * @property {number|null} operatorKeyHeight - where the operator's lattice
 *   key was registered
 * @property {string|null} operatorBls24PublicKey - the operator's BLS24-509
 *   public key
 * @property {boolean} quorumExcluded - the masternode is selected for no new
 *   quorum because it lacks keys
 */

/**
 * The post-quantum keys the chain names for a masternode, read from its entry
 * in the masternode list: the `state` of `protx info`, or the `dmnState` of
 * `masternode status`, which Core writes the same way. An entry without
 * post-quantum data names no keys.
 *
 * @param {Object} entryState
 * @return {PqChainState}
 * @throws {CorePqError} when the entry is not what Core writes
 */
export function readPqChainState(entryState) {
  const source = 'the masternode list entry';

  if (!isObject(entryState)) {
    throw new CorePqError(`Core answered ${source} with an unexpected state`);
  }

  const pq = entryState.pq === undefined ? {} : entryState.pq;

  if (!isObject(pq)) {
    throw new CorePqError(`Core answered ${source} with an unexpected pq`);
  }

  const pqSource = `${source} pq`;

  if (pq.quorumExcluded !== undefined && typeof pq.quorumExcluded !== 'boolean') {
    throw new CorePqError(`Core answered ${pqSource} with an unexpected quorumExcluded`);
  }

  return {
    ownerKeyId: readOptionalHex(pq, 'ownerKeyId', pqSource),
    votingKeyId: readOptionalHex(pq, 'votingKeyId', pqSource),
    operatorKeyId: readOptionalHex(pq, 'operatorKeyId', pqSource),
    operatorKeyHeight: readOptionalHeight(pq, 'operatorKeyHeight', pqSource),
    operatorBls24PublicKey: readOptionalHex(pq, 'pubKeyOperatorBls24', pqSource),
    // Core writes it only when it is true
    quorumExcluded: pq.quorumExcluded === true,
  };
}

/**
 * @typedef {Object} PqNodeState
 * @property {string|null} registeredKeyId - the operator's lattice key the
 *   masternode's entry names
 * @property {number|null} requiredFromHeight - from this height peers require
 *   that key's signature
 * @property {string|null} heldKeyId - the operator's lattice key Core was
 *   started with
 * @property {boolean} missing - the entry names a lattice key Core does not
 *   hold
 */

/**
 * The operator's lattice key as the running Core sees it, read from
 * `masternode status`. Core reports nothing about it when the entry names no
 * such key and it was started without one. No RPC says which BLS24-509 key
 * Core holds.
 *
 * @param {Object} masternodeStatus
 * @return {PqNodeState}
 * @throws {CorePqError} when the answer is not what Core writes
 */
export function readPqNodeState(masternodeStatus) {
  const source = 'masternode status';

  if (!isObject(masternodeStatus)) {
    throw new CorePqError(`Core answered ${source} with an unexpected result`);
  }

  const key = masternodeStatus.pqOperatorKey;

  if (key === undefined) {
    return {
      registeredKeyId: null,
      requiredFromHeight: null,
      heldKeyId: null,
      missing: false,
    };
  }

  if (!isObject(key)) {
    throw new CorePqError(`Core answered ${source} with an unexpected pqOperatorKey`);
  }

  const keySource = `${source} pqOperatorKey`;

  if (typeof key.missing !== 'boolean') {
    throw new CorePqError(`Core answered ${keySource} with an unexpected missing`);
  }

  return {
    registeredKeyId: readOptionalHex(key, 'registeredKeyId', keySource),
    requiredFromHeight: readOptionalHeight(key, 'requiredFromHeight', keySource),
    heldKeyId: readOptionalHex(key, 'configuredKeyId', keySource),
    missing: key.missing,
  };
}
