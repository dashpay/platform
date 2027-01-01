/**
 * Where one area's screen uses another area's calls: the keys of an identity
 * created from the shielded pool, the DashPay status under its home list,
 * the QR codes, the receive tabs, asset-lock amounts, the sync cards' extra
 * rows, the SPV shortcut, the top-up inputs, the contest and masternode
 * pickers, "run all queries" and the memory explorer. The raw calls keep
 * their own one-call buttons (`Coverage.test.tsx`); these are the flows
 * around them.
 *
 * @format
 */

import { Platform } from 'react-native';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { IdentityKey } from '@dashevo/react-native-sdk';
import {
  allByTestId,
  FILES,
  inputValue,
  isShown,
  open,
  output,
  press,
  renderApp,
  settle,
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
import { RESULTS as SYNC_RESULTS } from '../jest/results/sync';
import { RESULTS as WALLET_RESULTS } from '../jest/results/wallet';
import {
  receivedFromContacts,
  unlockBanner,
} from '../src/screens/dashpay/DashPayStatus';
import * as inputs from '../src/inputs';
import { base58OfHex } from '../src/screens/identities/format';
import { identitiesStore } from '../src/screens/identities/state';
import { topUpInputs } from '../src/screens/identities/topUpInputs';
import {
  diagnosticQueries,
  TEST_DATA,
} from '../src/screens/platform/diagnosticQueries';
import { shieldedIdentityKey } from '../src/screens/shielded/shieldedLogic';
import { reversedHex } from '../src/screens/sync/syncShared';

const W = 'aa'.repeat(32);
const W2 = 'cc'.repeat(32);
const I = 'bb'.repeat(32);
const NONE = '00'.repeat(32);

beforeEach(async () => {
  resetNativeModule();
  identitiesStore.reset();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', W);
  await type('session-identityId-input', I);
});

afterEach(async () => {
  jest.restoreAllMocks();
  await unmountApp();
});

function shown(testID: string): boolean {
  return allByTestId(testID).some(isShown);
}

/** The accessibility label of the QR code `testID` draws. */
function qrLabel(testID: string): string {
  const host = allByTestId(testID).find(node => typeof node.type === 'string');
  return host?.props.accessibilityLabel;
}

/** Opens a manager for `network` as `m`, so the session knows its network. */
async function openManager(network: 'testnet' | 'mainnet' = 'testnet') {
  nativeModule.openManager.mockResolvedValueOnce('m');
  await open('wallet');
  await press(`openManager-network-${network}`);
  await press('openManager-button');
  nativeModule.openManager.mockClear();
}

/** The calls made to `name`, none when it was not called. */
function callsOf(name: string): unknown[][] {
  return nativeCalls()[name] ?? [];
}

function sdkError(delivery: string | null, message = 'refused', platformRefusal = false) {
  return Object.assign(new Error(message), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code: 1,
      consensusCode: platformRefusal ? 40706 : null,
      consensusKind: platformRefusal ? 'state' : null,
      delivery,
      retryable: false,
      platformRefusal,
      message,
    },
  });
}

/** What a flow that refused says. */
function refusal(flow: string): string {
  const { error } = output(flow) as { error: { message: string } };
  return error.message;
}

describe('an identity created from the shielded pool', () => {
  const key = (keyId: number): IdentityKey => ({
    keyId,
    keyType: 0,
    purpose: 0,
    securityLevel: 0,
    publicKey: `02${String(keyId).repeat(64)}`,
    readOnly: false,
    contractBounds: null,
    totalBudget: null,
    expiresAt: null,
  });
  const row = (keyId: number) => ({
    keyId,
    keyType: 0,
    purpose: 0,
    securityLevel: 0,
    publicKey: `02${String(keyId).repeat(64)}`,
    readOnly: false,
  });

  /** A classical DashPay pair key, as the wallet adds it after the own key. */
  const pairKey = (keyId: number, purpose: number): IdentityKey => ({
    ...key(keyId),
    purpose,
    securityLevel: 3,
    contractBounds: {
      kind: 'singleContractDocumentType',
      id: 'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc',
      documentTypeName: 'contactRequest',
    },
  });

  /** What `provisionNewIdentity` resolves with: the wallet's slot, the own key, then the pair when it adds it. */
  function provisions(identityIndex: number, includesClassicalDashPayKeys: boolean) {
    nativeModule.provisionNewIdentity.mockResolvedValueOnce({
      identityIndex,
      keys: includesClassicalDashPayKeys
        ? [key(0), pairKey(1, 1), pairKey(2, 2)]
        : [key(0)],
      takesClassicalDashPayKeys: includesClassicalDashPayKeys,
      includesClassicalDashPayKeys,
      fundingMinimumCredits: '210000',
    });
  }

  test('should write a key row in the form the creation takes, each kind of bounds and limit included', () => {
    expect(shieldedIdentityKey(key(0))).toStrictEqual(row(0));
    expect(
      shieldedIdentityKey({
        ...key(0),
        contractBounds: { kind: 'singleContract', id: I },
        totalBudget: '5',
        expiresAt: '6',
      }),
    ).toStrictEqual({
      ...row(0),
      contractBounds: { kind: 'singleContract', contractId: I },
      totalBudget: '5',
      expiresAt: '6',
    });
    expect(
      shieldedIdentityKey({
        ...key(0),
        contractBounds: {
          kind: 'singleContractDocumentType',
          id: I,
          documentTypeName: 'note',
        },
      }).contractBounds,
    ).toStrictEqual({
      kind: 'singleContractDocumentType',
      contractId: I,
      documentType: 'note',
    });
    expect(
      shieldedIdentityKey({
        ...key(0),
        contractBounds: { kind: 'contractGroup', id: I },
      }).contractBounds,
    ).toStrictEqual({ kind: 'contractGroup', contractGroupId: I });
  });

  test('should provision the identity with the DashPay pair asked for, and create with the slot and keys the wallet gave', async () => {
    provisions(4, true);
    nativeModule.shieldedIdentityCreateFromPool.mockResolvedValue(W2);
    await open('shieldedIdentityPool');
    expect(shown('prepareShieldedIdentityKeys-identityIndex-input')).toBe(false);
    await press('prepareShieldedIdentityKeys-button');

    // One call: the wallet picks the slot and adds the pair, the app reads
    // no stored identities or locks and derives no key itself.
    expect(nativeCalls()).toStrictEqual({
      provisionNewIdentity: [['m', W, { withClassicalDashPayKeys: true }]],
    });
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('4');
    await press('shieldedIdentityCreateFromPool-button');

    const [[, args]] = callsOf('shieldedIdentityCreateFromPool') as [
      [string, { identityIndex: number; keys: Record<string, unknown>[] }],
    ];
    expect(args.identityIndex).toBe(4);
    expect(args.keys[0]).toStrictEqual(row(0));
    expect(
      args.keys.slice(1).map(pair => [pair.keyId, pair.purpose]),
    ).toStrictEqual([
      [1, 1],
      [2, 2],
    ]);
    expect(args.keys[1].contractBounds).toMatchObject({
      kind: 'singleContractDocumentType',
      documentType: 'contactRequest',
    });
    expect(inputValue('session-identityId-input')).toBe(W2);
    // The slot is used: its keys are gone from the form.
    expect(inputValue('shieldedIdentityCreateFromPool-keys-input')).toBe('');
  });

  test('should not offer the keys of one wallet to another', async () => {
    provisions(7, false);
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('7');
    expect(
      JSON.parse(inputValue('shieldedIdentityCreateFromPool-keys-input')),
    ).toStrictEqual([row(0)]);

    await type('session-walletId-input', W2);
    expect(inputValue('shieldedIdentityCreateFromPool-keys-input')).toBe('');
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('');
  });

  test('should leave the slot after a failed creation to the wallet, and send each creation the slot it provisioned', async () => {
    provisions(4, false);
    provisions(5, false);
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    nativeModule.shieldedIdentityCreateFromPool.mockRejectedValueOnce(
      sdkError('maybeSent'),
    );
    await press('shieldedIdentityCreateFromPool-button');
    await press('prepareShieldedIdentityKeys-button');
    await press('shieldedIdentityCreateFromPool-button');

    // The app asks the same way each time: the wallet, which still holds
    // slot 4 after a creation that may have been sent, picks slot 5.
    expect(callsOf('provisionNewIdentity')).toStrictEqual([
      ['m', W, { withClassicalDashPayKeys: true }],
      ['m', W, { withClassicalDashPayKeys: true }],
    ]);
    expect(
      callsOf('shieldedIdentityCreateFromPool').map(
        ([, args]) => (args as { identityIndex: number }).identityIndex,
      ),
    ).toStrictEqual([4, 5]);
    // A creation was sent at slot 4: the app gives nothing back.
    expect(callsOf('releaseProvisionedIdentitySlot')).toHaveLength(0);
  });

  test('should leave the keys releasable when the app cannot build a creation\'s arguments', async () => {
    provisions(4, false);
    provisions(4, false);
    nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
    const read = inputs.requiredNumberArg;
    jest.spyOn(inputs, 'requiredNumberArg').mockImplementation(field => {
      if (field === 'not a number') {
        throw new Error('account is not a number');
      }
      return read(field);
    });
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    await type('shieldedIdentityCreateFromPool-account-input', 'not a number');
    await press('shieldedIdentityCreateFromPool-button');
    expect(text('shieldedIdentityCreateFromPool-status')).toBe('error');
    await press('prepareShieldedIdentityKeys-button');

    // Nothing was sent at slot 4, so preparing again gives it back.
    expect(callsOf('shieldedIdentityCreateFromPool')).toHaveLength(0);
    expect(callsOf('releaseProvisionedIdentitySlot')).toStrictEqual([['m', W, 4]]);
  });

  test('should clear the keys of a creation that sent nothing, and give nothing back for them', async () => {
    provisions(4, false);
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    nativeModule.shieldedIdentityCreateFromPool.mockRejectedValueOnce(
      sdkError('notSent'),
    );
    await press('shieldedIdentityCreateFromPool-button');

    // The wallet gave slot 4 back: the spent keys are gone from the form.
    expect(inputValue('shieldedIdentityCreateFromPool-keys-input')).toBe('');
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('');
    await press('back-button');
    expect(callsOf('releaseProvisionedIdentitySlot')).toHaveLength(0);
  });

  test('should keep only the last of overlapping preparations, give back the one it overtook, and give back the shown keys when the screen goes away', async () => {
    let finishFirst: (value: unknown) => void = () => undefined;
    nativeModule.provisionNewIdentity.mockReturnValueOnce(
      new Promise(resolve => {
        finishFirst = resolve;
      }),
    );
    provisions(5, false);
    nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    await press('prepareShieldedIdentityKeys-button');
    await settle(() =>
      finishFirst({
        identityIndex: 4,
        keys: [key(0)],
        takesClassicalDashPayKeys: false,
        includesClassicalDashPayKeys: false,
        fundingMinimumCredits: '210000',
      }),
    );

    expect(callsOf('releaseProvisionedIdentitySlot')).toStrictEqual([['m', W, 4]]);
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('5');
    await press('back-button');
    expect(callsOf('releaseProvisionedIdentitySlot')).toStrictEqual([
      ['m', W, 4],
      ['m', W, 5],
    ]);
  });

  test('should give back the slot of keys no creation was sent at before preparing again, also after the slot was edited', async () => {
    provisions(4, false);
    provisions(4, false);
    provisions(4, false);
    nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    await press('prepareShieldedIdentityKeys-button');
    // A creation at another slot than the provisioned one leaves slot 4 unsent.
    await type('shieldedIdentityCreateFromPool-identityIndex-input', '9');
    nativeModule.shieldedIdentityCreateFromPool.mockRejectedValueOnce(
      sdkError('notSent'),
    );
    await press('shieldedIdentityCreateFromPool-button');
    await press('prepareShieldedIdentityKeys-button');

    expect(callsOf('releaseProvisionedIdentitySlot')).toStrictEqual([
      ['m', W, 4],
      ['m', W, 4],
    ]);
    expect(callsOf('provisionNewIdentity')).toHaveLength(3);
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('4');
  });

  test('should never retry with keys whose creation sent nothing, also after whitespace was added to them while it ran', async () => {
    provisions(4, false);
    let refuse: (error: unknown) => void = () => undefined;
    nativeModule.shieldedIdentityCreateFromPool.mockReturnValueOnce(
      new Promise((_resolve, reject) => {
        refuse = reject;
      }),
    );
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    await press('shieldedIdentityCreateFromPool-button');
    await type(
      'shieldedIdentityCreateFromPool-keys-input',
      `${inputValue('shieldedIdentityCreateFromPool-keys-input')} `,
    );
    await settle(() => refuse(sdkError('notSent')));

    // The wallet gave slot 4 back: its keys are gone, edited or not.
    expect(inputValue('shieldedIdentityCreateFromPool-keys-input')).toBe('');
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('');
    await press('shieldedIdentityCreateFromPool-button');
    const [, retry] = callsOf('shieldedIdentityCreateFromPool')[1] as [
      string,
      { identityIndex: unknown; keys: unknown },
    ];
    expect(retry.identityIndex).toBeUndefined();
    expect(retry.keys).toBeUndefined();
  });

  test('should not bring back keys whose creation sent nothing while another wallet was shown', async () => {
    provisions(4, false);
    let refuse: (error: unknown) => void = () => undefined;
    nativeModule.shieldedIdentityCreateFromPool.mockReturnValueOnce(
      new Promise((_resolve, reject) => {
        refuse = reject;
      }),
    );
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    await press('shieldedIdentityCreateFromPool-button');
    await type('session-walletId-input', W2);
    await settle(() => refuse(sdkError('notSent')));
    await type('session-walletId-input', W);

    expect(inputValue('shieldedIdentityCreateFromPool-keys-input')).toBe('');
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('');
    // Sent once: the slot is the wallet's to settle, never given back here.
    await press('back-button');
    expect(callsOf('releaseProvisionedIdentitySlot')).toHaveLength(0);
  });

  test('should keep the provisioned keys after a creation at an edited slot sent nothing, and give back the provisioned slot, never the edited one', async () => {
    provisions(4, false);
    nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
    await open('shieldedIdentityPool');
    await press('prepareShieldedIdentityKeys-button');
    const provisionedKeys = inputValue('shieldedIdentityCreateFromPool-keys-input');
    await type('shieldedIdentityCreateFromPool-identityIndex-input', '9');
    nativeModule.shieldedIdentityCreateFromPool.mockRejectedValueOnce(
      sdkError('notSent'),
    );
    await press('shieldedIdentityCreateFromPool-button');

    // Slot 4 is still held and its keys unsent: the form keeps them.
    expect(text('shieldedIdentityCreateFromPool-status')).toBe('error');
    expect(inputValue('shieldedIdentityCreateFromPool-keys-input')).toBe(provisionedKeys);
    expect(
      inputValue('shieldedIdentityCreateFromPool-identityIndex-input'),
    ).toBe('9');
    expect(callsOf('releaseProvisionedIdentitySlot')).toHaveLength(0);
    await press('back-button');
    expect(callsOf('releaseProvisionedIdentitySlot')).toStrictEqual([['m', W, 4]]);
  });
});

describe('the DashPay status under the home list', () => {
  /** The same words stand in the Swift and Kotlin example apps. */
  const WAITING =
    'DashPay setup is waiting: contact accounts to build, or requests from your contact code to check. Unlock finishes it and reads the saved names and notes of contacts.';

  const balance = (typeTag: number, userIdentityId: string) => ({
    ...(WALLET_RESULTS.accountBalances as object[])[0],
    typeTag,
    userIdentityId,
    confirmed: '100000000',
    unconfirmed: '50000000',
  });

  test('should word the banner as the reference apps do, a seed mismatch first, and offer Unlock only for waiting setup', () => {
    const status = {
      pendingAccountBuilds: 0,
      seedMismatch: false,
      draining: false,
    };
    expect(unlockBanner(null)).toBeNull();
    expect(unlockBanner(status)).toBeNull();
    // The SDK counts operations, not contacts: the number is not shown
    for (const pendingAccountBuilds of [1, 4]) {
      expect(unlockBanner({ ...status, pendingAccountBuilds })).toStrictEqual({
        text: WAITING,
        offersUnlock: true,
      });
    }
    expect(
      unlockBanner({ ...status, pendingAccountBuilds: 2, draining: true }),
    ).toStrictEqual({ text: 'Finishing contact setup…', offersUnlock: false });
    expect(
      unlockBanner({
        pendingAccountBuilds: 2,
        draining: true,
        seedMismatch: true,
      })?.text,
    ).toContain('Seed verification failed');
  });

  test("should add up only the identity's own receiving accounts", () => {
    const rows = [balance(12, I), balance(12, W2), balance(13, I)];
    expect(receivedFromContacts(rows as never, I.toUpperCase())).toBe(
      '150000000',
    );
    expect(receivedFromContacts([], I)).toBe('0');
  });

  test('should show what was received and the banner, unlock, and read the banner again', async () => {
    nativeModule.accountBalances.mockResolvedValue([balance(12, I)]);
    nativeModule.walletUnlockStatus.mockResolvedValueOnce({
      pendingAccountBuilds: 2,
      seedMismatch: false,
      draining: false,
    });
    await press('tab-dashpay');
    expect(nativeCalls()).toStrictEqual({});
    expect(text('dashpayStatus-received')).toBe('-');

    await press('dashpayStatus-read-button');
    expect(text('dashpayStatus-received')).toBe('1.50000000 DASH');
    expect(text('dashpayStatus-banner')).toBe(WAITING);

    nativeModule.unlockWallet.mockResolvedValue(true);
    nativeModule.walletUnlockStatus.mockResolvedValueOnce(null);
    await press('dashpayStatus-unlock-button');
    expect(callsOf('unlockWallet')).toStrictEqual([['m', W]]);
    expect(shown('dashpayStatus-banner')).toBe(false);

    await type('session-walletId-input', W2);
    expect(text('dashpayStatus-received')).toBe('-');
  });

  test('should say so when the wallet has no mnemonic here, and show the mismatch a refused unlock found', async () => {
    const waiting = {
      pendingAccountBuilds: 1,
      seedMismatch: false,
      draining: false,
    };
    nativeModule.walletUnlockStatus.mockResolvedValue(waiting);
    nativeModule.unlockWallet.mockResolvedValueOnce(false);
    await press('tab-dashpay');
    await press('dashpayStatus-read-button');
    await press('dashpayStatus-unlock-button');
    expect(refusal('dashpayStatus-unlock')).toContain(
      'mnemonic is not on this device',
    );

    nativeModule.unlockWallet.mockRejectedValueOnce(sdkError(null));
    nativeModule.walletUnlockStatus.mockResolvedValue({
      ...waiting,
      seedMismatch: true,
    });
    await press('dashpayStatus-unlock-button');
    expect(text('dashpayStatus-banner')).toContain('Seed verification failed');
    expect(shown('dashpayStatus-unlock-button')).toBe(false);
  });
});

describe('DashPay links and addresses', () => {
  test('should draw the contact code as a QR code, of the identity that shows it only', async () => {
    nativeModule.showContactCode.mockResolvedValue({
      code: 'dash:?du=alice&dapk=x',
      kind: 'olderRequest',
      validUntil: 1798243200,
      recorded: false,
    });
    await open('dashpay-profile');
    expect(shown('dashpay.profile.qr')).toBe(false);
    await press('showContactCode-button');
    expect(shown('dashpay.profile.qr')).toBe(true);
    expect(qrLabel('dashpay.profile.qr')).toBe('QR code of your contact code');
    await type('session-identityId-input', W2);
    expect(shown('dashpay.profile.qr')).toBe(false);
  });

  test('should draw the invitation QR code only when asked, and never name the link in it', async () => {
    nativeModule.createInvitation.mockResolvedValue(
      'dashpay://invite?pk=secret',
    );
    await open('dashpay-create-invitation');
    await press('createInvitation-button');
    expect(shown('createInvitation-qr')).toBe(false);
    await press('createInvitation-qr-button');
    expect(shown('createInvitation-qr')).toBe(true);
    expect(qrLabel('createInvitation-qr')).toBe(
      'QR code of the invitation link',
    );
    // Another wallet has no code, and going back shows none by itself.
    await type('session-walletId-input', W2);
    expect(shown('createInvitation-qr')).toBe(false);
    await type('session-walletId-input', W);
    expect(shown('createInvitation-qr-button')).toBe(true);
    expect(shown('createInvitation-qr')).toBe(false);
    await press('createInvitation-qr-button');
    expect(shown('createInvitation-qr')).toBe(true);
    // A new voucher's code is hidden again.
    await press('createInvitation-button');
    expect(shown('createInvitation-qr')).toBe(false);
  });

  test('should say so when a link is too long for a QR code', async () => {
    nativeModule.showContactCode.mockResolvedValue({
      code: 'x'.repeat(3000),
      kind: 'olderRequest',
      validUntil: 1798243200,
      recorded: false,
    });
    await open('dashpay-profile');
    await press('showContactCode-button');
    expect(text('dashpay.profile.qr')).toContain('too long for a QR code');
  });

  test("should set the profile's Core address to the wallet's, on the manager's network, asking for one address only", async () => {
    await openManager('mainnet');
    nativeModule.nextCoreReceiveAddress
      .mockRejectedValueOnce(sdkError(null))
      .mockResolvedValueOnce('XFirst')
      .mockResolvedValueOnce('XOtherWallet');
    nativeModule.paymentAddressBytes.mockResolvedValue('4c11');
    await open('dashpay-profile');
    await press('profile-walletCoreAddress-button');
    expect(text('profile-walletCoreAddress-status')).toBe('error');
    await press('profile-walletCoreAddress-button');
    await press('profile-walletCoreAddress-button');

    // One refused request, then one address for the two presses after it.
    expect(callsOf('nextCoreReceiveAddress')).toStrictEqual([
      ['m', W, 0],
      ['m', W, 0],
    ]);
    expect(callsOf('paymentAddressBytes')).toStrictEqual([
      ['core', 'XFirst', 'mainnet'],
      ['core', 'XFirst', 'mainnet'],
    ]);
    expect(inputValue('profile-core-bytes-input')).toBe('4c11');
    await press('updateProfile-button');
    expect(callsOf('updateProfile')[0][2]).toMatchObject({
      corePaymentAddress: { action: 'set', bytes: '4c11' },
    });

    await type('session-walletId-input', W2);
    await press('profile-walletCoreAddress-button');
    expect(callsOf('nextCoreReceiveAddress')[2]).toStrictEqual(['m', W2, 0]);
  });
});

describe("a profile's addresses after the session changes", () => {
  test.each([
    ['identity', 'session-identityId-input'],
    ['wallet', 'session-walletId-input'],
  ])(
    'should not publish an address set before the %s changed',
    async (_what, handle) => {
      nativeModule.nextCoreReceiveAddress.mockResolvedValue('yFirst');
      nativeModule.paymentAddressBytes.mockResolvedValue('8c11');
      await open('dashpay-profile');
      await press('profile-walletCoreAddress-button');
      await type('profile-platform-bytes-input', '00');
      await press('profile-platform-action-set');
      await type(handle, W2);

      expect(inputValue('profile-core-bytes-input')).toBe('');
      expect(inputValue('paymentAddressBytes-text-input')).toBe('');
      await press('updateProfile-button');
      expect(callsOf('updateProfile')[0][2]).toMatchObject({
        corePaymentAddress: { action: 'keep' },
        platformPaymentAddress: { action: 'keep' },
        shieldedAddress: { action: 'keep' },
      });
    },
  );

  test('should drop an address whose bytes arrive after the identity changed', async () => {
    const answers: ((bytes: string) => void)[] = [];
    nativeModule.nextCoreReceiveAddress.mockResolvedValue('yFirst');
    nativeModule.paymentAddressBytes.mockImplementation(
      () => new Promise(resolve => answers.push(resolve)),
    );
    await open('dashpay-profile');
    await press('paymentAddressBytes-button');
    await press('profile-walletCoreAddress-button');
    await type('session-identityId-input', W2);
    await settle(() => answers.forEach(answer => answer('8c11')));

    expect(answers).toHaveLength(2);
    expect(inputValue('profile-core-bytes-input')).toBe('');
    expect(refusal('profile-walletCoreAddress')).toContain('press again');
  });
});

describe('receive', () => {
  const platformRow = (
    address: string,
    addressIndex: number,
    isUsed: boolean,
  ) => ({
    address,
    addressIndex,
    accountIndex: 0,
    isUsed,
    derivationPath: 'p',
  });

  test('should show the lowest unused Platform address with its QR code, and not for another wallet', async () => {
    nativeModule.platformAddresses.mockResolvedValue([
      platformRow('tdash1third', 2, false),
      platformRow('tdash1used', 0, true),
      platformRow('tdash1second', 1, false),
    ]);
    await open('walletReceive');
    await press('walletReceive-tab-platform');
    await press('walletReceive-platform-load-button');
    expect(text('walletReceive-platform-address')).toBe('tdash1second');
    expect(qrLabel('walletReceive-platform-qr')).toBe(
      'QR code of tdash1second',
    );
    expect(shown('walletReceive-address')).toBe(false);

    await type('walletReceive-walletId-input', W2);
    expect(text('walletReceive-platform-address')).toContain('none yet');
    expect(shown('walletReceive-platform-qr')).toBe(false);
  });

  test("should show the shielded address as the SDK writes it for the manager's network", async () => {
    await open('walletReceive');
    await press('walletReceive-tab-shielded');
    await press('walletReceive-shielded-load-button');
    expect(refusal('walletReceive-shielded-load')).toContain(
      'network is not known',
    );

    await openManager();
    await open('walletReceive');
    nativeModule.shieldedDefaultAddress.mockResolvedValueOnce(null);
    await press('walletReceive-shielded-load-button');
    expect(text('walletReceive-shielded-address')).toContain('none yet');
    nativeModule.shieldedDefaultAddress.mockResolvedValueOnce('ef');
    nativeModule.paymentAddressString.mockResolvedValue('tdash1shielded');
    await press('walletReceive-shielded-load-button');
    expect(callsOf('shieldedDefaultAddress')[1]).toStrictEqual(['m', W, 0]);
    expect(callsOf('paymentAddressString')).toStrictEqual([
      ['shielded', 'ef', 'testnet'],
    ]);
    expect(qrLabel('walletReceive-shielded-qr')).toBe(
      'QR code of tdash1shielded',
    );
  });
});

test('should show what an asset lock locked, every output of it, in the list and the detail', async () => {
  const [stored] = WALLET_RESULTS.storedTransactions as object[];
  const lock = 'ab'.repeat(32);
  const untracked = 'cd'.repeat(32);
  const assetLock = { ...stored, transactionTypeKind: 6, netAmount: '-226' };
  nativeModule.walletTxos.mockResolvedValue([
    { txid: lock, spendingTxid: untracked },
  ]);
  nativeModule.walletAssetLocks.mockResolvedValue([
    { outPointHex: `${lock}:0`, amountDuffs: '100000' },
    { outPointHex: `${lock}:1`, amountDuffs: '50000' },
  ]);
  nativeModule.storedTransactions.mockResolvedValue([
    { ...assetLock, txid: lock, firstSeen: '2' },
    { ...assetLock, txid: untracked, firstSeen: '1' },
  ]);
  await open('walletTransactions');
  await press('walletTransactions-load-button');
  await press('storedTransactions-button');

  expect(text('walletTransactions-row-0')).toContain(
    'Asset lock -0.00150000 DASH',
  );
  expect(text('walletTransactions-row-1')).toContain(
    'Asset lock (amount unavailable)',
  );
  await press('walletTransactions-row-0');
  expect(text('walletTransactionDetail-locked')).toBe('0.00150000');
  expect(text('walletTransactionDetail-amount')).toBe('-0.00000226');
});

describe('the SPV shortcut', () => {
  test("should start SPV with the open manager's folder and the network's seeds, and leave a running one alone", async () => {
    await openManager();
    await open('walletSend');
    nativeModule.isSpvRunning.mockResolvedValueOnce(false);
    await press('walletSend-startSpv-button');
    nativeModule.isSpvRunning.mockResolvedValueOnce(true);
    await press('walletSend-startSpv-button');

    expect(callsOf('startSpv')).toStrictEqual([
      [
        'm',
        {
          dataDir: `${FILES}/SPV/testnet`,
          peers: [],
          restrictToConfiguredPeers: false,
        },
      ],
    ]);
    expect(output('walletSend-startSpv')).toMatchObject({
      value: 'already running',
    });
  });

  test('should start nothing for a manager whose network it does not know', async () => {
    await open('walletSend');
    await press('walletSend-startSpv-button');
    expect(refusal('walletSend-startSpv')).toContain('Core (SPV)');
    expect(nativeCalls()).toStrictEqual({});
  });

  test.each([
    ['walletSend', 'walletSend'],
    ['fundPlatformAddresses', 'fundPlatformAddresses'],
    ['resumeFundPlatformAddresses', 'resumeFundPlatformAddresses'],
    ['shieldedFund', 'shieldedFund'],
    ['shieldedPending', 'shieldedPending'],
    ['shieldedSeed', 'shieldedSeed'],
    ['identity-create', 'identity-create'],
    ['identity-top-up', 'identity-top-up'],
    ['dashpay-contact', 'dashpay-contact'],
    ['dashpay-create-invitation', 'dashpay-create-invitation'],
  ])('should be on the screen %s', async (screenKey, name) => {
    await open(screenKey);
    expect(shown(`${name}-startSpv-button`)).toBe(true);
  });
});

describe('top-up inputs', () => {
  const balances = [
    { addressType: 0, hash: 'small', credits: '10' },
    { addressType: 0, hash: 'empty', credits: '0' },
    { addressType: 0, hash: 'large', credits: '9007199254740993' },
  ];

  test('should take the largest balances first and only what is needed of the last, exactly', () => {
    expect(topUpInputs(balances, 9007199254740996n)).toStrictEqual([
      { addressType: 0, hash: 'large', credits: '9007199254740993' },
      { addressType: 0, hash: 'small', credits: '3' },
    ]);
    expect(topUpInputs(balances, 9007199254741004n)).toBeNull();
    expect(topUpInputs(balances, 0n)).toBeNull();
  });

  test('should leave the choice of the addresses to Rust, and an empty fee reserve out', async () => {
    await open('identity-top-up');
    await type('topUpIdentityFromAccountAddresses-amountCredits-input', '1000');
    await press('topUpIdentityFromAccountAddresses-button');
    await type('topUpIdentityFromAccountAddresses-accountIndex-input', '1');
    await type('topUpIdentityFromAccountAddresses-feeReserveCredits-input', '50');
    await press('topUpIdentityFromAccountAddresses-button');

    expect(callsOf('topUpIdentityFromAccountAddresses')).toStrictEqual([
      ['m', W, I, { accountIndex: 0, amountCredits: '1000' }],
      ['m', W, I, { accountIndex: 1, amountCredits: '1000', feeReserveCredits: '50' }],
    ]);
    expect(callsOf('platformAddressBalances')).toStrictEqual([]);
  });

  test('should fill the inputs the top-up sends, and keep them when the balances do not cover the amount', async () => {
    nativeModule.platformAddressBalances.mockResolvedValue(balances);
    await open('identity-top-up');
    await type('identity-top-up-pick-credits-input', '1.5');
    await press('identity-top-up-pick-button');
    expect(refusal('identity-top-up-pick')).toContain('whole number');
    await type('identity-top-up-pick-credits-input', '7');
    await press('identity-top-up-pick-button');
    await type('identity-top-up-pick-credits-input', '99999999999999999');
    await press('identity-top-up-pick-button');
    expect(refusal('identity-top-up-pick')).toContain('do not cover');
    await press('topUpIdentityFromAddresses-button');

    expect(callsOf('topUpIdentityFromAddresses')).toStrictEqual([
      ['m', W, I, [{ addressType: 0, hash: 'large', credits: '7' }]],
    ]);
  });

  test('should drop picked inputs when the wallet changes', async () => {
    nativeModule.platformAddressBalances.mockResolvedValue(balances);
    await open('identity-top-up');
    await type('identity-top-up-pick-credits-input', '7');
    await press('identity-top-up-pick-button');
    expect(inputValue('topUpIdentityFromAddresses-inputs-input')).toContain(
      'large',
    );
    await type('session-walletId-input', W2);
    expect(inputValue('topUpIdentityFromAddresses-inputs-input')).toBe('');
  });

  test("should not fill one wallet's inputs for another", async () => {
    let answer: (rows: unknown) => void = () => undefined;
    nativeModule.platformAddressBalances.mockReturnValue(
      new Promise(resolve => {
        answer = resolve;
      }),
    );
    await open('identity-top-up');
    await type('identity-top-up-pick-credits-input', '7');
    await press('identity-top-up-pick-button');
    await type('session-walletId-input', W2);
    await settle(() => answer(balances));
    expect(refusal('identity-top-up-pick')).toContain('pick again');
    expect(inputValue('topUpIdentityFromAddresses-inputs-input')).toBe('');
  });
});

describe('contests', () => {
  test('should open the contest of a listed name with its label', async () => {
    nativeModule.contestedDpnsNames.mockResolvedValue({
      labels: ['b0b'],
      refreshedCount: 1,
    });
    await open('dpns-identity-names');
    await press('contestedDpnsNames-button');
    await press('contestedDpnsNames-row-0');
    expect(shownTestIds().has('screen-contestDetail')).toBe(true);
    expect(inputValue('normalizeDpnsLabel-label-input')).toBe('b0b');

    nativeModule.dpnsGetAllContestedUsernames.mockResolvedValue(['a11ce']);
    await open('dpns-queries');
    await press('dpnsGetAllContestedUsernames-button');
    await press('dpnsGetAllContestedUsernames-row-0');
    expect(shownTestIds().has('screen-contestDetail')).toBe(true);
    expect(inputValue('contestDetail-indexValue-input')).toBe('a11ce');
  });

  test("should fill the vote's proTxHash from the wallet's masternodes that have a voting key", async () => {
    const [node] = SYNC_RESULTS.masternodes as Record<string, unknown>[];
    const wire = `${'0a'.repeat(31)}ff`;
    nativeModule.masternodes.mockResolvedValue([
      { ...node, orderIndex: 2, typeIndex: 2, proTxHash: '34'.repeat(32) },
      { ...node, orderIndex: 1, votingKeyHash: null },
      { ...node, orderIndex: 0, proTxHash: wire },
    ]);
    await open('contestDetail');
    await press('walletMasternodes-load-button');
    expect(allByTestId('walletMasternodes-row-2')).toHaveLength(0);
    // Shown as Core displays it, handed on in wire order.
    expect(text('walletMasternodes-row-0')).toContain('Evonode 1ff0a0a0a…');
    await press('walletMasternodes-row-0');
    await press('castMasternodeContestedResourceVote-button');
    expect(callsOf('castMasternodeContestedResourceVote')[0]).toMatchObject([
      'm',
      W,
      { proTxHash: wire },
    ]);

    await type('session-walletId-input', W2);
    expect(shown('walletMasternodes-row-0')).toBe(false);
    nativeModule.masternodes.mockResolvedValue([]);
    await press('walletMasternodes-load-button');
    expect(shown('walletMasternodes-empty')).toBe(true);
  });
});

describe('sync cards', () => {
  test('should add up the stored Platform balances and active addresses of every loaded wallet', async () => {
    nativeModule.listWalletIdsAtomic.mockResolvedValue([W, W2]);
    nativeModule.platformAddresses.mockImplementation(async (_m, wallet) =>
      wallet === W
        ? [{ balance: '100000000000' }, { balance: '0' }]
        : [{ balance: '50000000000' }],
    );
    await open('syncPlatform');
    expect(text('syncPlatform-balance')).toBe('-');
    await press('syncPlatform-holdings-button');
    expect(text('syncPlatform-balance')).toBe(
      '150000000000 credits (1.5 DASH)',
    );
    expect(text('syncPlatform-activeAddresses')).toBe('2');
  });

  test('should hide the masternodes row for an SDK in trusted mode only', async () => {
    await open('syncCore');
    nativeModule.getSdkStatus.mockResolvedValueOnce({ mode: 'adaptive' });
    await press('syncCore-sdkMode-button');
    expect(shown('syncCore-masternodes')).toBe(true);
    nativeModule.getSdkStatus.mockResolvedValueOnce({ mode: 'trusted' });
    await press('syncCore-sdkMode-button');
    expect(shown('syncCore-masternodes')).toBe(false);
  });

  test('should keep the masternodes row and make no status call on Android, whose SDK has none', async () => {
    jest.replaceProperty(Platform, 'OS', 'android');
    await open('syncCore');
    expect(shown('syncCore-sdkMode-button')).toBe(false);
    expect(shown('syncCore-masternodes')).toBe(true);
  });

  test("should read a masternode's claimable balance from its identity, and end the warning of a withdrawal made before the read", async () => {
    const wire = `${'0a'.repeat(31)}ff`;
    await open('masternodeDetail');
    await type('masternodeDetail-proTxHash-input', wire);
    nativeModule.masternodeWithdraw.mockRejectedValueOnce(
      sdkError('maybeSent'),
    );
    await press('masternodeWithdraw-button');
    expect(shown('masternodeDetail-unconfirmed')).toBe(true);

    nativeModule.getIdentityBalance.mockRejectedValueOnce(sdkError(null));
    await press('masternodeDetail-claimable-read-button');
    expect(shown('masternodeDetail-unconfirmed')).toBe(true);
    nativeModule.getIdentityBalance.mockResolvedValueOnce('100000000000');
    await press('masternodeDetail-claimable-read-button');
    expect(callsOf('getIdentityBalance')[1]).toStrictEqual([
      'm',
      base58OfHex(reversedHex(wire)),
    ]);
    expect(text('masternodeDetail-claimable')).toBe(
      '100000000000 credits (1 DASH)',
    );
    expect(shown('masternodeDetail-unconfirmed')).toBe(false);

    await type('masternodeDetail-proTxHash-input', '12'.repeat(32));
    expect(text('masternodeDetail-claimable')).toBe('-');
  });

  test('should say Platform refused a withdrawal the package marked, and keep its warning', async () => {
    await open('masternodeDetail');
    nativeModule.masternodeWithdraw.mockRejectedValueOnce(
      sdkError('maybeSent', 'refused', true),
    );
    await press('masternodeWithdraw-button');
    expect(shown('masternodeDetail-unconfirmed')).toBe(true);
    expect(text('masternodeDetail-unconfirmed')).toContain(
      'Platform refused this (consensus error code 40706). Check before trying again.',
    );
    expect(text('masternodeDetail-unconfirmed')).not.toContain('may have gone through');

    nativeModule.masternodeWithdraw.mockRejectedValueOnce(sdkError('maybeSent'));
    await press('masternodeWithdraw-button');
    expect(text('masternodeDetail-unconfirmed')).toContain('may have gone through');
  });

  test('should keep the warning of a withdrawal that ended while the balance was being read', async () => {
    let answer: (balance: string) => void = () => undefined;
    nativeModule.getIdentityBalance.mockReturnValue(
      new Promise(resolve => {
        answer = resolve;
      }),
    );
    nativeModule.masternodeWithdraw.mockRejectedValue(sdkError('maybeSent'));
    await open('masternodeDetail');
    await press('masternodeWithdraw-button');
    await press('masternodeDetail-claimable-read-button');
    await press('masternodeWithdraw-button');
    await settle(() => answer('5'));
    expect(shown('masternodeDetail-unconfirmed')).toBe(true);
  });
});

describe('run all queries', () => {
  test('should name each id the same in Base58 and in hex', () => {
    expect(base58OfHex(TEST_DATA.identityIdHex)).toBe(TEST_DATA.identityId);
    expect(base58OfHex(TEST_DATA.identityId2Hex)).toBe(TEST_DATA.identityId2);
    expect(base58OfHex(TEST_DATA.dpnsContractIdHex)).toBe(
      TEST_DATA.dpnsContractId,
    );
    expect(base58OfHex(TEST_DATA.tokenIdHex)).toBe(TEST_DATA.tokenId);
    expect(base58OfHex(TEST_DATA.groupContractIdHex)).toBe(
      '49PJEnNx7ReCitzkLdkDNr4s6RScGsnNexcdSZJ1ph5N',
    );
    expect(base58OfHex(TEST_DATA.groupActionIdHex)).toBe(
      '6XJzL6Qb8Zhwxt4HFwh8NAn7q1u4dwdoUf8EmgzDudFZ',
    );
  });

  test.each([
    ['ios', 60],
    ['android', 58],
  ] as const)(
    'should cover every area on %s, each query once and under the name of the call it makes',
    async (os, total) => {
      jest.replaceProperty(Platform, 'OS', os);
      const queries = diagnosticQueries();
      expect(queries).toHaveLength(total);
      expect(new Set(queries.map(({ name }) => name)).size).toBe(total);
      expect(new Set(queries.map(({ category }) => category)).size).toBe(12);
      for (const { name, run } of queries) {
        resetNativeModule();
        nativeModule[name].mockResolvedValue(null);
        await run('m');
        expect(Object.keys(nativeCalls())).toStrictEqual([name]);
      }
    },
  );
});

describe('the memory explorer', () => {
  test('should show how each sync stands, one that fails beside the others', async () => {
    nativeModule.isSpvRunning.mockResolvedValue(true);
    nativeModule.isShieldedSyncRunning.mockRejectedValue(
      sdkError(null, 'no shielded pool'),
    );
    nativeModule.lastPlatformAddressSyncUnixSeconds.mockResolvedValue('0');
    await open('platformMemoryExplorer');
    await press('memorySync-read-button');
    expect(text('memorySync-isSpvRunning')).toBe('true');
    expect(text('memorySync-lastPlatformAddressSyncUnixSeconds')).toBe('never');
    expect(text('memorySync-isShieldedSyncRunning')).toBe(
      'unavailable: no shielded pool',
    );
    await type('session-managerId-input', 'other');
    expect(shown('memorySync-isSpvRunning')).toBe(false);
  });

  test("should list the token sync's rows", async () => {
    nativeModule.allIdentityTokenSyncRows.mockResolvedValue([
      {
        identityId: I,
        tokenId: W2,
        contractId: NONE,
        balance: '7',
        identityContractNonce: '3',
      },
    ]);
    await open('platformMemoryExplorer');
    await press('memoryTokens-read-button');
    expect(text('memoryTokens-row-0-title')).toBe('balance 7, nonce 3');
    expect(text('memoryTokens-row-0-subtitle')).toContain(I);
  });

  test("should show each account's keys, pools and unspent outputs, and open its stored row", async () => {
    const [address] = WALLET_RESULTS.walletCoreAddresses as object[];
    const [txo] = WALLET_RESULTS.walletTxos as object[];
    const [balance] = WALLET_RESULTS.accountBalances as object[];
    nativeModule.accountBalances.mockResolvedValue([
      balance,
      { ...balance, typeTag: 12, userIdentityId: I },
    ]);
    nativeModule.walletAccounts.mockResolvedValue(
      WALLET_RESULTS.walletAccounts,
    );
    nativeModule.walletCoreAddresses.mockResolvedValue([
      { ...address, isUsed: true },
      { ...address, address: 'yOther', addressIndex: 1 },
      { ...address, address: 'yChange', poolTypeTag: 1 },
    ]);
    nativeModule.walletTxos.mockResolvedValue([txo, { ...txo, isSpent: true }]);
    await open('platformMemoryExplorer');
    await press('memoryAccounts-read-button');

    expect(text('memoryAccounts-row-0-title')).toBe('BIP44 #0');
    expect(text('memoryAccounts-row-0-subtitle').split('\n')).toStrictEqual([
      'confirmed 1.50000000, unconfirmed 0.00000000, immature 0.00000000, locked 0.00000000 DASH',
      'keys used 1 of 30',
      'pool external: 2 addresses, last used 0',
      'pool internal: 1 addresses, last used none',
      'unspent outputs: 1 (1.50000000 DASH)',
    ]);
    // An account with no stored row has none of the other's addresses.
    expect(text('memoryAccounts-row-1-title')).toBe('type 12 #0');
    expect(text('memoryAccounts-row-1-subtitle')).toContain(
      'unspent outputs: 0',
    );

    await press('memoryAccounts-row-0');
    expect(shownTestIds().has('screen-walletAccountDetail')).toBe(true);
  });
});
