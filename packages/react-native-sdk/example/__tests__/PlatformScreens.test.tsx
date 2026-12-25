/**
 * The platform area's screens under Settings: its rows of Platform queries,
 * the block explorer and its detail, the transition status checker, run all, the
 * keychain explorer and the event log export. Each press of a call's button
 * is one native call with the form's raw values and the session's handles.
 *
 * @format
 */

import fs from 'fs';
import path from 'path';
import { Platform, Share } from 'react-native';
import {
  allByTestId,
  inputValue,
  open,
  press,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  emitNativeEvent,
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { RESULTS } from '../jest/results/platform';
import { homeOf } from '../src/navigation/registry';
import { base58OfHex } from '../src/screens/identities/format';
import { diagnosticQueries, TEST_DATA } from '../src/screens/platform/diagnosticQueries';

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
});

afterEach(unmountApp);

/** This area's query screens, rows of the Settings section `Platform queries`. */
const QUERY_SCREENS = [
  'platformProtocolQueries',
  'platformEpochQueries',
  'platformBlocks',
  'platformSystemQueries',
  'platformTransitionStatus',
];

test('should list every query screen of the area in the Settings section Platform queries and open one from its row', async () => {
  const settings = homeOf('settings');
  const queries = settings.find(({ section }) => section === 'Platform queries');
  expect(queries?.entries.map(({ key }) => key)).toEqual(
    expect.arrayContaining(QUERY_SCREENS),
  );
  const diagnostics = settings.find(({ section }) => section === 'Diagnostics');
  expect(diagnostics?.entries.map(({ key }) => key)).toContain(
    'platformDiagnostics',
  );

  await press('tab-settings');
  for (const key of [...QUERY_SCREENS, 'platformDiagnostics']) {
    expect(shownTestIds().has(`open-${key}`)).toBe(true);
  }
  await press('open-platformSystemQueries');
  expect(shownTestIds().has('screen-platformSystemQueries')).toBe(true);
  expect(text('header-title')).toBe('System & utility');
  expect(nativeCalls()).toStrictEqual({});
});

test("should show the SDK's JSON text unchanged, 64-bit numbers included", async () => {
  const epochs = '[{"first_block_height":18446744073709551615,"index":1}]';
  nativeModule.getEpochsInfo.mockResolvedValue(epochs);
  await open('platformEpochQueries');

  await press('getEpochsInfo-button');

  expect(JSON.parse(text('getEpochsInfo-output')).value).toBe(epochs);
});

test('should list the blocks read and push a block with its transitions, then read an owner there', async () => {
  nativeModule.getBlocks.mockResolvedValue(RESULTS.getBlocks);
  nativeModule.getOwnerTransactionsInBlock.mockResolvedValue(
    RESULTS.getOwnerTransactionsInBlock,
  );
  await open('platformBlocks');
  await type('getBlocks-startHeight-input', '42');
  await type('getBlocks-count-input', '1');

  await press('getBlocks-button');
  expect(text('block-row-42-title')).toBe('Block 42');
  await press('block-row-42');

  expect(shownTestIds().has('screen-platformBlockDetail')).toBe(true);
  expect(text('block-detail-height')).toBe('42');
  expect(text('block-detail-time')).toBe('2023-11-14T22:13:20.000Z');
  expect(shownTestIds().has(`block-transaction-${'cd'.repeat(32)}`)).toBe(
    true,
  );
  expect(inputValue('getOwnerTransactionsInBlock-height-input')).toBe('42');

  await type('getOwnerTransactionsInBlock-ownerId-input', 'owner');
  await press('getOwnerTransactionsInBlock-button');

  expect(nativeCalls()).toStrictEqual({
    getBlocks: [['m', '42', 1]],
    getOwnerTransactionsInBlock: [['m', '42', 'owner']],
  });
  expect(shownTestIds().has(`owner-transaction-${'cd'.repeat(32)}`)).toBe(
    true,
  );
});

test('should pass the epoch and evonode forms as typed and leave out what is left empty', async () => {
  await open('platformEpochQueries');
  await type('getEpochsInfo-count-input', '');
  await press('getEpochsInfo-ascending-false');
  await press('getEpochsInfo-button');
  await press('getEvonodesProposedEpochBlocksByIds-button');
  await type('getEvonodesProposedEpochBlocksByIds-ids-input', 'a, b');
  await press('getEvonodesProposedEpochBlocksByIds-button');
  await type('getEvonodesProposedEpochBlocksByRange-limit-input', '');
  await type('getEvonodesProposedEpochBlocksByRange-startAt-input', 'c');
  await press('getEvonodesProposedEpochBlocksByRange-orderAscending-omitted');
  await press('getEvonodesProposedEpochBlocksByRange-button');

  expect(nativeCalls()).toStrictEqual({
    getEpochsInfo: [['m', { ascending: false }]],
    getEvonodesProposedEpochBlocksByIds: [
      ['m', 5, [TEST_DATA.evonodeId]],
      ['m', 5, ['a', 'b']],
    ],
    getEvonodesProposedEpochBlocksByRange: [['m', { epoch: 100, startAt: 'c' }]],
  });
});

test('should say the transition outcome in words', async () => {
  nativeModule.getStateTransitionStatusByHash.mockResolvedValue(
    RESULTS.getStateTransitionStatusByHash,
  );
  await open('platformTransitionStatus');
  await type('getStateTransitionStatusByHash-transitionHash-input', 'ab');

  await press('getStateTransitionStatusByHash-button');

  expect(nativeCalls()).toStrictEqual({
    getStateTransitionStatusByHash: [['m', 'ab']],
  });
  expect(text('transition-outcome-headline')).toBe('In block 42');
  expect(text('transition-outcome-transaction')).toBe(
    'IdentityCreditTransfer: executed',
  );
});

test('should run every query of the area once, with the reference inputs, and count what passed', async () => {
  const queries = diagnosticQueries();
  for (const { name } of queries) {
    nativeModule[name].mockResolvedValue(null);
  }
  nativeModule.getCurrentEpoch.mockRejectedValue(new Error('no epoch'));
  await open('platformDiagnostics');

  await press('runAllQueries-button');
  await settle(() => new Promise(resolve => setTimeout(resolve, 0)));

  const calls = nativeCalls();
  expect(Object.keys(calls).sort()).toStrictEqual(
    queries.map(({ name }) => name).sort(),
  );
  for (const name of Object.keys(calls)) {
    expect(calls[name]).toHaveLength(1);
  }
  expect(calls.getProtocolVersionUpgradeVoteStatus).toStrictEqual([
    ['m', null, 5],
  ]);
  expect(calls.getPrefundedSpecializedBalance).toStrictEqual([
    ['m', TEST_DATA.prefundedSpecializedBalanceId],
  ]);
  expect(text('runAllQueries-status')).toBe(
    `passed ${queries.length - 1}/${queries.length}`,
  );
  expect(text('runAllQueries-result-getCurrentEpoch-title')).toContain(
    'failed: getCurrentEpoch',
  );
});

/** The SDK refuses to count a type whose contract does not make it countable. */
test('should count a document type that the Document History contract declares countable', async () => {
  nativeModule.countDocuments.mockResolvedValue(null);
  await diagnosticQueries()
    .find(({ name }) => name === 'countDocuments')
    ?.run('m');
  const { countableContractId: contractId, countableDocumentType: documentType } = TEST_DATA;
  expect(nativeCalls().countDocuments).toStrictEqual([['m', { contractId, documentType }]]);

  const contract = path.join(__dirname, '../../../document-history-contract');
  const source = fs.readFileSync(path.join(contract, 'src/lib.rs'), 'utf8');
  const bytes = /const ID_BYTES: \[u8; 32\] = \[([\d,\s]+)\]/.exec(source)?.[1] ?? '';
  const idHex = (bytes.match(/\d+/g) ?? [])
    .map(byte => Number(byte).toString(16).padStart(2, '0'))
    .join('');
  expect(contractId).toBe(base58OfHex(idHex));
  const schema = JSON.parse(
    fs.readFileSync(
      path.join(contract, 'schema/v1/document-history-contract-documents.json'),
      'utf8',
    ),
  );
  expect(schema[documentType].documentsCountable).toBe(true);
});

test('should run only the queries the platform SDK has', () => {
  const names = diagnosticQueries().map(({ name }) => name);
  if (Platform.OS === 'ios') {
    expect(names).toEqual(
      expect.arrayContaining(['getFinalizedEpochInfos', 'getStatus']),
    );
    expect(names).not.toContain('sdkVersion');
  } else {
    expect(names).toEqual(expect.arrayContaining(['sdkVersion', 'hasShielded']));
    expect(names).not.toContain('getFinalizedEpochInfos');
    expect(names).not.toContain('getStatus');
  }
});

test('should fill the service from keychainService and open an item without its value', async () => {
  nativeModule.keychainService.mockResolvedValue(RESULTS.keychainService);
  nativeModule.listKeychainItems.mockResolvedValue(RESULTS.listKeychainItems);
  await open('platformKeychainExplorer');

  await press('keychainService-button');
  expect(inputValue('listKeychainItems-service-input')).toBe(
    'org.dashfoundation.wallet',
  );
  await press('listKeychainItems-button');
  await press('keychain-item-wallet.mnemonic.aa');

  expect(nativeCalls()).toStrictEqual({
    keychainService: [[]],
    listKeychainItems: [['org.dashfoundation.wallet']],
  });
  expect(shownTestIds().has('screen-platformKeychainItem')).toBe(true);
  expect(text('keychain-item-account')).toBe('wallet.mnemonic.aa');
  expect(text('keychain-item-created')).toBe('2023-11-14T22:13:20.000Z');
});

test('should record the events delivered while recording and share them as JSON', async () => {
  const share = jest
    .spyOn(Share, 'share')
    .mockResolvedValue({ action: 'sharedAction' });
  await open('platformLogExport');

  await press('eventLogExport-record-button');
  await settle(() =>
    emitNativeEvent({ type: 'dashPaySyncing', managerId: 'm', syncing: true }),
  );
  await press('eventLogExport-stop-button');
  await settle(() =>
    emitNativeEvent({ type: 'dashPaySyncing', managerId: 'm', syncing: false }),
  );
  expect(text('eventLogExport-status')).toBe('stopped: 1 events');

  await press('eventLogExport-share-button');

  expect(share).toHaveBeenCalledTimes(1);
  const shared = JSON.parse(share.mock.calls[0][0].message ?? '');
  expect(shared).toHaveLength(1);
  expect(shared[0].event).toStrictEqual({
    type: 'dashPaySyncing',
    managerId: 'm',
    syncing: true,
  });
  expect(JSON.parse(text('eventLogExport-output'))).toStrictEqual({
    action: 'sharedAction',
  });
  expect(nativeCalls()).toStrictEqual({});
  share.mockRestore();
});

test('should pass the quorum mode and data category chosen', async () => {
  await open('platformSdkOptions');
  await press('setQuorumMode-mode-trusted');
  await press('setQuorumMode-button');
  await open('platformDataManagement');
  await press('clearDataCategory-category-identities');
  await press('clearDataCategory-button');
  await press('countDataCategory-button');

  expect(nativeCalls()).toStrictEqual({
    setQuorumMode: [['m', 'trusted']],
    clearDataCategory: [['m', 'identities']],
    countDataCategory: [['m', 'wallets']],
  });
  expect(allByTestId('screen-platformDataManagement').length).toBeGreaterThan(
    0,
  );
});
