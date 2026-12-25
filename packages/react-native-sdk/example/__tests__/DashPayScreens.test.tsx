/**
 * The DashPay screens: each press makes one native call with the form's raw
 * values and the session's ids; the stored rows are grouped as the
 * reference apps group them, and a row opens its detail with its ids filled
 * in.
 *
 * @format
 */

import { DashSdkError, NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { PaymentDelivery, StoredInvitation } from '@dashevo/react-native-sdk';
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
} from '../src/screens/dashpay/dashpayRows';
import {
  keyExchangeContactNotice,
  SECRET_STORE_LOCKED_MESSAGE,
} from '../src/screens/dashpay/refresh';
import {
  clearReclaimMarks,
  joinOutPoint,
  reclaimMark,
  trackReclaim,
} from '../src/screens/dashpay/reclaims';

/** One own key row, as `provisionNewIdentity` gives it. */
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

/** The own keys of the provisioned slot: a MASTER and a HIGH key. */
const OWN_KEYS = [ownKey(0, 0), ownKey(1, 2)];

/** DashPay's contract, which the classical pair is bound to. */
const DASHPAY_CONTRACT_ID =
  'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc';
const ENCRYPTION_KEY = `03${'e1'.repeat(32)}`;
const DECRYPTION_KEY = `03${'d2'.repeat(32)}`;

/** The rows of the classical DashPay pair after `OWN_KEYS`, as the wallet adds them. */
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

/**
 * What `provisionNewIdentity` resolves with: the slot the wallet picked, the
 * own keys, then the pair when the wallet added it.
 */
function provisioned(
  identityIndex: number,
  takesClassicalDashPayKeys: boolean,
  includesClassicalDashPayKeys: boolean,
) {
  return {
    identityIndex,
    keys: includesClassicalDashPayKeys ? [...OWN_KEYS, ...PAIR_ROWS] : OWN_KEYS,
    takesClassicalDashPayKeys,
    includesClassicalDashPayKeys,
    fundingMinimumCredits: '210000',
  };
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

/** The wallet's refusal of a claim or reclaim, with its delivery class. */
function walletRefusal(delivery: PaymentDelivery, message = 'refused') {
  return Object.assign(new Error(message), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code: 24,
      consensusCode: null,
      consensusKind: null,
      delivery,
      retryable: false,
      message,
    },
  });
}

/** A promise and the function that resolves it, for a native call that stays in flight. */
function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void } {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>(settleWith => {
    resolve = settleWith;
  });
  return { promise, resolve };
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

/** What the read of the requests through a key exchange resolves with when it left nothing. */
const KEY_EXCHANGE_REPORT = {
  newRequestCount: 1,
  entriesRead: '3',
  requestsOpened: '1',
  requestsRejected: '0',
  entriesNotYet: '0',
  entriesNotServed: '0',
  bucketsReadCount: 31,
  identitiesWaitingCount: 0,
  unpersistedIdentityCount: 0,
  identitiesReplacedCount: 0,
  wrappingKeyUnavailable: false,
};
const PRIVATE_REPORT = {
  requestCount: 0,
  pagesRead: 1,
  rejectedCount: 0,
  nextPosition: '4',
  complete: true,
  unpersistedIdentityCount: 0,
};

/** The wallet's refusal with `code` of a read, which sends nothing. */
function readRefusal(code: number, message: string) {
  return Object.assign(new Error(message), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code,
      consensusCode: null,
      consensusKind: null,
      delivery: 'notSent',
      retryable: false,
      message,
    },
  });
}

test('should read the requests through a key exchange on refresh, after the other syncs and before the rows', async () => {
  const order: string[] = [];
  const answer = (call: string, value: unknown) =>
    nativeModule[call].mockImplementation(async () => {
      order.push(call);
      return value;
    });
  const summary = { success: 1, errors: 0, syncUnixSeconds: '1766000000' };
  answer('dashPaySyncNow', summary);
  answer('syncPrivateContactRequests', PRIVATE_REPORT);
  answer('syncKeyExchangeContactRequests', KEY_EXCHANGE_REPORT);
  answer('dashPayContactRequests', RESULTS.dashPayContactRequests);
  await open('dashpay-contact-list');

  await press('contactRequests-refresh-button');

  expect(order).toStrictEqual([
    'dashPaySyncNow',
    'syncPrivateContactRequests',
    'syncKeyExchangeContactRequests',
    'dashPayContactRequests',
  ]);
  expect(nativeCalls().syncKeyExchangeContactRequests).toStrictEqual([['m', 'w']]);
  expect(output('contactRequests-refresh')).toMatchObject({
    ok: true,
    value: {
      dashPaySyncNow: summary,
      syncPrivateContactRequests: PRIVATE_REPORT,
      syncKeyExchangeContactRequests: KEY_EXCHANGE_REPORT,
    },
  });
  expect(allByTestId('incoming-requests-row-0').length).toBeGreaterThan(0);
  expect(allByTestId('contactRequests-notice')).toHaveLength(0);
});

test('should refresh quietly on a network that serves neither kind of private request', async () => {
  nativeModule.dashPaySyncNow.mockRejectedValue(new Error('offline'));
  nativeModule.syncPrivateContactRequests.mockRejectedValue(readRefusal(70, 'version 14'));
  nativeModule.syncKeyExchangeContactRequests.mockRejectedValue(readRefusal(70, 'version 14'));
  nativeModule.dashPayContactRequests.mockResolvedValue(RESULTS.dashPayContactRequests);
  await open('dashpay-contact-list');

  await press('contactRequests-refresh-button');

  expect(text('contactRequests-refresh-status')).toBe('ok');
  expect(allByTestId('contactRequests-notice')).toHaveLength(0);
  expect(output('contactRequests-refresh')).toMatchObject({
    value: { syncKeyExchangeContactRequests: { error: { domain: 'wallet', code: 70 } } },
  });
  expect(allByTestId('contacts-row-0').length).toBeGreaterThan(0);
});

test('should say what a refresh left for the user to do, one line for each kind', async () => {
  nativeModule.syncPrivateContactRequests.mockResolvedValue({
    ...PRIVATE_REPORT,
    unpersistedIdentityCount: 2,
  });
  nativeModule.syncKeyExchangeContactRequests.mockResolvedValue({
    ...KEY_EXCHANGE_REPORT,
    wrappingKeyUnavailable: true,
  });
  nativeModule.dashPayContactRequests.mockResolvedValue([]);
  await open('dashpay-contact-list');

  await press('contactRequests-refresh-button');

  expect(text('contactRequests-notice')).toBe(
    `Private requests for 2 identities were read but not saved. Refresh again.\n${SECRET_STORE_LOCKED_MESSAGE}`,
  );
});

test.each([
  [
    'requests not saved',
    { report: { ...KEY_EXCHANGE_REPORT, unpersistedIdentityCount: 1 } },
    'Contact requests for 1 identity were read but not saved. Refresh again.',
  ],
  // The next refresh reads what a node behind did not serve: nothing to do.
  ['entries left for later', { report: { ...KEY_EXCHANGE_REPORT, entriesNotYet: '2', entriesNotServed: '1' } }, null],
  ['a failed read', { error: new Error('no node answered') }, 'Contact requests could not be read: no node answered'],
])('should word the notice of a key exchange read for %s', (_what, outcome, notice) => {
  expect(keyExchangeContactNotice(outcome)).toBe(notice);
});

test('should keep what the syncs found, and the rows shown, when the stored rows cannot be read', async () => {
  nativeModule.dashPaySyncNow.mockResolvedValue({ success: 1, errors: 0, syncUnixSeconds: '1766000000' });
  nativeModule.syncPrivateContactRequests.mockResolvedValue(PRIVATE_REPORT);
  nativeModule.syncKeyExchangeContactRequests.mockResolvedValue({
    ...KEY_EXCHANGE_REPORT,
    wrappingKeyUnavailable: true,
  });
  nativeModule.dashPayContactRequests
    .mockResolvedValueOnce(RESULTS.dashPayContactRequests)
    .mockRejectedValueOnce(new Error('the store is closed'));
  await open('dashpay-contact-list');
  await press('dashPayContactRequests-button');

  await press('contactRequests-refresh-button');

  expect(text('contactRequests-notice')).toBe(
    `${SECRET_STORE_LOCKED_MESSAGE}\nThe stored contact requests could not be loaded: the store is closed`,
  );
  expect(output('contactRequests-refresh')).toMatchObject({
    ok: true,
    value: {
      dashPaySyncNow: { success: 1 },
      syncPrivateContactRequests: PRIVATE_REPORT,
      syncKeyExchangeContactRequests: { wrappingKeyUnavailable: true },
      dashPayContactRequests: { error: { message: 'the store is closed' } },
    },
  });
  expect(allByTestId('contacts-row-0').length).toBeGreaterThan(0);
});

test('should drop refreshed rows that arrive after the session names another identity', async () => {
  const rows = deferred<unknown>();
  nativeModule.syncPrivateContactRequests.mockResolvedValue(PRIVATE_REPORT);
  nativeModule.syncKeyExchangeContactRequests.mockResolvedValue(KEY_EXCHANGE_REPORT);
  nativeModule.dashPayContactRequests.mockReturnValue(rows.promise);
  await open('dashpay-contact-list');
  await press('contactRequests-refresh-button');

  await type('session-identityId-input', 'other');
  await settle(() => rows.resolve(RESULTS.dashPayContactRequests));

  expect(allByTestId('contacts-row-0')).toHaveLength(0);
  expect(allByTestId('incoming-requests-row-0')).toHaveLength(0);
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
  // The network still takes the pair; a reclaim asks for none, as the reference apps.
  nativeModule.provisionNewIdentity.mockResolvedValue(provisioned(4, true, false));
  nativeModule.reclaimInvitationAsNewIdentity.mockResolvedValue('77'.repeat(32));
  await open('dashpay-invitations');

  await press('invitations-button');
  await press('invitations-row-0');
  expect(allByTestId('prepareReclaimKeys-identityIndex-input')).toHaveLength(0);
  await press('prepareReclaimKeys-button');

  expect(text('prepareReclaimKeys-status')).toBe('ok');
  expect(text('reclaim-keys-row-1-title')).toBe('key 1: ECDSA_SECP256K1, AUTHENTICATION, HIGH');
  expect(allByTestId('reclaim-keys-row-2')).toHaveLength(0);

  await press('reclaimInvitationAsNewIdentity-button');

  expect(nativeCalls()).toStrictEqual({
    invitations: [['m', 'w']],
    provisionNewIdentity: [['m', 'w', { withClassicalDashPayKeys: false }]],
    reclaimInvitationAsNewIdentity: [
      ['m', 'w', { outPointTxid: 'dc'.repeat(32), outPointVout: 1, identityIndex: 4, keys: OWN_KEYS }],
    ],
  });
  expect(reclaimMark(joinOutPoint('dc'.repeat(32), 1))).toBe('reclaimed');
  // The slot is used now: its keys are dropped.
  expect(allByTestId('reclaim-keys-row-0')).toHaveLength(0);
});

test('should give back the slot of reclaim keys never sent when preparing them again', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(6, true, false))
    .mockResolvedValueOnce(provisioned(6, true, false));
  nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
  await open('dashpay-invitation', { outPointTxid: 'dc'.repeat(32), outPointVout: '1' });

  await press('prepareReclaimKeys-button');
  await press('prepareReclaimKeys-button');

  expect(nativeCalls()).toStrictEqual({
    provisionNewIdentity: [
      ['m', 'w', { withClassicalDashPayKeys: false }],
      ['m', 'w', { withClassicalDashPayKeys: false }],
    ],
    releaseProvisionedIdentitySlot: [['m', 'w', 6]],
  });
  expect(text('reclaim-keys-row-1-title')).toBe('key 1: ECDSA_SECP256K1, AUTHENTICATION, HIGH');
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

test('should provision the claim with the DashPay pair in one call, claim with the slot and keys the wallet gave, and offer the new identity as the session identity', async () => {
  nativeModule.provisionNewIdentity.mockResolvedValue(provisioned(0, true, true));
  nativeModule.claimInvitation.mockResolvedValue('55'.repeat(32));
  await open('dashpay-claim-invitation');

  expect(allByTestId('prepareClaimKeys-identityIndex-input')).toHaveLength(0);
  await type('invitation-uri-input', 'dashpay://invite?x');
  await press('prepareClaimKeys-button');

  expect(text('prepareClaimKeys-status')).toBe('ok');
  // One call: the wallet picks the slot and adds the pair; the app reads no
  // stored identities or locks and derives no key itself.
  expect(nativeCalls()).toStrictEqual({
    provisionNewIdentity: [['m', 'w', { withClassicalDashPayKeys: true }]],
  });
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 0, with the DashPay pair (4)');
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

test('should claim with only the own keys where the network does not take the DashPay pair', async () => {
  nativeModule.provisionNewIdentity.mockResolvedValue(provisioned(5, false, false));
  await open('dashpay-claim-invitation');

  await type('invitation-uri-input', 'dashpay://invite?x');
  await press('prepareClaimKeys-button');
  expect(text('claim-keys-rows')).toContain(
    'Prepared keys, slot 5, no DashPay pair (the network does not take it) (2)',
  );
  await type('claimInvitation-nowUnix-input', '1765000000');
  await press('claimInvitation-button');

  expect(nativeCalls()).toStrictEqual({
    provisionNewIdentity: [['m', 'w', { withClassicalDashPayKeys: true }]],
    claimInvitation: [
      ['m', 'w', { uri: 'dashpay://invite?x', identityIndex: 5, keys: OWN_KEYS, nowUnix: '1765000000' }],
    ],
  });
});

test('should keep keys provisioned again while a claim runs, at the slot the wallet gave them', async () => {
  // The wallet holds slot 1 for the running claim and gives slot 2 next.
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(1, false, false))
    .mockResolvedValueOnce(provisioned(2, false, false));
  let finish: (id: string) => void = () => undefined;
  nativeModule.claimInvitation.mockReturnValue(new Promise<string>(resolve => { finish = resolve; }));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('claimInvitation-button');
  await press('prepareClaimKeys-button');
  await settle(() => finish('66'.repeat(32)));

  expect(nativeCalls().provisionNewIdentity).toStrictEqual([
    ['m', 'w', { withClassicalDashPayKeys: true }],
    ['m', 'w', { withClassicalDashPayKeys: true }],
  ]);
  expect(nativeCalls().claimInvitation[0][2]).toMatchObject({ identityIndex: 1 });
  // Slot 1's claim was sent: its flow ends the hold, the app gives nothing back.
  expect(nativeCalls().releaseProvisionedIdentitySlot).toBeUndefined();
  expect(text('claimInvitation-status')).toBe('ok');
  // The keys of slot 2, provisioned while slot 1 was claimed, stay.
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 2,');
});

test('should give back the slot of keys no claim was sent with before preparing again, under the wallet that provisioned them', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(3, false, false))
    .mockResolvedValueOnce(provisioned(3, false, false))
    .mockResolvedValueOnce(provisioned(0, false, false));
  nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('prepareClaimKeys-button');
  // The wallet gave slot 3 back to the second preparation. A preparation for
  // another wallet gives back slot 3 of the first one.
  await type('session-walletId-input', 'w2');
  await press('prepareClaimKeys-button');

  expect(nativeCalls()).toStrictEqual({
    provisionNewIdentity: [
      ['m', 'w', { withClassicalDashPayKeys: true }],
      ['m', 'w', { withClassicalDashPayKeys: true }],
      ['m', 'w2', { withClassicalDashPayKeys: true }],
    ],
    releaseProvisionedIdentitySlot: [
      ['m', 'w', 3],
      ['m', 'w', 3],
    ],
  });
  // Each release came before the provisioning that replaced the keys.
  const release = nativeModule.releaseProvisionedIdentitySlot.mock.invocationCallOrder;
  const provision = nativeModule.provisionNewIdentity.mock.invocationCallOrder;
  expect(release[0]).toBeGreaterThan(provision[0]);
  expect(release[0]).toBeLessThan(provision[1]);
  expect(release[1]).toBeLessThan(provision[2]);
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 0,');
});

test('should give nothing back after a claim was sent with the keys, also when the native module refused it', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(2, false, false))
    .mockResolvedValueOnce(provisioned(2, false, false));
  nativeModule.claimInvitation.mockRejectedValueOnce(bridgeRefusal('the voucher was already used'));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('claimInvitation-button');
  expect(text('claimInvitation-status')).toBe('error');
  // A refusal without a delivery class keeps the keys, to try again; preparing
  // again replaces them.
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 2,');
  await press('prepareClaimKeys-button');

  expect(nativeCalls().releaseProvisionedIdentitySlot).toBeUndefined();
  expect(nativeCalls().provisionNewIdentity).toHaveLength(2);
});

test('should drop the keys of a claim that sent nothing, as the wallet gave their slot back, and give nothing back for them', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(2, false, false))
    .mockResolvedValueOnce(provisioned(2, false, false));
  nativeModule.claimInvitation.mockRejectedValueOnce(walletRefusal('notSent'));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('claimInvitation-button');
  expect(text('claimInvitation-status')).toBe('error');
  expect(allByTestId('claim-keys-row-0')).toHaveLength(0);
  // The next claim has no keys to send: the screen prepares again first.
  await press('claimInvitation-button');
  await press('prepareClaimKeys-button');

  expect(nativeCalls().claimInvitation[1][2]).toMatchObject({ identityIndex: undefined, keys: undefined });
  expect(nativeCalls().releaseProvisionedIdentitySlot).toBeUndefined();
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 2,');
});

test('should keep the keys of a claim that may have been sent, and never give their slot back', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(2, false, false))
    .mockResolvedValueOnce(provisioned(3, false, false));
  nativeModule.claimInvitation.mockRejectedValueOnce(walletRefusal('maybeSent'));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('claimInvitation-button');
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 2,');
  await press('prepareClaimKeys-button');
  await press('back-button');

  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([['m', 'w', 3]]);
});

test('should drop the keys of a reclaim that sent nothing', async () => {
  nativeModule.provisionNewIdentity.mockResolvedValueOnce(provisioned(6, true, false));
  nativeModule.reclaimInvitationAsNewIdentity.mockRejectedValueOnce(walletRefusal('notSent'));
  await open('dashpay-invitation', { outPointTxid: 'dc'.repeat(32), outPointVout: '1' });

  await press('prepareReclaimKeys-button');
  await press('reclaimInvitationAsNewIdentity-button');

  expect(text('reclaimInvitationAsNewIdentity-status')).toBe('error');
  expect(allByTestId('reclaim-keys-row-0')).toHaveLength(0);
  await press('back-button');
  expect(nativeCalls().releaseProvisionedIdentitySlot).toBeUndefined();
});

test.each([
  ['the earlier press ends first', ['first', 'second']],
  ['the later press ends first', ['second', 'first']],
] as const)(
  'should keep only the last press of overlapping preparations and give back the slot of the one it overtook, when %s',
  async (_order, ends) => {
    const presses = { first: deferred<unknown>(), second: deferred<unknown>() };
    nativeModule.provisionNewIdentity
      .mockReturnValueOnce(presses.first.promise)
      .mockReturnValueOnce(presses.second.promise);
    nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
    const slots = { first: 4, second: 5 };
    await open('dashpay-claim-invitation');

    await press('prepareClaimKeys-button');
    await press('prepareClaimKeys-button');
    for (const which of ends) {
      await settle(() => presses[which].resolve(provisioned(slots[which], false, false)));
    }

    expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([['m', 'w', 4]]);
    expect(text('claim-keys-rows')).toContain('Prepared keys, slot 5,');
    await press('claimInvitation-button');
    expect(nativeCalls().claimInvitation[0][2]).toMatchObject({ identityIndex: 5 });
  },
);

test('should give back the slot of unsent keys when the screen goes away, and of keys that arrive after it went', async () => {
  const late = deferred<unknown>();
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(4, false, false))
    .mockReturnValueOnce(late.promise);
  nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);

  await open('dashpay-claim-invitation');
  await press('prepareClaimKeys-button');
  await press('back-button');
  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([['m', 'w', 4]]);

  await open('dashpay-claim-invitation');
  await press('prepareClaimKeys-button');
  await press('back-button');
  await settle(() => late.resolve(provisioned(4, false, false)));
  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([
    ['m', 'w', 4],
    ['m', 'w', 4],
  ]);
});

test('should give nothing back when the screen goes away while a claim with its keys runs', async () => {
  const claim = deferred<string>();
  nativeModule.provisionNewIdentity.mockResolvedValueOnce(provisioned(4, false, false));
  nativeModule.claimInvitation.mockReturnValueOnce(claim.promise);
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('claimInvitation-button');
  await press('back-button');
  await settle(() => claim.resolve('66'.repeat(32)));

  expect(nativeCalls().releaseProvisionedIdentitySlot).toBeUndefined();
});

test('should try a release that failed again at the next preparation, without holding up that preparation', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(4, false, false))
    .mockResolvedValueOnce(provisioned(5, false, false))
    .mockResolvedValueOnce(provisioned(4, false, false));
  nativeModule.releaseProvisionedIdentitySlot
    .mockRejectedValueOnce(walletRefusal('notSent', 'release failed'))
    .mockResolvedValue(true);
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  // Slot 4's release fails: the wallet still holds it, so this press gets 5.
  await press('prepareClaimKeys-button');
  expect(text('prepareClaimKeys-status')).toBe('ok');
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 5,');
  // The next press tries slot 4 again, then gives back slot 5's unsent keys.
  await press('prepareClaimKeys-button');
  await press('back-button');

  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([
    ['m', 'w', 4],
    ['m', 'w', 4],
    ['m', 'w', 5],
    ['m', 'w', 4],
  ]);
});

test('should try a release that failed again when the screen goes away', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(4, false, false))
    .mockResolvedValueOnce(provisioned(5, false, false));
  nativeModule.releaseProvisionedIdentitySlot
    .mockRejectedValueOnce(bridgeRefusal('release failed'))
    .mockResolvedValue(true);
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('prepareClaimKeys-button');
  await press('back-button');

  // Slot 4 failed once and is given back on leaving, with slot 5's keys.
  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([
    ['m', 'w', 4],
    ['m', 'w', 4],
    ['m', 'w', 5],
  ]);
  // Given back once each: leaving again releases nothing more.
  await open('dashpay-claim-invitation');
  await press('back-button');
  expect(nativeCalls().releaseProvisionedIdentitySlot).toHaveLength(3);
});

test('should drop the replaced keys and give their slot back only once when the new preparation fails', async () => {
  nativeModule.provisionNewIdentity
    .mockResolvedValueOnce(provisioned(4, false, false))
    .mockRejectedValueOnce(bridgeRefusal('the wallet is not loaded'))
    .mockResolvedValueOnce(provisioned(4, false, false));
  nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');
  await press('prepareClaimKeys-button');
  expect(text('prepareClaimKeys-status')).toBe('error');
  // Slot 4 was given back: its keys are no longer offered.
  expect(allByTestId('claim-keys-row-0')).toHaveLength(0);
  await press('prepareClaimKeys-button');

  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([['m', 'w', 4]]);
  expect(text('claim-keys-rows')).toContain('Prepared keys, slot 4,');
});

test('should show no keys and claim nothing when the wallet refuses to provision', async () => {
  nativeModule.provisionNewIdentity.mockRejectedValue(bridgeRefusal('the wallet is not loaded'));
  await open('dashpay-claim-invitation');

  await press('prepareClaimKeys-button');

  expect(text('prepareClaimKeys-status')).toBe('error');
  expect(nativeCalls()).toStrictEqual({
    provisionNewIdentity: [['m', 'w', { withClassicalDashPayKeys: true }]],
  });
  expect(allByTestId('claim-keys-row-0')).toHaveLength(0);
});

test('should pass no keys to a claim when the keys were prepared for another wallet', async () => {
  nativeModule.provisionNewIdentity.mockResolvedValue(provisioned(0, false, false));
  await open('dashpay-claim-invitation');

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
  test("should join a reclaim's arguments back into the invitation's outPointHex", () => {
    const [row] = RESULTS.invitations as StoredInvitation[];
    expect(joinOutPoint(row.outPointTxid, row.outPointVout)).toBe(row.outPointHex);
    expect(joinOutPoint('AB'.repeat(32), 4294967295)).toBe(`${'ab'.repeat(32)}:4294967295`);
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
