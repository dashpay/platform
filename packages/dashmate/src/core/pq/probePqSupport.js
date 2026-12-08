import callCorePq from './callCorePq.js';
import CorePqError from './CorePqError.js';

/**
 * Core's answers to a command it does not have: `Must be a valid command`
 * for an unknown `protx` command, and method not found
 */
const UNSUPPORTED_ERROR_CODES = [-8, -32601];

/**
 * Heights Core reports as -1 while post-quantum keys are not active
 */
const NOT_ACTIVE_HEIGHT = -1;

/**
 * @typedef {Object} PqSchedule
 * @property {boolean} active - post-quantum masternode keys can be registered
 * @property {number} height - the chain tip the schedule was read at
 * @property {number|null} activationHeight - null while not active
 * @property {number|null} selectionHeight - from this height a masternode
 *   without its full set of keys is selected for no new quorum; null while
 *   not active
 * @property {number|null} deadlineHeight - at this height a masternode
 *   without its full set of keys is banned; null while not active
 */

/**
 * @param {*} value
 * @param {string} field
 * @return {number|null}
 */
function readHeight(value, field) {
  if (value === NOT_ACTIVE_HEIGHT) {
    return null;
  }

  if (!Number.isInteger(value) || value < 0) {
    throw new CorePqError(`Core answered protx pq_status with an unexpected ${field}`);
  }

  return value;
}

/**
 * Read the schedule from Core's answer to `protx pq_status`
 *
 * @param {Object} pqStatus
 * @return {PqSchedule}
 */
export function readPqSchedule(pqStatus) {
  if (typeof pqStatus !== 'object' || pqStatus === null || Array.isArray(pqStatus)) {
    throw new CorePqError('Core answered protx pq_status with an unexpected result');
  }

  if (typeof pqStatus.active !== 'boolean') {
    throw new CorePqError('Core answered protx pq_status with an unexpected active');
  }

  const height = readHeight(pqStatus.height, 'height');

  if (height === null) {
    throw new CorePqError('Core answered protx pq_status with an unexpected height');
  }

  return {
    active: pqStatus.active,
    height,
    activationHeight: readHeight(pqStatus.activationHeight, 'activationHeight'),
    selectionHeight: readHeight(pqStatus.selectionHeight, 'selectionHeight'),
    deadlineHeight: readHeight(pqStatus.deadlineHeight, 'deadlineHeight'),
  };
}

/**
 * Whether the running Core supports post-quantum masternode keys, and their
 * schedule if it does.
 *
 * Asked of Core itself rather than read from its version or image tag:
 * builds with these keys have reported versions that older Cores also
 * report.
 *
 * @param {RpcClient} rpcClient - with callWithParams (see createRpcClient)
 * @return {Promise<{ supported: false }|{ supported: true, schedule: PqSchedule }>}
 * @throws {CorePqError} when Core fails in any other way, such as while it
 *   is still starting
 */
export default async function probePqSupport(rpcClient) {
  let pqStatus;

  try {
    pqStatus = await callCorePq(
      rpcClient,
      'protx',
      'pq_status',
      [],
      'Core could not report the status of post-quantum masternode keys',
    );
  } catch (e) {
    if (e instanceof CorePqError && UNSUPPORTED_ERROR_CODES.includes(e.code)) {
      return { supported: false };
    }

    throw e;
  }

  return { supported: true, schedule: readPqSchedule(pqStatus) };
}
