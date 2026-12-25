import type {
  NativeContestVoteState,
  NativeCreatedProposalDocument,
  NativeDecisionProposal,
  NativeEmergencySwitchSnapshot,
  NativeMasternodeKeyStoreOutcome,
  NativeMasternodeVotingKeyCheck,
  NativeMasternodeVotingLoad,
  NativeMasternodeYesNoVote,
  NativeMultipleChoiceProposal,
  NativeMultipleChoiceProposalVote,
  NativeMultipleChoiceVoteChoice,
  NativeProposalChoice,
  NativeStoredMasternodeVoter,
  NativeYesNoVotePollState,
} from '../src/NativeDashSdkVoting';
import type {
  ContestVoteState,
  CreatedProposalDocument,
  DecisionProposal,
  EmergencySwitchSnapshot,
  MasternodeKeyStoreOutcome,
  MasternodeVotingKeyCheck,
  MasternodeVotingLoad,
  MasternodeYesNoVote,
  MultipleChoiceProposal,
  MultipleChoiceProposalVote,
  MultipleChoiceVoteChoice,
  ProposalChoice,
  StoredMasternodeVoter,
  YesNoVotePollState,
} from '../src/voting';
import { castDecisionProposalVote, NATIVE_ERROR_CODE } from '../src/index';
import { shape } from './helpers/shapes';
import { nativeModuleOf } from './react-native-mock';

// The public types of `voting.ts` against the plain shapes of
// `NativeDashSdkVoting.ts`: each result type must fit its native shape and
// name the same fields, so the type assertion in `voting.ts` stays honest.
describe('native shapes of DashSdkVoting', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<EmergencySwitchSnapshot, NativeEmergencySwitchSnapshot>(true),
      shape<DecisionProposal, NativeDecisionProposal>(true),
      shape<YesNoVotePollState, NativeYesNoVotePollState>(true),
      shape<MasternodeYesNoVote, NativeMasternodeYesNoVote>(true),
      shape<CreatedProposalDocument, NativeCreatedProposalDocument>(true),
      shape<MultipleChoiceProposal, NativeMultipleChoiceProposal>(true),
      shape<MultipleChoiceProposalVote, NativeMultipleChoiceProposalVote>(true),
      shape<ProposalChoice, NativeProposalChoice>(true),
      shape<MultipleChoiceVoteChoice, NativeMultipleChoiceVoteChoice>(true),
      shape<ContestVoteState, NativeContestVoteState>(true),
      shape<MasternodeVotingKeyCheck, NativeMasternodeVotingKeyCheck>(true),
      shape<MasternodeVotingLoad, NativeMasternodeVotingLoad>(true),
      shape<StoredMasternodeVoter, NativeStoredMasternodeVoter>(true),
      shape<MasternodeKeyStoreOutcome, NativeMasternodeKeyStoreOutcome>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

it('should surface a stored key refusal without retrying the vote or checking from JS', async () => {
  const native = nativeModuleOf('DashSdkVoting');
  const message = 'This key cannot vote for this masternode. Load it again with its voting key.';
  const refusal = {
    domain: 'keystore',
    code: null,
    consensusCode: null,
    consensusKind: null,
    delivery: null,
    retryable: false,
    message,
  };
  native.castDecisionProposalVote.mockRejectedValueOnce({ code: NATIVE_ERROR_CODE, message, userInfo: refusal });

  await expect(castDecisionProposalVote('manager', 'proposal', 'abstain', {
    identityId: '01'.repeat(32), proTxHash: '02'.repeat(32),
  })).rejects.toMatchObject(refusal);
  expect(native.castDecisionProposalVote).toHaveBeenCalledTimes(1);
  expect(native.checkMasternodeVotingKey).not.toHaveBeenCalled();
});
