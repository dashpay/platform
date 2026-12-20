/**
 * The DashPay screens: each press makes one native call with the form's raw
 * values and the session's ids; the stored rows are grouped as the
 * reference apps group them, and a row opens its detail with its ids filled
 * in.
 *
 * @format
 */

import { DashSdkError } from '@dashevo/react-native-sdk';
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
  clearReclaimMarks,
  joinOutPoint,
  reclaimMark,
  trackReclaim,
} from '../src/screens/dashpay/reclaims';

/** One key row, as the identities calls would give it, typed as pasted JSON. */
const KEY_ROW = {
  keyId: 0,
  keyType: 0,
  purpose: 0,
  securityLevel: 0,
  publicKey: '02'.repeat(33),
  readOnly: false,
  contractBounds: null,
  totalBudget: null,
  expiresAt: null,
};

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

test('should open a sent invitation with its outpoint split for the reclaim', async () => {
  nativeModule.invitations.mockResolvedValue(RESULTS.invitations);
  await open('dashpay-invitations');

  await press('invitations-button');
  await press('invitations-row-0');
  await type('reclaimInvitationAsNewIdentity-identityIndex-input', '4');
  await type('reclaimInvitationAsNewIdentity-keys-input', JSON.stringify([KEY_ROW]));
  await press('reclaimInvitationAsNewIdentity-button');

  expect(nativeCalls()).toStrictEqual({
    invitations: [['m', 'w']],
    reclaimInvitationAsNewIdentity: [
      ['m', 'w', { outPointTxid: 'dc'.repeat(32), outPointVout: 1, identityIndex: 4, keys: [KEY_ROW] }],
    ],
  });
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

test('should claim with the typed slot and the pasted key rows, and offer the new identity as the session identity', async () => {
  nativeModule.claimInvitation.mockResolvedValue('55'.repeat(32));
  await open('dashpay-claim-invitation');

  await type('invitation-uri-input', 'dashpay://invite?x');
  await type('claimInvitation-identityIndex-input', '2');
  await type('claimInvitation-keys-input', JSON.stringify([KEY_ROW]));
  await type('claimInvitation-nowUnix-input', '1765000000');
  await press('claimInvitation-button');
  await press('claimInvitation-use-identity-button');

  expect(nativeCalls()).toStrictEqual({
    claimInvitation: [
      ['m', 'w', { uri: 'dashpay://invite?x', identityIndex: 2, keys: [KEY_ROW], nowUnix: '1765000000' }],
    ],
  });
  expect(inputValue('session-identityId-input')).toBe('55'.repeat(32));
});

test('should pass key text that is not JSON on as typed, for the native module to refuse', async () => {
  await open('dashpay-claim-invitation');

  await type('invitation-uri-input', 'dashpay://invite?x');
  await type('claimInvitation-identityIndex-input', '2');
  await type('claimInvitation-keys-input', 'not json');
  await type('claimInvitation-nowUnix-input', '1765000000');
  await press('claimInvitation-button');

  expect(nativeCalls()).toStrictEqual({
    claimInvitation: [
      ['m', 'w', { uri: 'dashpay://invite?x', identityIndex: 2, keys: 'not json', nowUnix: '1765000000' }],
    ],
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
