/**
 * The voting screens' own logic, what the reference apps do in app code:
 * the session identity crosses as base58 where the voting calls take it, a
 * listed proposal opens with its id, a loaded masternode is remembered and
 * fills a vote's voter, a contest votes on ["dash", <encoded label>], and
 * the emergency switches are worded from the SDK's values only.
 *
 * @format
 */

import {
  open,
  output,
  press,
  renderApp,
  shownTestIds,
  text,
  type,
  unmountApp,
  inputValue,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import {
  base58FromHex,
  flipShareText,
  reverseHexBytes,
  switchTitle,
} from '../src/screens/voting/support';

const IDENTITY = 'bb'.repeat(32);
const IDENTITY_BASE58 = 'DdqGmK5uamYN5vmuZrzpQhKeehLdwtPLVJdhu5P2iJKC';
const PROPOSAL = 'Ac4wfhBLDXYfrdXeqBhVz2fW6rTNTKgxNhUwPbkbbxDT';
const PRO_TX = 'ee'.repeat(32);

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', IDENTITY);
});

afterEach(unmountApp);

test('should convert ids as the reference apps do, and pass anything else on as typed', () => {
  expect(base58FromHex(IDENTITY)).toBe(IDENTITY_BASE58);
  expect(
    base58FromHex(
      'e668c659af66aee1e72c186dde7b5b7e0a1d712a09c40d5721f622bf53c53155',
    ),
  ).toBe('GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec');
  expect(base58FromHex('0000' + 'ab'.repeat(30))).toBe(
    '11bQ6PnPGdxf4fnoorSn1WM221zEU4AnUHpS8At39vi',
  );
  expect(base58FromHex('not hex')).toBe('not hex');
  expect(base58FromHex('')).toBe('');

  expect(reverseHexBytes('0102ff')).toBe('ff0201');
  expect(reverseHexBytes('xyz')).toBe('xyz');

  expect(switchTitle('stopTransfersToCore')).toBe('Stop Transfers To Core');
  expect(flipShareText(29, 100)).toBe('Flipped by 29 of 100 evonodes (29%)');
  expect(flipShareText(2, 3)).toBe('Flipped by 2 of 3 evonodes (66.6%)');
  expect(flipShareText(0, 0)).toBe('No evonode has flipped it');
});

test('should list own proposals by the session identity in base58, and open a proposal from its row', async () => {
  const proposal = {
    id: PROPOSAL,
    ownerId: IDENTITY_BASE58,
    revision: null,
    createdAtMs: null,
    updatedAtMs: null,
    title: 'Raise the limit?',
    description: 'Yes raises it.',
    url: null,
    passPercent: 60,
    minimumTurnoutPercent: 10,
    endDateMs: '1736000000000',
  };
  nativeModule.listDecisionProposalsByOwner.mockResolvedValue([proposal]);
  nativeModule.fetchDecisionProposal.mockResolvedValue(proposal);
  await open('decisionProposals');

  await type('decisionProposals-limit-input', '20');
  await press('listDecisionProposalsByOwner-button');
  await press('decisionProposals-row-0');

  expect(shownTestIds().has('screen-decisionProposal')).toBe(true);
  expect(inputValue('decisionProposal-proposalId-input')).toBe(PROPOSAL);
  await press('fetchDecisionProposal-button');

  expect(nativeCalls()).toStrictEqual({
    listDecisionProposalsByOwner: [['m', IDENTITY_BASE58, { limit: 20 }]],
    fetchDecisionProposal: [['m', PROPOSAL]],
  });
});

test("should remember a loaded masternode and fill a vote's voter with it", async () => {
  nativeModule.loadMasternodeForVoting.mockResolvedValue({
    kind: 'loaded',
    role: 'voter',
    identityId: 'cc'.repeat(32),
    identityJson: '{}',
    votingKeyCheck: { kind: 'valid' },
  });
  nativeModule.castDecisionProposalVote.mockResolvedValue(undefined);
  await open('masternodeLoad');
  await type('masternodeLoad-proTxHash-input', PRO_TX);
  await press('loadMasternodeForVoting-button');
  expect(inputValue('storeMasternodeKey-identityId-input')).toBe(
    'cc'.repeat(32),
  );

  await open('decisionProposal', { proposalId: PROPOSAL });
  await press('castDecisionProposalVote-voter-row-0');
  await press('castDecisionProposalVote-choice-no');
  await press('castDecisionProposalVote-button');

  expect(nativeCalls()).toStrictEqual({
    loadMasternodeForVoting: [['m', PRO_TX, null]],
    castDecisionProposalVote: [
      ['m', PROPOSAL, 'no', { identityId: 'cc'.repeat(32), proTxHash: PRO_TX }],
    ],
  });
});

test('should store a loaded masternode with its voting key in one call, then vote with it by identity id', async () => {
  nativeModule.loadAndStoreMasternodeIdentity.mockResolvedValue({
    kind: 'saved',
    role: 'voter',
    identityId: 'cc'.repeat(32),
    votingKeyCheck: { kind: 'valid' },
    key: { kind: 'stored', identifier: 'mnvoting.x' },
    checkRecorded: true,
  });
  nativeModule.castMultipleChoiceProposalVote.mockResolvedValue(undefined);
  await open('masternodeLoad');
  await type('masternodeLoad-proTxHash-input', PRO_TX);
  await type('masternodeLoad-votingKey-input', 'aa'.repeat(32));
  await press('loadAndStoreMasternodeIdentity-identityType-evonode');
  await type('loadAndStoreMasternodeIdentity-alias-input', 'node');
  await press('loadAndStoreMasternodeIdentity-button');
  expect(text('loadAndStoreMasternodeIdentity-row-0-title')).toBe(
    'Stored the voter identity',
  );
  expect(text('loadAndStoreMasternodeIdentity-row-1-title')).toBe(
    'Voting key: stored',
  );
  expect(inputValue('storeMasternodeKey-identityId-input')).toBe(
    'cc'.repeat(32),
  );

  await open('multipleChoiceProposal', { proposalId: PROPOSAL });
  await press('castMultipleChoiceProposalVote-voter-row-0');
  await press('castMultipleChoiceProposalVote-answer-abstain');
  await press('castMultipleChoiceProposalVote-button');

  expect(nativeCalls()).toStrictEqual({
    loadAndStoreMasternodeIdentity: [
      [
        'm',
        {
          proTxHash: PRO_TX,
          identityType: 'evonode',
          votingPrivateKey: 'aa'.repeat(32),
          alias: 'node',
        },
      ],
    ],
    castMultipleChoiceProposalVote: [
      [
        'm',
        PROPOSAL,
        { kind: 'abstain' },
        { identityId: 'cc'.repeat(32), proTxHash: PRO_TX },
      ],
    ],
  });
});

test('should not offer a stored identity whose entered key was not stored as a voter', async () => {
  const saved = (identityId: string, key: object) => ({
    kind: 'saved',
    role: 'owner',
    identityId,
    votingKeyCheck: { kind: 'valid' },
    key,
    checkRecorded: false,
  });
  nativeModule.loadAndStoreMasternodeIdentity
    .mockResolvedValueOnce(
      saved('ef'.repeat(32), { kind: 'stored', identifier: 'mnvoting.y' }),
    )
    .mockResolvedValueOnce(
      saved('dd'.repeat(32), {
        kind: 'conflicting',
        storedKeyDigest: 'ab'.repeat(32),
      }),
    );
  await open('masternodeLoad');
  await type('masternodeLoad-proTxHash-input', PRO_TX);
  await type('masternodeLoad-votingKey-input', 'aa'.repeat(32));
  await press('loadAndStoreMasternodeIdentity-button');
  await press('loadAndStoreMasternodeIdentity-button');
  expect(text('loadAndStoreMasternodeIdentity-row-1-title')).toBe(
    'Voting key: conflicting',
  );
  expect(text('loadAndStoreMasternodeIdentity-row-2-title')).toBe(
    'Key check: valid',
  );
  expect(inputValue('storeMasternodeKey-identityId-input')).toBe(
    'dd'.repeat(32),
  );

  await open('decisionProposal', { proposalId: PROPOSAL });
  const voterRows = [...shownTestIds()].filter(id =>
    /^castDecisionProposalVote-voter-row-\d+-title$/.test(id),
  );
  const titles = voterRows.map(row => text(row));
  expect(titles.some(title => title.includes('efefefef'))).toBe(true);
  expect(titles.some(title => title.includes('dddddddd'))).toBe(false);
});

test('should forget a stored voter when a reload of it keeps another key', async () => {
  const saved = (key: object) => ({
    kind: 'saved',
    role: 'owner',
    identityId: 'ab'.repeat(32),
    votingKeyCheck: { kind: 'valid' },
    key,
    checkRecorded: true,
  });
  nativeModule.loadAndStoreMasternodeIdentity
    .mockResolvedValueOnce(saved({ kind: 'stored', identifier: 'mnvoting.z' }))
    .mockResolvedValueOnce(
      saved({ kind: 'conflicting', storedKeyDigest: 'cd'.repeat(32) }),
    );
  const voterTitles = async () => {
    await open('decisionProposal', { proposalId: PROPOSAL });
    return [...shownTestIds()]
      .filter(id => /^castDecisionProposalVote-voter-row-\d+-title$/.test(id))
      .map(id => text(id));
  };
  await open('masternodeLoad');
  await type('masternodeLoad-proTxHash-input', PRO_TX);
  await type('masternodeLoad-votingKey-input', 'aa'.repeat(32));
  await press('loadAndStoreMasternodeIdentity-button');
  expect(
    (await voterTitles()).some(title => title.includes('abababab')),
  ).toBe(true);

  await open('masternodeLoad');
  await type('masternodeLoad-proTxHash-input', PRO_TX);
  await type('masternodeLoad-votingKey-input', 'bb'.repeat(32));
  await press('loadAndStoreMasternodeIdentity-button');
  expect(
    (await voterTitles()).some(title => title.includes('abababab')),
  ).toBe(false);
});

test('should leave an empty alias out and remember nothing when the load refuses', async () => {
  nativeModule.loadAndStoreMasternodeIdentity.mockResolvedValue({
    kind: 'refused',
    message: 'not a masternode',
    votingKeyRefusedFor: null,
    checkRecorded: false,
  });
  await open('masternodeLoad');
  await type('masternodeLoad-proTxHash-input', PRO_TX);
  await type('masternodeLoad-votingKey-input', 'aa'.repeat(32));
  await press('loadAndStoreMasternodeIdentity-button');
  expect(text('loadAndStoreMasternodeIdentity-row-0-title')).toBe(
    'Refused (not recorded: the stored key could not be read; unlock and load again)',
  );
  expect(inputValue('storeMasternodeKey-identityId-input')).toBe('');

  expect(nativeCalls()).toStrictEqual({
    loadAndStoreMasternodeIdentity: [
      [
        'm',
        {
          proTxHash: PRO_TX,
          identityType: 'masternode',
          votingPrivateKey: 'aa'.repeat(32),
        },
      ],
    ],
  });
});

test('should vote on a contest at ["dash", <encoded label>], for a contender tapped in base58', async () => {
  nativeModule.normalizeDpnsLabel.mockResolvedValue('0xf0rd');
  nativeModule.contestedIndexValueText.mockResolvedValue('\\0xf0rd');
  nativeModule.fetchContestVoteState.mockResolvedValue({
    label: '0xf0rd',
    endTimeMs: '1736000000000',
    contenders: [
      { identityId: 'aa'.repeat(32), voteTally: 1 },
      { identityId: IDENTITY, voteTally: 5 },
    ],
    abstainVotes: 0,
    lockVotes: 0,
    winner: { kind: 'none' },
  });
  nativeModule.castContestedResourceVote.mockResolvedValue(undefined);
  await open('contestDetail');

  await type('normalizeDpnsLabel-label-input', 'Oxford');
  await press('normalizeDpnsLabel-button');
  await press('contestedIndexValueText-button');
  await press('fetchContestVoteState-button');
  expect(text('fetchContestVoteState-row-0-title')).toContain('5 votes (you)');
  await press('fetchContestVoteState-row-0');
  await type('castContestedResourceVote-voterIdentityId-input', IDENTITY);
  await type('castContestedResourceVote-voterProTxHash-input', PRO_TX);
  await press('castContestedResourceVote-button');

  expect(nativeCalls()).toStrictEqual({
    normalizeDpnsLabel: [['m', 'Oxford']],
    contestedIndexValueText: [['0xf0rd']],
    fetchContestVoteState: [['m', 'w', IDENTITY, '0xf0rd']],
    castContestedResourceVote: [
      [
        'm',
        {
          dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
          documentTypeName: 'domain',
          indexName: 'parentNameAndLabel',
          indexValues: ['dash', '\\0xf0rd'],
          choice: { kind: 'towardsIdentity', identityId: IDENTITY_BASE58 },
          voter: { identityId: IDENTITY, proTxHash: PRO_TX },
        },
      ],
    ],
  });
});

test('should cast each vote with its wait evidence from the same fields, and show the evidence as it came', async () => {
  const evidence = {
    kind: 'available',
    evidence: {
      guarantee: { type: 'affectedState' },
      executionProved: true,
      ownerBalance: null,
      metadata: { height: '120' },
      receipt: { blockHeight: '120', code: 0, gasUsed: '1000' },
      stateBeforeBlock: { type: 'notInResponse' },
    },
  };
  const calls = [
    'castContestedResourceVoteWithWaitResult',
    'castDecisionProposalVoteWithWaitResult',
    'castMultipleChoiceProposalVoteWithWaitResult',
  ];
  for (const call of calls) {
    nativeModule[call].mockResolvedValue(evidence);
  }
  const voter = { identityId: IDENTITY, proTxHash: PRO_TX };

  await open('contestDetail', { label: 'a11ce' });
  await press('contestDetail-choice-lock');
  await type('castContestedResourceVote-voterIdentityId-input', IDENTITY);
  await type('castContestedResourceVote-voterProTxHash-input', PRO_TX);
  await press('castContestedResourceVoteWithWaitResult-button');
  expect(output(calls[0])).toMatchObject({ ok: true, value: evidence });

  await open('decisionProposal', { proposalId: PROPOSAL });
  await type('castDecisionProposalVote-voterIdentityId-input', IDENTITY);
  await type('castDecisionProposalVote-voterProTxHash-input', PRO_TX);
  await press('castDecisionProposalVote-choice-no');
  await press('castDecisionProposalVoteWithWaitResult-button');
  expect(output(calls[1])).toMatchObject({ ok: true, value: evidence });

  await open('multipleChoiceProposal', { proposalId: PROPOSAL });
  await type('castMultipleChoiceProposalVote-voterIdentityId-input', IDENTITY);
  await type('castMultipleChoiceProposalVote-voterProTxHash-input', PRO_TX);
  await press('castMultipleChoiceProposalVote-answer-choice');
  await type('castMultipleChoiceProposalVote-choiceId-input', PROPOSAL);
  await press('castMultipleChoiceProposalVoteWithWaitResult-button');
  expect(output(calls[2])).toMatchObject({ ok: true, value: evidence });

  expect(nativeCalls()).toStrictEqual({
    castContestedResourceVoteWithWaitResult: [
      [
        'm',
        {
          dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
          documentTypeName: 'domain',
          indexName: 'parentNameAndLabel',
          indexValues: ['dash', 'a11ce'],
          choice: { kind: 'lock' },
          voter,
        },
      ],
    ],
    castDecisionProposalVoteWithWaitResult: [['m', PROPOSAL, 'no', voter]],
    castMultipleChoiceProposalVoteWithWaitResult: [
      ['m', PROPOSAL, { kind: 'choice', choiceId: PROPOSAL }, voter],
    ],
  });
});

test('should show a vote that went through with no evidence as done, with the reason', async () => {
  const none = { kind: 'notWritten' };
  const unreadable = { kind: 'unreadable', reason: 'wait_result.metadata: missing' };
  nativeModule.castDecisionProposalVoteWithWaitResult.mockResolvedValueOnce(none).mockResolvedValueOnce(unreadable);

  await open('decisionProposal', { proposalId: PROPOSAL });
  await type('castDecisionProposalVote-voterIdentityId-input', IDENTITY);
  await type('castDecisionProposalVote-voterProTxHash-input', PRO_TX);
  await press('castDecisionProposalVoteWithWaitResult-button');
  expect(output('castDecisionProposalVoteWithWaitResult')).toMatchObject({ call: 1, ok: true, value: none });
  await press('castDecisionProposalVoteWithWaitResult-button');
  expect(output('castDecisionProposalVoteWithWaitResult')).toMatchObject({ call: 2, ok: true, value: unreadable });
});

test('should word the emergency switches from the SDK values only', async () => {
  nativeModule.fetchEmergencySwitches.mockResolvedValue({
    protocolVersion: 16,
    blockHeight: '120',
    blockTimeMs: '1734567890123',
    switches: [
      {
        emergencySwitch: 'stopTransfersToCore',
        id: 0,
        flippedEvonodes: 75,
        totalEvonodes: 100,
        pauseTiersFired: 3,
        pausedUntilMs: '1734600000000',
        paused: false,
        offSinceMs: '1734567000000',
        off: true,
      },
    ],
  });
  await open('emergencySwitches');
  await press('fetchEmergencySwitches-button');

  expect(text('emergencySwitches-row-0-title')).toContain(
    'Stop Transfers To Core: Off since',
  );
  expect(shownTestIds().has('emergencySwitches-summary')).toBe(true);
});
