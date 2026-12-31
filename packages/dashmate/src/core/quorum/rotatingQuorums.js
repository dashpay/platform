// Core's `llmq_test_dip0024` has four members and needs all of them to form.
const ROTATING_QUORUM_SIZE = 4;

// Core picks the members of a quorum from the masternodes confirmed this many
// blocks before its DKG starts (WORK_DIFF_DEPTH).
const WORK_DIFF_DEPTH = 8;

export const DKG_INTERVAL = 24;

/**
 * The DKG in which local setup forms the first rotating quorums. The two DKGs
 * after it are spare: Platform starts from Core height 1000, so the quorums
 * have to be mined by then.
 */
export const FIRST_ROTATING_DKG_HEIGHT = 936;
export const LAST_ROTATING_DKG_HEIGHT = 984;

/** The height at which Core fixes the members of the first rotating quorums */
export const FIRST_ROTATING_WORK_HEIGHT = FIRST_ROTATING_DKG_HEIGHT - WORK_DIFF_DEPTH;

/**
 * @param {Config[]} configGroup
 * @return {boolean} whether this local group has enough masternodes for a rotating quorum
 */
export function hasRotatingQuorums(configGroup) {
  const masternodes = configGroup.filter((config) => config.get('core.masternode.enable'));

  return masternodes.length >= ROTATING_QUORUM_SIZE;
}

/**
 * Sign InstantSend locks with the rotating quorum, as mainnet and testnet do.
 *
 * Core answers `getqrinfo`, which SPV wallets need to finish their sync, only
 * for the quorum type it uses for InstantSend. Drive has to check the locks
 * against the same type.
 *
 * @param {Config} config
 */
export function applyRotatingQuorums(config) {
  config.set('core.local.llmq.instantSend', 'llmq_test_dip0024');
  config.set('platform.drive.abci.instantLock.quorum', {
    llmqType: 103, dkgInterval: DKG_INTERVAL, activeSigners: 2, rotation: true,
  });
}

/**
 * The height at which to start registering masternodes.
 *
 * A rotating quorum takes a quarter of its members from its own DKG cycle and
 * a quarter from each of the three cycles before it, so the masternodes have to
 * be confirmed before the first of those four.
 *
 * @param {number} masternodeCount
 * @return {number}
 */
export function getRegistrationHeight(masternodeCount) {
  const firstCycleWorkHeight = FIRST_ROTATING_WORK_HEIGHT - 3 * DKG_INTERVAL;

  // A registration mines three blocks and is confirmed two blocks later.
  // Five blocks for each masternode leave room for both.
  return firstCycleWorkHeight - 5 * masternodeCount;
}
