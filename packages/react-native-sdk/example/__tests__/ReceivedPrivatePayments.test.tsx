/**
 * The private payments an identity received: whose address each was paid to, on
 * the Shielded, contact and DashPay screens, and moving them to the wallet's
 * shielded balance (TEST_PLAN DP-68, DP-69).
 *
 * @format
 */

import { DashSdkError } from '@dashevo/react-native-sdk';
import type {
  PaidShieldedAddress,
  PaymentDelivery,
  ReceivedShieldedPayments,
} from '@dashevo/react-native-sdk';
import {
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
import {
  creditsToDash,
  originText,
  releaseMove,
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

function failed(delivery: PaymentDelivery | null) {
  return new DashSdkError({
    code: 18,
    message: 'the result wait timed out',
    delivery,
  } as never);
}

beforeEach(async () => {
  resetNativeModule();
  releaseMove(W);
  nativeModule.receivedShieldedPayments.mockResolvedValue(received);
  nativeModule.shieldedDefaultAddress.mockResolvedValue(OWN);
  nativeModule.shieldedTransfer.mockResolvedValue(null);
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
  const entry = (kind: number, note: string) => ({
    account: ACCOUNT,
    entryId: note.repeat(32),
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
    noteCommitments: [note.repeat(32)],
  });
  nativeModule.shieldedActivity.mockResolvedValue([
    entry(2, '01'),
    entry(3, '02'),
    entry(2, '99'),
  ]);
  await open('shielded');
  await press('shieldedActivity-button');
  expect(text('shieldedActivity-rows')).not.toContain('private address');
  await press('receivedShieldedPayments-button');
  const rows = text('shieldedActivity-rows');
  expect(rows).toContain(`at the private address given to ${BOB}`);
  expect(rows).not.toContain(CAROL);
  expect(text('receivedShieldedPayments-count')).toBe('rows: 4');
});

test("should list the private payments of the contact alone on the contact's page", async () => {
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.privatePayments.read-button');
  expect(text('dashpay.detail.privatePayments-row-0-title')).toBe(
    'received 0.00123 DASH, not spent',
  );
  const list = text('dashpay.detail.privatePayments-rows');
  expect(list).toContain('Received privately (1)');
  expect(list).toContain('Date not known');
  expect(list).toContain('cannot be spent on its own');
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

  nativeModule.shieldedIdentityBalance.mockResolvedValue({
    kind: 'unverified',
  });
  await press('identity.privateBalance.read-button');
  expect(text('identity.privateBalance')).toContain('Not known until');
  expect(isShown('identity.privateBalance.belowFee')).toBe(false);
});

test('should hold the wallet after a move that may have been sent, until the user releases it', async () => {
  nativeModule.shieldedTransfer.mockRejectedValue(failed('maybeSent'));
  await open('shielded');
  await readAndMove();
  expect(text('identity.privateBalance.held')).toContain(
    'may have gone through',
  );

  // Also on a screen opened again
  await open('shielded');
  await readAndMove();
  expect(nativeCalls().shieldedTransfer).toHaveLength(1);
  await press('identity.privateBalance.release-button');
  expect(isShown('identity.privateBalance.held')).toBe(false);
  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedTransfer).toHaveLength(2);
});

test('should leave the way free after a move that sent nothing', async () => {
  nativeModule.shieldedTransfer.mockRejectedValueOnce(failed('notSent'));
  await open('shielded');
  await readAndMove();
  expect(isShown('identity.privateBalance.held')).toBe(false);
  await press('identity.privateBalance.move-button');
  expect(nativeCalls().shieldedTransfer).toHaveLength(2);
});
