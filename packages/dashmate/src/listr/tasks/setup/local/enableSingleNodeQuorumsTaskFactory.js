import { NETWORK_LOCAL } from '../../../../constants.js';
import wait from '../../../../util/wait.js';

const names = {
  100: 'llmq_test',
  102: 'llmq_test_v17',
  103: 'llmq_test_dip0024',
  104: 'llmq_test_instantsend',
  106: 'llmq_test_platform',
};

function types(profile) {
  return profile === 'rotation' ? [100, 102, 103, 104, 106] : [100, 104, 106];
}

export function assertQuorumTypes(list, profile) {
  const actual = Object.keys(list).filter((name) => list[name].length);
  const expected = types(profile).map((type) => names[type]);
  if (expected.length !== actual.length || !expected.every((name) => actual.includes(name))) {
    throw new Error(`Quorum types ${actual.join(', ')} do not match the ${profile} profile`);
  }
}

function entries(list, type) {
  return (list[names[type]] ?? []).flatMap((entry) => Object.entries(entry));
}

function hasGenesisQuorums(list, rotated) {
  const present = (type) => entries(list, type).length > 0;
  // Drive cannot rotate away from an expired singleton when the faucet has
  // replaced both active quorums between genesis and the first block.
  const platform = new Set(entries(list, 106).map(([hash]) => hash));
  return present(100) && platform.size >= 2 && (rotated
    ? [0, 1].every((index) => entries(list, 103).some(([, q]) => q.quorumIndex === index))
    : present(104));
}

class RoundFailure extends Error {}

async function waitForSlots(rpc, slots, step, timeout) {
  const deadline = Date.now() + timeout;
  const signal = AbortSignal.timeout(timeout);
  let missing = slots[0];
  do {
    let result;
    try {
      ({ result } = await rpc.callWithParams('quorum', ['dkgstatus'], { signal }));
    } catch (error) {
      if (!signal.aborted) { throw error; }
      break;
    }
    missing = slots.find(({ type, index, hash }) => {
      if (step === 'Finalize') {
        return !result.session?.some((s) => s.llmqType === names[type]
          && s.quorumIndex === index && s.status?.quorumHash === hash && s.status.phase === 6);
      }
      return !result.minableCommitments?.some((c) => c?.llmqType === type
        && c.quorumIndex === index && c.quorumHash === hash
        && c.signersCount > 0 && c.validMembersCount > 0);
    });
    if (!missing) { return; }
    const remaining = deadline - Date.now();
    if (remaining > 0) { await wait(Math.min(100, remaining)); }
  } while (Date.now() < deadline);
  throw new RoundFailure(`Type ${missing.type} index ${missing.index} failed at ${step}`);
}

function verifyRound(list, slots, base, first) {
  for (const { type, index, hash } of slots) {
    const active = entries(list, type);
    // Only the non-rotating lists are ordered newest first.
    const current = type === 103
      ? active.find(([, q]) => q.quorumIndex === index) : active[0];
    if (current?.[0] !== hash || current[1].creationHeight !== base + index
      || (!first && type !== 103 && new Set(active.map(([key]) => key)).size < 2)) {
      throw new RoundFailure(`Type ${type} index ${index} failed at listextended`);
    }
  }
}

export default function enableSingleNodeQuorumsTaskFactory(generateBlocks) {
  return async function enableSingleNodeQuorumsTask(service, profile, first, proTxHash, timeout = 30000) {
    const rpc = service.getRpcClient();
    const rotated = profile === 'rotation';
    let { result: tip } = await rpc.getBlockCount();
    const mineTo = async (target) => {
      if (target > tip) { await generateBlocks(service, target - tip, NETWORK_LOCAL); }
      tip = target;
    };

    if (!first) {
      const { result } = await rpc.quorum('listextended', 1000);
      if (!hasGenesisQuorums(result, rotated)) {
        throw new Error('Required quorums are missing at Core height 1000. Reset the local group.');
      }
    }

    // Both commitments must be mined by height 1000. The last possible
    // second round starts at 984 and finishes its mining window at 996.
    const start = Math.ceil((tip + 8) / 24) * 24;
    const last = first ? 984 : start + 3 * 24;
    let needsFirstRound = first;
    let reason = 'no eligible cycle';
    for (let base = start; base <= last && !(needsFirstRound && base === 984); base += 24) {
      await mineTo(base - 8);
      const { result: diff } = await rpc.callWithParams('protx', ['diff', 1, tip]);
      if (!diff.mnList.some((mn) => (!proTxHash || mn.proRegTxHash === proTxHash)
        && /^[a-f0-9]{64}$/i.test(mn.confirmedHash) && !/^0+$/.test(mn.confirmedHash))) {
        reason = `No confirmed masternode at work height ${tip}`;
        continue;
      }

      try {
        await mineTo(base);
        const { result: hash } = await rpc.getBlockHash(base);
        const slots = types(profile).map((type) => ({ type, index: 0, hash }));
        await waitForSlots(rpc, slots, 'Finalize', timeout);
        if (rotated) {
          await mineTo(base + 1);
          const slot = { type: 103, index: 1, hash: (await rpc.getBlockHash(tip)).result };
          await waitForSlots(rpc, [slot], 'Finalize', timeout);
          slots.push(slot);
        }
        await mineTo(base + 9);
        await waitForSlots(rpc, slots.filter((s) => s.type !== 103), 'commitment', timeout);
        if (rotated) {
          await mineTo(base + 11);
          await waitForSlots(rpc, slots.filter((s) => s.type === 103), 'commitment', timeout);
        }
        await mineTo(tip + 1);
        verifyRound((await rpc.quorum('listextended')).result, slots, base, needsFirstRound);
        assertQuorumTypes((await rpc.quorum('list')).result, profile);
        if (needsFirstRound) {
          // The following round also advances past the first signing offset.
          needsFirstRound = false;
          continue;
        }
        await mineTo(tip + 8);
        return;
      } catch (error) {
        if (!(error instanceof RoundFailure)) { throw error; }
        reason = error.message;
      }
    }
    throw new Error(`Quorum formation failed ${first ? 'before height 1000' : 'after four cycles'}: ${reason}`);
  };
}
