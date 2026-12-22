/**
 * The tokens screens: the stored token list opens a token's detail, whose
 * offered actions open their forms filled with the token; a proposal opens
 * its co-sign screen, whose sign row opens the action form in sign-existing
 * mode; and the forms send what was typed with the session's handles.
 *
 * @format
 */

import {
  inputValue,
  open,
  press,
  renderApp,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { GROUP_ACTION, STORED_TOKEN } from '../jest/results/tokens';
import { tokenPermissions } from '../src/screens/tokens/TokenDetailScreen';

const IDENTITY = 'bb'.repeat(32);

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', IDENTITY);
});

afterEach(unmountApp);

test('a stored token opens its detail, and an offered action opens its form with the token filled in', async () => {
  nativeModule.storedTokens.mockResolvedValue([STORED_TOKEN]);
  nativeModule.tokenMint.mockResolvedValue({});
  await open('tokens');

  await press('storedTokens-button');
  expect(text('storedTokens-list-row-0-title')).toBe('coin');
  await press('storedTokens-list-row-0');

  expect(shownTestIds().has('screen-token-detail')).toBe(true);
  expect(text('tokenDetail-actions-row-1-title')).toBe('mint');
  expect(text('tokenDetail-actions-row-1-subtitle')).toBe('allowed');
  expect(text('tokenDetail-actions-row-2-subtitle')).toBe('not offered: the token has no manual burning rule');

  await press('tokenDetail-actions-row-1');
  expect(shownTestIds().has('screen-token-actions')).toBe(true);
  expect(inputValue('tokenAction-contractId-input')).toBe(STORED_TOKEN.contractId);
  expect(inputValue('tokenAction-tokenPosition-input')).toBe('0');
  expect(inputValue('tokenAction-identityId-input')).toBe(IDENTITY);
  expect(inputValue('persistProvenTokenBalances-tokenRowId-input')).toBe(STORED_TOKEN.rowId);

  await type('tokenMint-amount-input', '1000');
  await press('tokenMint-button');

  expect(nativeCalls()).toStrictEqual({
    storedTokens: [['m']],
    tokenMint: [
      [
        'm',
        'w',
        {
          identityId: IDENTITY,
          contractId: STORED_TOKEN.contractId,
          tokenPosition: 0,
          publicNote: undefined,
          signingKeyId: 0,
          groupAction: undefined,
          recipientId: undefined,
          amount: '1000',
        },
      ],
    ],
  });
});

test('a proposal opens its co-sign screen, and signing it opens the action form in sign-existing mode', async () => {
  nativeModule.tokenPendingGroupActions.mockResolvedValue([GROUP_ACTION]);
  nativeModule.tokenMint.mockResolvedValue({});
  await open('token-group-actions', { contractId: STORED_TOKEN.contractId, groupContractPosition: '1' });

  await press('tokenPendingGroupActions-button');
  await press('tokenPendingGroupActions-list-row-0');

  expect(shownTestIds().has('screen-token-cosign')).toBe(true);
  await press('coSign-sign-row-0');

  expect(shownTestIds().has('screen-token-actions')).toBe(true);
  expect(inputValue('tokenMint-amount-input')).toBe('1000');
  await press('tokenMint-button');

  expect(nativeCalls().tokenMint).toStrictEqual([
    [
      'm',
      'w',
      {
        identityId: IDENTITY,
        contractId: STORED_TOKEN.contractId,
        tokenPosition: 0,
        publicNote: undefined,
        signingKeyId: 0,
        groupAction: { kind: 'signExisting', position: 1, actionId: GROUP_ACTION.actionId, actionIsProposer: false },
        recipientId: IDENTITY,
        amount: '1000',
      },
    ],
  ]);
});

test('a max supply change sends null when the value is empty, which removes the cap', async () => {
  nativeModule.tokenUpdateConfig.mockResolvedValue({ kind: 'pending' });
  await open('token-config', { contractId: STORED_TOKEN.contractId, tokenPosition: '0', action: 'updateMaxSupply' });

  await press('tokenUpdateConfig-button');
  await type('tokenUpdateConfig-value-input', '5000');
  await press('tokenUpdateConfig-button');

  expect(
    nativeCalls().tokenUpdateConfig.map(
      call => (call[2] as { change: unknown }).change,
    ),
  ).toStrictEqual([
    // `$nullFields`: the package names the null field so iOS, where React
    // Native drops it, still reads it (null-fields.ts in the package).
    { kind: 'maxSupply', maxSupply: null, $nullFields: ['maxSupply'] },
    { kind: 'maxSupply', maxSupply: '5000' },
  ]);
});

test('should ask the group queries for an included start by default, which both SDKs always make, and send false when chosen', async () => {
  nativeModule.getGroupActions.mockResolvedValue('[]');
  nativeModule.getGroupInfos.mockResolvedValue('[]');
  await open('group-queries');
  await type('groupQueries-contractId-input', STORED_TOKEN.contractId);
  await type('groupQueries-groupContractPosition-input', '0');

  await press('getGroupActions-button');
  await press('getGroupInfos-button');
  await press('groupQueries-startIncluded-false');
  await press('getGroupActions-button');

  const calls = nativeCalls();
  expect(
    calls.getGroupActions.map(
      call => (call[1] as { startActionIdIncluded: boolean }).startActionIdIncluded,
    ),
  ).toStrictEqual([true, false]);
  expect(
    calls.getGroupInfos.map(
      call =>
        (call[1] as { startGroupContractPositionIncluded: boolean })
          .startGroupContractPositionIncluded,
    ),
  ).toStrictEqual([true]);
});

test('a paused token offers resume and refuses the rule-gated actions', () => {
  const offered = tokenPermissions({ ...STORED_TOKEN, isPaused: true, hasEmergencyActions: true });

  expect(offered.find(row => row.action === 'resume')?.permission).toStrictEqual({ allowed: true });
  expect(offered.find(row => row.action === 'mint')?.permission).toStrictEqual({
    allowed: false,
    reason: 'the token is paused',
  });
  expect(offered.some(row => row.action === 'pause')).toBe(false);
});
