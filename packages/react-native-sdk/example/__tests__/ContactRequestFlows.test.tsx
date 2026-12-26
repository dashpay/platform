/**
 * Requests through a key exchange, driven through the screens: the order of the
 * calls, what each ending says, and that a payment outlives its screen and is
 * never started twice.
 *
 * @format
 */

import { Platform } from 'react-native';
import { DashSdkError, NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { PaymentDelivery } from '@dashevo/react-native-sdk';
import {
  allByTestId,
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
import { storedRequest } from '../jest/results/dashpay';
import { outcomeOf } from '../src/screens/dashpay/contactRequestOutcomes';
import {
  contactRequests,
  pairKey,
} from '../src/screens/dashpay/contactRequests';

const OURS = '11'.repeat(32);
const BOB = '22'.repeat(32);
/** The first 12 characters of Bob's base58 id. */
const NAME = '3JF3sEqM796h…';
const KEY = pairKey({ identityId: OURS, contactId: BOB });

const COMPLETE = {
  newRequestCount: 0,
  entriesRead: '0',
  requestsOpened: '0',
  requestsRejected: '0',
  entriesNotYet: '0',
  entriesNotServed: '0',
  bucketsReadCount: 1,
  identitiesWaitingCount: 0,
  unpersistedIdentityCount: 0,
  identitiesReplacedCount: 0,
  wrappingKeyUnavailable: false,
};

function rejection(
  code: number | null,
  delivery: PaymentDelivery | null,
  message = 'the wallet says why',
  more: Record<string, unknown> = {},
) {
  return Object.assign(new Error(message), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: code === null ? 'bridge' : 'wallet',
      code,
      consensusCode: null,
      consensusKind: null,
      delivery,
      retryable: false,
      platformRefusal: false,
      message,
      ...more,
    },
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

const isOff = (testID: string) =>
  allByTestId(testID).some(
    node => node.props.accessibilityState?.disabled === true,
  );
const isShown = (testID: string) => shownTestIds().has(testID);
const sends = () => nativeCalls().sendKeyExchangeContactRequest ?? [];
const accepts = () =>
  nativeCalls().acceptContactRequestThroughKeyExchange ?? [];

/** A wallet that reaches Bob through a key exchange and holds nothing. */
function freeWallet({ sentBefore = false } = {}) {
  nativeModule.syncKeyExchangeContactRequests.mockResolvedValue(COMPLETE);
  nativeModule.syncPrivateContactRequests.mockResolvedValue({
    complete: true,
    unpersistedIdentityCount: 0,
  });
  nativeModule.contactRequestRoute.mockResolvedValue('keyExchange');
  nativeModule.contactLists.mockResolvedValue({
    incoming: [],
    outgoing: [],
    established: [],
  });
  nativeModule.privatePairHeld.mockResolvedValue(false);
  nativeModule.keyExchangeRequestPending.mockResolvedValue(false);
  nativeModule.publicContactRequestUnconfirmed.mockResolvedValue(false);
  nativeModule.privateContactReadiness.mockResolvedValue({
    privatePaymentsRestored: true,
    privateStoreRead: true,
    unresolvedPrivatePayment: false,
    privatePaymentsRestoreFailed: false,
  });
  nativeModule.sentThroughKeyExchange.mockResolvedValue(
    sentBefore ? true : null,
  );
  nativeModule.dashPayContactRequests.mockResolvedValue([]);
  nativeModule.dashPaySyncNow.mockResolvedValue({
    success: 1,
    errors: 0,
    syncUnixSeconds: '1766000000',
  });
  nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('sent');
}

/** The wallet holds Bob for a request through a key exchange. */
function heldThroughKeyExchange() {
  nativeModule.privatePairHeld.mockResolvedValue(true);
  nativeModule.keyExchangeRequestPending.mockResolvedValue(true);
}

function requestWaits() {
  nativeModule.contactLists.mockResolvedValue({
    incoming: [BOB],
    outgoing: [],
    established: [],
  });
}

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', OURS);
  freeWallet();
});

afterEach(unmountApp);

async function openAddContact() {
  await open('dashpay-add-contact');
  await type('dashpay.addContact.idInput', BOB);
  await press('dashpay.addContact.check');
}

const openRequest = () =>
  open('dashpay-request', { contactId: BOB, direction: 'incoming' });

async function openRotation() {
  await open('dashpay-contact', { contactId: BOB });
  await press('dashpay.detail.rotate.check');
}

describe('a first request', () => {
  test('should read the requests, then the route, before it offers and before it sends', async () => {
    const order: string[] = [];
    [
      'syncKeyExchangeContactRequests',
      'contactRequestRoute',
      'sendKeyExchangeContactRequest',
    ].forEach(call => {
      const answer = {
        syncKeyExchangeContactRequests: COMPLETE,
        contactRequestRoute: 'keyExchange',
      }[call];
      nativeModule[call].mockImplementation(async () => {
        order.push(call);
        return answer ?? 'sent';
      });
    });
    await openAddContact();
    expect(order).toStrictEqual([
      'syncKeyExchangeContactRequests',
      'contactRequestRoute',
    ]);
    expect(text('dashpay.addContact.route.note')).toBe(
      "This request is private and paid from this wallet's shielded balance. Nothing on chain names either of you.",
    );

    await type('dashpay.addContact.accountLabel', ' Main ');
    await press('dashpay.addContact.send');

    expect(order.slice(2)).toStrictEqual([
      'syncKeyExchangeContactRequests',
      'contactRequestRoute',
      'sendKeyExchangeContactRequest',
    ]);
    expect(sends()).toStrictEqual([
      [
        'm',
        'w',
        {
          account: 0,
          senderId: OURS,
          recipientId: BOB,
          intent: 'first',
          accountLabel: 'Main',
        },
      ],
    ]);
    expect(
      allByTestId('dashpay.addContact.submitted.done').length,
    ).toBeGreaterThan(0);
  });

  test('should offer nothing before the contact was checked, and drop the answer for another recipient', async () => {
    await open('dashpay-add-contact');
    await type('dashpay.addContact.idInput', BOB);
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.check');
    expect(isOff('dashpay.addContact.send')).toBe(false);

    await type('dashpay.addContact.idInput', '33'.repeat(32));

    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(isShown('dashpay.addContact.route.note')).toBe(false);
  });

  test('should say that nothing was sent or paid where the contact had it before', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('alreadySent');
    await openAddContact();
    await press('dashpay.addContact.send');

    expect(contactRequests.current().ended[KEY].end).toStrictEqual({
      kind: 'alreadySent',
    });
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.submitted.done');
    expect(isShown('dashpay.addContact.submitted.done')).toBe(false);
  });

  test('should send nothing where the route changed since the user saw it', async () => {
    await openAddContact();
    nativeModule.contactRequestRoute.mockResolvedValue('classical');
    await press('dashpay.addContact.send');

    expect(sends()).toHaveLength(0);
    expect(text('dashpay.addContact.error')).toBe(
      'How this contact can be reached has changed, so nothing was sent. Look at it again, then try once more.',
    );
  });

  test.each([
    ['keyExchangeKeysMissing', 'Get ready for private key exchanges'],
    ['classicalKeysMissing', 'Add contact request keys'],
  ])(
    'should name the card that adds the keys where the route is %s',
    async (route, card) => {
      nativeModule.contactRequestRoute.mockResolvedValue(route);
      await openAddContact();

      expect(text('dashpay.addContact.route.note')).toContain(`"${card}"`);
      expect(isOff('dashpay.addContact.send')).toBe(true);
    },
  );

  test('should point to the older calls where Rust names them', async () => {
    nativeModule.contactRequestRoute.mockResolvedValue('classical');
    await openAddContact();

    expect(text('dashpay.addContact.route.note')).toContain(
      'sendContactRequest',
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
  });

  test('should say in plain words that the requests could not be read, and read them again on Retry', async () => {
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValueOnce(
      rejection(6, 'maybeSent', 'no node answered'),
    );
    nativeModule.contactRequestRoute.mockRejectedValueOnce(
      rejection(74, 'notSent'),
    );
    await openAddContact();
    expect(text('dashpay.addContact.route.error')).toBe(
      'Your contact requests could not be read, so nothing was sent. Try again. no node answered',
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);

    await press('dashpay.addContact.route.retry');
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should ask before it sends where the contact sent a request that waits', async () => {
    requestWaits();
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(sends()).toHaveLength(0);
    expect(isShown('dashpay.addContact.collision.accept')).toBe(true);

    await press('dashpay.addContact.collision.accept');

    expect(sends()).toHaveLength(0);
    expect(accepts()).toStrictEqual([['m', 'w', OURS, BOB, 0]]);
  });

  test('should send nothing where it cannot be read whether theirs waits, or the screen was left meanwhile', async () => {
    await openAddContact();
    nativeModule.contactLists.mockRejectedValueOnce(
      new Error('the store is closed'),
    );
    await press('dashpay.addContact.send');
    expect(text('dashpay.addContact.error')).toBe(
      'It could not be read whether this contact sent you a request, so nothing was sent. Try again. the store is closed',
    );

    const look = deferred<unknown>();
    nativeModule.contactLists.mockReturnValueOnce(look.promise);
    await press('dashpay.addContact.send');
    await press('back-button');
    await settle(() =>
      look.resolve({ incoming: [], outgoing: [], established: [] }),
    );
    expect(sends()).toHaveLength(0);
  });
});

describe('a request that outlives its screen', () => {
  test('should go on when the screen is left, be told elsewhere, and never start twice', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValue(payment.promise);
    await openAddContact();
    await press('dashpay.addContact.send');
    // The wallet holds the pair of a request that is being sent, too.
    heldThroughKeyExchange();
    await press('back-button');

    expect(text('dashpay.privateRequest.notice')).toBe(
      `Sending your private request to ${NAME}. This takes a minute or two, and goes on if you leave this page.`,
    );
    expect(isShown('dashpay.privateRequest.dismiss')).toBe(false);

    await open('dashpay-add-contact');
    await type('dashpay.addContact.idInput', BOB);
    expect(isShown('dashpay.addContact.running')).toBe(true);
    expect(isOff('dashpay.addContact.check')).toBe(true);
    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
    expect(isShown('dashpay.addContact.pending')).toBe(false);
    await press('back-button');

    // Nor from any other place that could pay for the pair, or answer it.
    await open('contacts');
    await type(
      'sendKeyExchangeContactRequest-recipientId-input',
      BOB.toUpperCase(),
    );
    await press('sendKeyExchangeContactRequest-button');
    await type(
      'acceptContactRequestThroughKeyExchange-senderIdentityId-input',
      BOB,
    );
    await press('acceptContactRequestThroughKeyExchange-button');
    await type('sendPrivateContactRequest-recipientId-input', BOB);
    await press('sendPrivateContactRequest-button');
    await type('acceptContactRequest-senderIdentityId-input', BOB);
    await press('acceptContactRequest-button');
    expect(text('sendKeyExchangeContactRequest-status')).toBe('error');
    expect(output('sendPrivateContactRequest')).toMatchObject({
      ok: false,
      error: { message: expect.stringContaining('Nothing new was sent.') },
    });
    expect(sends()).toHaveLength(1);
    expect(accepts()).toHaveLength(0);
    expect(nativeCalls().sendPrivateContactRequest).toBeUndefined();
    expect(nativeCalls().acceptContactRequest).toBeUndefined();
    await press('back-button');

    nativeModule.privatePairHeld.mockResolvedValue(false);
    nativeModule.keyExchangeRequestPending.mockResolvedValue(false);
    nativeModule.sentThroughKeyExchange.mockResolvedValue(true);
    await settle(() => payment.resolve('sent'));

    expect(text('dashpay.privateRequest.notice')).toBe(
      `Your private request to ${NAME} was sent.`,
    );
    await press('dashpay.privateRequest.dismiss');
    expect(isShown('dashpay.privateRequest.notice')).toBe(false);
    expect(sends()).toHaveLength(1);
  });

  test('should pay once for two taps in the same moment', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockReturnValue(
      new Promise(() => {}),
    );
    await openAddContact();
    const [button] = allByTestId('dashpay.addContact.send').filter(
      node => typeof node.props.onPress === 'function',
    );
    await settle(() => {
      button.props.onPress();
      button.props.onPress();
    });

    expect(sends()).toHaveLength(1);
  });

  test('should let another contact be sent a request meanwhile', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockReturnValue(
      new Promise(() => {}),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await type('dashpay.addContact.idInput', '33'.repeat(32));
    await press('dashpay.addContact.check');
    await press('dashpay.addContact.send');

    expect(sends()).toHaveLength(2);
  });
});

describe('a request that failed', () => {
  test.each<[string, unknown, string]>([
    [
      'no shielded funds (120)',
      rejection(120, 'notSent'),
      'Nothing was sent. This wallet has no shielded funds to pay with. Shield some funds, or wait until pending ones settle, then try again.',
    ],
    [
      'a balance not scanned yet (121)',
      rejection(121, 'notSent'),
      "Nothing was sent. This wallet's shielded balance has not been read yet. Let the shielded sync finish, then try again.",
    ],
    [
      'a contact without keys (123)',
      rejection(123, 'notSent'),
      'Nothing was sent. This contact cannot be reached through a key exchange yet: their identity has no key for one. They have to add it first.',
    ],
    [
      'an unsettled read (126)',
      rejection(126, 'notSent', 'x', { retryable: true }),
      'Nothing was sent. The wallet could not finish checking its key exchanges with the network. Try again in a moment.',
    ],
    [
      'all requests used (128)',
      rejection(128, 'notSent'),
      'Nothing was sent. This identity has used up its private requests to this contact, so no more can be sent. The contact stays as it is.',
    ],
    [
      'any other refusal, in the wallet words',
      rejection(6, 'notSent', 'connection refused'),
      'Nothing was sent. connection refused',
    ],
    [
      'a text that says so itself, once',
      rejection(6, 'notSent', 'Nothing was signed or sent.'),
      'Nothing was signed or sent.',
    ],
    [
      'an argument the module refused',
      rejection(null, null, 'args.senderId is not hex'),
      'Nothing was sent. args.senderId is not hex',
    ],
    [
      'a wallet that is being closed (1, no class)',
      rejection(1, null, 'manager shutdown is in progress'),
      'The wallet is being closed, so nothing was sent. Try again once it is open.',
    ],
    [
      'another request to the contact (71, not sent)',
      rejection(71, 'notSent'),
      'Another private request to this contact is still being sent, or may already be paid for, so nothing new was sent. Sync requests before you try again.',
    ],
  ])(
    'should say why nothing was sent, and offer it again: %s',
    async (_what, error, words) => {
      nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(error);
      await openAddContact();
      await press('dashpay.addContact.send');

      expect(text('dashpay.addContact.error')).toBe(words);
      expect(isOff('dashpay.addContact.send')).toBe(false);
      expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
      expect(isShown('dashpay.addContact.submitted.done')).toBe(false);
    },
  );

  test('should offer the sync that a refusal for another request asks for', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(71, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.syncPrivate');

    expect(nativeCalls().syncPrivateContactRequests).toHaveLength(1);
    expect(isShown('dashpay.addContact.error')).toBe(false);
    expect(sends()).toHaveLength(1);
  });

  test.each<[string, unknown, RegExp]>([
    [
      '18, maybe sent',
      rejection(18, 'maybeSent'),
      /^This may have gone through\..* Do not submit it again\.$/,
    ],
    [
      '71, maybe sent',
      rejection(71, 'maybeSent'),
      /^Your request is paid for, but it has not been read back yet\./,
    ],
    ['no class at all', rejection(6, null), /^This may have gone through\./],
    [
      'an error that is not the module’s',
      new Error('lost'),
      /^This may have gone through\./,
    ],
    [
      'one marked as Platform’s refusal',
      rejection(6, 'maybeSent', 'bad fee', {
        platformRefusal: true,
        consensusCode: 40001,
      }),
      /^Platform refused this \(consensus error code 40001\)\. Check before trying again\.\nbad fee$/,
    ],
  ])(
    'should never offer a new send after %s, only asking the wallet again',
    async (_what, error, words) => {
      nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(error);
      await openAddContact();
      await press('dashpay.addContact.send');

      const { end } = contactRequests.current().ended[KEY];
      expect(end).toMatchObject({ kind: 'failed', isHeld: false });
      expect((end as { text: string }).text).toMatch(words);
      expect(isOff('dashpay.addContact.send')).toBe(true);
      await press('dashpay.addContact.submitted.done');
      expect(isOff('dashpay.addContact.send')).toBe(true);

      // Nor after another look, or on the call's own button.
      await press('dashpay.addContact.check');
      expect(isOff('dashpay.addContact.send')).toBe(true);
      await open('contacts');
      await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
      await press('sendKeyExchangeContactRequest-button');
      expect(sends()).toHaveLength(1);
      await press('back-button');

      await press('dashpay.addContact.retryHeld');
      expect(sends()).toHaveLength(1);
      await press('dashpay.addContact.retryHeld.cancel');
      expect(sends()).toHaveLength(1);
      await press('dashpay.addContact.retryHeld');
      nativeModule.sendKeyExchangeContactRequest.mockResolvedValue(
        'alreadySent',
      );
      await press('dashpay.addContact.retryHeld.confirm');

      expect(sends()).toHaveLength(2);
      expect(sends()[1][2]).toMatchObject({ intent: 'first' });
      expect(contactRequests.current().ended[KEY].end.kind).toBe('alreadySent');
    },
  );

  test('should keep offering only the wallet question after a retry that sent nothing', async () => {
    nativeModule.sendKeyExchangeContactRequest
      .mockRejectedValueOnce(rejection(18, 'maybeSent'))
      .mockRejectedValueOnce(rejection(120, 'notSent'));
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');

    expect(text('dashpay.addContact.error')).toContain('no shielded funds');
    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
  });

  test('should show a hold of the wallet as settling, and ask again about a first request only', async () => {
    heldThroughKeyExchange();
    await openAddContact();
    expect(text('dashpay.addContact.pending')).toBe(
      'Your private request to this contact is still settling. It clears once the request is read back. Sync requests to check.',
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);

    // With one sent before, what is held is a rotation; when that cannot be read, it may be.
    nativeModule.sentThroughKeyExchange.mockResolvedValue(true);
    await press('dashpay.addContact.check');
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
    nativeModule.sentThroughKeyExchange.mockRejectedValue(new Error('closed'));
    await press('dashpay.addContact.check');
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
  });

  test('should offer nothing while what the wallet holds cannot be read', async () => {
    nativeModule.privatePairHeld.mockRejectedValue(new Error('closed'));
    await openAddContact();

    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(text('dashpay.addContact.pending')).toContain(
      'Could not read whether a private request',
    );
  });
});

describe('an error with no class', () => {
  // Rust classes every failure of the calls that pay. One without a class was raised before Rust was
  // asked, but only where the platform's SDK marks it so; any other says nothing about the payment.
  test.each<['ios' | 'android', string, number | null, boolean]>([
    ['ios', 'bridge', null, false],
    ['ios', 'keystore', null, false],
    ['ios', 'wallet', 1, false],
    ['ios', 'wallet', 2, false],
    ['ios', 'wallet', 6, true],
    ['ios', 'sdk', null, true],
    ['android', 'bridge', null, false],
    ['android', 'keystore', null, false],
    ['android', 'sdk', null, false],
    ['android', 'wallet', null, false],
    ['android', 'wallet', 1, true],
    ['android', 'sdk', 11, true],
  ])(
    'should be read on %s, domain %s and code %s, as possibly paid: %s',
    (os, domain, code, possiblyPaid) => {
      const platform = jest.replaceProperty(Platform, 'OS', os);
      const error = DashSdkError.fromNative(
        rejection(code, null, 'x', { domain }),
      )!;
      try {
        expect(outcomeOf(error, true).kind === 'mayHaveGoneThrough').toBe(
          possiblyPaid,
        );
        // Before the call nothing was sent, whatever it is.
        expect(outcomeOf(error, false).kind).toBe('failed');
      } finally {
        platform.restore();
      }
    },
  );
});

describe('what a sync leaves', () => {
  test('should keep how a request ended that ran while another one was synced', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(71, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    const read = deferred<unknown>();
    nativeModule.syncPrivateContactRequests.mockReturnValueOnce(read.promise);
    await press('dashpay.addContact.syncPrivate');

    await open('contacts');
    await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
    await press('sendKeyExchangeContactRequest-button');
    await settle(() =>
      read.resolve({ complete: true, unpersistedIdentityCount: 0 }),
    );

    expect(contactRequests.current().ended[KEY]?.end.kind).toBe('sent');
  });

  test('should end what a refusal said of another request only once a refresh read the requests', async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(71, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await open('dashpay-contact-list');
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValueOnce(
      rejection(6, 'notSent'),
    );
    await press('contactRequests-refresh-button');
    expect(contactRequests.current().ended[KEY]).toBeDefined();

    await press('contactRequests-refresh-button');
    expect(contactRequests.current().ended[KEY]).toBeUndefined();
  });
});

describe('an accept', () => {
  test('should ask before it pays, and reply only on the answer', async () => {
    requestWaits();
    await openRequest();
    await press('dashpay.request.accept');
    expect(accepts()).toHaveLength(0);
    await press('dashpay.request.keyExchange.cancel');
    expect(accepts()).toHaveLength(0);

    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');

    expect(accepts()).toStrictEqual([['m', 'w', OURS, BOB, 0]]);
    expect(text('dashpay.request.sent')).toBe(
      `Your private reply to ${NAME} was sent.`,
    );
    expect(isOff('dashpay.request.accept')).toBe(true);
  });

  test('should pay nothing for a request that the read found answered', async () => {
    nativeModule.contactLists.mockResolvedValue({
      incoming: [],
      outgoing: [],
      established: [BOB],
    });
    await openRequest();
    await press('dashpay.request.accept');

    expect(isShown('dashpay.request.keyExchange.accept')).toBe(false);
    expect(text('dashpay.request.message')).toContain('answered before');
    expect(accepts()).toHaveLength(0);
  });

  test('should pay nothing where the request was answered between the question and the reply', async () => {
    requestWaits();
    await openRequest();
    await press('dashpay.request.accept');
    nativeModule.contactLists.mockResolvedValue({
      incoming: [],
      outgoing: [],
      established: [BOB],
    });
    await press('dashpay.request.keyExchange.accept');

    expect(accepts()).toHaveLength(0);
    expect(contactRequests.current().ended[KEY].end.kind).toBe('alreadySent');
  });

  test('should say that the accept failed and nothing was sent, and offer it again', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValue(
      rejection(6, 'notSent', 'connection refused'),
    );
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');

    expect(text('dashpay.request.message')).toBe(
      'Accept failed: Nothing was sent. connection refused',
    );
    expect(isOff('dashpay.request.accept')).toBe(false);
  });

  test('should only ask the wallet again after one that may be paid for, and show its answer', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange
      .mockRejectedValueOnce(rejection(18, 'maybeSent'))
      .mockRejectedValueOnce(rejection(71, 'notSent'));
    await openRequest();
    await press('dashpay.request.accept');
    heldThroughKeyExchange();
    await press('dashpay.request.keyExchange.accept');

    expect(isOff('dashpay.request.accept')).toBe(true);
    expect(text('dashpay.request.message')).toContain('still settling');
    await press('dashpay.request.retryHeld');
    expect(accepts()).toHaveLength(1);
    await press('dashpay.request.retryHeld.confirm');

    expect(accepts()).toHaveLength(2);
    expect(text('dashpay.request.message')).toContain('still settling');
    expect(text('dashpay.request.retryAnswer')).toContain(
      'Another private request to this contact',
    );
    expect(isShown('dashpay.request.retryHeld')).toBe(true);
  });

  test('should offer no accept after a reply from its own button that may be paid for', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValue(
      rejection(18, 'maybeSent'),
    );
    await open('contacts');
    await type(
      'acceptContactRequestThroughKeyExchange-senderIdentityId-input',
      BOB,
    );
    await press('acceptContactRequestThroughKeyExchange-button');
    await openRequest();

    expect(isOff('dashpay.request.accept')).toBe(true);
    await press('dashpay.request.syncPrivate');
    expect(isOff('dashpay.request.accept')).toBe(true);
    expect(isShown('dashpay.request.retryHeld')).toBe(true);
    expect(accepts()).toHaveLength(1);
  });

  test('should show a reply that runs on the page opened again, with nothing to press', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockReturnValue(
      new Promise(() => {}),
    );
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    heldThroughKeyExchange();
    await press('back-button');
    await openRequest();

    expect(text('dashpay.request.running')).toContain(
      'Sending your private reply to',
    );
    expect(isOff('dashpay.request.accept')).toBe(true);
    expect(isShown('dashpay.request.retryHeld')).toBe(false);
    expect(isShown('dashpay.request.message')).toBe(false);
    await press('acceptPrivateContactRequest-button');
    await press('ignoreContactSender-button');
    expect(nativeCalls().acceptPrivateContactRequest).toBeUndefined();
    expect(nativeCalls().ignoreContactSender).toBeUndefined();
  });

  test('should leave a request that is answered the older way to its own button', async () => {
    requestWaits();
    nativeModule.contactRequestRoute.mockResolvedValue('classical');
    await openRequest();
    await press('dashpay.request.accept');

    expect(text('dashpay.request.message')).toContain('acceptContactRequest');
    expect(accepts()).toHaveLength(0);
  });
});

describe('a rotation', () => {
  beforeEach(() => freeWallet({ sentBefore: true }));

  test('should be offered only for a contact our request went to through a key exchange', async () => {
    nativeModule.sentThroughKeyExchange.mockResolvedValue(false);
    await openRotation();
    expect(isShown('dashpay.detail.rotate')).toBe(false);
    expect(isShown('dashpay.detail.rotate.lastSent')).toBe(false);
    expect(isShown('dashpay.detail.rotate.notOffered')).toBe(true);
  });

  test('should pay only after the warning, in the order read, route, send', async () => {
    await openRotation();
    await press('dashpay.detail.rotate');
    await press('dashpay.detail.rotate.cancel');
    expect(sends()).toHaveLength(0);
    expect(nativeCalls().syncKeyExchangeContactRequests).toBeUndefined();

    await press('dashpay.detail.rotate');
    await press('dashpay.detail.rotate.confirm');

    expect(nativeCalls().syncKeyExchangeContactRequests).toHaveLength(1);
    expect(nativeCalls().contactRequestRoute).toHaveLength(1);
    expect(sends()).toStrictEqual([
      [
        'm',
        'w',
        { account: 0, senderId: OURS, recipientId: BOB, intent: 'rotation' },
      ],
    ]);
    expect(text('dashpay.detail.rotate.sent')).toBe(
      'Sent. Once they read it, this contact pays you at the new address.',
    );
  });

  test('should say when the last address was sent, from the stored request itself', async () => {
    nativeModule.dashPayContactRequests.mockResolvedValue([
      storedRequest(BOB, false, { createdAtMillis: '1700000000000' }),
      storedRequest(BOB, true, { createdAtMillis: '1765000000000' }),
    ]);
    await openRotation();

    expect(text('dashpay.detail.rotate.lastSent')).toBe(
      `Last private address sent to this contact: ${new Date(
        1765000000000,
      ).toLocaleString()}.`,
    );
  });

  test('should say that one was already sent, pay nothing more by itself, and offer the sync', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('alreadySent');
    await openRotation();
    await press('dashpay.detail.rotate');
    await press('dashpay.detail.rotate.confirm');

    expect(sends()).toHaveLength(1);
    expect(text('dashpay.detail.rotate.alreadySent')).toBe(
      'This contact already has a newer private address from this identity. Nothing new was sent, and nothing was paid. Once requests are synced, asking again sends another one, which is paid for.',
    );
    await press('dashpay.detail.rotate.sync');
    expect(isShown('dashpay.detail.rotate.alreadySent')).toBe(false);
    expect(sends()).toHaveLength(1);
    expect(isOff('dashpay.detail.rotate')).toBe(false);
  });

  test('should never be repeated or retried after one that may be paid for', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(18, 'maybeSent'),
    );
    await openRotation();
    await press('dashpay.detail.rotate');
    await press('dashpay.detail.rotate.confirm');
    const stillOff = () => {
      expect(isOff('dashpay.detail.rotate')).toBe(true);
      expect(text('dashpay.detail.rotate.message')).toContain(
        'This may have gone through.',
      );
      expect(isShown('dashpay.detail.rotate.sync')).toBe(true);
    };
    stillOff();
    await press('dashpay.detail.rotate.sync');
    stillOff();
    await press('back-button');
    await openRotation();
    stillOff();

    // Add contact offers no question to the wallet for it, and the call's own button makes no call.
    await openAddContact();
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
    await open('contacts');
    await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
    await press('sendKeyExchangeContactRequest-intent-rotation');
    await press('sendKeyExchangeContactRequest-button');
    expect(text('sendKeyExchangeContactRequest-status')).toBe('error');
    expect(sends()).toHaveLength(1);
  });

  test('should stay off while the wallet holds the contact, with no question to the wallet', async () => {
    heldThroughKeyExchange();
    await openRotation();

    expect(isOff('dashpay.detail.rotate')).toBe(true);
    expect(text('dashpay.detail.rotate.message')).toContain('still settling');
    expect(isShown('dashpay.detail.rotate.sync')).toBe(true);
    expect(allByTestId('dashpay.addContact.retryHeld')).toHaveLength(0);
  });

  test('should run past its page, with one payment and its question closed on every page', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValue(payment.promise);
    await openRotation();
    await press('dashpay.detail.rotate');
    await press('dashpay.detail.rotate.confirm');
    await press('back-button');
    await open('dashpay-contact', { contactId: BOB });

    expect(text('dashpay.detail.rotate.running')).toContain(
      'Sending your private request to',
    );
    expect(isOff('dashpay.detail.rotate')).toBe(true);
    expect(isShown('dashpay.detail.rotate.confirm')).toBe(false);
    expect(isShown('dashpay.detail.rotate.sync')).toBe(false);

    await settle(() => payment.resolve('sent'));
    expect(isShown('dashpay.detail.rotate.sent')).toBe(true);
    expect(sends()).toHaveLength(1);
  });

  test('should say that nothing was sent where the wallet refused it', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(128, 'notSent'),
    );
    await openRotation();
    await press('dashpay.detail.rotate');
    await press('dashpay.detail.rotate.confirm');

    expect(text('dashpay.detail.rotate.message')).toMatch(
      /^Nothing was sent\. This identity has used up its private requests/,
    );
  });
});
