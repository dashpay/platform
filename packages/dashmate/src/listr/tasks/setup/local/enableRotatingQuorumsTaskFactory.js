import { NETWORK_LOCAL } from '../../../../constants.js';
import {
  DKG_INTERVAL,
  LAST_ROTATING_DKG_HEIGHT,
} from '../../../../core/quorum/rotatingQuorums.js';
import waitForNodesToHaveTheSameHeight from '../../../../core/waitForNodesToHaveTheSameHeight.js';
import wait from '../../../../util/wait.js';

// The quorums a local network of four or more masternodes runs. The members of
// a quorum index start their DKG `index` blocks after the DKG cycle does.
const QUORUMS = [
  { type: 100, name: 'llmq_test', index: 0, size: 3 },
  { type: 102, name: 'llmq_test_v17', index: 0, size: 3 },
  { type: 106, name: 'llmq_test_platform', index: 0, size: 3 },
  { type: 103, name: 'llmq_test_dip0024', index: 0, size: 4 },
  { type: 103, name: 'llmq_test_dip0024', index: 1, size: 4 },
];

// Nodes that have just started can take minutes to find each other on a slow host
const WAIT_FOR_NODES_TIMEOUT = 60 * 5 * 1000;
const DKG_STEP_TIMEOUT = 60 * 1000;

const PHASE_BLOCKS = 2;
const PHASE_INITIALIZED = 1;
const PHASE_FINALIZE = 6;

// What every member must have received before the next phase may start
const PHASE_MESSAGES = {
  2: 'receivedContributions',
  5: 'receivedPrematureCommitments',
};

// Blocks after the start of the cycle at which commitments can be mined next
const COMMITMENTS_READY = 10;
const ROTATING_COMMITMENTS_READY = 11;

// SIGN_HEIGHT_OFFSET in Core: a quorum signs this many blocks after it is mined
const SIGN_HEIGHT_OFFSET = 8;

class RoundFailure extends Error {}

/**
 * @param {function(): Promise<boolean>} check
 * @param {string} description
 * @param {number} timeout
 * @return {Promise<void>}
 */
async function waitUntil(check, description, timeout) {
  const deadline = Date.now() + timeout;

  while (!await check()) {
    if (Date.now() >= deadline) {
      throw new RoundFailure(`${description} timed out after ${timeout} ms`);
    }

    await wait(100);
  }
}

/**
 * @param {Object} dkgStatus
 * @param {Object} quorum
 * @param {number} phase
 * @return {boolean} whether this node is a member that is done with the phase
 */
function isMemberReady(dkgStatus, quorum, phase) {
  const isQuorum = ({ llmqType, quorumIndex }) => (
    llmqType === quorum.name && quorumIndex === quorum.index
  );

  const status = dkgStatus.session.find(isQuorum)?.status;
  if (status?.quorumHash !== quorum.hash || status.phase !== phase) {
    return false;
  }

  if (phase === PHASE_INITIALIZED) {
    const connections = dkgStatus.quorumConnections.find(isQuorum)?.quorumConnections ?? [];

    return connections.length > 0 && connections.every(({ connected }) => connected);
  }

  const messages = PHASE_MESSAGES[phase];

  return !messages || status[messages] >= quorum.size;
}

/**
 * @param {generateBlocks} generateBlocks
 * @return {enableRotatingQuorumsTask}
 */
export default function enableRotatingQuorumsTaskFactory(generateBlocks) {
  /**
   * Form every quorum type of a local network with four or more masternodes,
   * `llmq_test_dip0024` included. A cycle that fails is followed by a new one
   * as long as its quorums can still be mined before Platform's first block.
   *
   * @typedef {enableRotatingQuorumsTask}
   * @param {CoreService} seedCoreService - the node that mines
   * @param {CoreService[]} coreServices - every node of the network
   * @param {Object} [timeouts]
   * @param {number} [timeouts.connections] - how long to wait for the masternodes to be
   *  ready and for the members of a quorum to connect
   * @param {number} [timeouts.step] - how long to wait for any later step of a DKG
   * @return {Promise<void>}
   */
  async function enableRotatingQuorumsTask(
    seedCoreService,
    coreServices,
    { connections = WAIT_FOR_NODES_TIMEOUT, step = DKG_STEP_TIMEOUT } = {},
  ) {
    const seedRpcClient = seedCoreService.getRpcClient();
    const rpcClients = coreServices.map((coreService) => coreService.getRpcClient());
    const masternodeRpcClients = coreServices
      .filter((coreService) => coreService.getConfig().get('core.masternode.enable'))
      .map((coreService) => coreService.getRpcClient());

    let { result: tip } = await seedRpcClient.getBlockCount();

    const mineTo = async (height) => {
      if (height > tip) {
        await generateBlocks(seedCoreService, height - tip, NETWORK_LOCAL);
        tip = height;
      }

      await waitForNodesToHaveTheSameHeight(rpcClients, WAIT_FOR_NODES_TIMEOUT);
    };

    const waitForMasternodes = () => waitUntil(async () => {
      const statuses = await Promise.all(masternodeRpcClients.map((rpc) => rpc.masternode('status')));

      return statuses.every(({ result }) => result.state === 'READY');
    }, 'Waiting for the masternodes to be ready', connections);

    const waitForPhase = (quorum, phase) => waitUntil(async () => {
      const statuses = await Promise.all(masternodeRpcClients.map((rpc) => rpc.quorum('dkgstatus')));
      const members = statuses.filter(({ result }) => isMemberReady(result, quorum, phase));

      return members.length === quorum.size;
    }, `DKG phase ${phase} of ${quorum.name} index ${quorum.index}`, phase === PHASE_INITIALIZED ? connections : step);

    // A block that is mined before the miner has the commitments goes without
    // them, so wait for the miner and not for the members.
    const waitForCommitments = (quorums) => waitUntil(async () => {
      const { result: { minableCommitments } } = await seedRpcClient.quorum('dkgstatus');

      return quorums.every((quorum) => minableCommitments.some((commitment) => (
        commitment.llmqType === quorum.type
        && commitment.quorumIndex === quorum.index
        && commitment.quorumHash === quorum.hash
        && commitment.signersCount > 0
      )));
    }, `Final commitments of ${[...new Set(quorums.map(({ name }) => name))].join(', ')}`, step);

    const runCycle = async (cycleHeight) => {
      const { result: enabledTypes } = await seedRpcClient.quorum('list');
      const quorums = QUORUMS
        .filter(({ name }) => Object.hasOwn(enabledTypes, name))
        .map((quorum) => ({ ...quorum }));
      const isRotating = ({ type }) => type === 103;

      // A masternode joins DKGs only after a new block told it that it is registered
      await mineTo(cycleHeight - 1);
      await waitForMasternodes();

      for (let block = 0; block <= ROTATING_COMMITMENTS_READY; block += 1) {
        await mineTo(cycleHeight + block);

        for (const quorum of quorums) {
          const blocksIntoDkg = block - quorum.index;

          if (blocksIntoDkg === 0) {
            ({ result: quorum.hash } = await seedRpcClient.getBlockHash(tip));
          }

          const phase = blocksIntoDkg / PHASE_BLOCKS + 1;
          if (Number.isInteger(phase) && phase >= PHASE_INITIALIZED && phase <= PHASE_FINALIZE) {
            await waitForPhase(quorum, phase);
          }
        }

        if (block === COMMITMENTS_READY) {
          await waitForCommitments(quorums.filter((quorum) => !isRotating(quorum)));
        }
      }

      await waitForCommitments(quorums.filter(isRotating));
      await mineTo(tip + 1);

      const { result: minedQuorums } = await seedRpcClient.quorum('list');
      const missing = quorums.find(({ name, hash }) => !minedQuorums[name].includes(hash));
      if (missing) {
        throw new RoundFailure(`${missing.name} index ${missing.index} was not mined`);
      }

      await mineTo(tip + SIGN_HEIGHT_OFFSET);
    };

    let reason = `height ${tip} is too late for another DKG`;
    let cycleHeight = Math.ceil((tip + 1) / DKG_INTERVAL) * DKG_INTERVAL;

    while (cycleHeight <= LAST_ROTATING_DKG_HEIGHT) {
      try {
        await runCycle(cycleHeight);

        return;
      } catch (error) {
        if (!(error instanceof RoundFailure)) {
          throw error;
        }

        reason = error.message;
        cycleHeight += DKG_INTERVAL;
      }
    }

    throw new Error(`Could not form the quorums of the local network: ${reason}`);
  }

  return enableRotatingQuorumsTask;
}
