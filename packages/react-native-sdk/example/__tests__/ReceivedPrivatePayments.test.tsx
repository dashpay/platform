/**
 * The private payments an identity received: whose address each was paid to, on
 * the Shielded, contact and DashPay screens, and moving them to the wallet's
 * shielded balance (TEST_PLAN DP-68, DP-69).
 *
 * @format
 */

import { act } from 'react-test-renderer';
import { DashSdkError } from '@dashevo/react-native-sdk';
import type {
  PaidShieldedAddress,
  PaymentDelivery,
  ReceivedShieldedPayments,
} from '@dashevo/react-native-sdk';
import {
  open,
  press,
  pressable,
  renderApp,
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
import {
  creditsToDash,
  originText,
} from '../src/screens/shielded/receivedPayments';

const W = 'aa'.repeat(32);
const BOB = 'b0'.repeat(32);
const CAROL = 'ca'.repeat(32);
const OWN = 'ef'.repeat(43);
const ACCOUNT = 0x40000002;

function payment(note: string, paidTo: PaidShieldedAddress, credits = '7') {
  return {
    noteCommitment: note.repeat(32),
    paidTo,
    credits,
    seenAtHeight: '77',
    firstSeenMs: null,
    isSpent: false,
    needsOthersToSpend: true,
  };
}

const received: ReceivedShieldedPayments = {
  isEstablished: true,
  isAccountProved: true,
  isEveryContactKnown: false,
  loneTransferFee: '150000000',
  movableCredits: '850000000',
  unspentFromContacts: '123000000',
  payments: [
    payment('01', { kind: 'contact', contactId: BOB }, '123000000'),
    payment('02', { kind: 'contact', contactId: CAROL }),
    payment('03', { kind: 'unknownContact' }),
    payment('04', { kind: 'other' }),
  ],
};

const NOT_HELD = { transfers: [], unreadable: false };
/** What the wallet says once a move may have been sent. */
const HELD = {
  transfers: [
    {
      account: ACCOUNT,
      activityId: 'ab'.repeat(32),
      recipient: OWN,
      amount: '850000000',
      fee: '150000000',
      startedAtMs: '1767225600000',
      rebroadcasts: 0,
    },
  ],
  unreadable: false,
};

function failed(delivery: PaymentDelivery | null) {
  return new DashSdkError({
    code: 18,
    message: 'the result wait timed out',
    delivery,
  } as never);
}

beforeEach(async () => {
  resetNativeModule();
  nativeModule.receivedShieldedPayments.mockResolvedValue(received);
  nativeModule.shieldedDefaultAddress.mockResolvedValue(OWN);
  nativeModule.shieldedTransfer.mockResolvedValue(null);
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  nativeModule.shieldedIdentityBalance.mockResolvedValue({
    kind: 'available',
    account: ACCOUNT,
    credits: '1000000000',
  });
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', W);
  await type('session-identityId-input', 'i');
});

afterEach(unmountApp);

const isShown = (testID: string) => shownTestIds().has(testID);

/** `press` presses a button that is off too, which a device does not. */
const isMoveOff = () =>
  pressable('identity.privateBalance.move-button').props.disabled === true;

async function readAndMove() {
  await press('identity.privateBalance.read-button');
  await press('identity.privateBalance.move-button');
}

test('should write credits exactly and say whose address was paid, never who paid', () => {
  expect(creditsToDash('123000000')).toBe('0.00123 DASH');
  expect(creditsToDash('250000000001')).toBe('2.50000000001 DASH');
  expect(creditsToDash('0')).toBe('0 DASH');
  expect(originText({ kind: 'contact', contactId: BOB })).toBe(
    `at the private address given to ${BOB}`,
  );
  expect(originText({ kind: 'other' })).toBe(
    "at the identity's own private address",
  );
});

test('should say whose address a received activity entry was paid to, and nothing on another entry', async () => {
  const entry = (kind: number, ...notes: string[]) => ({
    account: ACCOUNT,
    entryId: notes[0].repeat(32),
    kind,
    direction: 0,
    status: 1,
    amount: '7',
    fee: null,
    blockHeight: null,
    createdAtMs: '0',
    identityId: null,
    counterparty: null,
    memo: null,
    memoText: null,
    noteCommitments: notes.map(note => note.repeat(32)),
  });
  nativeModule.shieldedActivity.mockResolvedValue([
    entry(2, '01'),
    entry(3, '02'),
    entry(2, '99'),
    // Several payments in one entry: to two contacts, one not listed, to one
    entry(2, '02', '03'),
    entry(2, '02', '99'),
    entry(2, '04', '04'),
  ]);
  await open('shielded');
  await press('shieldedActivity-button');
  expect(text('shieldedActivity-rows')).not.toContain('private address');
  await press('receivedShieldedPayments-button');
  const rows = text('shieldedActivity-rows');
  expect(rows).toContain(`at the private address given to ${BOB}`);
  expect(rows).not.toContain(CAROL);
  expect(rows.match(/private address/g)).toHaveLength(2);
  expect(rows).toContain("at the identity's own private address");
  expect(text('receivedShieldedPayments-count')).toBe('rows: 4');
});

test("should list the private payments of the contact alone on the contact's page", async () => {
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  expect(text('dashpay.detail.privatePayments-row-0-title')).toBe(
    'received 0.00123 DASH',
  );
  const list = text('dashpay.detail.privatePayments-rows');
  expect(list).toContain('Received privately (1)');
  expect(list).toContain('Date not known');
  expect(list).toContain('cannot be spent on its own');

  // The list above it has the Core ones alone, and counts none before it was read
  expect(text('payments-rows')).toBe('Core payments with this contact');
  nativeModule.dashPayPayments.mockResolvedValue([]);
  await press('dashPayPayments-button');
  expect(text('payments-rows')).toContain(
    'No Core payments with this contact.',
  );
});

/** A move that may have been sent holds a payment that is not known to be spent, nor to be there. */
test('should say that a payment was spent, and never that one was not', async () => {
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    payments: [
      { ...payment('01', { kind: 'contact', contactId: BOB }), isSpent: true },
      payment('02', { kind: 'contact', contactId: BOB }),
    ],
  });
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  const list = text('dashpay.detail.privatePayments-rows');
  expect(list).toContain('received 0.00000000007 DASH, spent');
  expect(list).not.toContain('not spent');

  await open('shielded');
  await press('receivedShieldedPayments-button');
  const rows = text('receivedShieldedPayments-rows');
  expect(rows).toContain(`given to ${BOB}, spent`);
  expect(rows).not.toContain('not spent');
  // Said of the one that is there to spend
  expect(rows.match(/cannot be spent on its own/g)).toHaveLength(1);
});

test.each([
  [
    "the contact's page",
    () => open('dashpay-contact', { contactId: BOB }),
    'dashpay.detail.privatePayments.read-button',
    'dashpay.detail.privatePayments-rows',
    ', spent',
  ],
  [
    'the shielded screen',
    () => open('shielded'),
    'receivedShieldedPayments-button',
    'receivedShieldedPayments-rows',
    ', spent',
  ],
  [
    'the private balance',
    () => open('shielded'),
    'identity.privateBalance.read-button',
    'privateBalance.move.amount',
    '0.0084 DASH',
  ],
  [
    'DashPay home',
    () => press('tab-dashpay'),
    'dashpayStatus-read-button',
    'dashpay.receivedPrivately',
    '0 DASH',
  ],
] as const)(
  'should keep the newer answer on %s when an older read ends after it',
  async (_screen, openIt, read, shown, newer) => {
    nativeModule.accountBalances.mockResolvedValue([]);
    let endOlder = () => {};
    nativeModule.receivedShieldedPayments
      .mockReturnValueOnce(
        new Promise(resolve => {
          endOlder = () => resolve(received);
        }),
      )
      .mockResolvedValueOnce({
        ...received,
        isEveryContactKnown: true,
        unspentFromContacts: '0',
        movableCredits: '840000000',
        payments: [
          {
            ...payment('01', { kind: 'contact', contactId: BOB }),
            isSpent: true,
          },
        ],
      });
    await openIt();
    await press(read);
    await press(read);
    const answer = text(shown);
    expect(answer).toContain(newer);
    await act(async () => endOlder());
    expect(text(shown)).toBe(answer);
  },
);

test("should show an identity's answer although the refresh for the one before it ends meanwhile", async () => {
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  let endRefresh = () => {};
  nativeModule.syncKeyExchangeContactRequests.mockReturnValueOnce(
    new Promise(resolve => {
      endRefresh = () => resolve(null);
    }),
  );
  await press('dashpay.detail.privatePayments.readRequests-button');

  await type('session-identityId-input', 'j');
  let endRead = () => {};
  nativeModule.receivedShieldedPayments.mockReturnValueOnce(
    new Promise(resolve => {
      endRead = () => resolve(received);
    }),
  );
  await press('dashpay.detail.privatePayments.read-button');
  const calls = () =>
    nativeCalls().receivedShieldedPayments.map(call => call[2]);
  expect(calls()).toStrictEqual(['i', 'j']);
  await act(async () => endRefresh());
  expect(calls()).toStrictEqual(['i', 'j', 'i']);
  await act(async () => endRead());
  expect(text('dashpay.detail.privatePayments-rows')).toContain(
    'Received privately (1)',
  );
});

/** After a restart the wallet does not know the addresses of earlier requests until they are read. */
test('should not say that a contact paid nothing while the contact of a payment is not known', async () => {
  const unnamed = {
    ...received,
    payments: [payment('03', { kind: 'unknownContact' }, '7')],
  };
  nativeModule.receivedShieldedPayments.mockResolvedValue(unnamed);
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  expect(text('dashpay.detail.privatePayments-rows')).not.toContain(
    'No private payments',
  );
  expect(text('dashpay.detail.privatePayments.note')).toBe(
    'Private payments may be missing here: at least one arrived at an address this identity gave a contact, and the contact requests read so far do not say which.',
  );

  // The same without the proof, when the wallet leaves such a payment out
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...unnamed,
    isAccountProved: false,
    payments: [],
  });
  await press('dashpay.detail.privatePayments.read-button');
  expect(isShown('dashpay.detail.privatePayments.note')).toBe(true);

  // The read that the lists of requests offer too
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...unnamed,
    isEveryContactKnown: true,
    payments: [payment('03', { kind: 'contact', contactId: BOB }, '7')],
  });
  await press('dashpay.detail.privatePayments.readRequests-button');
  expect(nativeCalls().syncKeyExchangeContactRequests).toHaveLength(1);
  expect(text('dashpay.detail.privatePayments-rows')).toContain(
    'Received privately (1)',
  );
  expect(isShown('dashpay.detail.privatePayments.note')).toBe(false);
});

test('should not count the private payments of a contact before a sync read the account', async () => {
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    isEstablished: false,
    isEveryContactKnown: true,
    payments: [],
  });
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  expect(text('dashpay.detail.privatePayments-rows')).toBe(
    'Received privately',
  );
  expect(text('dashpay.detail.privatePayments.note')).toBe(
    'Private payments are not known yet. A shielded sync reads them.',
  );
});

test('should say that a contact paid nothing once every contact is known', async () => {
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    isEveryContactKnown: true,
    payments: [],
  });
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  expect(text('dashpay.detail.privatePayments-rows')).toContain(
    'No private payments to the address of this contact, as far as the shielded sync has read.',
  );
  expect(isShown('dashpay.detail.privatePayments.note')).toBe(false);
});

test('should not give a sum from contacts as all of it while a payment is left out', async () => {
  nativeModule.accountBalances.mockResolvedValue([]);
  const unproved = { ...received, isAccountProved: false };
  nativeModule.receivedShieldedPayments.mockResolvedValue(unproved);
  await press('tab-dashpay');
  await press('dashpayStatus-read-button');
  expect(text('dashpay.receivedPrivately')).toBe('At least 0.00123 DASH');

  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...unproved,
    unspentFromContacts: '0',
  });
  await press('dashpayStatus-read-button');
  expect(text('dashpay.receivedPrivately')).toBe('Not known yet');
  expect(text('dashpay.receivedPrivately.note')).toContain(
    'the contact requests read so far do not say which',
  );

  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...unproved,
    isEveryContactKnown: true,
  });
  await press('dashpay.receivedPrivately.readRequests-button');
  expect(nativeCalls().syncKeyExchangeContactRequests).toHaveLength(1);
  expect(text('dashpay.receivedPrivately')).toBe('0.00123 DASH');
  expect(isShown('dashpay.receivedPrivately.note')).toBe(false);
});

test('should count a payment whose contact is not known once the account is proved', async () => {
  nativeModule.accountBalances.mockResolvedValue([]);
  await press('tab-dashpay');
  await press('dashpayStatus-read-button');
  expect(text('dashpay.receivedPrivately')).toBe('0.00123 DASH');
  expect(isShown('dashpay.receivedPrivately.note')).toBe(false);
});

test('should show what contacts paid privately on a line of its own', async () => {
  nativeModule.accountBalances.mockResolvedValue([]);
  await press('tab-dashpay');
  await press('dashpayStatus-read-button');
  expect(text('dashpayStatus-received')).toBe('0.00000000 DASH');
  expect(text('dashpay.receivedPrivately')).toBe('0.00123 DASH');
  expect(text('dashpayStatus')).toContain('does not prove who paid');

  nativeModule.receivedShieldedPayments.mockRejectedValueOnce(failed(null));
  await press('dashpayStatus-read-button');
  expect(text('dashpay.receivedPrivately')).toContain('Not known: ');
  expect(text('dashpayStatus-received')).toBe('0.00000000 DASH');
});

test('should move exactly what was shown, from the account of the identity to the wallet itself', async () => {
  await open('shielded');
  expect(text('identity.privateBalance')).toBe('Not read yet');
  await press('identity.privateBalance.read-button');
  expect(text('identity.privateBalance')).toBe('0.01 DASH');
  expect(text('privateBalance.move.amount')).toBe('0.0085 DASH');
  expect(text('privateBalance.move.rest')).toBe('0.0015 DASH');
  expect(nativeCalls().shieldedTransfer).toBeUndefined();

  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedDefaultAddress).toStrictEqual([['m', W, 0]]);
  expect(nativeCalls().shieldedTransfer).toStrictEqual([
    [
      'm',
      { walletId: W, account: ACCOUNT, recipient: OWN, amount: '850000000' },
    ],
  ]);
  expect(text('identity.privateBalance')).toBe('Not read yet');
});

test('should say that a balance the fee would take cannot be moved, and never show an unknown one as 0', async () => {
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    movableCredits: '0',
  });
  await open('shielded');
  await press('identity.privateBalance.read-button');
  expect(text('identity.privateBalance.belowFee')).toContain(
    'at least 0.0015 DASH',
  );
  expect(isShown('privateBalance.move.amount')).toBe(false);
  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedTransfer).toBeUndefined();

  // Without the proof it is 0 for another reason
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    isAccountProved: false,
    movableCredits: '0',
  });
  await press('identity.privateBalance.read-button');
  expect(isShown('identity.privateBalance.belowFee')).toBe(false);

  nativeModule.shieldedIdentityBalance.mockResolvedValue({
    kind: 'unverified',
  });
  await press('identity.privateBalance.read-button');
  expect(text('identity.privateBalance')).toContain('Not known until');
  expect(isShown('identity.privateBalance.belowFee')).toBe(false);
});

test('should show the hold of the wallet after a move that may have been sent, and offer no other move', async () => {
  await open('shielded');
  await press('identity.privateBalance.read-button');
  nativeModule.shieldedTransfer.mockRejectedValue(failed('maybeSent'));
  nativeModule.shieldedTransferHold.mockResolvedValue(HELD);
  await press('identity.privateBalance.move-button');
  expect(text('identity.privateBalance.held-0')).toContain(
    `0.0085 DASH to ${OWN}`,
  );
  expect(text('identity.privateBalance.move-output')).toContain(
    'This may have gone through',
  );

  // Also on a screen opened again, after a read, and with the id in the other letter case
  await open('shielded');
  for (const walletId of [W, W.toUpperCase()]) {
    await type('session-walletId-input', walletId);
    await press('identity.privateBalance.read-button');
    expect(text('privateBalance.move.amount')).toBe('0.0085 DASH');
    expect(isShown('identity.privateBalance.held-0')).toBe(true);
    expect(isMoveOff()).toBe(true);
  }
  expect(nativeCalls().shieldedTransfer).toHaveLength(1);
});

test('should offer a move again once the wallet says that nothing holds it, with nothing to release', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(HELD);
  await open('shielded');
  await press('identity.privateBalance.read-button');
  expect(isMoveOff()).toBe(true);

  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await act(async () =>
    emitNativeEvent({
      type: 'shieldedSyncCompleted',
      managerId: 'm',
      syncUnixSeconds: '1',
      walletCount: 1,
    }),
  );
  expect(isShown('identity.privateBalance.held-0')).toBe(false);
  expect(isMoveOff()).toBe(false);
  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedTransfer).toHaveLength(1);
});

/** The wallet alone says when it is held: the app adds no rule for a move that may have been sent. */
test('should not hold a wallet that says nothing holds it, whatever became of the last move', async () => {
  nativeModule.shieldedTransfer.mockRejectedValueOnce(failed('maybeSent'));
  await open('shielded');
  await readAndMove();
  await readAndMove();
  expect(nativeCalls().shieldedTransfer).toHaveLength(2);
});

/** Without it the page would show 0 and no reason. */
test('should show what an unsettled payment holds of the private balance', async () => {
  const reserved = (account: number, credits: string) => ({
    account,
    spendableCredits: '0',
    reservedCredits: credits,
    established: true,
    lastScannedIndex: '9',
    source: 'restored' as const,
  });
  const state = (credits: string) => ({
    walletId: W,
    revision: '3',
    state: {
      kind: 'ready' as const,
      ordinarySpendableCredits: '0',
      ordinaryReservedCredits: '4',
      ordinaryBalanceEstablished: true,
      accounts: [reserved(0, '4'), reserved(ACCOUNT, credits)],
    },
  });
  nativeModule.shieldedIdentityBalance.mockResolvedValue({
    kind: 'available',
    account: ACCOUNT,
    credits: '0',
  });
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    movableCredits: '0',
  });
  nativeModule.shieldedBalance.mockResolvedValue(state('1000000000'));
  await open('shielded');
  await press('identity.privateBalance.read-button');
  expect(text('identity.privateBalance')).toBe('0 DASH');
  expect(text('identity.privateBalance.reserved')).toContain('0.01 DASH');

  // Settled: no line, and nothing of the wallet's own account
  nativeModule.shieldedBalance.mockResolvedValue(state('0'));
  await press('identity.privateBalance.read-button');
  expect(isShown('identity.privateBalance.reserved')).toBe(false);

  // Not known is not none
  const noAccount = state('0');
  noAccount.state.accounts.pop();
  const notEstablished = state('0');
  notEstablished.state.accounts[1].established = false;
  for (const unknown of [
    null,
    { ...state('0'), state: { kind: 'restoreIncomplete' as const } },
    noAccount,
    notEstablished,
  ]) {
    nativeModule.shieldedBalance.mockResolvedValue(unknown);
    await press('identity.privateBalance.read-button');
    expect(text('identity.privateBalance.reserved')).toContain('Not known yet');
  }
});

test("should give Platform's refusal of a move in place of 'may have gone through'", async () => {
  nativeModule.shieldedTransfer.mockRejectedValueOnce(
    new DashSdkError({
      code: 18,
      message: 'refused',
      delivery: 'maybeSent',
      platformRefusal: true,
    } as never),
  );
  await open('shielded');
  await readAndMove();
  const output = text('identity.privateBalance.move-output');
  expect(output).toContain('Platform refused this');
  expect(output).not.toContain('may have gone through');
});

test('should say that a move refused for an earlier transfer was not sent', async () => {
  await open('shielded');
  await press('identity.privateBalance.read-button');
  nativeModule.shieldedTransfer.mockRejectedValueOnce(
    new DashSdkError({
      domain: 'wallet',
      code: 133,
      message: 'an earlier one is not settled',
      delivery: 'notSent',
    } as never),
  );
  nativeModule.shieldedTransferHold.mockResolvedValue(HELD);
  await press('identity.privateBalance.move-button');
  const output = text('identity.privateBalance.move-output');
  expect(output).toContain(
    'Not sent. An earlier shielded transfer from this wallet is not settled.',
  );
  expect(output).not.toContain('may have gone through');
  expect(isShown('identity.privateBalance.held-0')).toBe(true);
  // Nothing was sent, so what was read still counts
  expect(text('identity.privateBalance')).toBe('0.01 DASH');
});

test('should not send again what was read before a move that may have been sent', async () => {
  nativeModule.shieldedTransfer.mockRejectedValueOnce(failed('maybeSent'));
  await open('shielded');
  await readAndMove();
  expect(text('identity.privateBalance')).toBe('Not read yet');
  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedTransfer).toHaveLength(1);

  // The wallet leaves out the notes of a payment that is not settled
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    movableCredits: '50000000',
  });
  await readAndMove();
  expect(nativeCalls().shieldedTransfer[1]).toStrictEqual([
    'm',
    { walletId: W, account: ACCOUNT, recipient: OWN, amount: '50000000' },
  ]);
});

test('should say on a screen opened again that a move runs, and drop what was read meanwhile', async () => {
  let end = () => {};
  nativeModule.shieldedTransfer.mockReturnValueOnce(
    new Promise(resolve => {
      end = () => resolve(null);
    }),
  );
  await open('shielded');
  await readAndMove();
  await open('shielded');
  await readAndMove();
  expect(text('identity.privateBalance.moving')).toContain('0.0085 DASH');
  expect(text('identity.privateBalance')).toBe('0.01 DASH');
  expect(nativeCalls().shieldedTransfer).toHaveLength(1);

  await act(async () => end());
  expect(isShown('identity.privateBalance.moving')).toBe(false);
  expect(text('identity.privateBalance')).toBe('Not read yet');
});

test('should offer nothing from a balance that changed while it was read', async () => {
  await open('shielded');
  await press('identity.privateBalance.read-button');
  nativeModule.shieldedIdentityBalance.mockResolvedValueOnce({
    kind: 'available',
    account: ACCOUNT,
    credits: '5',
  });
  await readAndMove();
  expect(text('identity.privateBalance.read-output')).toContain(
    'The balance changed while it was read',
  );
  expect(text('identity.privateBalance')).toBe('Not read yet');
  expect(nativeCalls().shieldedTransfer).toBeUndefined();

  // More to move than there is: a payment arrived between the reads
  nativeModule.receivedShieldedPayments.mockResolvedValueOnce({
    ...received,
    movableCredits: '1000000001',
  });
  await readAndMove();
  expect(text('identity.privateBalance')).toBe('Not read yet');
  expect(nativeCalls().shieldedTransfer).toBeUndefined();
});

test('should offer nothing from the last read once another one failed', async () => {
  await open('shielded');
  for (const read of [
    nativeModule.shieldedIdentityBalance,
    nativeModule.receivedShieldedPayments,
    nativeModule.shieldedBalance,
  ]) {
    await press('identity.privateBalance.read-button');
    expect(text('privateBalance.move.amount')).toBe('0.0085 DASH');
    read.mockRejectedValueOnce(failed(null));
    await readAndMove();
    expect(text('identity.privateBalance')).toBe('Not read yet');
    expect(isShown('privateBalance.move.amount')).toBe(false);
  }
  expect(nativeCalls().shieldedTransfer).toBeUndefined();
});

test('should offer nothing from the last read once the check before a move failed', async () => {
  await open('shielded');
  for (const check of [
    nativeModule.shieldedDefaultAddress,
    nativeModule.receivedShieldedPayments,
  ]) {
    await press('identity.privateBalance.read-button');
    check.mockRejectedValueOnce(failed(null));
    await press('identity.privateBalance.move-button');
    expect(text('identity.privateBalance')).toBe('Not read yet');
    expect(isShown('privateBalance.move.amount')).toBe(false);
  }
  expect(nativeCalls().shieldedTransfer).toBeUndefined();
});

test('should send nothing when what can be moved changed since it was shown', async () => {
  await open('shielded');
  await press('identity.privateBalance.read-button');
  nativeModule.receivedShieldedPayments.mockResolvedValue({
    ...received,
    movableCredits: '50000000',
  });
  await press('identity.privateBalance.move-button');
  expect(text('identity.privateBalance.move-output')).toContain(
    'changed since it was read, so nothing was sent',
  );
  expect(nativeCalls().shieldedTransfer).toBeUndefined();
  expect(text('identity.privateBalance')).toBe('Not read yet');

  await readAndMove();
  expect(nativeCalls().shieldedTransfer).toHaveLength(1);
});

test('should leave the way free after a move that sent nothing', async () => {
  nativeModule.shieldedTransfer.mockRejectedValueOnce(failed('notSent'));
  await open('shielded');
  await readAndMove();
  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedTransfer).toHaveLength(2);
});
