/**
 * The pending operations of a wallet: what the screen shows of each, and that
 * giving one up passes on what the user chose, for the operation they chose it
 * for.
 *
 * @format
 */
import type { PendingOperation } from '@dashevo/react-native-sdk';
import {
  allByTestId,
  inputValue,
  open,
  output,
  press,
  renderApp,
  settle,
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
import { pendingOperationLabel } from '../src/screens/wallet/walletLogic';

const WALLET = 'aa'.repeat(32);
const IDENTITY = 'bb'.repeat(32);

const shield: PendingOperation = {
  id: '0a'.repeat(16),
  walletId: WALLET,
  kind: { kind: 'shieldFromIdentity', identityId: IDENTITY },
  status: { kind: 'dispatched' },
  isOpen: true,
  outcomeApplied: false,
  isStalled: false,
  canAbandon: true,
  createdAtUnixSeconds: '1766200000',
  lastAttemptAtUnixSeconds: '1766200060',
  closedAtUnixSeconds: null,
  rebroadcasts: 1,
};
const closed: PendingOperation = {
  ...shield,
  id: '0b'.repeat(16),
  status: { kind: 'landed', height: '1234' },
  isOpen: false,
  outcomeApplied: true,
  canAbandon: false,
  closedAtUnixSeconds: '1766200070',
};

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', WALLET);
});

afterEach(unmountApp);

test('should open from Wallet detail for its wallet and list what the wallet returns, oldest first', async () => {
  nativeModule.pendingOperations.mockResolvedValue([closed, shield]);
  await open('walletDetail');
  await press('walletDetail-open-walletPendingOperations');
  expect(inputValue('walletPendingOperations-walletId-input')).toBe(WALLET);

  await press('pendingOperations-button');

  expect(nativeCalls()).toStrictEqual({ pendingOperations: [['m', WALLET]] });
  expect(text('pendingOperations-count')).toBe('rows: 2');
  expect(text('pendingOperations-row-0')).toBe(
    'Shield from identity bbbbbbbb..., Executed by block 1234, closed',
  );
  expect(text('pendingOperations-row-1')).toBe(
    'Shield from identity bbbbbbbb..., Sent, outcome unknown, open, can be given up',
  );
});

test('should give up the chosen operation only with the acknowledgement the user set', async () => {
  nativeModule.pendingOperations.mockResolvedValue([closed, shield]);
  await open('walletPendingOperations');
  await press('pendingOperations-button');
  await press('pendingOperations-row-1-use-button');
  expect(inputValue('abandonPendingOperation-operationId-input')).toBe(
    shield.id,
  );

  // Not acknowledged until the user says so: the wallet refuses it.
  await press('abandonPendingOperation-button');
  await press('abandonPendingOperation-acknowledgePossibleExecution-true');
  await press('abandonPendingOperation-button');
  // Another operation takes the acknowledgement back.
  await press('pendingOperations-row-0-use-button');
  await press('abandonPendingOperation-button');

  const given = (operationId: string, acknowledgePossibleExecution: boolean) => [
    'm',
    WALLET,
    { operationId, acknowledgePossibleExecution },
  ];
  expect(nativeCalls().abandonPendingOperation).toStrictEqual([
    given(shield.id, false),
    given(shield.id, true),
    given(closed.id, false),
  ]);
  // It reads nothing by itself.
  expect(nativeCalls().pendingOperations).toHaveLength(1);
});

test('should count the closed operations of the shown wallet only', async () => {
  await open('walletPendingOperations');
  const resolve = (managerId: string, operation: PendingOperation) =>
    settle(() =>
      emitNativeEvent({
        type: 'pendingOperationResolved',
        managerId,
        operation,
      }),
    );
  await resolve('other', closed);
  await resolve('m', { ...closed, walletId: 'cc'.repeat(32) });
  expect(text('walletPendingOperations-resolved')).toBe('0');

  await resolve('m', closed);

  expect(text('walletPendingOperations-resolved')).toBe(
    '1, last: Shield from identity bbbbbbbb..., Executed by block 1234, closed',
  );
});

test('should drop what was read and chosen for another wallet, a late answer included', async () => {
  let answer: (rows: PendingOperation[]) => void = () => undefined;
  nativeModule.pendingOperations.mockResolvedValueOnce([shield]);
  await open('walletPendingOperations');
  await press('pendingOperations-button');
  await press('pendingOperations-row-0-use-button');
  await press('abandonPendingOperation-acknowledgePossibleExecution-true');
  nativeModule.pendingOperations.mockImplementationOnce(
    () =>
      new Promise(done => {
        answer = done;
      }),
  );
  await press('pendingOperations-button');

  await type('walletPendingOperations-walletId-input', 'cc'.repeat(32));
  await settle(() => answer([shield]));

  expect(text('pendingOperations-count')).toBe('rows: 0');
  expect(text('pendingOperations-output')).toBe('');
  expect(inputValue('abandonPendingOperation-operationId-input')).toBe('');
  await press('abandonPendingOperation-button');
  expect(nativeCalls().abandonPendingOperation).toStrictEqual([
    ['m', 'cc'.repeat(32), { operationId: '', acknowledgePossibleExecution: false }],
  ]);
});

test('should start over for another manager, a late answer of the earlier one included', async () => {
  let answer: (rows: PendingOperation[]) => void = () => undefined;
  nativeModule.pendingOperations.mockResolvedValueOnce([shield]);
  await open('walletPendingOperations');
  await press('pendingOperations-button');
  await press('pendingOperations-row-0-use-button');
  await press('abandonPendingOperation-acknowledgePossibleExecution-true');
  nativeModule.pendingOperations.mockImplementationOnce(
    () =>
      new Promise(done => {
        answer = done;
      }),
  );
  await press('pendingOperations-button');

  await type('session-managerId-input', 'other');
  await settle(() => answer([shield]));

  expect(text('pendingOperations-count')).toBe('rows: 0');
  expect(text('pendingOperations-output')).toBe('');
  await press('abandonPendingOperation-button');
  expect(nativeCalls().abandonPendingOperation).toStrictEqual([
    ['other', WALLET, { operationId: '', acknowledgePossibleExecution: false }],
  ]);
});

test('should keep the rows beside an operation this version has no words for', async () => {
  const newer = {
    ...shield,
    kind: { kind: 'somethingNew' },
    status: { kind: 'somethingNew' },
  };
  nativeModule.pendingOperations.mockResolvedValue([newer, shield]);
  await open('walletPendingOperations');
  await press('pendingOperations-button');

  expect(text('pendingOperations-row-0')).toBe(
    'Unknown operation (somethingNew), Unknown status (somethingNew), open, can be given up',
  );
  expect(allByTestId('pendingOperations-row-1').length).toBeGreaterThan(0);
  expect(output('pendingOperations')).toMatchObject({ value: [newer, shield] });
});

test.each<[PendingOperation['kind'], string]>([
  [
    { kind: 'identityTopUpFromAddresses', identityId: IDENTITY },
    'Identity top-up from addresses to bbbbbbbb...',
  ],
  [
    { kind: 'identityCreditWithdrawal', identityId: IDENTITY },
    'Identity credit withdrawal from bbbbbbbb...',
  ],
  [
    {
      kind: 'identityCreditTransfer',
      identityId: IDENTITY,
      recipientId: 'cc'.repeat(32),
    },
    'Identity credit transfer to cccccccc... from bbbbbbbb...',
  ],
  [
    { kind: 'identityCreditTransferToAddresses', identityId: IDENTITY },
    'Identity credit transfer to Platform addresses from bbbbbbbb...',
  ],
  [{ kind: 'platformAddressTransfer' }, 'Platform address transfer'],
  [
    { kind: 'platformAddressWithdrawal' },
    'Platform address withdrawal to Core',
  ],
  [{ kind: 'shieldFromAddresses' }, 'Shield from Platform addresses'],
  [{ kind: 'unknown', tag: 23 }, 'Unknown operation (kind 23)'],
])('should name the kind %j', (kind, label) => {
  expect(pendingOperationLabel({ ...shield, kind })).toBe(
    `${label}, Sent, outcome unknown, open, can be given up`,
  );
});

test.each<[PendingOperation['status'], string]>([
  [{ kind: 'recorded' }, 'Signing'],
  [{ kind: 'dispatched' }, 'Sent, outcome unknown (stalled)'],
  [
    { kind: 'failedPaid', height: '9', code: 40001 },
    'Failed (code 40001) at block 9',
  ],
  [{ kind: 'cannotLand' }, 'Did not execute'],
  [{ kind: 'unattributed', height: '9' }, 'Inputs used by block 9'],
  [{ kind: 'abandoned' }, 'Stopped by you'],
  [{ kind: 'unreadable' }, 'Unreadable by this version'],
  [{ kind: 'unknown', raw: 8 }, 'Unknown status (8)'],
])('should word the status %j', (status, label) => {
  expect(
    pendingOperationLabel({
      ...shield,
      kind: { kind: 'platformAddressTransfer' },
      status,
      isStalled: true,
      canAbandon: false,
    }),
  ).toBe(`Platform address transfer, ${label}, open`);
});
