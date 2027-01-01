/**
 * The wallet's hold after a shielded transfer of unknown outcome, as the Shielded
 * pool, Fund from Core and Manager and wallets show it (TEST_PLAN SH-05, CORE-17): when it is read, what it turns off, how the
 * user releases it, and how the wallet's refusal reads (code 133).
 *
 * @format
 */

import { act } from 'react-test-renderer';
import { DashSdkError } from '@dashevo/react-native-sdk';
import {
  open,
  output,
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
  subscriptionCount,
} from '../jest/nativeDashSdkMock';
import { heldText } from '../src/screens/shielded/ShieldedTransferHoldNotice';

const W = 'aa'.repeat(32);
const RECIPIENT = 'ef'.repeat(43);
const NOT_HELD = { transfers: [], unreadable: false };

const transfer = {
  account: 3,
  activityId: 'ab'.repeat(32),
  recipient: RECIPIENT as string | null,
  amount: '100000000000' as string | null,
  fee: '150000000' as string | null,
  startedAtMs: '1767225600000' as string | null,
  rebroadcasts: 2,
};
const unread = {
  ...transfer,
  activityId: 'cd'.repeat(32),
  recipient: null,
  amount: null,
  fee: null,
  startedAtMs: null,
  rebroadcasts: 0,
};

const heldBy = (...transfers: (typeof transfer)[]) => ({
  transfers,
  unreadable: false,
});

const refusal = (code: number, delivery: string) =>
  new DashSdkError({
    domain: 'wallet',
    code,
    message: 'refused',
    delivery,
  } as never);

const isShown = (testID: string) => shownTestIds().has(testID);
const isOff = (testID: string) => pressable(testID).props.disabled === true;
const reads = () => (nativeCalls().shieldedTransferHold ?? []).length;
const syncEnds = (managerId: string) =>
  act(async () =>
    emitNativeEvent({
      type: 'shieldedSyncCompleted',
      managerId,
      syncUnixSeconds: '1',
      walletCount: 1,
    }),
  );

beforeEach(async () => {
  resetNativeModule();
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', W);
  await type('session-identityId-input', 'i');
});

afterEach(unmountApp);

test('should say what the wallet can read of a transfer, and that it cannot read the rest', () => {
  const known = heldText(transfer);
  expect(known).toContain(`1 DASH to ${RECIPIENT}`);
  expect(known).toContain('Started 2026-01-01T00:00:00.000Z.');
  expect(known).toContain('Fee 0.0015 DASH.');
  expect(known).toContain(
    'for the same recipient, unless that is this wallet itself.',
  );
  // The wallet's number is not one of sendings, so it is not shown
  expect(known).toContain('A shielded sync has tried to send it again.');
  expect(heldText({ ...transfer, rebroadcasts: 57 })).toBe(known);
  const unknown = heldText(unread);
  expect(unknown).toContain(
    'an amount the wallet cannot read to a recipient the wallet cannot read',
  );
  expect(unknown).not.toMatch(/Started|Fee|send it again|null/);
  expect(unknown).toContain('for anyone but itself.');
});

test('should turn off the shielded transfers alone while the wallet says that it is held', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await open('shielded');
  expect(nativeCalls().shieldedTransferHold).toStrictEqual([['m', W]]);
  expect(text('shieldedTransfer.held-0')).toContain(RECIPIENT);
  for (const call of ['shieldedTransfer', 'shieldedTransferWithWaitResult']) {
    expect(isOff(`${call}-button`)).toBe(true);
  }
  // The wallet refuses these by the recipient, so it is left to it
  for (const call of [
    'sendShieldedTip',
    'shieldFromPlatformAddress',
    'shieldFromIdentity',
  ]) {
    expect(isOff(`${call}-button`)).toBe(false);
  }

  // Another wallet is not held
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await type('session-walletId-input', 'bb'.repeat(32));
  expect(isShown('shieldedTransfer.held-0')).toBe(false);
  expect(isOff('shieldedTransfer-button')).toBe(false);
});

test('should read the hold when the screen is shown and after each sync of its manager, and stop when it is left', async () => {
  await open('shielded');
  expect(reads()).toBe(1);
  await syncEnds('another manager');
  expect(reads()).toBe(1);
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await syncEnds('m');
  expect(reads()).toBe(2);
  expect(isShown('shieldedTransfer.held-0')).toBe(true);

  await press('tab-dashpay');
  await syncEnds('m');
  expect(reads()).toBe(2);
  // Settled meanwhile: gone by itself on the way back
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await press('tab-wallets');
  expect(reads()).toBe(3);
  expect(isShown('shieldedTransfer.held-0')).toBe(false);
});

test('should ask about no id that is not whole, as it can be typed', async () => {
  const before = subscriptionCount();
  await type('session-walletId-input', 'aa');
  await open('shielded');
  await syncEnds('m');
  await press('shieldedTransfer-button');
  expect(reads()).toBe(0);
  expect(subscriptionCount()).toBe(before);
});

test.each([
  'shieldedTransfer',
  'shieldedTransferWithWaitResult',
  'sendShieldedTip',
  'sendShieldedTipWithWaitResult',
  'shieldFromPlatformAddress',
  'shieldFromIdentity',
  'shieldFromIdentityWithWaitResult',
])('should read the hold after %s, which may have been sent', async call => {
  await open('shielded');
  nativeModule[call].mockRejectedValue(refusal(18, 'maybeSent'));
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await press(`${call}-button`);
  expect(reads()).toBe(2);
  expect(isShown('shieldedTransfer.held-0')).toBe(true);
  expect(output(call)).not.toHaveProperty('note');
});

test('should say that a payment refused for an earlier transfer was not sent', async () => {
  const note =
    'Not sent. An earlier shielded transfer from this wallet is not settled. Wallets > Shielded > Shielded pool shows it.';
  await open('shielded');
  for (const call of ['shieldedTransfer', 'shieldFromIdentity']) {
    nativeModule[call].mockRejectedValue(refusal(133, 'notSent'));
    await press(`${call}-button`);
    expect(output(call)).toMatchObject({
      ok: false,
      error: { code: 133, delivery: 'notSent' },
      note,
    });
  }

  await open('shieldedFund');
  nativeModule.shieldedFundFromAssetLock.mockRejectedValue(
    refusal(133, 'notSent'),
  );
  await press('shieldedFundFromAssetLock-button');
  expect(text('shieldedFundFromAssetLock-progress')).toBe(`progress: ${note}`);
});

test('should release a transfer only once the user confirmed, and turn the transfer on by what the wallet says then', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer, unread));
  nativeModule.releaseShieldedTransferHold.mockResolvedValue(null);
  await open('shielded');
  await press('shieldedTransfer.held-0.release-button');
  await press('shieldedTransfer.held-0.release.cancel');
  await press('shieldedTransfer.held-0.release-button');
  expect(nativeCalls().releaseShieldedTransferHold).toBeUndefined();

  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(unread));
  await press('shieldedTransfer.held-0.release.confirm');
  expect(nativeCalls().releaseShieldedTransferHold).toStrictEqual([
    [
      'm',
      {
        walletId: W,
        account: 3,
        activityId: 'ab'.repeat(32),
        acknowledgePossibleExecution: true,
      },
    ],
  ]);
  // The other one still holds the wallet, and nobody was asked about it
  expect(text('shieldedTransfer.held-0')).toContain('cannot read');
  expect(isShown('shieldedTransfer.held-0.release.confirm')).toBe(false);
  expect(isOff('shieldedTransfer-button')).toBe(true);

  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await press('shieldedTransfer.held-0.release-button');
  await press('shieldedTransfer.held-0.release.confirm');
  expect(isOff('shieldedTransfer-button')).toBe(false);
});

test.each(['held-0', 'unreadable'])(
  "should ask again before a release of another manager's hold: %s",
  async hold => {
    nativeModule.shieldedTransferHold.mockResolvedValue({
      ...heldBy(transfer),
      unreadable: true,
    });
    await open('shielded');
    // Both managers have answered, so that the notice never goes in between
    await type('session-managerId-input', 'other');
    await type('session-managerId-input', 'm');
    await press(`shieldedTransfer.${hold}.release-button`);
    expect(isShown(`shieldedTransfer.${hold}.release.confirm`)).toBe(true);
    await type('session-managerId-input', 'other');
    expect(isShown(`shieldedTransfer.${hold}`)).toBe(true);
    expect(isShown(`shieldedTransfer.${hold}.release.confirm`)).toBe(false);
  },
);

test('should release what the wallet cannot read by its own call', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue({
    transfers: [],
    unreadable: true,
  });
  nativeModule.releaseUnreadableShieldedTransferHold.mockResolvedValue(null);
  await open('shielded');
  expect(isOff('shieldedTransfer-button')).toBe(true);
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await press('shieldedTransfer.unreadable.release-button');
  await press('shieldedTransfer.unreadable.release.confirm');
  expect(nativeCalls().releaseUnreadableShieldedTransferHold).toStrictEqual([
    ['m', { walletId: W, acknowledgePossibleExecution: true }],
  ]);
  expect(isShown('shieldedTransfer.unreadable')).toBe(false);
});

test('should keep the hold and say why when the wallet refuses a release', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  nativeModule.releaseShieldedTransferHold.mockRejectedValue(
    new Error('a shielded transfer from this wallet is being sent'),
  );
  await open('shielded');
  await press('shieldedTransfer.held-0.release-button');
  await press('shieldedTransfer.held-0.release.confirm');
  expect(text('shieldedTransfer.releaseFailed')).toBe(
    'It was not released: a shielded transfer from this wallet is being sent',
  );
  expect(isOff('shieldedTransfer-button')).toBe(true);

  // It is not said of the hold of another manager
  await type('session-managerId-input', 'other');
  expect(isShown('shieldedTransfer.held-0')).toBe(true);
  expect(isShown('shieldedTransfer.releaseFailed')).toBe(false);
});

test('should keep the last answer when a read fails, and drop one that ends after a newer one', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await open('shielded');
  nativeModule.shieldedTransferHold.mockRejectedValueOnce(new Error('closed'));
  await syncEnds('m');
  expect(text('shieldedTransfer.notRead')).toContain('closed');
  expect(isOff('shieldedTransfer-button')).toBe(true);

  let endOlder = () => {};
  nativeModule.shieldedTransferHold.mockReturnValueOnce(
    new Promise(resolve => {
      endOlder = () => resolve(heldBy(transfer));
    }),
  );
  await syncEnds('m');
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await press('shieldedTransfer.readAgain-button');
  expect(isShown('shieldedTransfer.notRead')).toBe(false);
  expect(isOff('shieldedTransfer-button')).toBe(false);
  await act(async () => endOlder());
  expect(isOff('shieldedTransfer-button')).toBe(false);
});

test('should show the hold on Fund from Core with every funding still on, and release it there', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await open('shieldedFund');
  expect(text('shieldedFund.held-0')).toContain(RECIPIENT);
  for (const call of [
    'shieldedFundFromAssetLock',
    'shieldedFundFromAssetLockWithWaitResult',
    'shieldedFundFromWalletDrain',
    'shieldedFundFromWalletDrainWithWaitResult',
  ]) {
    expect(isOff(`${call}-button`)).toBe(false);
  }
  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  await press('shieldedFund.held-0.release-button');
  await press('shieldedFund.held-0.release.confirm');
  expect(nativeCalls().releaseShieldedTransferHold).toHaveLength(1);
  expect(isShown('shieldedFund.held-0')).toBe(false);
});

test.each([
  'shieldedFundFromAssetLock',
  'shieldedFundFromAssetLockWithWaitResult',
  'shieldedFundFromWalletDrain',
  'shieldedFundFromWalletDrainWithWaitResult',
])('should read the hold after %s', async call => {
  await open('shieldedFund');
  nativeModule[call].mockRejectedValue(refusal(133, 'notSent'));
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await press(`${call}-button`);
  expect(nativeCalls()[call]).toHaveLength(1);
  expect(reads()).toBe(2);
  expect(isShown('shieldedFund.held-0')).toBe(true);
});

test('should show what is not settled before a wallet is deleted, and delete it all the same', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue({
    ...heldBy(transfer),
    unreadable: true,
  });
  nativeModule.deleteWallet.mockResolvedValue(null);
  await open('wallet');
  expect(text('deleteWallet.held-0')).toContain(`1 DASH to ${RECIPIENT}`);
  expect(isShown('deleteWallet.unreadable')).toBe(true);
  expect(isOff('deleteWallet-button')).toBe(false);
  await press('deleteWallet-button');
  expect(nativeCalls().deleteWallet).toStrictEqual([['m', W]]);
  expect(nativeCalls().releaseShieldedTransferHold).toBeUndefined();
});

test('should delete a wallet whose hold could not be read', async () => {
  nativeModule.shieldedTransferHold.mockRejectedValue(new Error('closed'));
  await open('wallet');
  expect(text('deleteWallet.notRead')).toContain('closed');
  await press('deleteWallet-button');
  expect(nativeCalls().deleteWallet).toHaveLength(1);
});

test('should read the hold once the wallet is loaded or added again, also under the id that stood there', async () => {
  nativeModule.shieldedTransferHold.mockRejectedValueOnce(
    new Error('not loaded'),
  );
  await open('wallet');
  expect(isShown('deleteWallet.notRead')).toBe(true);
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  nativeModule.loadWallets.mockResolvedValue([W]);
  await press('loadWallets-button');
  expect(isShown('deleteWallet.notRead')).toBe(false);
  expect(isShown('deleteWallet.held-0')).toBe(true);

  nativeModule.shieldedTransferHold.mockResolvedValue(NOT_HELD);
  nativeModule.createWallet.mockResolvedValue(W);
  await press('createWallet-button');
  expect(isShown('deleteWallet.held-0')).toBe(false);
});

test('should fill the raw release from a transfer the wallet lists, and pass the acknowledgement on as chosen', async () => {
  nativeModule.shieldedTransferHold.mockResolvedValue(heldBy(transfer));
  await open('shieldedRecovery');
  await press('shieldedTransferHold-button');
  await press('shieldedTransferHold-row-0-use-button');
  await press('releaseShieldedTransferHold-button');
  await press('releaseShieldedTransferHold-acknowledgePossibleExecution-true');
  await press('releaseShieldedTransferHold-button');
  const args = { walletId: W, account: 3, activityId: 'ab'.repeat(32) };
  expect(nativeCalls().releaseShieldedTransferHold).toStrictEqual([
    ['m', { ...args, acknowledgePossibleExecution: false }],
    ['m', { ...args, acknowledgePossibleExecution: true }],
  ]);
});
