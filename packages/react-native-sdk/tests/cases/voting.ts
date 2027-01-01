/**
 * Forwarding cases of `voting.ts` (native module `DashSdkVoting`), run by
 * `tests/forwarding.test.ts`.
 */
import { forward, I, M, W, written } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';
import type { WaitEvidence, WaitEvidenceResult } from '../../src/tokens';
import type {
  CastContestedResourceVoteArgs,
  CastMasternodeContestedResourceVoteArgs,
  ContestedResourceVoteStateArgs,
  DecisionProposal,
  LoadAndStoreMasternodeIdentityArgs,
  MasternodeVoter,
  MultipleChoiceProposal,
  YesNoVotePollState,
} from '../../src/voting';

/** A base58 proposal id. */
const P = 'Ac4wfhBLDXYfrdXeqBhVz2fW6rTNTKgxNhUwPbkbbxDT';
/** A base58 identity id. */
const O = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
/** A wire-order pro_tx_hash. */
const PRO = 'ee'.repeat(32);
/** A voting address. */
const ADDRESS = 'ff'.repeat(20);

const voter: MasternodeVoter = { identityId: I, proTxHash: PRO };

/** Arguments of `loadAndStoreMasternodeIdentity`, every field given. */
const storeIdentityArgs: LoadAndStoreMasternodeIdentityArgs = {
  proTxHash: PRO,
  identityType: 'evonode',
  votingPrivateKey: 'aa'.repeat(32),
  alias: 'node',
};

const atBlock = (height: string) => ({
  height,
  coreChainLockedHeight: 900,
  epoch: 3,
  timeMs: '1734567890123',
  protocolVersion: 16,
  chainId: 'dashmate_local',
});

/** What the native SDK verified of a vote's wait: the vote's keys at the block before. */
const voteEvidence: WaitEvidence = {
  guarantee: { type: 'affectedState' },
  executionProved: true,
  ownerBalance: null,
  metadata: atBlock('42'),
  receipt: { blockHeight: '42', code: 0, gasUsed: '0' },
  stateBeforeBlock: {
    type: 'verifiedEntries',
    entries: [
      {
        key: { type: 'other', tag: 255, json: '{"type":"other","tag":255,"path":["aa"],"key":"bb"}' },
        state: { type: 'absent' },
      },
    ],
    ownerBalance: null,
    metadata: atBlock('41'),
  },
};

/** A vote's evidence as the native modules hand it over: the one wait, available. */
const available = (evidence: WaitEvidence): WaitEvidenceResult => ({ kind: 'available', evidence });

const block = { height: '120', coreHeight: 900, timeMs: '1734567890123', epoch: 3 };

const proposal: DecisionProposal = {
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

const pollState: YesNoVotePollState = {
  votePoll: {
    purpose: { kind: 'decisionProposal', documentId: P },
    supermajorityNumerator: 3,
    supermajorityDenominator: 5,
    minimumVotingPower: { kind: 'fractionOfTotal', numerator: 1, denominator: 10, rounding: 'up' },
  },
  status: { kind: 'started', startBlock: block },
  yesVotingPower: '12',
  noVotingPower: '4',
  abstainVotingPower: '0',
};

const multipleChoice: MultipleChoiceProposal = {
  id: P,
  ownerId: O,
  revision: null,
  createdAtMs: null,
  updatedAtMs: null,
  title: 'Which logo?',
  descriptionDocument: { id: P, contractId: O, documentType: 'note' },
  url: 'https://example.org/logo',
  open: true,
};

const poll = {
  dataContractId: O,
  documentTypeName: 'domain',
  indexName: 'parentNameAndLabel',
  indexValues: ['dash', '\\0xf0rd'],
};

const castArgs: CastContestedResourceVoteArgs = { ...poll, choice: { kind: 'towardsIdentity', identityId: O }, voter };

const walletVoteArgs: CastMasternodeContestedResourceVoteArgs = {
  ...poll,
  proTxHash: PRO,
  choice: { kind: 'lock' },
  votingKeyIndexHint: 2,
};

const voteStateArgs: ContestedResourceVoteStateArgs = {
  ...poll,
  resultType: 'documents_and_vote_tally',
  allowIncludeLockedAndAbstainingVoteTally: true,
};

/** The calls of `voting.ts`, over the native module `DashSdkVoting`. */
export const cases: ForwardCase[] = [
  // Emergency switches
  forward('fetchEmergencySwitches', [M], 'fetchEmergencySwitches', [M], {
    protocolVersion: 16,
    blockHeight: '120',
    blockTimeMs: '1734567890123',
    switches: [],
  }),

  // Decision proposals
  forward('fetchDecisionProposal', [M, P], 'fetchDecisionProposal', [M, P], proposal),
  forward('fetchDecisionProposal', [M, P], 'fetchDecisionProposal', [M, P], null, 'no such proposal'),
  forward(
    'listDecisionProposalsByEndDate',
    [M, { fromMs: '1734567890123', limit: 20 }],
    'listDecisionProposalsByEndDate',
    [M, { fromMs: '1734567890123', limit: 20 }],
    [proposal],
  ),
  forward(
    'listDecisionProposalsByOwner',
    [M, O, { startAfter: P }],
    'listDecisionProposalsByOwner',
    [M, O, { startAfter: P }],
    [],
  ),
  forward('listDecisionProposalsByCreatedAt', [M, {}], 'listDecisionProposalsByCreatedAt', [M, {}], [proposal]),
  forward('decisionProposalEndDate', [M, '1735000000000'], 'decisionProposalEndDate', [M, '1735000000000'], '1735003600000'),
  forward('decisionProposalVotePollId', [M, P], 'decisionProposalVotePollId', [M, P], O),
  forward('decisionProposalVotePollState', [M, P], 'decisionProposalVotePollState', [M, P], pollState),
  forward(
    'decisionProposalMasternodeVote',
    [M, P, PRO],
    'decisionProposalMasternodeVote',
    [M, P, PRO],
    { choice: 'yes', timesVoted: 2 },
  ),
  forward(
    'createDecisionProposal',
    [M, W, I, { title: 'T', description: 'D', passPercent: 60, minimumTurnoutPercent: 10, endDateMs: '1736000000000' }],
    'createDecisionProposal',
    [M, W, I, { title: 'T', description: 'D', passPercent: 60, minimumTurnoutPercent: 10, endDateMs: '1736000000000' }],
    { id: P, documentJson: '{"$id":"x"}' },
  ),
  forward(
    'createDecisionProposalWithWaitResult',
    [M, W, I, { title: 'T', description: 'D', passPercent: 60, minimumTurnoutPercent: 10, endDateMs: '1736000000000' }],
    'createDecisionProposalWithWaitResult',
    [M, W, I, { title: 'T', description: 'D', passPercent: 60, minimumTurnoutPercent: 10, endDateMs: '1736000000000' }],
    { value: { id: P, documentJson: '{"$id":"x"}' }, evidence: written('document_create') },
  ),
  forward(
    'editDecisionProposal',
    [M, W, I, P, { title: 'New title', url: { kind: 'remove' } }],
    'editDecisionProposal',
    [M, W, I, P, { title: 'New title', url: { kind: 'remove' } }],
    '{"$revision":2}',
  ),
  forward(
    'editDecisionProposalWithWaitResult',
    [M, W, I, P, { title: 'New title', url: { kind: 'remove' } }],
    'editDecisionProposalWithWaitResult',
    [M, W, I, P, { title: 'New title', url: { kind: 'remove' } }],
    { value: '{"$revision":2}', evidence: written('document_replace') },
  ),
  forward(
    'castDecisionProposalVote',
    [M, P, 'abstain', voter],
    'castDecisionProposalVote',
    [M, P, 'abstain', voter],
    undefined,
  ),
  forward(
    'castDecisionProposalVoteWithWaitResult',
    [M, P, 'abstain', voter],
    'castDecisionProposalVoteWithWaitResult',
    [M, P, 'abstain', voter],
    available(voteEvidence),
  ),
  forward(
    'castDecisionProposalVoteWithWaitResult',
    [M, P, 'yes', voter],
    'castDecisionProposalVoteWithWaitResult',
    [M, P, 'yes', voter],
    { kind: 'notWritten' } satisfies WaitEvidenceResult,
    'a vote that went through with no evidence',
  ),

  // Multiple choice proposals
  forward('fetchMultipleChoiceProposal', [M, P], 'fetchMultipleChoiceProposal', [M, P], multipleChoice),
  forward(
    'listMultipleChoiceProposalsByOwner',
    [M, O, { limit: 5 }],
    'listMultipleChoiceProposalsByOwner',
    [M, O, { limit: 5 }],
    [multipleChoice],
  ),
  forward(
    'listMultipleChoiceProposalsByCreatedAt',
    [M, { startAfter: P }],
    'listMultipleChoiceProposalsByCreatedAt',
    [M, { startAfter: P }],
    [],
  ),
  forward('multipleChoiceProposalVote', [M, P], 'multipleChoiceProposalVote', [M, P], {
    choices: [{ id: O, choice: null, voteTally: 4 }],
    abstainVoteTally: null,
    noneOfTheChoicesVoteTally: 1,
    result: { outcome: 'keptChoice', keptChoiceId: O, finalizationBlock: block },
  }),
  forward('multipleChoiceProposalKeptChoice', [M, P], 'multipleChoiceProposalKeptChoice', [M, P], null),
  forward(
    'multipleChoiceProposalMasternodeVote',
    [M, P, PRO],
    'multipleChoiceProposalMasternodeVote',
    [M, P, PRO],
    { kind: 'choice', choiceId: O },
  ),
  forward('multipleChoiceProposalProcessingFee', [M], 'multipleChoiceProposalProcessingFee', [M], '20000000000'),
  forward(
    'multipleChoiceProposalChoiceFundToJoin',
    [M, P],
    'multipleChoiceProposalChoiceFundToJoin',
    [M, P],
    '1000000000',
  ),
  forward(
    'createMultipleChoiceProposal',
    [M, W, I, { title: 'Which logo?', url: 'https://example.org', open: false }],
    'createMultipleChoiceProposal',
    [M, W, I, { title: 'Which logo?', url: 'https://example.org', open: false }],
    { id: P, documentJson: '{}' },
  ),
  forward(
    'createMultipleChoiceProposalWithWaitResult',
    [M, W, I, { title: 'Which logo?', url: 'https://example.org', open: false }],
    'createMultipleChoiceProposalWithWaitResult',
    [M, W, I, { title: 'Which logo?', url: 'https://example.org', open: false }],
    { value: { id: P, documentJson: '{}' }, evidence: written('document_create') },
  ),
  forward(
    'editMultipleChoiceProposal',
    [M, W, I, P, { descriptionDocument: { kind: 'set', value: { id: P, contractId: O, documentType: 'note' } } }],
    'editMultipleChoiceProposal',
    [M, W, I, P, { descriptionDocument: { kind: 'set', value: { id: P, contractId: O, documentType: 'note' } } }],
    '{}',
  ),
  forward(
    'editMultipleChoiceProposalWithWaitResult',
    [M, W, I, P, { descriptionDocument: { kind: 'set', value: { id: P, contractId: O, documentType: 'note' } } }],
    'editMultipleChoiceProposalWithWaitResult',
    [M, W, I, P, { descriptionDocument: { kind: 'set', value: { id: P, contractId: O, documentType: 'note' } } }],
    { value: '{}', evidence: written('document_replace') },
  ),
  forward(
    'enterMultipleChoiceProposalChoice',
    [M, W, I, P, { title: 'Blue' }],
    'enterMultipleChoiceProposalChoice',
    [M, W, I, P, { title: 'Blue' }],
    { id: O, documentJson: '{}' },
  ),
  forward(
    'enterMultipleChoiceProposalChoiceWithWaitResult',
    [M, W, I, P, { title: 'Blue' }],
    'enterMultipleChoiceProposalChoiceWithWaitResult',
    [M, W, I, P, { title: 'Blue' }],
    { value: { id: O, documentJson: '{}' }, evidence: written('document_create') },
  ),
  forward(
    'castMultipleChoiceProposalVote',
    [M, P, { kind: 'noneOfTheChoices' }, voter],
    'castMultipleChoiceProposalVote',
    [M, P, { kind: 'noneOfTheChoices' }, voter],
    undefined,
  ),
  forward(
    'castMultipleChoiceProposalVoteWithWaitResult',
    [M, P, { kind: 'noneOfTheChoices' }, voter],
    'castMultipleChoiceProposalVoteWithWaitResult',
    [M, P, { kind: 'noneOfTheChoices' }, voter],
    available({ ...voteEvidence, stateBeforeBlock: { type: 'notInResponse' } }),
  ),

  // Contested resources
  forward('normalizeDpnsLabel', [M, 'Alice'], 'normalizeDpnsLabel', [M, 'Alice'], 'a11ce'),
  forward('contestedIndexValueText', ['0xf0rd'], 'contestedIndexValueText', ['0xf0rd'], '\\0xf0rd'),
  forward('fetchContestVoteState', [M, W, I, 'a11ce'], 'fetchContestVoteState', [M, W, I, 'a11ce'], {
    label: 'a11ce',
    endTimeMs: '1736000000000',
    contenders: [{ identityId: I, voteTally: 3 }],
    abstainVotes: 0,
    lockVotes: 1,
    winner: { kind: 'none' },
  }),
  forward('castContestedResourceVote', [M, castArgs], 'castContestedResourceVote', [M, castArgs], undefined),
  forward(
    'castContestedResourceVoteWithWaitResult',
    [M, castArgs],
    'castContestedResourceVoteWithWaitResult',
    [M, castArgs],
    available({ ...voteEvidence, receipt: null, executionProved: false, stateBeforeBlock: { type: 'notReadable' } }),
  ),
  forward(
    'castContestedResourceVoteWithWaitResult',
    [M, castArgs],
    'castContestedResourceVoteWithWaitResult',
    [M, castArgs],
    { kind: 'unreadable', reason: 'wait_result.metadata: missing' } satisfies WaitEvidenceResult,
    'a vote that went through with evidence that did not read',
  ),
  forward(
    'castMasternodeContestedResourceVote',
    [M, W, walletVoteArgs],
    'castMasternodeContestedResourceVote',
    [M, W, walletVoteArgs],
    2,
  ),
  forward(
    'castMasternodeContestedResourceVoteWithWaitResult',
    [M, W, walletVoteArgs],
    'castMasternodeContestedResourceVoteWithWaitResult',
    [M, W, walletVoteArgs],
    { value: 2, evidence: written('masternode_vote') },
  ),

  // Masternode voting keys
  forward('masternodeVotingAddress', [M, 'aa'.repeat(32)], 'masternodeVotingAddress', [M, 'aa'.repeat(32)], ADDRESS),
  forward('loadMasternodeForVoting', [M, PRO, ADDRESS], 'loadMasternodeForVoting', [M, PRO, ADDRESS], {
    kind: 'loaded',
    role: 'owner',
    identityId: I,
    identityJson: '{}',
    votingKeyCheck: { kind: 'valid' },
  }),
  forward(
    'loadMasternodeForVoting',
    [M, PRO, null],
    'loadMasternodeForVoting',
    [M, PRO, null],
    { kind: 'refused', message: 'not a masternode', votingKeyRefusedFor: null },
    'no voting key given',
  ),
  forward(
    'checkMasternodeVotingKey',
    [M, PRO, ADDRESS],
    'checkMasternodeVotingKey',
    [M, PRO, ADDRESS],
    { kind: 'undetermined', message: 'fetch failed' },
  ),
  forward(
    'loadAndStoreMasternodeIdentity',
    [M, storeIdentityArgs],
    'loadAndStoreMasternodeIdentity',
    [M, storeIdentityArgs],
    {
      kind: 'saved',
      role: 'owner',
      identityId: I,
      votingKeyCheck: { kind: 'valid' },
      key: { kind: 'stored', identifier: `mnvoting.${I}.${ADDRESS}` },
      checkRecorded: true,
    },
  ),
  forward(
    'loadAndStoreMasternodeIdentity',
    [M, { proTxHash: PRO, identityType: 'masternode', votingPrivateKey: 'aa'.repeat(32) }],
    'loadAndStoreMasternodeIdentity',
    [M, { proTxHash: PRO, identityType: 'masternode', votingPrivateKey: 'aa'.repeat(32) }],
    { kind: 'refused', message: 'not a masternode', votingKeyRefusedFor: null, checkRecorded: true },
    'no alias, a refused load',
  ),
  forward('storedMasternodeVoters', [M], 'storedMasternodeVoters', [M], []),
  forward('storedMasternodeVotingAddress', [M, voter], 'storedMasternodeVotingAddress', [M, voter], ADDRESS),
  forward(
    'storeMasternodeKey',
    [M, I, 'payout', 'aa'.repeat(32)],
    'storeMasternodeKey',
    [M, I, 'payout', 'aa'.repeat(32)],
    { kind: 'alreadyStored', identifier: 'special_key_payout' },
  ),

  // Voting queries
  forward(
    'contestedResources',
    [M, { dataContractId: O, documentTypeName: 'domain', indexName: 'parentNameAndLabel', startIndexValues: ['dash'], orderAscending: true }],
    'contestedResources',
    [M, { dataContractId: O, documentTypeName: 'domain', indexName: 'parentNameAndLabel', startIndexValues: ['dash'], orderAscending: true }],
    '[{"id":"a11ce","index_values":["dash","a11ce"]}]',
  ),
  forward(
    'contestedResourceVoteState',
    [M, voteStateArgs],
    'contestedResourceVoteState',
    [M, voteStateArgs],
    '{"contenders":[]}',
  ),
  forward(
    'contestedResourceVotersForIdentity',
    [M, { ...poll, contestantId: O, orderAscending: false }],
    'contestedResourceVotersForIdentity',
    [M, { ...poll, contestantId: O, orderAscending: false }],
    null,
    'Android with no data',
  ),
  forward(
    'contestedResourceIdentityVotes',
    [M, { identityId: O, limit: 10, startAfter: O, orderAscending: true }],
    'contestedResourceIdentityVotes',
    [M, { identityId: O, limit: 10, startAfter: O, orderAscending: true }],
    '[]',
  ),
  forward(
    'votePollsByEndDate',
    [M, { startTimeMs: '1734567890123', orderAscending: true }],
    'votePollsByEndDate',
    [M, { startTimeMs: '1734567890123', orderAscending: true }],
    '[{"timestamp":18446744073709551615,"vote_polls":[]}]',
    'text keeps a 64-bit number exact',
  ),
];
