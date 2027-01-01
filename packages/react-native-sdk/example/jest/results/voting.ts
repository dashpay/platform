/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `voting.ts`, where a screen renders rows from the
 * result. Every call not listed in any `results/*.ts` resolves `null`.
 */
import { written } from './evidence';

const P = 'Ac4wfhBLDXYfrdXeqBhVz2fW6rTNTKgxNhUwPbkbbxDT';
const O = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
const I = 'bb'.repeat(32);
const block = {
  height: '120',
  coreHeight: 900,
  timeMs: '1734567890123',
  epoch: 3,
};

const decisionProposal = {
  id: P,
  ownerId: O,
  revision: '1',
  createdAtMs: '1734567890123',
  updatedAtMs: null,
  title: 'Raise the limit?',
  description: 'Yes raises it, no keeps it.',
  url: null,
  passPercent: 60,
  minimumTurnoutPercent: 10,
  endDateMs: '1736000000000',
};

const multipleChoiceProposal = {
  id: P,
  ownerId: O,
  revision: null,
  createdAtMs: null,
  updatedAtMs: null,
  title: 'Which logo?',
  descriptionDocument: { id: P, contractId: O, documentType: 'note' },
  url: null,
  open: true,
};

export const RESULTS: Readonly<Record<string, unknown>> = {
  fetchEmergencySwitches: {
    protocolVersion: 16,
    blockHeight: '120',
    blockTimeMs: '1734567890123',
    switches: [
      {
        emergencySwitch: 'stopTransfersToCore',
        id: 0,
        flippedEvonodes: 29,
        totalEvonodes: 100,
        pauseTiersFired: 1,
        pausedUntilMs: '1734600000000',
        paused: true,
        offSinceMs: null,
        off: false,
      },
    ],
  },
  listDecisionProposalsByEndDate: [decisionProposal],
  listDecisionProposalsByOwner: [decisionProposal],
  listDecisionProposalsByCreatedAt: [decisionProposal],
  fetchDecisionProposal: decisionProposal,
  decisionProposalEndDate: '1736000000000',
  decisionProposalVotePollState: {
    votePoll: {
      purpose: { kind: 'decisionProposal', documentId: P },
      supermajorityNumerator: 3,
      supermajorityDenominator: 5,
      minimumVotingPower: { kind: 'absolute', votingPower: '10' },
    },
    status: { kind: 'started', startBlock: block },
    yesVotingPower: '12',
    noVotingPower: '4',
    abstainVotingPower: '0',
  },
  createDecisionProposal: { id: P, documentJson: '{}' },
  listMultipleChoiceProposalsByOwner: [multipleChoiceProposal],
  listMultipleChoiceProposalsByCreatedAt: [multipleChoiceProposal],
  fetchMultipleChoiceProposal: multipleChoiceProposal,
  multipleChoiceProposalVote: {
    choices: [{ id: O, choice: null, voteTally: 4 }],
    abstainVoteTally: null,
    noneOfTheChoicesVoteTally: 1,
    result: null,
  },
  createMultipleChoiceProposal: { id: P, documentJson: '{}' },
  normalizeDpnsLabel: 'a11ce',
  contestedIndexValueText: 'a11ce',
  fetchContestVoteState: {
    label: 'a11ce',
    endTimeMs: '1736000000000',
    contenders: [{ identityId: I, voteTally: 3 }],
    abstainVotes: 0,
    lockVotes: 1,
    winner: { kind: 'none' },
  },
  masternodeVotingAddress: 'ff'.repeat(20),
  loadMasternodeForVoting: {
    kind: 'loaded',
    role: 'owner',
    identityId: I,
    identityJson: '{}',
    votingKeyCheck: { kind: 'undetermined', message: 'fetch failed' },
  },
  loadAndStoreMasternodeIdentity: {
    kind: 'saved',
    role: 'owner',
    identityId: I,
    votingKeyCheck: { kind: 'undetermined', message: 'fetch failed' },
    key: { kind: 'conflicting', storedKeyDigest: 'ab'.repeat(32) },
    checkRecorded: false,
  },
  storedMasternodeVoters: [
    {
      identityId: I,
      identityType: 'Masternode',
      alias: 'mn-1',
      votingKeyIdentifier: `mnvoting.${I}.${'ff'.repeat(20)}`,
      masternodeProTxHash: 'ee'.repeat(32),
      masternodeRole: 'owner',
      votingKeyCheck: 'valid',
      votingKeyCheckMessage: null,
      votingKeyCheckAddress: 'ff'.repeat(20),
    },
  ],
  storedMasternodeVotingAddress: 'ff'.repeat(20),
  createDecisionProposalWithWaitResult: { value: { id: P, documentJson: '{}' }, evidence: written('document_create') },
  editDecisionProposalWithWaitResult: { value: '{"$revision":2}', evidence: written('document_replace') },
  createMultipleChoiceProposalWithWaitResult: { value: { id: P, documentJson: '{}' }, evidence: written('document_create') },
  editMultipleChoiceProposalWithWaitResult: { value: '{"$revision":2}', evidence: written('document_replace') },
  enterMultipleChoiceProposalChoiceWithWaitResult: { value: { id: O, documentJson: '{}' }, evidence: written('document_create') },
  castMasternodeContestedResourceVoteWithWaitResult: { value: 2, evidence: written('masternode_vote') },
};
