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
import { shape } from './helpers/shapes';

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
