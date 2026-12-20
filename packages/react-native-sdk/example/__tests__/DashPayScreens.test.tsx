/**
 * The DashPay screens: each press makes one native call with the form's raw
 * values and the session's ids; the stored rows are grouped as the
 * reference apps group them, and a row opens its detail with its ids filled
 * in.
 *
 * @format
 */

import { DashSdkError, NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { PaymentDelivery } from '@dashevo/react-native-sdk';
import {
  allByTestId,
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
import { RESULTS, storedRequest } from '../jest/results/dashpay';
import {
  groupContactRequests,
  newestFirst,
  splitOutPoint,
} from '../src/screens/dashpay/dashpayRows';
import {
  dashPayPairRow,
  nextUnusedSlot,
  registrationLockSlots,
} from '../src/screens/dashpay/claimKeys';
import { identitiesStore } from '../src/screens/identities/state';
import {
  clearReclaimMarks,
  joinOutPoint,
  reclaimMark,
  trackReclaim,
} from '../src/screens/dashpay/reclaims';

/** One own key row, as `prepareNewIdentityKeys` gives it. */
function ownKey(keyId: number, securityLevel: number) {
  return {
    keyId,
    keyType: 0,
    purpose: 0,
    securityLevel,
    publicKey: `02${String(keyId).repeat(64)}`,
    readOnly: false,
    contractBounds: null,
    totalBudget: null,
    expiresAt: null,
  };
}

/** The own keys of the prepared slot: a MASTER and a HIGH key. */
const OWN_KEYS = [ownKey(0, 0), ownKey(1, 2)];

/** DashPay's contract, which the classical pair is bound to. */
const DASHPAY_CONTRACT_ID =
  'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc';
const ENCRYPTION_KEY = `03${'e1'.repeat(32)}`;
const DECRYPTION_KEY = `03${'d2'.repeat(32)}`;

/** The rows of the classical DashPay pair after `OWN_KEYS`, as the reference apps lay them out. */
const PAIR_ROWS = [
  { keyId: 2, purpose: 1, publicKey: ENCRYPTION_KEY },
  { keyId: 3, purpose: 2, publicKey: DECRYPTION_KEY },
].map(({ keyId, purpose, publicKey }) => ({
  keyId,
  keyType: 0,
  purpose,
  securityLevel: 3,
  publicKey,
  readOnly: false,
  contractBounds: {
    kind: 'singleContractDocumentType',
    id: DASHPAY_CONTRACT_ID,
    documentTypeName: 'contactRequest',
  },
  totalBudget: null,
  expiresAt: null,
}));

/** A stored identity row of the wallet at `identityIndex`. */
function storedIdentity(identityIndex: number) {
  return { identityId: String(identityIndex).repeat(64), walletId: 'w', identityIndex };
}

/** A lock `trackedAssetLocks` lists for the wallet. */
function trackedLock(fundingType: number, status: number, registrationIndex: number) {
  return {
    outPointTxid: String(registrationIndex).repeat(64),
    outPointVout: 0,
    fundingType,
    status,
    registrationIndex,
    instantLockPresent: status === 2,
    chainLockHeight: 0,
    identityRecipient: null,
    identityRecipientUnassigned: false,
  };
}

/** What `prepareNewIdentityKeys` resolves with for the slot. */
function keySet(identityIndex: number, takesClassicalDashPayKeys: boolean) {
  return { identityIndex, keys: OWN_KEYS, takesClassicalDashPayKeys, fundingMinimumCredits: null };
}

/** The native module's refusal of an argument, which sends nothing. */
function bridgeRefusal(message: string) {
  return Object.assign(new Error(message), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'bridge',
      code: 0,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      message,
    },
  });
}

const BOB = '22'.repeat(32);
const CAROL = '33'.repeat(32);
const DAVE = '44'.repeat(32);

beforeEach(async () => {
  clearReclaimMarks();
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', 'i');
});

afterEach(unmountApp);

describe('dashpayRows', () => {
  test('should group stored rows into contacts, hidden contacts and requests by direction', () => {
    const groups = groupContactRequests([
      storedRequest(BOB, true),
      storedRequest(CAROL, false),
      storedRequest(BOB, false, { contactAlias: 'Bob', contactAccountLabel: 'Main' }),
      storedRequest(DAVE, true),
      storedRequest(DAVE, false, { contactHidden: true }),
      storedRequest('55'.repeat(32), true),
    ] as never);

    expect(groups.contacts.map(contact => contact.contactIdentityId)).toEqual([BOB]);
    expect(groups.contacts[0]).toMatchObject({
      established: true,
      alias: 'Bob',
      accountLabel: 'Main',
      hidden: false,
    });
    expect(groups.hidden.map(contact => contact.contactIdentityId)).toEqual([DAVE]);
    expect(groups.incoming.map(contact => contact.contactIdentityId)).toEqual([CAROL]);
    expect(groups.outgoing.map(contact => contact.contactIdentityId)).toEqual(['55'.repeat(32)]);
  });

  test('should split a raw outpoint into its wire-order txid and little-endian vout', () => {
    expect(splitOutPoint(`${'AB'.repeat(32)}01020000`)).toEqual({
      outPointTxid: 'ab'.repeat(32),
      outPointVout: 513,
    });
    expect(splitOutPoint(`${'ab'.repeat(32)}ffffffff`)?.outPointVout).toBe(4294967295);
    expect(splitOutPoint('abcd')).toBeNull();
  });

  test('should list invitations newest first', () => {
    const older = { createdAtSecs: '100' };
    const newer = { createdAtSecs: '200' };
    expect(newestFirst([older, newer] as never)).toEqual([newer, older]);
  });
});

test('should load the stored rows of the session identity and open a contact with its fields filled in', async () => {
  nativeModule.dashPayContactRequests.mockResolvedValue(RESULTS.dashPayContactRequests);
  await open('dashpay-contact-list');

  await press('dashPayContactRequests-button');

  expect(nativeCalls()).toStrictEqual({ dashPayContactRequests: [['m', 'i']] });
  expect(allByTestId('contacts-row-0').length).toBeGreaterThan(0);
  expect(allByTestId('incoming-requests-row-0').length).toBeGreaterThan(0);
  expect(allByTestId('outgoing-requests-row-0')).toHaveLength(0);

  await press('contacts-row-0');

  expect(shownTestIds().has('screen-dashpay-contact')).toBe(true);
  expect(inputValue('contact-contactId-input')).toBe(BOB);
  expect(inputValue('setContactInfo-alias-input')).toBe('Bob');
});

test('should filter the rows by the search text', async () => {
  nativeModule.dashPayContactRequests.mockResolvedValue(RESULTS.dashPayContactRequests);
  await open('dashpay-contact-list');
  await press('dashPayContactRequests-button');

  await type('contacts-search-input', 'bob');

  expect(allByTestId('contacts-row-0').filter(isShown).length).toBeGreaterThan(0);
  expect(allByTestId('incoming-requests-row-0')).toHaveLength(0);
});

test('should set contact info with the hidden flag as chosen and leave empty fields out', async () => {
  nativeModule.setContactInfo.mockResolvedValue('published');
  await open('dashpay-contact', { contactId: BOB, hidden: 'true' });

  await press('setContactInfo-button');
  await press('setContactInfo-hidden-false');
  await type('setContactInfo-alias-input', 'Bob');
  await press('setContactInfo-button');

  expect(nativeCalls()).toStrictEqual({
    setContactInfo: [
      ['m', 'w', { identityId: 'i', contactId: BOB, hidden: true }],
      ['m', 'w', { identityId: 'i', contactId: BOB, alias: 'Bob', hidden: false }],
    ],
  });
  expect(output('setContactInfo')).toStrictEqual({ call: 2, ok: true, value: 'published' });
});

test('should send a payment from the session identity and list the stored payments with the contact', async () => {
  nativeModule.dashPayPayments.mockResolvedValue(RESULTS.dashPayPayments);
  await open('dashpay-contact', { contactId: BOB });

  await type('sendDashPayPayment-amountDuffs-input', '150000');
  await press('sendDashPayPayment-button');
  await press('dashPayPayments-button');

  expect(nativeCalls()).toStrictEqual({
    sendDashPayPayment: [['m', 'w', { fromIdentityId: 'i', toContactIdentityId: BOB, amountDuffs: '150000' }]],
    dashPayPayments: [['m', 'i']],
  });
  expect(text('payments-row-0-title')).toContain('sent 150000 duffs, confirmed');
});

test('should send each profile address with its action, the bytes with set only', async () => {
  nativeModule.paymentAddressBytes.mockResolvedValue(`8c${'44'.repeat(20)}`);
  await open('dashpay-profile');

  await type('paymentAddressBytes-text-input', 'yAddress');
  await press('paymentAddressBytes-button');
  await press('profile-shielded-action-remove');
  await type('profile-displayName-input', 'Alice');
  await press('createProfile-button');

  expect(nativeCalls()).toStrictEqual({
    paymentAddressBytes: [['core', 'yAddress', 'testnet']],
    createProfile: [
      [
        'm',
        'w',
        {
          identityId: 'i',
          displayName: 'Alice',
          corePaymentAddress: { action: 'set', bytes: `8c${'44'.repeat(20)}` },
          platformPaymentAddress: { action: 'keep' },
          shieldedAddress: { action: 'remove' },
        },
      ],
    ],
  });
});

test('should open a sent invitation with its outpoint split, and reclaim it as a new identity with its own keys only', async () => {
  nativeModule.invitations.mockResolvedValue(RESULTS.invitations);
  nativeModule.storedIdentities.mockResolvedValue([storedIdentity(0), storedIdentity(3)]);
  nativeModule.trackedAssetLocks.mockResolvedValue([]);
  // The network still takes the pair; a reclaim adds none, as the reference apps.
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(4, true));
  nativeModule.reclaimInvitationAsNewIdentity.mockResolvedValue('77'.repeat(32));
  await open('dashpay-invitations');

  await press('invitations-button');
  await press('invitations-row-0');
  await press('prepareReclaimKeys-button');

  expect(text('prepareReclaimKeys-status')).toBe('ok');
  expect(text('reclaim-keys-row-1-title')).toBe('key 1: ECDSA_SECP256K1, AUTHENTICATION, HIGH');
  expect(allByTestId('reclaim-keys-row-2')).toHaveLength(0);

  await press('reclaimInvitationAsNewIdentity-button');

  expect(nativeCalls()).toStrictEqual({
    invitations: [['m', 'w']],
    storedIdentities: [['m', 'w']],
    trackedAssetLocks: [['m', 'w']],
    prepareNewIdentityKeys: [['m', 'w', 4]],
    reclaimInvitationAsNewIdentity: [
      ['m', 'w', { outPointTxid: 'dc'.repeat(32), outPointVout: 1, identityIndex: 4, keys: OWN_KEYS }],
    ],
  });
  expect(reclaimMark(joinOutPoint('dc'.repeat(32), 1))).toBe('reclaimed');
  // The slot is used now: its keys are dropped.
  expect(allByTestId('reclaim-keys-row-0')).toHaveLength(0);
});

test('should pass no keys to a reclaim when none were prepared, and mark nothing when the native module refuses it', async () => {
  nativeModule.reclaimInvitationAsNewIdentity.mockRejectedValue(bridgeRefusal('args.identityIndex is required'));
  await open('dashpay-invitation', { outPointTxid: 'dc'.repeat(32), outPointVout: '1' });

  await press('reclaimInvitationAsNewIdentity-button');

  expect(nativeCalls()).toStrictEqual({
    reclaimInvitationAsNewIdentity: [
      ['m', 'w', { outPointTxid: 'dc'.repeat(32), outPointVout: 1, identityIndex: undefined, keys: undefined }],
    ],
  });
  expect(text('reclaimInvitationAsNewIdentity-status')).toBe('error');
  expect(reclaimMark(joinOutPoint('dc'.repeat(32), 1))).toBeUndefined();
});

test('should show the reclaimed mark the app keeps on a row the SDK still stores as created', async () => {
  nativeModule.invitations.mockResolvedValue(RESULTS.invitations);
  nativeModule.reclaimInvitationAsTopUp.mockResolvedValue('12000000000');
  await open('dashpay-invitations');
  await press('invitations-button');
  expect(text('invitations-row-0-title')).toBe('120000 duffs, created');

  await press('invitations-row-0');
  await press('reclaimInvitationAsTopUp-button');
  await press('back-button');
  await press('invitations-button');

  expect(text('invitations-row-0-title')).toBe('120000 duffs, created, reclaimed (this app)');
});

test('should update the shown list when a reclaim settles after going back to it', async () => {
  nativeModule.invitations.mockResolvedValue(RESULTS.invitations);
  let finish: (balance: string) => void = () => undefined;
  nativeModule.reclaimInvitationAsTopUp.mockReturnValue(new Promise<string>(resolve => { finish = resolve; }));
  await open('dashpay-invitations');
  await press('invitations-button');
  await press('invitations-row-0');
  await press('reclaimInvitationAsTopUp-button');
  await press('back-button');
  expect(text('invitations-row-0-title')).toBe('120000 duffs, created, reclaim in flight (this app)');

  await settle(() => finish('12000000000'));

  expect(text('invitations-row-0-title')).toBe('120000 duffs, created, reclaimed (this app)');
  expect(nativeCalls().invitations).toStrictEqual([['m', 'w']]);
});

test('should leave the inviter out by default and mask the invitation link until revealed', async () => {
  nativeModule.createInvitation.mockResolvedValue('dashpay://invite?secret');
  await open('dashpay-create-invitation');

  expect(inputValue('createInvitation-inviterIdentityId-input')).toBe('');
  await type('createInvitation-amountDuffs-input', '120000');
  await type('createInvitation-nowUnix-input', '1765000000');
  await press('createInvitation-button');

  expect(nativeCalls()).toStrictEqual({
    createInvitation: [['m', 'w', { amountDuffs: '120000', fundingAccount: 0, nowUnix: '1765000000' }]],
  });
  expect(text('createInvitation-output')).toBe('(secret: press reveal to show)');
  await press('createInvitation-reveal-button');
  expect(output('createInvitation')).toStrictEqual({ call: 1, ok: true, value: 'dashpay://invite?secret' });
});

test('should pass the inviter with its username when both are given', async () => {
  nativeModule.createInvitation.mockResolvedValue('dashpay://invite?secret');
  await open('dashpay-create-invitation');

  await type('createInvitation-amountDuffs-input', '120000');
  await type('createInvitation-inviterIdentityId-input', 'i');
  await type('createInvitation-inviterUsername-input', 'alice');
  await type('createInvitation-nowUnix-input', '1765000000');
  await press('createInvitation-button');

  expect(nativeCalls()).toStrictEqual({
    createInvitation: [
      [
        'm',
        'w',
        {
          amountDuffs: '120000',
          fundingAccount: 0,
          inviterIdentityId: 'i',
          inviterUsername: 'alice',
          nowUnix: '1765000000',
        },
      ],
    ],
  });
});

test('should prepare the claim of a fresh wallet at slot 0 with the DashPay pair where the key set takes it, claim with those keys, and offer the new identity as the session identity', async () => {
  nativeModule.storedIdentities.mockResolvedValue([]);
  nativeModule.trackedAssetLocks.mockResolvedValue([]);
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(0, true));
  nativeModule.deriveAndStoreIdentityKey
    .mockResolvedValueOnce({ publicKey: ENCRYPTION_KEY, derivationPath: null })
    .mockResolvedValueOnce({ publicKey: DECRYPTION_KEY, derivationPath: null });
  nativeModule.claimInvitation.mockResolvedValue('55'.repeat(32));
  await open('dashpay-claim-invitation');

  await type('invitation-uri-input', 'dashpay://invite?x');
  await press('prepareClaimKeys-button');

  expect(text('prepareClaimKeys-status')).toBe('ok');
  expect(nativeCalls()).toStrictEqual({
    storedIdentities: [['m', 'w']],
    trackedAssetLocks: [['m', 'w']],
    prepareNewIdentityKeys: [['m', 'w', 0]],
    deriveAndStoreIdentityKey: [
      ['m', 'w', { identityIndex: 0, keyId: 2, keyType: 0, purpose: 1, securityLevel: 3 }],
      ['m', 'w', { identityIndex: 0, keyId: 3, keyType: 0, purpose: 2, securityLevel: 3 }],
    ],
  });
  expect(text('claim-keys-row-2-title')).toBe('key 2: ECDSA_SECP256K1, ENCRYPTION, MEDIUM');
  expect(text('claim-keys-row-3-title')).toBe('key 3: ECDSA_SECP256K1, DECRYPTION, MEDIUM');

  await type('claimInvitation-nowUnix-input', '1765000000');
  await press('claimInvitation-button');
  await press('claimInvitation-use-identity-button');

  expect(nativeCalls().claimInvitation).toStrictEqual([
    [
      'm',
      'w',
      { uri: 'dashpay://invite?x', identityIndex: 0, keys: [...OWN_KEYS, ...PAIR_ROWS], nowUnix: '1765000000' },
    ],
  ]);
  expect(inputValue('session-identityId-input')).toBe('55'.repeat(32));
  expect(allByTestId('claim-keys-row-0')).toHaveLength(0);
});

test('should prepare only the own keys of a claim at the typed slot where the key set does not take the DashPay pair', async () => {
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(5, false));
  await open('dashpay-claim-invitation');

  await type('invitation-uri-input', 'dashpay://invite?x');
  await type('prepareClaimKeys-identityIndex-input', '5');
  await press('prepareClaimKeys-button');
  await type('claimInvitation-nowUnix-input', '1765000000');
  await press('claimInvitation-button');

  expect(nativeCalls()).toStrictEqual({
    prepareNewIdentityKeys: [['m', 'w', 5]],
    claimInvitation: [
      ['m', 'w', { uri: 'dashpay://invite?x', identityIndex: 5, keys: OWN_KEYS, nowUnix: '1765000000' }],
    ],
  });
});

test('should skip the slot of a claim still running, and keep keys prepared again while it runs', async () => {
  nativeModule.storedIdentities.mockResolvedValue([storedIdentity(0)]);
  nativeModule.trackedAssetLocks.mockResolvedValue([]);
  nativeModule.prepareNewIdentityKeys
    .mockResolvedValueOnce(keySet(1, false))
    .mockResolvedValueOnce(keySet(2, false));
  let finish: (id: string) => void = () => undefined;
  nativeModule.claimInvitation.mockReturnValue(new Promise<string>(resolve => { finish = resolve; }));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('claimInvitation-button');
  await press('prepareClaimKeys-button');
  await settle(() => finish('66'.repeat(32)));

  expect(nativeCalls().prepareNewIdentityKeys).toStrictEqual([['m', 'w', 1], ['m', 'w', 2]]);
  expect(text('claimInvitation-status')).toBe('ok');
  // The keys of slot 2, prepared while slot 1 was claimed, stay.
  expect(text('claim-keys-row-0-title')).toBe('key 0: ECDSA_SECP256K1, AUTHENTICATION, MASTER');
});

test('should skip the slot a registration started on the Identities screens still holds', async () => {
  nativeModule.storedIdentities.mockResolvedValue([]);
  nativeModule.trackedAssetLocks.mockResolvedValue([]);
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(3, false));
  identitiesStore.track(
    'core',
    { managerId: 'm', walletId: 'w', managerOpenedHere: false },
    2,
    new Promise<string>(() => undefined),
  );
  // Another wallet's registration holds no slot of this one.
  identitiesStore.track(
    'core',
    { managerId: 'm', walletId: 'other', managerOpenedHere: false },
    7,
    new Promise<string>(() => undefined),
  );
  try {
    await open('dashpay-claim-invitation');
    await press('prepareClaimKeys-button');

    expect(nativeCalls().prepareNewIdentityKeys).toStrictEqual([['m', 'w', 3]]);
  } finally {
    await settle(() => identitiesStore.reset());
  }
});

test('should skip the slot of a funded registration the SDK still tracks after a restart, with no registration in memory', async () => {
  await settle(() => identitiesStore.reset());
  nativeModule.storedIdentities.mockResolvedValue([storedIdentity(0)]);
  nativeModule.trackedAssetLocks.mockResolvedValue([
    // Slot 2's registration was funded and did not finish: only slot 2 resumes it.
    trackedLock(0, 2, 2),
    // A consumed registration, a top-up and an invitation hold no slot.
    trackedLock(0, 4, 5),
    trackedLock(1, 3, 6),
    trackedLock(3, 2, 7),
  ]);
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(3, false));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');

  expect(text('prepareClaimKeys-status')).toBe('ok');
  expect(nativeCalls()).toStrictEqual({
    storedIdentities: [['m', 'w']],
    trackedAssetLocks: [['m', 'w']],
    prepareNewIdentityKeys: [['m', 'w', 3]],
  });
});

test('should skip the slot of a tracked registration lock when preparing a reclaim as a new identity', async () => {
  await settle(() => identitiesStore.reset());
  nativeModule.storedIdentities.mockResolvedValue([]);
  nativeModule.trackedAssetLocks.mockResolvedValue([trackedLock(0, 5, 1)]);
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(2, false));
  await open('dashpay-invitation', { outPointTxid: 'dc'.repeat(32), outPointVout: '1' });

  await press('prepareReclaimKeys-button');

  expect(nativeCalls().prepareNewIdentityKeys).toStrictEqual([['m', 'w', 2]]);
});

test('should prepare no keys when the tracked asset locks cannot be read', async () => {
  nativeModule.storedIdentities.mockResolvedValue([]);
  nativeModule.trackedAssetLocks.mockRejectedValue(bridgeRefusal('the wallet is not loaded'));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');

  expect(text('prepareClaimKeys-status')).toBe('error');
  expect(nativeCalls().prepareNewIdentityKeys).toBeUndefined();
  expect(allByTestId('claim-keys-row-0')).toHaveLength(0);
});

test('should prepare no keys when the tracked asset locks read gives no list', async () => {
  nativeModule.storedIdentities.mockResolvedValue([]);
  nativeModule.trackedAssetLocks.mockResolvedValue(null);
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');

  expect(text('prepareClaimKeys-status')).toBe('error');
  expect(nativeCalls().prepareNewIdentityKeys).toBeUndefined();
});

test('should pass no keys to a claim when the keys were prepared for another wallet', async () => {
  nativeModule.prepareNewIdentityKeys.mockResolvedValue(keySet(0, false));
  await open('dashpay-claim-invitation');

  await type('prepareClaimKeys-identityIndex-input', '0');
  await press('prepareClaimKeys-button');
  await type('session-walletId-input', 'w2');
  await type('invitation-uri-input', 'dashpay://invite?x');
  await type('claimInvitation-nowUnix-input', '1765000000');
  await press('claimInvitation-button');

  expect(nativeCalls().claimInvitation).toStrictEqual([
    [
      'm',
      'w2',
      { uri: 'dashpay://invite?x', identityIndex: undefined, keys: undefined, nowUnix: '1765000000' },
    ],
  ]);
  expect(allByTestId('claim-keys-row-0')).toHaveLength(0);
});

describe('claimKeys', () => {
  test('should take one past the highest used slot, or slot 0 for a wallet with none', () => {
    expect(nextUnusedSlot([])).toBe(0);
    expect(nextUnusedSlot([0, 3, 1])).toBe(4);
  });

  test('should take the slot of every unconsumed registration lock and of no other lock', () => {
    expect(
      registrationLockSlots([
        trackedLock(0, 0, 1),
        trackedLock(0, 1, 2),
        trackedLock(0, 2, 3),
        trackedLock(0, 3, 4),
        trackedLock(0, 5, 5),
        trackedLock(0, 4, 6),
        trackedLock(0, 6, 7),
        trackedLock(1, 2, 8),
        trackedLock(2, 2, 9),
        trackedLock(3, 2, 10),
        trackedLock(4, 2, 11),
      ]),
    ).toStrictEqual([1, 2, 3, 4, 5]);
  });

  test('should lay out a DashPay pair key as the reference apps do', () => {
    expect(dashPayPairRow(2, 1, ENCRYPTION_KEY)).toStrictEqual(PAIR_ROWS[0]);
    expect(dashPayPairRow(3, 2, DECRYPTION_KEY)).toStrictEqual(PAIR_ROWS[1]);
  });
});

test('should offer accept and ignore for an incoming request and not for an outgoing one', async () => {
  await open('dashpay-request', { contactId: BOB, direction: 'incoming' });
  expect(allByTestId('acceptPrivateContactRequest-button').length).toBeGreaterThan(0);
  expect(allByTestId('ignoreContactSender-button').length).toBeGreaterThan(0);
  await press('back-button');

  await open('dashpay-request', { contactId: BOB, direction: 'outgoing' });
  expect(allByTestId('acceptPrivateContactRequest-button')).toHaveLength(0);
  expect(allByTestId('ignoreContactSender-button')).toHaveLength(0);
  expect(allByTestId('privatePairHeld-button').length).toBeGreaterThan(0);
  expect(allByTestId('publicContactRequestUnconfirmed-button').length).toBeGreaterThan(0);
});

describe('reclaims', () => {
  test('should join a reclaim outpoint back into the stored raw outpoint', () => {
    const raw = `${'dc'.repeat(32)}01020000`;
    const split = splitOutPoint(raw);

    expect(split).not.toBeNull();
    expect(joinOutPoint(split!.outPointTxid, split!.outPointVout)).toBe(raw);
    expect(joinOutPoint('AB'.repeat(32), 4294967295)).toBe(`${'ab'.repeat(32)}ffffffff`);
  });

  test('should mark a reclaim in flight, then reclaimed when it resolves', async () => {
    const raw = joinOutPoint('dc'.repeat(32), 1);
    let finish: (value: string) => void = () => undefined;
    const running = trackReclaim('dc'.repeat(32), 1, () => new Promise<string>(resolve => { finish = resolve; }));

    expect(reclaimMark(raw)).toBe('inFlight');
    finish('1');
    await expect(running).resolves.toBe('1');
    expect(reclaimMark(raw)).toBe('reclaimed');
  });

  test('should clear the mark only when nothing was sent', async () => {
    const refusal = (delivery: PaymentDelivery | null) =>
      new DashSdkError({
        domain: 'wallet',
        code: 6,
        consensusCode: null,
        consensusKind: null,
        delivery,
        retryable: false,
        message: 'refused',
      });

    await expect(
      trackReclaim('aa'.repeat(32), 0, () => Promise.reject(refusal('notSent'))),
    ).rejects.toBeInstanceOf(DashSdkError);
    expect(reclaimMark(joinOutPoint('aa'.repeat(32), 0))).toBeUndefined();

    await expect(
      trackReclaim('bb'.repeat(32), 0, () => Promise.reject(refusal('maybeSent'))),
    ).rejects.toBeInstanceOf(DashSdkError);
    expect(reclaimMark(joinOutPoint('bb'.repeat(32), 0))).toBe('inFlight');

    await expect(
      trackReclaim('cc'.repeat(32), 0, () => Promise.reject(new Error('not a native error'))),
    ).rejects.toThrow('not a native error');
    expect(reclaimMark(joinOutPoint('cc'.repeat(32), 0))).toBe('inFlight');
  });

  test('should keep a reclaimed mark when a later attempt is refused with nothing sent', async () => {
    const raw = joinOutPoint('dd'.repeat(32), 2);
    await expect(trackReclaim('dd'.repeat(32), 2, () => Promise.resolve('1'))).resolves.toBe('1');

    let refuse: (error: unknown) => void = () => undefined;
    const second = trackReclaim('dd'.repeat(32), 2, () => new Promise<string>((_, reject) => { refuse = reject; }));
    expect(reclaimMark(raw)).toBe('reclaimed');
    refuse(notSent());
    await expect(second).rejects.toBeInstanceOf(DashSdkError);

    expect(reclaimMark(raw)).toBe('reclaimed');
  });

  test('should keep a reclaim in flight while another attempt of it is refused with nothing sent', async () => {
    const raw = joinOutPoint('ee'.repeat(32), 0);
    let finish: (value: string) => void = () => undefined;
    const first = trackReclaim('ee'.repeat(32), 0, () => new Promise<string>(resolve => { finish = resolve; }));
    await expect(
      trackReclaim('ee'.repeat(32), 0, () => Promise.reject(notSent())),
    ).rejects.toBeInstanceOf(DashSdkError);

    expect(reclaimMark(raw)).toBe('inFlight');
    finish('1');
    await expect(first).resolves.toBe('1');
    expect(reclaimMark(raw)).toBe('reclaimed');
  });
});

/** A native refusal that says nothing was sent. */
function notSent(): DashSdkError {
  return new DashSdkError({
    domain: 'wallet',
    code: 6,
    consensusCode: null,
    consensusKind: null,
    delivery: 'notSent',
    retryable: false,
    message: 'refused',
  });
}
