/**
 * The Contacts tab: each press makes one native call with the form's raw
 * values, the session's identityId as our own identity, and the optional
 * fields left out when empty.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { MissingShieldedAddressReason } from '@dashevo/react-native-sdk';
import {
  open,
  output,
  press,
  renderApp,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', 'i');
  await open('contacts');
});

afterEach(unmountApp);

test('contact requests send the session identity as the sender and leave out empty optional fields', async () => {
  await type('sendContactRequest-recipientId-input', 'r');
  await press('sendContactRequest-button');
  await type('sendContactRequest-accountLabel-input', 'Main');
  await type('sendContactRequest-autoAcceptProof-input', 'ZZ');
  await press('sendContactRequest-intent-again');
  await press('sendContactRequest-button');

  await type('sendPrivateContactRequest-recipientId-input', 'r');
  await press('sendPrivateContactRequest-button');
  await type('sendPrivateContactRequest-account-input', '0');
  await type('sendPrivateContactRequest-accountLabel-input', '');
  await type('sendPrivateContactRequest-autoAcceptProof-input', '00');
  await press('sendPrivateContactRequest-intent-again');
  await press('sendPrivateContactRequest-button');

  expect(nativeCalls()).toStrictEqual({
    sendContactRequest: [
      ['m', 'w', { senderId: 'i', recipientId: 'r', intent: 'first' }],
      [
        'm',
        'w',
        {
          senderId: 'i',
          recipientId: 'r',
          intent: 'again',
          accountLabel: 'Main',
          autoAcceptProof: 'ZZ',
        },
      ],
    ],
    sendPrivateContactRequest: [
      ['m', 'w', { senderId: 'i', recipientId: 'r', intent: 'first' }],
      [
        'm',
        'w',
        {
          account: 0,
          senderId: 'i',
          recipientId: 'r',
          intent: 'again',
          autoAcceptProof: '00',
        },
      ],
    ],
  });
});

test.each(['sendContactRequest', 'sendPrivateContactRequest'])(
  '%s says plainly that nothing was sent or paid where the contact has a request',
  async call => {
    const value = { outcome: 'alreadySent', missingShieldedAddress: null };
    nativeModule[call].mockResolvedValueOnce(value);
    await type(`${call}-recipientId-input`, 'r');
    if (call === 'sendPrivateContactRequest') {
      await type(`${call}-account-input`, '0');
    }
    await press(`${call}-button`);
    expect(output(call)).toMatchObject({
      value,
      note: 'This contact already has your request. Nothing new was sent, and nothing was paid.',
    });
  },
);

test('the public send with its evidence sends the same arguments and says a request found on Platform was sent before', async () => {
  const written = {
    value: { outcome: 'alreadySent', missingShieldedAddress: null },
    evidence: {
      kind: 'available',
      steps: [{ step: 'dashpay_contact_request', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }],
    },
  };
  nativeModule.sendContactRequestWithWaitResult.mockResolvedValueOnce(written);
  await type('sendContactRequest-recipientId-input', 'r');
  await type('sendContactRequest-accountLabel-input', 'Main');
  await press('sendContactRequestWithWaitResult-button');

  // The same arguments as the plain send, from the fields they share.
  expect(nativeCalls()).toStrictEqual({
    sendContactRequestWithWaitResult: [['m', 'w', { senderId: 'i', recipientId: 'r', intent: 'first', accountLabel: 'Main' }]],
  });
  expect(output('sendContactRequestWithWaitResult')).toMatchObject({
    value: written,
    note: 'This contact already has your request. Nothing new was sent, and nothing was paid.',
  });
});

test('the older sends and accepts leave the shielded address out where the user says so', async () => {
  const leaveOut = 'leaveOut';
  await type('sendContactRequest-recipientId-input', 'r');
  await press('sendContactRequest-shieldedAddress-leaveOut');
  await press('sendContactRequest-button');
  await type('sendPrivateContactRequest-recipientId-input', 'r');
  await type('sendPrivateContactRequest-account-input', '0');
  await press('sendPrivateContactRequest-shieldedAddress-leaveOut');
  await press('sendPrivateContactRequest-button');
  await type('acceptPublicContactRequest-senderIdentityId-input', 's');
  await press('acceptPublicContactRequest-shieldedAddress-leaveOut');
  await press('acceptPublicContactRequest-button');

  // This action makes the public accept or the paid one, as the wallet replies.
  await type('acceptContactRequest-senderIdentityId-input', 't');
  await type('acceptContactRequest-account-input', '2');
  await press('acceptContactRequest-shieldedAddress-leaveOut');
  await press('acceptContactRequest-button');
  nativeModule.privateContact.mockResolvedValue({ receivedPrivately: true });
  await press('acceptContactRequest-button');
  await press('acceptContactRequest-question.accept');

  expect(nativeCalls()).toMatchObject({
    sendContactRequest: [['m', 'w', { shieldedAddress: leaveOut }]],
    sendPrivateContactRequest: [['m', 'w', { shieldedAddress: leaveOut }]],
    acceptPublicContactRequest: [
      ['m', 'w', 'i', 's', leaveOut],
      ['m', 'w', 'i', 't', leaveOut],
    ],
    acceptContactRequest: [['m', 'w', 'i', 't', 2, leaveOut]],
  });
});

const WHY_NO_ADDRESS: [MissingShieldedAddressReason, string][] = [
  ['networkDoesNotCarryIt', 'the network does not support it yet'],
  ['builtWithoutShielded', 'this app was built without shielded support'],
  [
    'shieldedNotSetUp',
    "this wallet's shielded balance was not set up when the request was sent",
  ],
  [
    'identityNotProved',
    'this wallet could not confirm that the identity comes from its recovery phrase',
  ],
  ['identityChanged', 'the identity changed while the request was being made'],
  ['noShieldedAccount', 'this identity has no shielded account'],
  ['notWanted', 'you chose not to give them one'],
];

const noteOf = (call: string) => (output(call) as { note?: string }).note;

test.each(WHY_NO_ADDRESS)('an older send and accept say %s, where that is news', async (reason, why) => {
  for (const isExpected of [false, true]) {
    const missingShieldedAddress = { reason, isExpected };
    const note = isExpected
      ? undefined
      : `This contact did not get a shielded address to pay you at, because ${why}.`;
    nativeModule.sendContactRequest.mockResolvedValueOnce({
      outcome: 'sent',
      missingShieldedAddress,
    });
    await type('sendContactRequest-recipientId-input', 'r');
    await press('sendContactRequest-button');
    expect(noteOf('sendContactRequest')).toBe(note);

    nativeModule.acceptPublicContactRequest.mockResolvedValueOnce({
      missingShieldedAddress,
    });
    await type('acceptPublicContactRequest-senderIdentityId-input', 's');
    await press('acceptPublicContactRequest-button');
    expect(noteOf('acceptPublicContactRequest')).toBe(note);
  }
});

test('the syncs pass the wallet, and maxPages only when typed', async () => {
  const report = {
    requestCount: 0,
    pagesRead: 1,
    rejectedCount: 0,
    nextPosition: '0',
    complete: true,
    unpersistedIdentityCount: 0,
  };
  nativeModule.syncPrivateContactRequests.mockResolvedValue(report);

  await press('syncContactRequests-button');
  await press('syncPrivateContactRequests-button');
  await type('syncPrivateContactRequests-maxPages-input', '3');
  await press('syncPrivateContactRequests-button');
  await press('syncKeyExchangeContactRequests-button');

  expect(nativeCalls()).toStrictEqual({
    syncContactRequests: [['m', 'w']],
    syncKeyExchangeContactRequests: [['m', 'w']],
    syncPrivateContactRequests: [
      ['m', 'w', null],
      ['m', 'w', 3],
    ],
  });
  expect(output('syncPrivateContactRequests')).toStrictEqual({
    call: 2,
    ok: true,
    value: report,
  });
});

test('contact reads, accept and the payment address use the session identity as ours', async () => {
  const lists = { incoming: ['s'], outgoing: [], established: [] };
  nativeModule.contactLists.mockResolvedValue(lists);
  nativeModule.privateContact.mockResolvedValue(null);
  nativeModule.reserveContactPaymentAddress.mockResolvedValue('yTestAddress');

  await press('contactLists-button');
  await type('acceptContactRequest-senderIdentityId-input', 's');
  await type('acceptContactRequest-account-input', '2');
  nativeModule.privateContact.mockResolvedValue({ receivedPrivately: true });
  await press('acceptContactRequest-button');
  await press('acceptContactRequest-question.accept');
  await type('acceptContactRequest-account-input', '');
  await press('acceptContactRequest-button');
  await press('acceptContactRequest-question.accept');
  nativeModule.privateContact.mockResolvedValue(null);
  await type('privateContact-contactIdentityId-input', 'c');
  await press('privateContact-button');
  await type('reserveContactPaymentAddress-toContactIdentityId-input', 't');
  await press('reserveContactPaymentAddress-button');

  expect(nativeCalls()).toStrictEqual({
    contactLists: [['m', 'w', 'i']],
    acceptContactRequest: [
      ['m', 'w', 'i', 's', 2, null],
      ['m', 'w', 'i', 's', undefined, null],
    ],
    // Each accept asks first whether the wallet would pay for the answer.
    privateContact: [
      ['m', 'w', 'i', 's'],
      ['m', 'w', 'i', 's'],
      ['m', 'w', 'i', 'c'],
    ],
    reserveContactPaymentAddress: [['m', 'w', 'i', 't']],
  });
  expect(output('contactLists')).toStrictEqual({
    call: 1,
    ok: true,
    value: lists,
  });
  expect(output('privateContact')).toStrictEqual({
    call: 1,
    ok: true,
    value: null,
  });
  expect(output('reserveContactPaymentAddress')).toStrictEqual({
    call: 1,
    ok: true,
    value: 'yTestAddress',
  });
});

test('accepting a request the wallet does not hold shows the bridge error raw', async () => {
  nativeModule.acceptPublicContactRequest.mockRejectedValue(
    Object.assign(new Error('no incoming contact request from s'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message: 'no incoming contact request from s',
      },
    }),
  );

  await type('acceptContactRequest-senderIdentityId-input', 's');
  await press('acceptContactRequest-button');

  expect(text('acceptContactRequest-status')).toBe('error');
  expect(output('acceptContactRequest')).toStrictEqual({
    call: 1,
    ok: false,
    error: {
      kind: 'DashSdkError',
      domain: 'bridge',
      code: null,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      platformRefusal: false,
      message: 'no incoming contact request from s',
    },
  });
});

test('the private send with its evidence sends the same arguments and says a request found on Platform was sent before', async () => {
  const written = {
    value: { outcome: 'alreadySent', missingShieldedAddress: null },
    evidence: {
      kind: 'available',
      steps: [{ step: 'dashpay_contact_request', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }],
    },
  };
  nativeModule.sendPrivateContactRequestWithWaitResult.mockResolvedValueOnce(written);
  await type('sendPrivateContactRequest-account-input', '0');
  await type('sendPrivateContactRequest-recipientId-input', 'r');
  await type('sendPrivateContactRequest-accountLabel-input', 'Main');
  await press('sendPrivateContactRequestWithWaitResult-button');

  // The same arguments as the plain send, from the fields they share.
  expect(nativeCalls()).toStrictEqual({
    sendPrivateContactRequestWithWaitResult: [
      ['m', 'w', { account: 0, senderId: 'i', recipientId: 'r', intent: 'first', accountLabel: 'Main' }],
    ],
  });
  expect(output('sendPrivateContactRequestWithWaitResult')).toMatchObject({
    value: written,
    note: 'This contact already has your request. Nothing new was sent, and nothing was paid.',
  });
});

test('the send through a key exchange with its evidence sends the same arguments, and no steps for one sent before', async () => {
  const written = { value: 'alreadySent', evidence: { kind: 'available', steps: [] } };
  nativeModule.sendKeyExchangeContactRequestWithWaitResult.mockResolvedValueOnce(written);
  await type('sendKeyExchangeContactRequest-recipientId-input', 'r');
  await type('sendKeyExchangeContactRequest-accountLabel-input', 'Main');
  await press('sendKeyExchangeContactRequestWithWaitResult-button');

  expect(nativeCalls()).toStrictEqual({
    sendKeyExchangeContactRequestWithWaitResult: [
      ['m', 'w', { account: 0, senderId: 'i', recipientId: 'r', intent: 'first', accountLabel: 'Main' }],
    ],
  });
  expect(output('sendKeyExchangeContactRequestWithWaitResult')).toMatchObject({
    value: written,
    note: 'This contact already has your request. Nothing new was sent, and nothing was paid.',
  });
});
