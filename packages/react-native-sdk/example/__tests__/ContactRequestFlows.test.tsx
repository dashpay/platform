/**
 * Requests through a key exchange, driven through the screens: the order of the
 * calls, what each ending says, and that a payment outlives its screen and is
 * never started twice.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { PaymentDelivery } from '@dashevo/react-native-sdk';
import { Keyboard, Platform, StyleSheet } from 'react-native';
import {
  allByTestId,
  appRoot,
  colourOf,
  open,
  output,
  press,
  renderApp,
  screen,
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
import { textContent } from '../jest/textContent';
import { frame, keyboard, layOut, resetLayout, ROW } from '../jest/layout';
import { light } from '../src/theme';
import {
  contactRequests,
  pairKey,
} from '../src/screens/dashpay/contactRequests';
import { NOT_AGREED_MESSAGE } from '../src/screens/dashpay/AcceptQuestion';
import { contactRequestReads } from '../src/screens/dashpay/contactRequestReads';

const OURS = '11'.repeat(32);
const BOB = '22'.repeat(32);
/** The first 12 characters of Bob's base58 id. */
const NAME = '3JF3sEqM796h…';
const KEY = pairKey({ walletId: 'w', identityId: OURS, contactId: BOB });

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
  disposition: 'complete',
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
/** Presses the button of an accept that is paid for, and agrees where it asks. */
const pressPaidAccept = async (call: string) => {
  await press(`${call}-button`);
  if (isShown(`${call}-question.accept`)) {
    await press(`${call}-question.accept`);
  }
};
const sends = () => nativeCalls().sendKeyExchangeContactRequest ?? [];
const accepts = () =>
  nativeCalls().acceptContactRequestThroughKeyExchange ?? [];

/** How our latest request to Bob went, and whether another one can follow it. */
let latestSent: 'none' | 'olderType' | 'keyExchange' = 'none';
const latestRequest = (
  sent: typeof latestSent,
  rotation = sent === 'keyExchange' ? 'possible' : 'nothingToFollow',
) => {
  latestSent = sent;
  nativeModule.latestContactRequests.mockResolvedValue({
    sent,
    received: 'none',
    rotation,
  });
};

/** What the wallet says while a request to Bob may still land, whether it holds him or not. */
const isUnsettled = () => latestRequest(latestSent, 'earlierUnsettled');

/** When the last shielded pass ended. */
let shieldedPassEnd = 1_700_000_000;

/** Both syncs run a pass, for every wallet. */
function passesRun() {
  nativeModule.dashPaySyncNow.mockResolvedValue({
    success: 1,
    errors: 0,
    syncUnixSeconds: '1766000000',
  });
  nativeModule.syncShieldedNow.mockImplementation(async () => {
    shieldedPassEnd += 1;
  });
  nativeModule.lastShieldedSyncUnixSeconds.mockImplementation(async () =>
    String(shieldedPassEnd),
  );
}

/** A wallet that reaches Bob through a key exchange and holds nothing. */
function freeWallet({ sentBefore = false } = {}) {
  nativeModule.syncKeyExchangeContactRequests.mockResolvedValue(COMPLETE);
  nativeModule.syncContactRequestsReporting.mockResolvedValue({
    failedIdentityIds: [],
    degradedIdentityIds: [],
    unpersistedIdentityIds: [],
    identitiesAttempted: 1,
    complete: true,
    reachedNone: false,
  });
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
  latestRequest(sentBefore ? 'keyExchange' : 'none');
  nativeModule.dashPayContactRequests.mockResolvedValue([]);
  passesRun();
  nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('sent');
}

/** The wallet holds Bob for a request through a key exchange, also for one whose payment never landed. */
function keepsHold() {
  nativeModule.privatePairHeld.mockResolvedValue(true);
  nativeModule.keyExchangeRequestPending.mockResolvedValue(true);
}

/** The same for one that may still land. */
function heldThroughKeyExchange() {
  isUnsettled();
  keepsHold();
}

/** A call that pays rejects with `error`, and a request to Bob may still land. */
const mayLand = (error: unknown) => async () => {
  isUnsettled();
  throw error;
};

function requestWaits() {
  nativeModule.contactLists.mockResolvedValue({
    incoming: [BOB],
    outgoing: [],
    established: [],
  });
}

beforeEach(async () => {
  resetNativeModule();
  resetLayout();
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

/** A contact code of Bob's, as the wallet and the names read it. */
const CODE = 'dash:?du=bob&dapk=secret';
function ownsCode(owner: string | null = BOB) {
  nativeModule.contactCodeUsername.mockResolvedValue('bob');
  nativeModule.resolveName.mockResolvedValue(owner);
  nativeModule.sendKeyExchangeContactRequestFromCode.mockResolvedValue({
    outcome: 'sent',
    hasContactCodeProof: true,
  });
}

async function readCode(code = CODE) {
  await open('dashpay-add-from-qr');
  await type('dashpay.qr.code', code);
  await press('dashpay.qr.read');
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
      'Your contact requests could not be read. Try again. no node answered',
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
    await pressPaidAccept('acceptContactRequestThroughKeyExchange');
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
    latestRequest('keyExchange');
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
      'shielded funds held by an earlier payment (130)',
      rejection(130, 'notSent'),
      'Nothing was sent. Your free shielded funds do not cover this payment. Others are held by an earlier payment that is not settled yet. Let the shielded sync settle it, then try again.',
    ],
    [
      'no shielded funds (120)',
      rejection(120, 'notSent'),
      'Nothing was sent. This wallet has no shielded funds to pay with. Shield some funds, then try again.',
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
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        mayLand(error),
      );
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
      // The wallet held it, so it may have paid for it.
      expect(contactRequests.current().ended[KEY].end.kind).toBe('sent');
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
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        throw rejection(18, 'maybeSent');
      },
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    expect(text('dashpay.addContact.pending')).toBe(
      'Your private request to this contact is still settling. It clears once the request is read back. Sync requests to check.',
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);

    // What is held may be a rotation where that cannot be read, and is one with one sent before.
    nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
    await press('dashpay.addContact.check');
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
    latestRequest('keyExchange', 'earlierUnsettled');
    await press('dashpay.addContact.check');
    await press('dashpay.addContact.submitted.done');
    expect(isShown('dashpay.addContact.pending')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
  });

  test('should offer nothing while what the wallet holds cannot be read', async () => {
    isUnsettled();
    nativeModule.privatePairHeld.mockRejectedValue(new Error('closed'));
    await openAddContact();

    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(text('dashpay.addContact.pending')).toContain(
      'Could not read whether a private request',
    );
  });
});

/**
 * After the call that pays was made, only the wallet's own class says that nothing was sent. The
 * module gives none for what it raises itself, which can be after the payment.
 */
describe('an error that does not say that nothing was sent', () => {
  const MAY_HAVE_GONE_THROUGH = /^This may have gone through\./;
  const errors: [string, () => unknown][] = [
    ['the module, no class', () => rejection(null, null, 'closed twice')],
    [
      'the secret store, no class',
      () => rejection(null, null, 'locked', { domain: 'keystore' }),
    ],
    [
      'an SDK, no code and no class',
      () => rejection(null, null, 'x', { domain: 'sdk' }),
    ],
    [
      'the wallet, no code and no class',
      () => rejection(null, null, 'x', { domain: 'wallet' }),
    ],
    ['a manager that shuts down (1, no class)', () => rejection(1, null)],
    ['an argument (2, no class)', () => rejection(2, null)],
    ['another request (71, no class)', () => rejection(71, null)],
    ['a public request (76, maybe sent)', () => rejection(76, 'maybeSent')],
    ['a held asset lock', () => rejection(6, 'lockHeld')],
    [
      'an outcome that could not be read (18)',
      () => rejection(18, 'maybeSent'),
    ],
  ];

  test.each(errors)(
    'should keep a first request that failed with %s as possibly paid',
    async (_what, error) => {
      nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(error());
      await openAddContact();
      await press('dashpay.addContact.send');
      expect(contactRequests.current().ended[KEY].end).toMatchObject({
        kind: 'failed',
        text: expect.stringMatching(MAY_HAVE_GONE_THROUGH),
      });
      expect(isShown('dashpay.addContact.submitted.done')).toBe(true);
      await press('dashpay.addContact.submitted.done');

      expect(isOff('dashpay.addContact.send')).toBe(true);
      expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
      expect(
        allByTestId('dashpay.addContact.error').length === 0
          ? ''
          : text('dashpay.addContact.error'),
      ).not.toMatch(/nothing (new )?was sent/i);
      expect(sends()).toHaveLength(1);
    },
  );

  test.each(errors)(
    'should keep a reply that failed with %s as possibly paid',
    async (_what, error) => {
      requestWaits();
      nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValue(
        error(),
      );
      await openRequest();
      await press('dashpay.request.accept');
      await press('dashpay.request.keyExchange.accept');

      expect(text('dashpay.request.message')).toMatch(MAY_HAVE_GONE_THROUGH);
      expect(isOff('dashpay.request.accept')).toBe(true);
      expect(isShown('dashpay.request.retryHeld')).toBe(true);
      expect(accepts()).toHaveLength(1);
    },
  );

  test.each(errors)(
    'should keep a rotation that failed with %s off, with no retry',
    async (_what, error) => {
      freeWallet({ sentBefore: true });
      nativeModule.sendKeyExchangeContactRequest.mockImplementation(
        async () => {
          isUnsettled();
          throw error();
        },
      );
      await openRotation();
      await press('dashpay.detail.rotate');
      await press('dashpay.detail.rotate.confirm');
      const isHeldBack = () => {
        expect(text('dashpay.detail.rotate.message')).toMatch(
          MAY_HAVE_GONE_THROUGH,
        );
        expect(isOff('dashpay.detail.rotate')).toBe(true);
        expect(
          [...shownTestIds()].filter(id => id.includes('retryHeld')),
        ).toHaveLength(0);
      };
      isHeldBack();
      await press('dashpay.detail.rotate.sync');
      isHeldBack();
      expect(sends()).toHaveLength(1);
    },
  );

  test('should say so in the line on the other screens too', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(76, 'maybeSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('back-button');

    expect(text('dashpay.privateRequest.notice')).toMatch(
      /^Your private request to .*: This may have gone through\./,
    );
  });

  // The module marks what it refuses before the payment, so a mistyped field holds no contact.
  test('should say that nothing was sent for a refusal of the module before the payment, and hold nothing', async () => {
    const refusal = rejection(null, 'notSent', 'args.account is required');
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(refusal);
    await open('contacts');
    await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
    await press('sendKeyExchangeContactRequest-intent-rotation');
    await press('sendKeyExchangeContactRequest-button');
    expect(contactRequests.current().unsettledRotations.size).toBe(0);
    await press('sendKeyExchangeContactRequest-button');
    expect(sends()).toHaveLength(2);

    nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValueOnce(
      refusal,
    );
    await type(
      'acceptContactRequestThroughKeyExchange-senderIdentityId-input',
      BOB,
    );
    await pressPaidAccept('acceptContactRequestThroughKeyExchange');
    expect(contactRequests.current().unsettled.size).toBe(0);

    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(refusal);
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(text('dashpay.addContact.error')).toBe(
      'Nothing was sent. args.account is required',
    );
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should still say that nothing was sent before the paying call was made', async () => {
    await openAddContact();
    nativeModule.contactRequestRoute.mockRejectedValue(
      rejection(null, null, 'unknown manager id'),
    );
    await press('dashpay.addContact.send');

    expect(sends()).toHaveLength(0);
    expect(contactRequests.current().ended[KEY].end.kind).toBe('notSent');
    expect(text('dashpay.addContact.error')).toContain('so nothing was sent');
  });
});

/**
 * An uncertain payment, then a confirmed question to the wallet that fails before anything was sent,
 * and a wallet that holds nothing for the contact afterwards.
 */
describe('an uncertain payment after a retry that sent nothing', () => {
  const EARLIER = 'An earlier one may have gone through. Do not send it again.';
  /** How the wallet came to hold nothing. The app cannot tell the two apart. */
  const ways: [string, () => void][] = [
    ['held it, and the retry dropped the hold', heldThroughKeyExchange],
    ['never said that it held it', isUnsettled],
    [
      'could not be read right after the payment',
      () => {
        isUnsettled();
        nativeModule.privatePairHeld.mockRejectedValue(new Error('closed'));
      },
    ],
  ];
  const holdsNothing = () => {
    nativeModule.privatePairHeld.mockResolvedValue(false);
    nativeModule.keyExchangeRequestPending.mockResolvedValue(false);
  };
  /** The retry stops before the call that pays: the requests cannot be read. */
  const failsBeforeTheCall = () => {
    nativeModule.contactRequestRoute.mockRejectedValue(
      rejection(6, 'maybeSent', 'no node answered'),
    );
  };
  const reads = () =>
    nativeModule.contactRequestRoute.mockResolvedValue('keyExchange');

  test.each(ways)(
    'should offer only the question again for a first request the wallet %s',
    async (_way, afterwards) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementation(
        async () => {
          afterwards();
          throw rejection(18, 'maybeSent');
        },
      );
      await openAddContact();
      await press('dashpay.addContact.send');
      await press('dashpay.addContact.submitted.done');
      if (!isShown('dashpay.addContact.retryHeld')) {
        // Nothing is offered until the holds are read.
        holdsNothing();
        await press('dashpay.addContact.syncPrivate');
      }
      const onlyTheQuestion = () => {
        expect(isOff('dashpay.addContact.send')).toBe(true);
        expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
        expect(text('dashpay.addContact.pending')).toMatch(
          /^This may have gone through\./,
        );
      };

      // Before the call, then refused by the wallet: however often it fails.
      const fails: [() => void, RegExp][] = [
        [failsBeforeTheCall, /so nothing new was sent/],
        [
          () => {
            reads();
            nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
              rejection(120, 'notSent'),
            );
          },
          /^Nothing new was sent\. This wallet has no shielded funds/,
        ],
      ];
      for (const [fail, answer] of fails) {
        fail();
        nativeModule.contactRequestRoute.mockImplementationOnce(async () => {
          holdsNothing();
          return (await nativeModule.contactRequestRoute()) as string;
        });
        await press('dashpay.addContact.retryHeld');
        await press('dashpay.addContact.retryHeld.confirm');
        // The answer of the retry stands under it.
        expect(text('dashpay.addContact.error')).toMatch(answer);
        onlyTheQuestion();
      }
      await press('dashpay.addContact.syncPrivate');
      onlyTheQuestion();
      await press('dashpay.addContact.check');
      onlyTheQuestion();
      await open('contacts');
      await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
      const calls = sends().length;
      await press('sendKeyExchangeContactRequest-button');
      expect(sends()).toHaveLength(calls);
      await press('back-button');

      // Until the wallet has the request.
      latestRequest('keyExchange');
      await press('dashpay.addContact.check');
      expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
      expect(isShown('dashpay.addContact.pending')).toBe(false);
    },
  );

  test.each(ways)(
    'should offer only the question again for an accept the wallet %s',
    async (_way, afterwards) => {
      requestWaits();
      nativeModule.acceptContactRequestThroughKeyExchange.mockImplementation(
        async () => {
          afterwards();
          throw rejection(18, 'maybeSent');
        },
      );
      await openRequest();
      await press('dashpay.request.accept');
      await press('dashpay.request.keyExchange.accept');
      if (!isShown('dashpay.request.retryHeld')) {
        holdsNothing();
        await press('dashpay.request.syncPrivate');
      }

      failsBeforeTheCall();
      holdsNothing();
      await press('dashpay.request.retryHeld');
      await press('dashpay.request.retryHeld.confirm');
      const onlyTheQuestion = () => {
        expect(isOff('dashpay.request.accept')).toBe(true);
        expect(isShown('dashpay.request.retryHeld')).toBe(true);
        expect(text('dashpay.request.message')).toMatch(
          /^This may have gone through\./,
        );
      };
      onlyTheQuestion();
      expect(text('dashpay.request.retryAnswer')).toContain(
        'nothing new was sent',
      );
      expect(accepts()).toHaveLength(1);
      await press('dashpay.request.syncPrivate');
      onlyTheQuestion();
      await press('back-button');
      await openRequest();
      onlyTheQuestion();

      // Until one ends as sent.
      reads();
      nativeModule.acceptContactRequestThroughKeyExchange
        .mockReset()
        .mockResolvedValue(undefined);
      await press('dashpay.request.retryHeld');
      await press('dashpay.request.retryHeld.confirm');
      expect(isShown('dashpay.request.sent')).toBe(true);
      expect(isShown('dashpay.request.retryHeld')).toBe(false);
    },
  );

  test('should not take a hold that is gone for an answer', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementation(async () => {
      heldThroughKeyExchange();
      throw rejection(71, 'maybeSent');
    });
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    expect(text('dashpay.addContact.pending')).toContain('still settling');

    holdsNothing();
    await press('dashpay.addContact.syncPrivate');

    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
    expect(text('dashpay.addContact.pending')).toMatch(
      /^Your request is paid for/,
    );
    expect(sends()).toHaveLength(1);
  });

  test('should drop what an uncertain retry said once the wallet has the request', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(18, 'maybeSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
    await press('dashpay.addContact.submitted.done');
    expect(text('dashpay.addContact.pending')).toMatch(
      /^This may have gone through\./,
    );

    latestRequest('keyExchange');
    await press('dashpay.addContact.syncPrivate');

    ['pending', 'error', 'syncPrivate', 'retryHeld'].forEach(part =>
      expect(isShown(`dashpay.addContact.${part}`)).toBe(false),
    );
  });

  test('should add to the line elsewhere that an earlier one may have gone through', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(18, 'maybeSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(120, 'notSent'),
    );
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
    await press('back-button');

    const line = text('dashpay.privateRequest.notice');
    expect(line).toContain('was not sent. This wallet has no shielded funds');
    expect(line.endsWith(`\n${EARLIER}`)).toBe(true);
  });

  test('should add nothing to a line that says so itself, nor where there was none', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(120, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('back-button');
    expect(text('dashpay.privateRequest.notice')).not.toContain(EARLIER);

    await openAddContact();
    nativeModule.sendKeyExchangeContactRequest
      .mockRejectedValueOnce(rejection(18, 'maybeSent'))
      .mockRejectedValueOnce(rejection(71, 'notSent'));
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
    await press('back-button');
    expect(text('dashpay.privateRequest.notice')).toContain(
      'Another private request to this contact',
    );
    expect(text('dashpay.privateRequest.notice')).not.toContain(EARLIER);
  });
});

describe('the lines on the home of the tab', () => {
  test('should stand above its list, each with whose request it is', async () => {
    const OTHER = '44'.repeat(32);
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('back-button');
    await type('session-identityId-input', OTHER);
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(120, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('back-button');

    const home = allByTestId('home-dashpay')[0];
    const ids = home
      .findAll(node => typeof node.props.testID === 'string')
      .map(node => node.props.testID as string);
    expect(ids.indexOf('dashpay.privateRequest.notice')).toBeGreaterThan(-1);
    expect(ids.indexOf('dashpay.privateRequest.notice')).toBeLessThan(
      ids.findIndex(id => id.startsWith('open-')),
    );
    const whose = allByTestId('dashpay.privateRequest.from', home)
      .filter(node => typeof node.type === 'string')
      .map(textContent);
    expect(whose).toStrictEqual([
      'From your identity 29d2S7vB453r…',
      'From your identity 5bV6jUfhDHCQ…',
    ]);

    // A screen of one identity says it for that one.
    await open('dashpay-contact-list');
    expect(
      allByTestId(
        'dashpay.privateRequest.from',
        screen('dashpay-contact-list'),
      ),
    ).toHaveLength(0);
  });
});

describe('a read that failed', () => {
  const UNREAD =
    'Your contact requests could not be read. Try again. no node answered';
  const NOTHING_NEW =
    'Your contact requests could not be read, so nothing new was sent. Try again. no node answered';
  const offline = () => {
    const gone = rejection(6, 'maybeSent', 'no node answered');
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValue(gone);
    nativeModule.syncPrivateContactRequests.mockRejectedValue(gone);
    nativeModule.contactRequestRoute.mockRejectedValue(
      rejection(74, 'notSent'),
    );
  };
  /** The network is back; what the wallet holds stays as it is. */
  const online = () => {
    nativeModule.syncKeyExchangeContactRequests.mockResolvedValue(COMPLETE);
    nativeModule.syncPrivateContactRequests.mockResolvedValue({
      complete: true,
      unpersistedIdentityCount: 0,
    });
    nativeModule.contactRequestRoute.mockResolvedValue('keyExchange');
  };
  const landed = () => {
    nativeModule.privatePairHeld.mockResolvedValue(false);
    nativeModule.keyExchangeRequestPending.mockResolvedValue(false);
    latestRequest('keyExchange');
  };
  /** The broadcast reaches Platform, its answer is lost, and the network is gone. */
  const answerLost = async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        offline();
        throw rejection(18, 'maybeSent');
      },
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
  };
  const askAgain = async () => {
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
  };
  /** The testIDs of Add contact that are there, in their order. */
  const order = (...parts: string[]) => {
    const ids = screen('dashpay-add-contact')
      .findAll(node => typeof node.props.testID === 'string')
      .map(node => node.props.testID as string);
    return [...new Set(ids)]
      .map(testID => testID.replace('dashpay.addContact.', ''))
      .filter(part => parts.includes(part));
  };

  test('should leave nothing of it on the page once the request it was about arrived (F1)', async () => {
    await answerLost();
    await askAgain();
    expect(sends()).toHaveLength(1);
    expect(text('dashpay.addContact.pending')).toContain('still settling');
    expect(text('dashpay.addContact.error')).toBe(NOTHING_NEW);
    expect(isShown('dashpay.addContact.route.error')).toBe(false);

    online();
    landed();
    await press('dashpay.addContact.syncPrivate');
    const said = () => textContent(screen('dashpay-add-contact'));
    expect(said()).toContain(`Your private request to ${NAME} was sent.`);
    expect(said()).not.toContain('could not be read');

    await press('dashpay.addContact.submitted.done');
    expect(said()).not.toContain('could not be read');
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should keep Ask the wallet again on offer however often it fails, and where the route was never read (F2)', async () => {
    await answerLost();
    for (let times = 0; times < 3; times += 1) {
      await askAgain();
      expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
      expect(isOff('dashpay.addContact.send')).toBe(true);
    }
    await press('dashpay.addContact.check');
    expect(text('dashpay.addContact.route.error')).toBe(UNREAD);
    expect(isShown('dashpay.addContact.route.retry')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);

    // Opened again, with nothing checked.
    await press('back-button');
    await open('dashpay-add-contact');
    await type('dashpay.addContact.idInput', BOB);
    expect(isShown('dashpay.addContact.pending')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
    await askAgain();
    expect(text('dashpay.addContact.error')).toBe(NOTHING_NEW);
    expect(sends()).toHaveLength(1);
  });

  test('should offer no question to the wallet where the route is known to be another one', async () => {
    await answerLost();
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
    online();
    nativeModule.contactRequestRoute.mockResolvedValue(
      'keyExchangeKeysMissing',
    );
    await press('dashpay.addContact.check');
    expect(isShown('dashpay.addContact.pending')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
  });

  test('should say that a held request was sent where asking again itself finds it', async () => {
    await answerLost();
    online();
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        landed();
        return 'alreadySent';
      },
    );
    await askAgain();
    const said = textContent(screen('dashpay-add-contact'));
    expect(said).toContain(`SentYour private request to ${NAME} was sent.`);
    expect(said).not.toContain('nothing was paid');
  });

  test('should say Already sent where the send only found one from before (F3)', async () => {
    await openAddContact();
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        landed();
        throw rejection(71, 'notSent');
      },
    );
    await press('dashpay.addContact.send');

    expect(textContent(screen('dashpay-add-contact'))).toContain(
      'Already sentThis contact already has your request. Nothing new was sent, and nothing was paid.',
    );
  });

  test('should say the hold first, then why it could not be read, and have the hold in view as it comes', async () => {
    await answerLost();
    await press('back-button');
    await open('dashpay-add-contact');
    const page = await layOut('dashpay-add-contact', 4);
    await type('dashpay.addContact.idInput', BOB);
    await press('dashpay.addContact.check');
    expect(
      order('pending', 'route.error', 'route.retry', 'send', 'error'),
    ).toStrictEqual(['pending', 'route.error', 'route.retry', 'send']);
    expect(await page.sees('dashpay.addContact.pending')).toBe(true);

    await askAgain();
    expect(order('pending', 'route.error', 'send', 'error')).toStrictEqual([
      'pending',
      'send',
      'error',
    ]);

    // The form opened again: the hold is known before anything is read.
    await press('back-button');
    await open('dashpay-add-contact');
    const again = await layOut('dashpay-add-contact', 4);
    await again.scroll(600);
    await type('dashpay.addContact.idInput', BOB);
    expect(await again.sees('dashpay.addContact.pending')).toBe(true);
  });

  test('should say that nothing was sent only to a tap that asked to send', async () => {
    offline();
    await openAddContact();
    expect(text('dashpay.addContact.route.error')).toBe(UNREAD);

    online();
    await press('dashpay.addContact.route.retry');
    expect(isShown('dashpay.addContact.route.error')).toBe(false);
    offline();
    await press('dashpay.addContact.send');
    expect(text('dashpay.addContact.error')).toBe(
      'Your contact requests could not be read, so nothing was sent. Try again. no node answered',
    );
    expect(isShown('dashpay.addContact.route.error')).toBe(false);
    expect(sends()).toHaveLength(0);
  });

  test.each([
    [
      'the secure storage is locked',
      { wrappingKeyUnavailable: true },
      "Your contact requests could not be opened because this device's secure storage was locked. Unlock the device, then try again.",
    ],
    [
      'the requests could not be saved',
      { unpersistedIdentityCount: 1 },
      'Your contact requests were read but could not be saved. Try again.',
    ],
    [
      'another read would stop there again',
      {},
      'Some of your contact requests cannot be read right now. Try again later.',
    ],
    [
      'the wallet still reads',
      { disposition: 'readAgain' },
      'Still reading private contact requests. Try again in a moment.',
    ],
  ])(
    'should not speak of a send where only the read was asked for and %s',
    async (_why, left, words) => {
      nativeModule.syncKeyExchangeContactRequests.mockResolvedValue({
        ...COMPLETE,
        disposition: 'blocked',
        ...left,
      });
      nativeModule.contactRequestRoute.mockRejectedValue(
        rejection(74, 'notSent'),
      );
      await openAddContact();
      expect(text('dashpay.addContact.route.error')).toBe(words);
    },
  );

  test.each([
    [
      'blocked',
      'Some of your contact requests cannot be read right now, so nothing was sent. Try again later.',
    ],
    [
      'readAgain',
      'Still reading private contact requests. Nothing was sent; try again in a moment.',
    ],
  ])(
    'should say that nothing was sent where the read before the send was %s',
    async (disposition, words) => {
      await openAddContact();
      nativeModule.syncKeyExchangeContactRequests.mockResolvedValue({
        ...COMPLETE,
        disposition,
      });
      nativeModule.contactRequestRoute.mockRejectedValue(
        rejection(74, 'notSent'),
      );
      await press('dashpay.addContact.send');
      expect(text('dashpay.addContact.error')).toBe(words);
      expect(sends()).toHaveLength(0);
    },
  );

  test('should say that nothing new was sent wherever a hold is known', async () => {
    nativeModule.sendKeyExchangeContactRequest
      .mockImplementationOnce(async () => {
        heldThroughKeyExchange();
        throw rejection(18, 'maybeSent');
      })
      .mockRejectedValue(rejection(120, 'notSent'));
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    await askAgain();
    expect(text('dashpay.addContact.error')).toMatch(
      /^Nothing new was sent\. This wallet has no shielded funds/,
    );
    await press('back-button');
    offline();
    await open('dashpay-add-contact');
    await type('dashpay.addContact.idInput', BOB);
    await askAgain();
    await press('back-button');
    expect(text('dashpay.privateRequest.notice')).toContain(
      'was not sent. Your contact requests could not be read, so nothing new was sent.',
    );
  });

  test.each<[string, () => Promise<void>]>([
    [
      'a refresh of the list',
      async () => {
        nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
        await open('dashpay-contact-list');
        await press('contactRequests-refresh-button');
        await open('dashpay-add-contact');
      },
    ],
    [
      'its own button',
      async () => {
        await open('contacts');
        await press('syncKeyExchangeContactRequests-button');
        await open('dashpay-add-contact');
      },
    ],
    [
      'the request page',
      async () => {
        await openRequest();
        await press('dashpay.request.accept');
        await open('dashpay-add-contact');
      },
    ],
  ])('should be over once the requests were read by %s', async (_by, read) => {
    offline();
    await openAddContact();
    expect(isShown('dashpay.addContact.route.error')).toBe(true);
    online();
    await read();
    expect(allByTestId('dashpay.addContact.route.error')).toHaveLength(0);
    await press('dashpay.addContact.check');
    offline();
    await press('dashpay.addContact.send');
    expect(isShown('dashpay.addContact.error')).toBe(true);
    online();
    await read();
    expect(allByTestId('dashpay.addContact.error')).toHaveLength(0);
  });

  test('should stay while the requests cannot be read to the end', async () => {
    offline();
    await openAddContact();
    nativeModule.syncKeyExchangeContactRequests.mockResolvedValue({
      ...COMPLETE,
      disposition: 'blocked',
    });
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    await open('contacts');
    await press('syncKeyExchangeContactRequests-button');
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    await open('dashpay-add-contact');
    expect(isShown('dashpay.addContact.route.error')).toBe(true);
  });

  test('should still say elsewhere that the request was not sent, without the read that failed', async () => {
    await openAddContact();
    offline();
    await press('dashpay.addContact.send');
    await press('back-button');
    online();
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    expect(text('dashpay.privateRequest.notice')).toBe(
      `Your private request to ${NAME} was not sent.`,
    );
  });

  test("should be over on the request's page too, and for a rotation", async () => {
    requestWaits();
    offline();
    await openRequest();
    await press('dashpay.request.accept');
    expect(text('dashpay.request.message')).toContain(
      'could not be read, so nothing was sent',
    );
    online();
    await open('contacts');
    await press('syncKeyExchangeContactRequests-button');
    await openRequest();
    expect(isShown('dashpay.request.message')).toBe(false);

    latestRequest('keyExchange');
    await openRotation();
    offline();
    await rotate();
    expect(text('dashpay.detail.rotate.message')).toContain(
      'could not be read, so nothing was sent',
    );
    online();
    await open('contacts');
    await press('syncKeyExchangeContactRequests-button');
    await open('dashpay-contact', { contactId: BOB });
    expect(isShown('dashpay.detail.rotate.message')).toBe(false);
  });

  test("should say on the request's page that a reply may be paid for, not that it could not be looked up", async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValueOnce(
      rejection(18, 'maybeSent'),
    );
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    nativeModule.privatePairHeld.mockRejectedValue(new Error('closed'));
    offline();
    await press('dashpay.request.retryHeld');
    await press('dashpay.request.retryHeld.confirm');

    expect(text('dashpay.request.message')).toMatch(
      /^This may have gone through\./,
    );
    expect(text('dashpay.request.retryAnswer')).toBe(NOTHING_NEW);
  });
});

/** Every text that a request may be on its way. */
const IN_FLIGHT =
  /may have gone through|may already be paid for|is paid for, but|still settling|is pending|being checked/;

/** What the page says, and whether what sends from it is on. */
function pageOf(key: string, texts: string[], control: string) {
  const shown = screen(key);
  const said = texts
    .flatMap(testID => allByTestId(testID, shown))
    .map(textContent);
  // The notice that ends a send has no testID of its own: the section around its button.
  let [notice] = allByTestId('dashpay.addContact.submitted.done', shown);
  while (notice !== undefined && textContent(notice) === 'Done') {
    notice = notice.parent as typeof notice;
  }
  if (notice !== undefined) {
    said.push(textContent(notice));
  }
  const [button] = allByTestId(control, shown);
  return {
    said: said.join('\n'),
    sends:
      button !== undefined &&
      !allByTestId(control, shown).some(
        node => node.props.accessibilityState?.disabled === true,
      ),
  };
}

/** On each of the three pages: never the text beside what sends, nor what sends while one may be paid for. */
async function neverTogether() {
  const pages = [];
  await open('dashpay-add-contact');
  pages.push(
    pageOf(
      'dashpay-add-contact',
      ['pending', 'error', 'route.error'].map(
        part => `dashpay.addContact.${part}`,
      ),
      'dashpay.addContact.send',
    ),
  );
  await openRequest();
  pages.push(
    pageOf(
      'dashpay-request',
      ['message', 'retryAnswer', 'syncNotice'].map(
        part => `dashpay.request.${part}`,
      ),
      'dashpay.request.accept',
    ),
  );
  await open('dashpay-contact', { contactId: BOB });
  pages.push(
    pageOf(
      'dashpay-contact',
      ['dashpay.detail.rotate.message'],
      'dashpay.detail.rotate',
    ),
  );
  await open('dashpay-add-contact');
  pages.forEach(({ said, sends: canSend }) =>
    expect({ said, together: IN_FLIGHT.test(said) && canSend }).toStrictEqual({
      said,
      together: false,
    }),
  );
  if (contactRequests.current().unsettled.has(KEY)) {
    pages.slice(0, 2).forEach(({ said, sends: canSend }) => {
      expect(said).toMatch(IN_FLIGHT);
      expect(canSend).toBe(false);
    });
  }
}

describe('what says that a request may be in flight, and what sends', () => {
  const PENDING = 'Another private request to this contact';
  const landed = () => {
    nativeModule.privatePairHeld.mockResolvedValue(false);
    nativeModule.keyExchangeRequestPending.mockResolvedValue(false);
    latestRequest('keyExchange');
  };
  const isFree = () => {
    nativeModule.privatePairHeld.mockResolvedValue(false);
    nativeModule.keyExchangeRequestPending.mockResolvedValue(false);
  };
  /** One of the two stores stays unread, so the sync leaves a notice. */
  const syncsInPart = () =>
    nativeModule.syncPrivateContactRequests.mockResolvedValue({
      complete: false,
      unpersistedIdentityCount: 0,
    });

  /** The ways a page learns what the wallet holds now. */
  const reads: [string, () => Promise<void>][] = [
    ['a sync', () => press('dashpay.addContact.syncPrivate')],
    [
      'a sync that read a part',
      () => {
        syncsInPart();
        return press('dashpay.addContact.syncPrivate');
      },
    ],
    [
      'a refresh of the list',
      async () => {
        nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
        await open('dashpay-contact-list');
        await press('contactRequests-refresh-button');
        await open('dashpay-add-contact');
      },
    ],
    [
      "Check on the contact's page",
      async () => {
        await openRotation();
        await open('dashpay-add-contact');
      },
    ],
    ['Check', () => press('dashpay.addContact.check')],
  ];
  const ends: [string, () => Error][] = [
    ['may be paid for', () => rejection(18, 'maybeSent')],
    ['is paid for', () => rejection(71, 'maybeSent')],
    ['was refused as pending', () => rejection(71, 'notSent')],
    ['was refused', () => rejection(120, 'notSent')],
  ];

  test.each(
    ends.slice(0, 2).flatMap(([first, firstEnd]) =>
      ends.flatMap(([retry, retryEnd]) =>
        reads.map(([read, readAgain]) => ({
          first,
          firstEnd,
          retry,
          retryEnd,
          read,
          readAgain,
        })),
      ),
    ),
  )(
    'should never stand together: one that $first, asked again: it $retry, then landed, seen by $read',
    async ({ firstEnd, retryEnd, readAgain }) => {
      nativeModule.sendKeyExchangeContactRequest
        .mockImplementationOnce(async () => {
          heldThroughKeyExchange();
          throw firstEnd();
        })
        .mockImplementationOnce(async () => {
          isFree();
          throw retryEnd();
        });
      const done = 'dashpay.addContact.submitted.done';
      await openAddContact();
      await press('dashpay.addContact.send');
      await neverTogether();
      if (isShown(done)) {
        await press(done);
      }
      await press('dashpay.addContact.retryHeld');
      await press('dashpay.addContact.retryHeld.confirm');
      expect(sends()).toHaveLength(2);
      await neverTogether();
      if (isShown(done)) {
        await press(done);
      }

      landed();
      await readAgain();
      await neverTogether();
      // What is true now, instead of what may be. The wallet held it, so it may have paid.
      expect(
        pageOf('dashpay-add-contact', [], 'dashpay.addContact.send').said,
      ).toContain(`Your private request to ${NAME} was sent.`);
      await press(done);
      await neverTogether();
      expect(isOff('dashpay.addContact.send')).toBe(false);
    },
  );

  test.each(reads)(
    'should never stand together: one that was refused as pending, then landed, seen by %s',
    async (_read, readAgain) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        async () => {
          heldThroughKeyExchange();
          throw rejection(71, 'notSent');
        },
      );
      await openAddContact();
      await press('dashpay.addContact.send');
      await neverTogether();
      // That tap sent nothing, so there is nothing to ask about again.
      expect(isShown('dashpay.addContact.retryHeld')).toBe(false);

      landed();
      await readAgain();
      await neverTogether();
      // Check starts anew, and has nothing left to say of it.
      if (isShown('dashpay.addContact.submitted.done')) {
        await press('dashpay.addContact.submitted.done');
      }
      await neverTogether();
      expect(isOff('dashpay.addContact.send')).toBe(false);
      expect(sends()).toHaveLength(1);
    },
  );

  test('should say that the request was sent where it landed while the wallet was asked again', async () => {
    nativeModule.sendKeyExchangeContactRequest
      .mockImplementationOnce(async () => {
        heldThroughKeyExchange();
        throw rejection(18, 'maybeSent');
      })
      .mockImplementationOnce(async () => {
        landed();
        throw rejection(71, 'notSent');
      });
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');

    await neverTogether();
    expect(isShown('dashpay.addContact.error')).toBe(false);
    expect(isShown('dashpay.addContact.submitted.done')).toBe(true);
    await press('dashpay.addContact.submitted.done');
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test("should say the same of a reply, on the request's page", async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange
      .mockImplementationOnce(async () => {
        heldThroughKeyExchange();
        throw rejection(18, 'maybeSent');
      })
      .mockImplementationOnce(async () => {
        landed();
        throw rejection(71, 'notSent');
      });
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    await press('dashpay.request.retryHeld');
    await press('dashpay.request.retryHeld.confirm');

    expect(text('dashpay.request.sent')).toContain('private reply');
    expect(isShown('dashpay.request.message')).toBe(false);
    expect(isShown('dashpay.request.retryAnswer')).toBe(false);
  });

  test('should offer no Send beside a refusal as pending the wallet shows no hold for, until the requests were read', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      mayLand(rejection(71, 'notSent')),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(text('dashpay.addContact.error')).toBe(
      'Another private request to this contact is still being sent, or may already be paid for, so nothing new was sent. Sync requests before you try again.',
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await neverTogether();

    // A sync that could not read them says nothing about it.
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValueOnce(
      rejection(6, 'notSent', 'no node answered'),
    );
    await press('dashpay.addContact.syncPrivate');
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.syncPrivate');
    expect(isShown('dashpay.addContact.error')).toBe(false);
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should say that the request was sent where the one a refusal was about landed', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        throw rejection(71, 'notSent');
      },
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    landed();
    syncsInPart();
    await press('dashpay.addContact.syncPrivate');

    await neverTogether();
    expect(isShown('dashpay.addContact.submitted.done')).toBe(true);
  });

  test('should drop a refusal as pending with the hold it was about, and offer Send again', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        throw rejection(71, 'notSent');
      },
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(text('dashpay.addContact.pending')).toContain('still settling');
    expect(isOff('dashpay.addContact.send')).toBe(true);

    // It never landed. A sync that read a part still sees that the hold is gone.
    isFree();
    syncsInPart();
    await press('dashpay.addContact.syncPrivate');
    await neverTogether();
    expect(isShown('dashpay.addContact.pending')).toBe(false);
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should offer no rotation beside a refusal as pending, until the wallet calls one possible', async () => {
    freeWallet({ sentBefore: true });
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        isUnsettled();
        throw rejection(71, 'notSent');
      },
    );
    await openRotation();
    await rotate();
    const refused = () => {
      expect(text('dashpay.detail.rotate.message')).toContain(PENDING);
      expect(isOff('dashpay.detail.rotate')).toBe(true);
    };
    refused();
    await press('dashpay.detail.rotate.check');
    refused();

    latestRequest('keyExchange');
    await press('dashpay.detail.rotate.sync');
    expect(isShown('dashpay.detail.rotate.message')).toBe(false);
    expect(isOff('dashpay.detail.rotate')).toBe(false);
    expect(sends()).toHaveLength(1);
  });

  test('should end what a refused rotation said once the wallet ended its hold', async () => {
    freeWallet({ sentBefore: true });
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        isUnsettled();
        throw rejection(124, 'notSent');
      },
    );
    await openRotation();
    await rotate();
    expect(text('dashpay.detail.rotate.message')).toContain('still settling');
    expect(isOff('dashpay.detail.rotate')).toBe(true);

    isFree();
    latestRequest('keyExchange');
    await press('dashpay.detail.rotate.check');
    expect(isShown('dashpay.detail.rotate.message')).toBe(false);
    expect(isOff('dashpay.detail.rotate')).toBe(false);
  });

  test('should end it too where the hold was seen only later', async () => {
    freeWallet({ sentBefore: true });
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        nativeModule.privatePairHeld.mockRejectedValueOnce(new Error('closed'));
        isUnsettled();
        throw rejection(71, 'notSent');
      },
    );
    await openRotation();
    await rotate();
    expect(isOff('dashpay.detail.rotate')).toBe(true);
    heldThroughKeyExchange();
    await press('dashpay.detail.rotate.check');
    expect(text('dashpay.detail.rotate.message')).toContain('still settling');

    isFree();
    latestRequest('keyExchange');
    await press('dashpay.detail.rotate.check');
    expect(isShown('dashpay.detail.rotate.message')).toBe(false);
    expect(isOff('dashpay.detail.rotate')).toBe(false);
  });

  test("should offer no Accept after the accept's own button was refused as pending, until the wallet was read", async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValueOnce(
      rejection(71, 'notSent'),
    );
    await open('contacts');
    await type(
      'acceptContactRequestThroughKeyExchange-senderIdentityId-input',
      BOB,
    );
    await pressPaidAccept('acceptContactRequestThroughKeyExchange');
    await openRequest();
    expect(text('dashpay.request.message')).toMatch(IN_FLIGHT);
    expect(isOff('dashpay.request.accept')).toBe(true);

    await press('dashpay.request.syncPrivate');
    expect(isShown('dashpay.request.message')).toBe(false);
    expect(isOff('dashpay.request.accept')).toBe(false);
  });
});

describe('what a sync leaves', () => {
  test('should not offer Send again where a read of the holds ends after a later one that found the contact held', async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    const older = deferred<boolean>();
    isUnsettled();
    await openAddContact();
    nativeModule.publicContactRequestUnconfirmed.mockReturnValueOnce(
      older.promise,
    );
    await press('dashpay.addContact.check');

    // An older request goes out meanwhile, which the wallet holds the contact for.
    nativeModule.privatePairHeld.mockResolvedValue(true);
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    await settle(() => older.resolve(false));

    await open('dashpay-add-contact');
    expect(text('dashpay.addContact.pending')).toContain('is pending');
    expect(isOff('dashpay.addContact.send')).toBe(true);
  });

  test('should keep how a request ended that ran while another one was synced', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(71, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    const read = deferred<unknown>();
    nativeModule.syncPrivateContactRequests.mockReturnValueOnce(read.promise);
    await press('dashpay.addContact.syncPrivate');

    // Another one can be sent once the wallet was asked elsewhere.
    await openRotation();
    expect(contactRequests.current().ended[KEY]).toBeUndefined();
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
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      mayLand(rejection(71, 'notSent')),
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

/**
 * What settles a request depends on its kind, and one sync can need another one before or after it.
 * One tap has to be enough, or a contact stays held with a button that never frees it.
 */
describe('the sync beside what is not settled', () => {
  const STEPS = [
    'dashPaySyncNow',
    'syncPrivateContactRequests',
    'syncShieldedNow',
    'syncKeyExchangeContactRequests',
    'privateContactReadiness',
    'latestContactRequests',
  ];
  /** The calls of `STEPS` in the order they are made, from now on. */
  function recorded(): string[] {
    const made: string[] = [];
    STEPS.forEach(step => {
      const answer = nativeModule[step].getMockImplementation();
      nativeModule[step].mockImplementation(async (...args: unknown[]) => {
        made.push(step);
        return answer?.(...args);
      });
    });
    return made;
  }
  const isOver = () => latestRequest('keyExchange');
  /** The wallet frees Bob once `steps` were made in this order. Other calls may stand between them. */
  function settledBy(...steps: string[]) {
    let next = 0;
    steps.forEach((step, at) => {
      const answer = nativeModule[step].getMockImplementation();
      nativeModule[step].mockImplementation(async (...args: unknown[]) => {
        if (next === at) {
          next += 1;
          if (next === steps.length) {
            isOver();
          }
        }
        return answer?.(...args);
      });
    });
  }
  const pages: [string, string, () => Promise<void>][] = [
    ['Add contact', 'dashpay.addContact.syncPrivate', openAddContact],
    ['the page of the request', 'dashpay.request.syncPrivate', openRequest],
    ["the contact's page", 'dashpay.detail.rotate.sync', openRotation],
  ];
  const heldForRotation = () => {
    latestRequest('keyExchange', 'earlierUnsettled');
    heldThroughKeyExchange();
  };

  test.each(pages)(
    'should run every one that can settle a request, on %s, and ask the wallet after the last',
    async (_page, button, openPage) => {
      heldForRotation();
      await openAddContact();
      await openPage();
      const made = recorded();
      await press(button);
      expect(made).toStrictEqual(STEPS);
    },
  );

  test.each<[string, () => void, string[]]>([
    [
      'one through a key exchange whose payment never lands',
      keepsHold,
      ['syncShieldedNow', 'syncKeyExchangeContactRequests'],
    ],
    [
      'an older private one that landed',
      () => nativeModule.privatePairHeld.mockResolvedValue(true),
      ['syncPrivateContactRequests', 'syncShieldedNow'],
    ],
    [
      'an older private one whose payment never lands',
      () => nativeModule.privatePairHeld.mockResolvedValue(true),
      ['syncShieldedNow', 'privateContactReadiness'],
    ],
    [
      'a public one',
      () =>
        nativeModule.publicContactRequestUnconfirmed.mockResolvedValue(true),
      ['dashPaySyncNow'],
    ],
  ])(
    'should free the contact with one tap where it waits for %s',
    async (_what, hold, steps) => {
      latestRequest('keyExchange', 'earlierUnsettled');
      hold();
      await openRotation();
      expect(isOff('dashpay.detail.rotate')).toBe(true);

      settledBy(...steps);
      await press('dashpay.detail.rotate.sync');
      expect(isOff('dashpay.detail.rotate')).toBe(false);
      expect(isShown('dashpay.detail.rotate.message')).toBe(false);
    },
  );

  test('should go on where one of them fails, and leave the hold to the wallet', async () => {
    heldForRotation();
    await openRotation();
    const gone = rejection(6, 'notSent', 'no node answered');
    nativeModule.dashPaySyncNow.mockRejectedValue(gone);
    nativeModule.syncShieldedNow.mockRejectedValue(gone);
    nativeModule.isShieldedSyncing.mockRejectedValue(gone);
    await press('dashpay.detail.rotate.sync');

    expect(nativeCalls().syncKeyExchangeContactRequests).toHaveLength(1);
    expect(isOff('dashpay.detail.rotate')).toBe(true);
    expect(text('dashpay.detail.rotate.message')).toContain('still settling');
    expect(isOff('dashpay.detail.rotate.sync')).toBe(false);
  });

  describe('while a pass of the recurring sync runs', () => {
    beforeEach(() => {
      jest.useFakeTimers();
    });
    afterEach(() => {
      jest.useRealTimers();
    });
    const after = (ms: number) =>
      settle(() => jest.advanceTimersByTimeAsync(ms));

    // The call then starts none and returns at once.
    test.each([
      ['isDashPaySyncing', 'dashPaySyncNow'],
      ['isShieldedSyncing', 'syncShieldedNow'],
    ])(
      'should wait for it (%s), then run its own before what follows',
      async (isSyncing, syncNow) => {
        heldForRotation();
        await openRotation();
        nativeModule[isSyncing].mockResolvedValue(true);
        const made = recorded();
        await press('dashpay.detail.rotate.sync');
        await after(5_000);
        expect(made).toStrictEqual(STEPS.slice(0, STEPS.indexOf(syncNow)));
        expect(isOff('dashpay.detail.rotate.sync')).toBe(true);

        nativeModule[isSyncing].mockResolvedValue(false);
        await after(1_000);
        expect(made).toStrictEqual(STEPS);
      },
    );

    test('should wait for one that began before its own could', async () => {
      heldForRotation();
      await openRotation();
      const made = recorded();
      nativeModule.syncShieldedNow.mockImplementationOnce(async () => {
        nativeModule.isShieldedSyncing.mockResolvedValue(true);
      });
      await press('dashpay.detail.rotate.sync');
      await after(5_000);
      expect(made).not.toContain('syncKeyExchangeContactRequests');

      nativeModule.isShieldedSyncing.mockResolvedValue(false);
      await after(1_000);
      expect(made).toContain('syncKeyExchangeContactRequests');
      expect(made[made.length - 1]).toBe('latestContactRequests');
    });

    test('should not wait for ever, and then say only what the wallet says', async () => {
      heldForRotation();
      await openRotation();
      nativeModule.isShieldedSyncing.mockResolvedValue(true);
      await press('dashpay.detail.rotate.sync');
      await after(120_000);

      expect(nativeCalls().syncKeyExchangeContactRequests).toHaveLength(1);
      expect(isOff('dashpay.detail.rotate.sync')).toBe(false);
      expect(isOff('dashpay.detail.rotate')).toBe(true);
      expect(text('dashpay.detail.rotate.message')).toContain('still settling');
    });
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
    nativeModule.acceptContactRequestThroughKeyExchange.mockImplementation(
      mayLand(rejection(18, 'maybeSent')),
    );
    await open('contacts');
    await type(
      'acceptContactRequestThroughKeyExchange-senderIdentityId-input',
      BOB,
    );
    await pressPaidAccept('acceptContactRequestThroughKeyExchange');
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
    await pressPaidAccept('acceptPrivateContactRequest');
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

  test.each([
    ['none', 'nothingToFollow'],
    ['olderType', 'nothingToFollow'],
    ['keyExchange', 'nothingToFollow'],
    ['none', 'earlierUnsettled'],
  ] as const)(
    'should have no section, and no text, where ours was %s and the wallet says %s',
    async (sent, rotation) => {
      latestRequest(sent, rotation);
      await openRotation();
      // The wallet can be asked again.
      expect(rotationOrder()).toStrictEqual(['rotate.check']);
      expect(hasRotationSection()).toBe(false);
    },
  );

  test('should say nothing of it on a network without key exchanges (version 15)', async () => {
    // Nothing can be read there, which is no "not read yet".
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValue(
      rejection(70, 'notSent', 'version 15'),
    );
    nativeModule.contactRequestRoute.mockResolvedValue('classical');
    nativeModule.dashPayContactRequests.mockResolvedValue([
      storedRequest(BOB, true),
      storedRequest(BOB, false),
    ]);
    nativeModule.latestContactRequests.mockResolvedValue({
      sent: 'olderType',
      received: 'olderType',
      rotation: 'nothingToFollow',
    });
    await openRotation();
    expect(rotationOrder()).toStrictEqual(['rotate.check']);
    expect(hasRotationSection()).toBe(false);
    expect(textContent(screen('dashpay-contact'))).not.toMatch(
      /has not read all requests|Sync private requests|Could not read|still settling/,
    );
  });

  test('should have the section again once a request of ours went through a key exchange', async () => {
    latestRequest('none');
    await openRotation();
    expect(rotationOrder()).toStrictEqual(['rotate.check']);

    // By the call's own button, after which the wallet was not asked.
    await open('contacts');
    await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
    await press('sendKeyExchangeContactRequest-button');
    latestRequest('keyExchange');
    await openRotation();
    expect(hasRotationSection()).toBe(true);
    expect(isOff('dashpay.detail.rotate')).toBe(false);
  });

  test('should keep the section for a rotation that may be paid for, whatever else the wallet says of the latest one', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(18, 'maybeSent'),
    );
    await openRotation();
    await rotate();
    const isTold = async () => {
      await openRotation();
      expect(text('dashpay.detail.rotate.message')).toMatch(
        /^This may have gone through\./,
      );
    };
    latestRequest('none', 'earlierUnsettled');
    await isTold();

    // Also once another request to the contact ended after it.
    nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('alreadySent');
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(contactRequests.current().ended[KEY].request.kind).toBe('first');
    await isTold();
  });

  test.each<[string, () => void]>([
    [
      'how the latest requests went',
      () =>
        nativeModule.latestContactRequests.mockRejectedValue(
          rejection(7, null, 'identity not found'),
        ),
    ],
    [
      'what it holds',
      () => {
        isUnsettled();
        nativeModule.privatePairHeld.mockRejectedValue(new Error('closed'));
      },
    ],
  ])(
    'should say so where the wallet could not say %s, and offer the sync',
    async (_what, fails) => {
      fails();
      await openRotation();
      expect(text('dashpay.detail.rotate.message')).toBe(
        'Could not read whether a private request to this contact is pending. Sync private requests to check again.',
      );
      expect(isShown('dashpay.detail.rotate.sync')).toBe(true);
      expect(isShown('dashpay.detail.rotate.lastSent')).toBe(false);
      expect(
        !isShown('dashpay.detail.rotate') || isOff('dashpay.detail.rotate'),
      ).toBe(true);
    },
  );

  test.each([
    [
      'referencesUsedUp',
      'This identity has used up its private requests to this contact, so no more can be sent. The contact stays as it is.',
      false,
    ],
    [
      'notReadYet',
      'The wallet has not read all requests to this contact yet. Sync private requests first.',
      true,
    ],
    [
      'earlierUnsettled',
      'An earlier request to this contact is not settled yet. Sync private requests to check.',
      true,
    ],
    // A value of a later wallet is no permission to pay.
    ['somethingNew', null, false],
  ])(
    'should offer no rotation while the wallet says %s, and say why',
    async (rotation, why, offersSync) => {
      latestRequest('keyExchange', rotation);
      await openRotation();
      expect(isOff('dashpay.detail.rotate')).toBe(true);
      expect(isShown('dashpay.detail.rotate.message')).toBe(why !== null);
      if (why !== null) {
        expect(text('dashpay.detail.rotate.message')).toBe(why);
        // Only what is not settled waits for something.
        expect(colourOf('dashpay.detail.rotate.message')).toBe(
          rotation === 'earlierUnsettled' ? 'running' : 'text',
        );
      }
      expect(isShown('dashpay.detail.rotate.sync')).toBe(offersSync);

      latestRequest('keyExchange');
      await press(
        offersSync
          ? 'dashpay.detail.rotate.sync'
          : 'dashpay.detail.rotate.check',
      );
      expect(isShown('dashpay.detail.rotate.message')).toBe(false);
      expect(isOff('dashpay.detail.rotate')).toBe(false);
      expect(sends()).toHaveLength(0);
    },
  );

  test('should say once why no further address can be sent, under the answer to the last one', async () => {
    await openRotation();
    latestRequest('keyExchange', 'referencesUsedUp');
    await rotate();
    expect(text('dashpay.detail.rotate.sent')).toBe(
      'Sent. Once they read it, this contact pays you at the new address.\n' +
        'This identity has used up its private requests to this contact, so no more can be sent. The contact stays as it is.',
    );
    expect(isShown('dashpay.detail.rotate.sync')).toBe(false);
    expect(isOff('dashpay.detail.rotate')).toBe(true);

    latestRequest('keyExchange');
    await press('dashpay.detail.rotate.check');
    latestRequest('keyExchange', 'referencesUsedUp');
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(128, 'notSent'),
    );
    await rotate();
    expect(text('dashpay.detail.rotate.message')).toBe(
      'Nothing was sent. This identity has used up its private requests to this contact, so no more can be sent. The contact stays as it is.',
    );
  });

  test('should keep the text of a hold where the earlier one is not settled, also after a restart', async () => {
    heldThroughKeyExchange();
    latestRequest('keyExchange', 'earlierUnsettled');
    await openRotation();
    expect(text('dashpay.detail.rotate.message')).toBe(
      'Your private request to this contact is still settling. It clears once the request is read back. Sync requests to check.',
    );

    // A sync that left some says so under it: the hold alone would not show that it ran.
    nativeModule.syncKeyExchangeContactRequests.mockResolvedValue({
      ...COMPLETE,
      disposition: 'blocked',
    });
    await press('dashpay.detail.rotate.sync');
    expect(text('dashpay.detail.rotate.message')).toBe(
      'Your private request to this contact is still settling. It clears once the request is read back. Sync requests to check.\n' +
        'Not every contact request could be read, so some may be missing. Reading again right now does not help. Try again later.',
    );
    expect(colourOf('dashpay.detail.rotate.message')).toBe('running');
  });

  test('should say what is not settled before why the last one sent nothing', async () => {
    await openRotation();
    latestRequest('keyExchange', 'earlierUnsettled');
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(120, 'notSent'),
    );
    await rotate();
    expect(text('dashpay.detail.rotate.message')).toMatch(
      /^An earlier request to this contact is not settled yet\. Sync private requests to check\.\nNothing was sent\. This wallet has no shielded funds/,
    );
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
    nativeModule.sendKeyExchangeContactRequest.mockImplementation(async () => {
      isUnsettled();
      throw rejection(18, 'maybeSent');
    });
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
    isUnsettled();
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

/** The wallet alone says whether a rotation can follow. The app only knows of its own calls that still run. */
describe('a rotation the wallet calls possible', () => {
  beforeEach(() => freeWallet({ sentBefore: true }));
  const WORD_OF_A_HOLD =
    /still settling|is pending|may have gone through|being checked|is paid for|Could not read/;
  const isOn = () => {
    expect(isOff('dashpay.detail.rotate')).toBe(false);
    expect(textContent(screen('dashpay-contact'))).not.toMatch(WORD_OF_A_HOLD);
    expect(isShown('dashpay.detail.rotate.sync')).toBe(false);
  };

  test.each<[string, () => void]>([
    ['a request through a key exchange', keepsHold],
    [
      'an older private one',
      () => nativeModule.privatePairHeld.mockResolvedValue(true),
    ],
    [
      'a public one',
      () =>
        nativeModule.publicContactRequestUnconfirmed.mockResolvedValue(true),
    ],
    [
      'something that could not be read',
      () => nativeModule.privatePairHeld.mockRejectedValue(new Error('closed')),
    ],
  ])(
    'should be offered with no word of a hold for %s',
    async (_what, holds) => {
      holds();
      await openRotation();
      isOn();
      await rotate();
      expect(sends()).toHaveLength(1);
      expect(text('dashpay.detail.rotate.sent')).toMatch(/^Sent\./);
    },
  );

  test('should be off with the text of the hold until the wallet calls it possible', async () => {
    heldThroughKeyExchange();
    latestRequest('keyExchange', 'earlierUnsettled');
    await openRotation();
    expect(isOff('dashpay.detail.rotate')).toBe(true);
    expect(text('dashpay.detail.rotate.message')).toContain('still settling');

    latestRequest('keyExchange');
    await press('dashpay.detail.rotate.check');
    isOn();
  });

  test('should wait for a rotation of this app that runs, whatever the wallet says meanwhile, and ask it again at the end', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValueOnce(
      payment.promise,
    );
    await openRotation();
    await rotate();
    const runs = () => {
      expect(isOff('dashpay.detail.rotate')).toBe(true);
      expect(text('dashpay.detail.rotate.running')).toContain('Sending your');
    };
    runs();
    await press('dashpay.detail.rotate.check');
    runs();
    await press('back-button');
    await openRotation();
    runs();

    latestRequest('keyExchange', 'earlierUnsettled');
    const asked = nativeCalls().latestContactRequests.length;
    await settle(() => payment.resolve('sent'));
    expect(nativeCalls().latestContactRequests).toHaveLength(asked + 1);
    expect(isShown('dashpay.detail.rotate.running')).toBe(false);
    expect(isOff('dashpay.detail.rotate')).toBe(true);

    latestRequest('keyExchange');
    await press('dashpay.detail.rotate.check');
    expect(isOff('dashpay.detail.rotate')).toBe(false);
    expect(sends()).toHaveLength(1);
  });

  test('should not be freed by what the wallet said before the last one ended', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValueOnce(
      payment.promise,
    );
    await openRotation();
    await rotate();
    const early = deferred<unknown>();
    nativeModule.latestContactRequests.mockReturnValueOnce(early.promise);
    await press('dashpay.detail.rotate.check');

    isUnsettled();
    await settle(() => payment.reject(rejection(18, 'maybeSent')));
    await settle(() =>
      early.resolve({
        sent: 'keyExchange',
        received: 'none',
        rotation: 'possible',
      }),
    );
    expect(text('dashpay.detail.rotate.message')).toMatch(
      /^This may have gone through\./,
    );
    expect(isOff('dashpay.detail.rotate')).toBe(true);
  });

  test.each<[string, () => void]>([
    ['still holds the contact for it', heldThroughKeyExchange],
    ['holds nothing for it', () => {}],
  ])(
    'should be on again without a restart once the wallet gave up one whose payment never lands and %s',
    async (_way, holds) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        async () => {
          holds();
          latestRequest('keyExchange', 'earlierUnsettled');
          throw rejection(18, 'maybeSent');
        },
      );
      await openRotation();
      await rotate();
      const waits = () => {
        expect(isOff('dashpay.detail.rotate')).toBe(true);
        expect(text('dashpay.detail.rotate.message')).toMatch(WORD_OF_A_HOLD);
      };
      waits();
      await press('dashpay.detail.rotate.sync');
      waits();

      // The payment can no longer land. The wallet may keep its hold.
      latestRequest('keyExchange');
      await press('dashpay.detail.rotate.sync');
      isOn();
      await rotate();
      expect(sends()).toHaveLength(2);
      expect(isShown('dashpay.detail.rotate.sent')).toBe(true);

      // The call's own button makes the call again, too.
      await open('contacts');
      await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
      await press('sendKeyExchangeContactRequest-intent-rotation');
      await press('sendKeyExchangeContactRequest-button');
      expect(sends()).toHaveLength(3);
    },
  );

  test.each([
    ['may be paid for', rejection(18, 'maybeSent')],
    ['is paid for', rejection(71, 'maybeSent')],
    ['was refused as pending', rejection(71, 'notSent')],
    ['was refused for a public one', rejection(76, 'notSent')],
  ])(
    'should say first that the last one %s, with the button off, until the wallet was asked again',
    async (_what, error) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        async () => {
          keepsHold();
          throw error;
        },
      );
      await openRotation();
      await rotate();
      expect(text('dashpay.detail.rotate.message')).toMatch(
        /may have gone through|is paid for|Another private request/,
      );
      expect(isShown('dashpay.detail.rotate.sync')).toBe(true);
      expect(isOff('dashpay.detail.rotate')).toBe(true);

      await press('dashpay.detail.rotate.check');
      isOn();
      expect(isShown('dashpay.detail.rotate.message')).toBe(false);
      expect(sends()).toHaveLength(1);
    },
  );
});

/**
 * The wallet looks for a request that is not settled before anything else, so `nothingToFollow` and
 * `referencesUsedUp` say, like `possible`, that nothing to the contact is on its way.
 */
describe('a contact the wallet calls settled', () => {
  const holds: [string, () => void][] = [
    ['a request through a key exchange', keepsHold],
    [
      'an older private one',
      () => nativeModule.privatePairHeld.mockResolvedValue(true),
    ],
    [
      'a public one',
      () =>
        nativeModule.publicContactRequestUnconfirmed.mockResolvedValue(true),
    ],
    [
      'something that could not be read',
      () => nativeModule.privatePairHeld.mockRejectedValue(new Error('closed')),
    ],
  ];
  const settledNow = () => latestRequest('none', 'nothingToFollow');
  const canSend = () => {
    expect(isOff('dashpay.addContact.send')).toBe(false);
    ['pending', 'error', 'syncPrivate', 'retryHeld'].forEach(part =>
      expect(isShown(`dashpay.addContact.${part}`)).toBe(false),
    );
  };
  const canAccept = () => {
    expect(isOff('dashpay.request.accept')).toBe(false);
    ['message', 'syncPrivate', 'retryHeld'].forEach(part =>
      expect(isShown(`dashpay.request.${part}`)).toBe(false),
    );
  };
  /** Bob's page asks the wallet. The other two show what it said. */
  const ask = async () => {
    await openRotation();
    await openRequest();
    await open('dashpay-add-contact');
  };

  test.each(holds)(
    'should be sent a first request, and a reply, with no word of a hold for %s',
    async (_what, hold) => {
      hold();
      requestWaits();
      await openAddContact();
      canSend();
      await openRequest();
      canAccept();
      await neverTogether();
      await press('dashpay.addContact.send');
      await press('dashpay.addContact.collision.continue');
      expect(sends()).toHaveLength(1);
    },
  );

  test.each(holds)(
    'should say that all requests are used up, and nothing of a hold for %s',
    async (_what, hold) => {
      hold();
      latestRequest('keyExchange', 'referencesUsedUp');
      await openRotation();
      expect(text('dashpay.detail.rotate.message')).toBe(
        'This identity has used up its private requests to this contact, so no more can be sent. The contact stays as it is.',
      );
      expect(isOff('dashpay.detail.rotate')).toBe(true);
      expect(isShown('dashpay.detail.rotate.sync')).toBe(false);
    },
  );

  test.each(['earlierUnsettled', 'notReadYet', 'somethingNew'])(
    'should be no contact the wallet says %s for',
    async rotation => {
      heldThroughKeyExchange();
      latestRequest('none', rotation);
      requestWaits();
      await openAddContact();
      expect(isOff('dashpay.addContact.send')).toBe(true);
      expect(text('dashpay.addContact.pending')).toContain('still settling');
      await openRequest();
      expect(isOff('dashpay.request.accept')).toBe(true);
      expect(text('dashpay.request.message')).toContain('still settling');
    },
  );

  test('should be no contact the wallet could not say anything of', async () => {
    heldThroughKeyExchange();
    nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
    await openAddContact();
    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(text('dashpay.addContact.pending')).toContain('still settling');
  });

  test.each(holds.slice(0, 1).concat([['nothing', () => {}]]))(
    'should be sent a new first request, without a restart, after one whose payment never lands, held for %s',
    async (_what, hold) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        async () => {
          hold();
          isUnsettled();
          throw rejection(18, 'maybeSent');
        },
      );
      await openAddContact();
      await type('dashpay.addContact.accountLabel', 'Main');
      await press('dashpay.addContact.send');
      await press('dashpay.addContact.submitted.done');
      const waits = () => {
        expect(isOff('dashpay.addContact.send')).toBe(true);
        expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
        expect(text('dashpay.addContact.pending')).toMatch(IN_FLIGHT);
      };
      waits();
      await press('dashpay.addContact.syncPrivate');
      waits();

      // The payment can no longer land. The wallet may keep its hold.
      settledNow();
      await press('dashpay.addContact.syncPrivate');
      canSend();
      await neverTogether();
      // A new request, not the old one asked about again.
      await type('dashpay.addContact.accountLabel', 'Another');
      await press('dashpay.addContact.send');
      expect(sends()).toHaveLength(2);
      expect(sends()[1][2]).toMatchObject({
        intent: 'first',
        accountLabel: 'Another',
      });
    },
  );

  test('should be sent a new reply, without a restart, after one whose payment never lands', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        isUnsettled();
        throw rejection(18, 'maybeSent');
      },
    );
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    expect(isOff('dashpay.request.accept')).toBe(true);
    await press('dashpay.request.syncPrivate');
    expect(isOff('dashpay.request.accept')).toBe(true);
    expect(isShown('dashpay.request.retryHeld')).toBe(true);

    settledNow();
    await press('dashpay.request.syncPrivate');
    canAccept();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    expect(accepts()).toHaveLength(2);
    expect(isShown('dashpay.request.sent')).toBe(true);
  });

  const inFlight: [string, unknown][] = [
    ['may be paid for', rejection(18, 'maybeSent')],
    ['is paid for', rejection(71, 'maybeSent')],
    ['was refused as pending', rejection(71, 'notSent')],
    ['was refused for a public one', rejection(76, 'notSent')],
  ];

  test.each(inFlight)(
    'should be told first that the last request %s, with Send off, until the wallet was asked again',
    async (_what, error) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        async () => {
          keepsHold();
          throw error;
        },
      );
      await openAddContact();
      await press('dashpay.addContact.send');
      await neverTogether();
      if (isShown('dashpay.addContact.submitted.done')) {
        await press('dashpay.addContact.submitted.done');
      }
      expect(isOff('dashpay.addContact.send')).toBe(true);
      expect(textContent(screen('dashpay-add-contact'))).toMatch(IN_FLIGHT);
      expect(isShown('dashpay.addContact.syncPrivate')).toBe(true);

      await ask();
      canSend();
      await neverTogether();
      expect(sends()).toHaveLength(1);
      // Nor do the lines on the other screens speak of it any more.
      await press('back-button');
      expect(isShown('dashpay.privateRequest.notice')).toBe(false);
    },
  );

  test.each(inFlight)(
    'should be told first that the last reply %s, with Accept off, until the wallet was asked again',
    async (_what, error) => {
      requestWaits();
      nativeModule.acceptContactRequestThroughKeyExchange.mockImplementationOnce(
        async () => {
          keepsHold();
          throw error;
        },
      );
      await openRequest();
      await press('dashpay.request.accept');
      await press('dashpay.request.keyExchange.accept');
      expect(isOff('dashpay.request.accept')).toBe(true);
      expect(text('dashpay.request.message')).toMatch(IN_FLIGHT);
      expect(isShown('dashpay.request.syncPrivate')).toBe(true);

      await ask();
      await openRequest();
      canAccept();
      expect(accepts()).toHaveLength(1);
    },
  );

  test('should wait for a request of this app that runs, whatever the wallet says meanwhile or said before it ended', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValueOnce(
      payment.promise,
    );
    requestWaits();
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.collision.continue');
    const runs = () => {
      expect(isOff('dashpay.addContact.send')).toBe(true);
      expect(text('dashpay.addContact.running')).toContain('Sending your');
      expect(isShown('dashpay.addContact.pending')).toBe(false);
    };
    runs();
    await ask();
    runs();
    await openRequest();
    expect(isOff('dashpay.request.accept')).toBe(true);
    expect(isShown('dashpay.request.running')).toBe(true);

    // Asked before it ended, answered after.
    const early = deferred<unknown>();
    await open('dashpay-contact', { contactId: BOB });
    nativeModule.latestContactRequests.mockReturnValueOnce(early.promise);
    await press('dashpay.detail.rotate.check');
    isUnsettled();
    await settle(() => payment.reject(rejection(18, 'maybeSent')));
    await settle(() =>
      early.resolve({
        sent: 'none',
        received: 'none',
        rotation: 'nothingToFollow',
      }),
    );
    await open('dashpay-add-contact');
    await press('dashpay.addContact.submitted.done');
    expect(isOff('dashpay.addContact.send')).toBe(true);
    expect(text('dashpay.addContact.pending')).toMatch(
      /^This may have gone through\./,
    );
    expect(isShown('dashpay.addContact.retryHeld')).toBe(true);
  });

  test('should say that all requests are used up once the last rotation, which may have been paid for, landed', async () => {
    latestRequest('keyExchange');
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        latestRequest('keyExchange', 'earlierUnsettled');
        throw rejection(18, 'maybeSent');
      },
    );
    await openRotation();
    await rotate();
    expect(text('dashpay.detail.rotate.message')).toMatch(IN_FLIGHT);
    latestRequest('keyExchange', 'referencesUsedUp');
    await press('dashpay.detail.rotate.sync');
    expect(text('dashpay.detail.rotate.message')).toMatch(
      /^This identity has used up/,
    );
    expect(isOff('dashpay.detail.rotate')).toBe(true);
    expect(isShown('dashpay.detail.rotate.sync')).toBe(false);
  });
});

/**
 * What the last tap was told stands, with nothing beside it that sends, until the wallet was asked
 * again. A sync that failed did not ask: its words must not take the place of that text either.
 */
describe('a sync that failed after a request whose end is not known', () => {
  const NOT_READ = /could not be read/;
  const TOLD =
    /may have gone through|is paid for, but|Another private request|still settling/;
  const ends: [string, () => Error][] = [
    ['may be paid for', () => rejection(18, 'maybeSent')],
    ['is paid for', () => rejection(71, 'maybeSent')],
    ['was refused as pending', () => rejection(71, 'notSent')],
    ['was refused for a public one', () => rejection(76, 'notSent')],
  ];
  const offline = () => {
    const gone = rejection(6, 'notSent', 'no node answered');
    [
      'dashPaySyncNow',
      'syncPrivateContactRequests',
      'syncShieldedNow',
      'syncKeyExchangeContactRequests',
      'syncContactRequestsReporting',
      'contactRequestRoute',
    ].forEach(call => nativeModule[call].mockRejectedValue(gone));
  };
  const online = () => {
    passesRun();
    nativeModule.syncPrivateContactRequests.mockResolvedValue({
      complete: true,
      unpersistedIdentityCount: 0,
    });
    nativeModule.syncKeyExchangeContactRequests.mockResolvedValue(COMPLETE);
    nativeModule.contactRequestRoute.mockResolvedValue('keyExchange');
  };
  const refreshes = async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
  };
  const done = async () => {
    if (isShown('dashpay.addContact.submitted.done')) {
      await press('dashpay.addContact.submitted.done');
    }
  };

  interface Page {
    /** Has the last request end with what `error` throws, on the page. */
    ends: (error: () => Promise<never>) => Promise<void>;
    open: () => Promise<void>;
    key: string;
    sync: string;
    control: string;
  }
  const pages: Record<string, Page> = {
    'Add contact': {
      ends: async error => {
        nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
          error,
        );
        await openAddContact();
        await press('dashpay.addContact.send');
        await done();
      },
      open: () => open('dashpay-add-contact'),
      key: 'dashpay-add-contact',
      sync: 'dashpay.addContact.syncPrivate',
      control: 'dashpay.addContact.send',
    },
    'the page of the request': {
      ends: async error => {
        requestWaits();
        nativeModule.acceptContactRequestThroughKeyExchange.mockImplementationOnce(
          error,
        );
        await openRequest();
        await press('dashpay.request.accept');
        await press('dashpay.request.keyExchange.accept');
      },
      open: openRequest,
      key: 'dashpay-request',
      sync: 'dashpay.request.syncPrivate',
      control: 'dashpay.request.accept',
    },
    "the contact's page": {
      ends: async error => {
        freeWallet({ sentBefore: true });
        nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
          error,
        );
        await openRotation();
        await rotate();
      },
      open: () => open('dashpay-contact', { contactId: BOB }),
      key: 'dashpay-contact',
      sync: 'dashpay.detail.rotate.sync',
      control: 'dashpay.detail.rotate',
    },
  };
  const stands = ({ key, control }: Page) => {
    expect(textContent(screen(key))).toMatch(TOLD);
    // Off, or not there where the wallet could not say how the latest request went.
    expect(isShown(control) && !isOff(control)).toBe(false);
  };

  /** What the wallet held as the last one ended. It lets go of it before it is asked again. */
  const holds: [string, () => void, () => void][] = [
    ['with no hold shown', () => {}, () => {}],
    [
      'with a hold that is over since',
      heldThroughKeyExchange,
      () => latestRequest(latestSent),
    ],
  ];
  const endsAs = (hold: () => void, error: () => Error) => async () => {
    hold();
    throw error();
  };
  const cases = Object.entries(pages).flatMap(([name, page]) =>
    ends.flatMap(([end, error]) =>
      holds.map(([held, hold, letGo]) => ({
        name,
        page,
        end,
        held,
        letGo,
        endsWith: endsAs(hold, error),
      })),
    ),
  );

  test.each(cases)(
    'should leave the text, and the button off, on $name: the last one $end, $held',
    async ({ page, endsWith, letGo }) => {
      await page.ends(endsWith);
      stands(page);
      letGo();
      offline();
      await press(page.sync);
      stands(page);
      expect(textContent(screen(page.key))).toMatch(NOT_READ);
      await press(page.sync);
      stands(page);

      online();
      await press(page.sync);
      expect(isOff(page.control)).toBe(false);
      expect(textContent(screen(page.key))).not.toMatch(TOLD);
      expect(textContent(screen(page.key))).not.toMatch(NOT_READ);
    },
  );

  test.each(cases)(
    'should leave them where a refresh of the lists failed, on $name: the last one $end, $held',
    async ({ page, endsWith, letGo }) => {
      await page.ends(endsWith);
      letGo();
      offline();
      await refreshes();
      await page.open();
      stands(page);
    },
  );

  test.each(ends)(
    'should leave them where Check on Add contact could not read: the last one %s',
    async (_end, error) => {
      await pages['Add contact'].ends(endsAs(() => {}, error));
      offline();
      await press('dashpay.addContact.check');
      stands(pages['Add contact']);
      requestWaits();
      await openRequest();
      expect(isOff('dashpay.request.accept')).toBe(true);

      online();
      await open('dashpay-add-contact');
      await press('dashpay.addContact.check');
      expect(isOff('dashpay.addContact.send')).toBe(false);
      expect(textContent(screen('dashpay-add-contact'))).not.toMatch(TOLD);
    },
  );

  test.each(
    [
      'dashPaySyncNow',
      'syncPrivateContactRequests',
      'syncShieldedNow',
      'syncKeyExchangeContactRequests',
    ].flatMap(call => ends.map(([end, error]) => ({ call, end, error }))),
  )(
    'should leave them where only $call failed: the last one $end',
    async ({ call, error }) => {
      const page = pages["the contact's page"];
      await page.ends(endsAs(() => {}, error));
      nativeModule[call].mockRejectedValueOnce(new Error('stopping'));
      await press(page.sync);
      stands(page);
      await press(page.sync);
      expect(isOff(page.control)).toBe(false);
    },
  );

  // What the calls tell without rejecting.
  const summaries: [string, () => void][] = [
    [
      'the DashPay sync failed for a wallet',
      () =>
        nativeModule.dashPaySyncNow.mockResolvedValue({
          success: 1,
          errors: 1,
          syncUnixSeconds: '1766000000',
        }),
    ],
    [
      'the DashPay sync started no pass',
      () =>
        nativeModule.dashPaySyncNow.mockResolvedValue({
          success: 0,
          errors: 0,
          syncUnixSeconds: '0',
        }),
    ],
  ];
  test.each<[string, () => void]>([
    ...summaries,
    [
      'no shielded pass ended since',
      () => nativeModule.syncShieldedNow.mockResolvedValue(undefined),
    ],
    [
      'it is not known when the last shielded pass ended',
      () =>
        nativeModule.lastShieldedSyncUnixSeconds.mockRejectedValue(
          new Error('closed'),
        ),
    ],
  ])(
    'should leave them where %s, though no call rejected',
    async (_why, says) => {
      const page = pages["the contact's page"];
      await page.ends(
        endsAs(
          () => {},
          () => rejection(18, 'maybeSent'),
        ),
      );
      says();
      await press(page.sync);
      stands(page);
      passesRun();
      await press(page.sync);
      expect(isOff(page.control)).toBe(false);
    },
  );

  test.each(
    [
      ...summaries,
      [
        'the DashPay sync rejected',
        () =>
          nativeModule.dashPaySyncNow.mockRejectedValue(new Error('stopping')),
      ] as const,
    ].flatMap(([why, says]) =>
      ends.map(([end, error]) => ({ why, says, end, error })),
    ),
  )(
    'should leave them where $why in a refresh of the lists: the last one $end',
    async ({ says, error }) => {
      const page = pages["the contact's page"];
      await page.ends(endsAs(() => {}, error));
      says();
      await refreshes();
      await page.open();
      stands(page);
      passesRun();
      await refreshes();
      await page.open();
      expect(isOff(page.control)).toBe(false);
    },
  );

  // The time of the last pass is in whole seconds.
  describe('where another shielded pass ended in the second of the tap', () => {
    beforeEach(() => {
      jest.useFakeTimers({ now: 1_766_000_000_200 });
    });
    afterEach(() => {
      jest.useRealTimers();
    });
    const sync = async (pass: () => void) => {
      const page = pages["the contact's page"];
      await page.ends(
        endsAs(
          () => {},
          () => rejection(18, 'maybeSent'),
        ),
      );
      nativeModule.lastShieldedSyncUnixSeconds.mockResolvedValue('1766000000');
      nativeModule.syncShieldedNow.mockImplementation(async () => pass());
      await press(page.sync);
      await settle(() => jest.advanceTimersByTimeAsync(5_000));
      return page;
    };

    test('should leave them where the call started none', async () => {
      stands(await sync(() => {}));
    });

    test('should end them where the call ran one', async () => {
      const page = await sync(() =>
        nativeModule.lastShieldedSyncUnixSeconds.mockResolvedValue(
          String(Math.floor(Date.now() / 1000)),
        ),
      );
      expect(isOff(page.control)).toBe(false);
    });
  });

  test('should end them where a call that started no pass is made once more', async () => {
    const page = pages["the contact's page"];
    await page.ends(
      endsAs(
        () => {},
        () => rejection(18, 'maybeSent'),
      ),
    );
    nativeModule.dashPaySyncNow.mockResolvedValueOnce({
      success: 0,
      errors: 0,
      syncUnixSeconds: '0',
    });
    nativeModule.syncShieldedNow.mockResolvedValueOnce(undefined);
    const passes = () => [
      nativeCalls().dashPaySyncNow?.length ?? 0,
      nativeCalls().syncShieldedNow?.length ?? 0,
    ];
    const [dashPay, shielded] = passes();
    await press(page.sync);
    expect(isOff(page.control)).toBe(false);
    expect(passes()).toStrictEqual([dashPay + 2, shielded + 2]);
  });

  test('should leave them where Check could read the route, but not the requests', async () => {
    const page = pages['Add contact'];
    await page.ends(
      endsAs(
        () => {},
        () => rejection(18, 'maybeSent'),
      ),
    );
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValueOnce(
      rejection(6, 'notSent', 'no node answered'),
    );
    await press('dashpay.addContact.check');
    stands(page);
    await press('dashpay.addContact.check');
    expect(isOff(page.control)).toBe(false);
  });

  test("should leave them where the wallet could not answer Check on the contact's page", async () => {
    const page = pages["the contact's page"];
    await page.ends(
      endsAs(
        () => {},
        () => rejection(18, 'maybeSent'),
      ),
    );
    nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
    await press('dashpay.detail.rotate.check');
    stands(page);
  });

  test('should still say that the request was sent where the wallet has it by then', async () => {
    const page = pages['Add contact'];
    await page.ends(
      endsAs(
        () => {},
        () => rejection(18, 'maybeSent'),
      ),
    );
    offline();
    latestRequest('keyExchange');
    await press(page.sync);
    expect(textContent(screen(page.key))).toContain(
      `Your private request to ${NAME} was sent.`,
    );
  });
});

/**
 * The app passes a pasted link on and never reads whose it is. So sending from one is no attempt to
 * a contact the app knows of: it makes no answer of the wallet old, and ends or brings no text.
 */
describe('a request sent from a pasted link', () => {
  const PENDING = 'Another private request to this contact';
  const outcomes: [string, () => Promise<unknown>][] = [
    ['went out', () => Promise.resolve(undefined)],
    ['was refused as pending', () => Promise.reject(rejection(71, 'notSent'))],
    ['may have gone out', () => Promise.reject(rejection(18, 'maybeSent'))],
  ];
  const paste = async (send: () => Promise<unknown>) => {
    nativeModule.sendContactRequestFromQr.mockImplementationOnce(send);
    await open('dashpay-add-from-qr');
    await type('sendContactRequestFromQr-uri-input', 'dash:?du=bob&dapk=x');
    await press('sendContactRequestFromQr-button');
    expect(nativeCalls().sendContactRequestFromQr).toHaveLength(1);
  };
  const refused = async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(71, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(text('dashpay.addContact.error')).toContain(PENDING);
  };
  const isFree = () => {
    expect(isOff('dashpay.addContact.send')).toBe(false);
    expect(textContent(screen('dashpay-add-contact'))).not.toContain(PENDING);
  };

  test.each(outcomes)(
    'should bring back no refusal the wallet has settled, nor turn Send off, where it %s',
    async (_how, send) => {
      await refused();
      await press('dashpay.addContact.syncPrivate');
      isFree();
      await paste(send);
      await open('dashpay-add-contact');
      isFree();
    },
  );

  test.each(outcomes)(
    'should leave the answer of the wallet that is under way to count, where it %s',
    async (_how, send) => {
      await refused();
      const answer = deferred<unknown>();
      nativeModule.latestContactRequests.mockReturnValueOnce(answer.promise);
      await press('dashpay.addContact.syncPrivate');
      await paste(send);
      await settle(() =>
        answer.resolve({
          sent: 'none',
          received: 'none',
          rotation: 'nothingToFollow',
        }),
      );
      await open('dashpay-add-contact');
      isFree();
    },
  );

  test.each(outcomes)(
    'should end no refusal, nor turn Send on, before the wallet was asked, where it %s',
    async (_how, send) => {
      await refused();
      await paste(send);
      await open('dashpay-add-contact');
      expect(text('dashpay.addContact.error')).toContain(PENDING);
      expect(isOff('dashpay.addContact.send')).toBe(true);
      await press('dashpay.addContact.syncPrivate');
      isFree();
    },
  );
});

/** An identity can be loaded in two wallets. What one of them sends or holds says nothing of the other. */
describe('the same two identities in another wallet', () => {
  const inWallet = async (walletId: string) => {
    await type('session-walletId-input', walletId);
    await openAddContact();
  };
  const isFree = () => {
    expect(isOff('dashpay.addContact.send')).toBe(false);
    ['running', 'pending', 'error', 'retryHeld'].forEach(part =>
      expect(isShown(`dashpay.addContact.${part}`)).toBe(false),
    );
    expect(isShown('dashpay.privateRequest.notice')).toBe(false);
  };

  test('should be free while a request of the first one runs, and after it may have been paid for', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValueOnce(
      payment.promise,
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await inWallet('w2');
    isFree();
    await open('contacts');
    await type('sendContactRequest-recipientId-input', BOB);
    await press('sendContactRequest-button');
    expect(nativeCalls().sendContactRequest).toHaveLength(1);

    isUnsettled();
    await settle(() => payment.reject(rejection(18, 'maybeSent')));
    latestRequest('none');
    await inWallet('w2');
    isFree();
    await press('dashpay.addContact.send');
    expect(sends().map(([, wallet]) => wallet)).toStrictEqual(['w', 'w2']);
    await press('dashpay.addContact.submitted.done');

    isUnsettled();
    await type('session-walletId-input', 'W');
    await open('dashpay-add-contact');
    await type('dashpay.addContact.idInput', BOB);
    // First comes how the first wallet's request ended.
    await press('dashpay.addContact.submitted.done');
    expect(text('dashpay.addContact.pending')).toMatch(
      /^This may have gone through\./,
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
  });

  test('should be the same one where its manager was closed and opened again, which gives it a new id', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      mayLand(rejection(18, 'maybeSent')),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');

    await type('session-managerId-input', 'opened again');
    await openAddContact();
    expect(text('dashpay.addContact.pending')).toMatch(
      /^This may have gone through\./,
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
    expect(sends()[1][0]).toBe('opened again');
  });

  test('should not say of a restored wallet that its requests were read, where that read ended after the deletion', async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    const rows = deferred<unknown[]>();
    nativeModule.dashPayContactRequests.mockReturnValueOnce(rows.promise);
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => rows.resolve([]));

    await open('dashpay-contact-list');
    const list = () => textContent(screen('dashpay-contact-list'));
    expect(list()).not.toContain('No contacts yet.');
    expect(list()).toContain('Not read yet');

    await press('contactRequests-refresh-button');
    expect(list()).toContain('No contacts yet.');
  });

  test('should list no contact of a wallet that was deleted while its stored requests were loaded', async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    const rows = deferred<unknown[]>();
    nativeModule.dashPayContactRequests.mockReturnValueOnce(rows.promise);
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    await open('wallet');
    await press('deleteWallet-button');
    const stored = [storedRequest(BOB, true), storedRequest(BOB, false)];
    await settle(() => rows.resolve(stored));

    await open('dashpay-contact-list');
    expect(isShown('contacts-row-0')).toBe(false);
    nativeModule.dashPayContactRequests.mockResolvedValue(stored);
    await press('contactRequests-refresh-button');
    expect(isShown('contacts-row-0')).toBe(true);
  });

  test('should not end what may be paid for by a refresh that began before the wallet was deleted', async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      mayLand(rejection(18, 'maybeSent')),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    const rows = deferred<unknown[]>();
    nativeModule.dashPayContactRequests.mockReturnValueOnce(rows.promise);
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    await open('wallet');
    await press('deleteWallet-button');

    // Restored, and looked at while the wallet still says that one may land.
    await open('dashpay-add-contact');
    await press('dashpay.addContact.check');
    latestRequest('none');
    await settle(() => rows.resolve([]));
    expect(contactRequests.current().unsettled.has(KEY)).toBe(true);
    expect(isOff('dashpay.addContact.send')).toBe(true);

    await press('dashpay.addContact.check');
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should list no contact where the wallet was deleted before a refresh loaded the stored requests', async () => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    nativeModule.dashPayContactRequests.mockResolvedValue([
      storedRequest(BOB, true),
      storedRequest(BOB, false),
    ]);
    const requests = deferred<unknown>();
    nativeModule.syncKeyExchangeContactRequests.mockReturnValueOnce(
      requests.promise,
    );
    await open('dashpay-contact-list');
    await press('contactRequests-refresh-button');
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => requests.resolve(COMPLETE));

    await open('dashpay-contact-list');
    expect(isShown('contacts-row-0')).toBe(false);
  });

  /** What was asked for the deleted wallet, by where the deletion falls into it. */
  const asks: [string, () => Promise<() => Promise<void>>][] = [
    [
      'a refresh of the lists, at the contact before',
      async () => {
        nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
        const first = deferred<unknown>();
        nativeModule.latestContactRequests.mockReturnValueOnce(first.promise);
        await open('dashpay-contact-list');
        await press('contactRequests-refresh-button');
        return () =>
          settle(() =>
            first.resolve({
              sent: 'none',
              received: 'none',
              rotation: 'nothingToFollow',
            }),
          );
      },
    ],
    ...[
      ['Sync private requests', 'dashpay.addContact.syncPrivate'],
      ['Check', 'dashpay.addContact.check'],
    ].map(([name, button]): [string, () => Promise<() => Promise<void>>] => [
      `${name}, at the read before the wallet is asked`,
      async () => {
        const requests = deferred<unknown>();
        nativeModule.syncKeyExchangeContactRequests.mockReturnValueOnce(
          requests.promise,
        );
        await open('dashpay-add-contact');
        await press(button);
        return () => settle(() => requests.resolve(COMPLETE));
      },
    ]),
  ];

  asks.push([
    'Read the code, at the read before the wallet is asked',
    async () => {
      const requests = deferred<unknown>();
      ownsCode();
      await open('dashpay-add-from-qr');
      await type('dashpay.qr.code', CODE);
      nativeModule.syncKeyExchangeContactRequests.mockReturnValueOnce(
        requests.promise,
      );
      await press('dashpay.qr.read');
      return () => settle(() => requests.resolve(COMPLETE));
    },
  ]);

  test.each(asks)(
    'should not end what may be paid for by what the deleted wallet was asked: %s',
    async (_name, ask) => {
      await open('dashpay-add-contact');
      await type('dashpay.addContact.idInput', '33'.repeat(32));
      await press('dashpay.addContact.check');
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        mayLand(rejection(18, 'maybeSent')),
      );
      await openAddContact();
      await press('dashpay.addContact.send');
      await press('dashpay.addContact.submitted.done');
      const goOn = await ask();
      await open('wallet');
      await press('deleteWallet-button');
      latestRequest('none');
      await goOn();
      expect(contactRequests.current().unsettled.has(KEY)).toBe(true);

      await open('dashpay-add-contact');
      expect(isOff('dashpay.addContact.send')).toBe(true);
      await press('dashpay.addContact.check');
      expect(contactRequests.current().unsettled.has(KEY)).toBe(false);
      expect(isOff('dashpay.addContact.send')).toBe(false);
    },
  );

  test('should not end a rotation that may be paid for by what the deleted wallet was asked before an accept', async () => {
    freeWallet({ sentBefore: true });
    requestWaits();
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(18, 'maybeSent'),
    );
    await openRotation();
    await rotate();
    expect(contactRequests.current().unsettledRotations.has(KEY)).toBe(true);
    await openRequest();
    const requests = deferred<unknown>();
    nativeModule.syncKeyExchangeContactRequests.mockReturnValueOnce(
      requests.promise,
    );
    await press('dashpay.request.accept');
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => requests.resolve(COMPLETE));
    expect(contactRequests.current().unsettledRotations.has(KEY)).toBe(true);
  });

  test('should offer no Send for a restored wallet by the read made as a request of the deleted one ended', async () => {
    await openAddContact();
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(6, 'notSent'),
    );
    isUnsettled();
    const held = deferred<boolean>();
    nativeModule.privatePairHeld.mockReturnValueOnce(held.promise);
    await press('dashpay.addContact.send');
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => held.resolve(false));

    await open('dashpay-add-contact');
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.check');
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should not end an accept that may be paid for by what the deleted wallet was asked', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockImplementationOnce(
      mayLand(rejection(18, 'maybeSent')),
    );
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    const requests = deferred<unknown>();
    nativeModule.syncKeyExchangeContactRequests.mockReturnValueOnce(
      requests.promise,
    );
    await press('dashpay.request.syncPrivate');
    await open('wallet');
    await press('deleteWallet-button');
    latestRequest('none');
    await settle(() => requests.resolve(COMPLETE));
    expect(contactRequests.current().unsettled.has(KEY)).toBe(true);
  });

  test('should offer no Send for a restored wallet by a read of the holds that began before the deletion', async () => {
    const held = deferred<boolean>();
    isUnsettled();
    nativeModule.privatePairHeld.mockReturnValueOnce(held.promise);
    await openAddContact();
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => held.resolve(false));

    await open('dashpay-add-contact');
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.check');
    expect(isOff('dashpay.addContact.send')).toBe(false);
  });

  test('should keep of a deleted wallet only what may be paid for, as one restored has the same id', async () => {
    freeWallet({ sentBefore: true });
    await openRotation();
    expect(isOff('dashpay.detail.rotate')).toBe(false);
    await open('wallet');
    await press('deleteWallet-button');
    await open('dashpay-contact', { contactId: BOB });
    expect(rotationOrder()).toStrictEqual(['rotate.check']);

    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      mayLand(rejection(18, 'maybeSent')),
    );
    latestRequest('none');
    await openAddContact();
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
    await open('wallet');
    await press('deleteWallet-button');
    await open('dashpay-add-contact');
    expect(text('dashpay.addContact.pending')).toMatch(
      /^This may have gone through\./,
    );
    expect(isOff('dashpay.addContact.send')).toBe(true);
  });
});

describe('every accept that is paid from the shielded balance', () => {
  const QUESTION = `You answer ${NAME} with a private request. It is paid from this wallet's shielded balance.`;
  const cameAs = (receivedPrivately: boolean) =>
    nativeModule.privateContact.mockResolvedValue({
      receivedPrivately,
      sentPrivately: false,
      shieldedAddress: null,
    });
  const onContacts = (call: string) => async () => {
    await open('contacts');
    await type(`${call}-senderIdentityId-input`, BOB);
    await type(`${call}-account-input`, '0');
  };
  // The older two also say whether the reply gives a shielded address.
  const paid: [string, () => Promise<void>, null[]][] = [
    ['acceptContactRequest', onContacts('acceptContactRequest'), [null]],
    [
      'acceptContactRequestThroughKeyExchange',
      onContacts('acceptContactRequestThroughKeyExchange'),
      [],
    ],
    ['acceptPrivateContactRequest', openRequest, [null]],
  ];

  test.each(paid)('should ask before %s, and send once', async (call, show, choice) => {
    requestWaits();
    cameAs(true);
    await show();
    await press(`${call}-button`);
    expect(text(`${call}-question.accept`)).toBe('Accept');
    expect(textContent(appRoot())).toContain(QUESTION);
    expect(nativeCalls()[call]).toBeUndefined();

    await press(`${call}-question.accept`);
    expect(isShown(`${call}-question.accept`)).toBe(false);
    expect(nativeCalls()[call]).toStrictEqual([['m', 'w', OURS, BOB, 0, ...choice]]);
    expect(text(`${call}-status`)).toBe('ok');
  });

  test('should accept privately without a shielded address where the user says so', async () => {
    requestWaits();
    cameAs(true);
    await openRequest();
    await press('acceptPrivateContactRequest-shieldedAddress-leaveOut');
    await pressPaidAccept('acceptPrivateContactRequest');
    expect(nativeCalls().acceptPrivateContactRequest).toStrictEqual([
      ['m', 'w', OURS, BOB, 0, 'leaveOut'],
    ]);
  });

  test.each(paid)('should send nothing with %s after Cancel', async (call, show) => {
    requestWaits();
    cameAs(true);
    await show();
    await press(`${call}-button`);
    await press(`${call}-question.cancel`);

    expect(isShown(`${call}-question.accept`)).toBe(false);
    expect(nativeCalls()[call]).toBeUndefined();
    expect(output(call)).toMatchObject({
      ok: false,
      error: { message: NOT_AGREED_MESSAGE },
    });
  });

  test.each(paid)(
    'should send nothing with %s where the screen is left at the question, or the button is pressed again',
    async (call, show) => {
      requestWaits();
      cameAs(true);
      await show();
      await press(`${call}-button`);
      await press(`${call}-button`);
      await press(`${call}-question.accept`);
      expect(nativeCalls()[call]).toHaveLength(1);

      await press(`${call}-button`);
      await press('back-button');
      expect(nativeCalls()[call]).toHaveLength(1);
    },
  );

  const publicly = () => nativeCalls().acceptPublicContactRequest ?? [];

  test.each([
    ['a public one', () => cameAs(false)],
    ['one of a contact without private requests', () => {}],
  ])('should accept %s without a question', async (_what, came) => {
    came();
    await onContacts('acceptContactRequest')();
    await press('acceptContactRequest-button');
    expect(publicly()).toStrictEqual([['m', 'w', OURS, BOB, null]]);
    expect(text('acceptContactRequest-status')).toBe('ok');
    expect(nativeCalls().acceptContactRequest).toBeUndefined();
  });

  // The wallet reads the requests during the accept, and can find a private one only then.
  test('should pay nothing for a private request that the wallet finds only during the accept, and then ask', async () => {
    cameAs(false);
    nativeModule.acceptPublicContactRequest.mockImplementationOnce(async () => {
      cameAs(true);
      throw rejection(68, 'notSent');
    });
    await onContacts('acceptContactRequest')();
    await press('acceptContactRequest-button');
    expect(output('acceptContactRequest')).toMatchObject({
      ok: false,
      error: { code: 68, delivery: 'notSent' },
    });
    expect(nativeCalls().acceptContactRequest).toBeUndefined();

    await press('acceptContactRequest-button');
    expect(isShown('acceptContactRequest-question.accept')).toBe(true);
    expect(nativeCalls().acceptContactRequest).toBeUndefined();
    expect(publicly()).toHaveLength(1);
  });

  test('should send nothing where it cannot tell whether the accept is paid for', async () => {
    nativeModule.privateContact.mockRejectedValueOnce(new Error('closed'));
    await onContacts('acceptContactRequest')();
    await press('acceptContactRequest-button');
    expect(text('acceptContactRequest-status')).toBe('error');
    expect(nativeCalls().acceptContactRequest).toBeUndefined();
    expect(publicly()).toHaveLength(0);
  });

  test.each([true, false])(
    'should give the accept up where the screen is left while the wallet is asked (came privately: %s)',
    async receivedPrivately => {
      const looked = deferred<{ receivedPrivately: boolean }>();
      nativeModule.privateContact.mockReturnValueOnce(looked.promise);
      await onContacts('acceptContactRequest')();
      await press('acceptContactRequest-button');
      expect(text('inflight-status')).toBe('in flight: 1');
      await press('back-button');
      await settle(() => looked.resolve({ receivedPrivately }));

      expect(text('inflight-status')).toBe('in flight: 0');
      expect(nativeCalls().acceptContactRequest).toBeUndefined();
      expect(publicly()).toHaveLength(0);
    },
  );

  test('should not leave the question about one contact open where the next press, for a busy one, is refused', async () => {
    const CAROL = '33'.repeat(32);
    cameAs(true);
    heldThroughKeyExchange();
    await openAddContact();
    await onContacts('acceptContactRequest')();
    await type('acceptContactRequest-senderIdentityId-input', CAROL);
    await press('acceptContactRequest-button');
    expect(isShown('acceptContactRequest-question.accept')).toBe(true);

    await type('acceptContactRequest-senderIdentityId-input', BOB);
    await press('acceptContactRequest-button');
    expect(text('acceptContactRequest-output')).toContain(
      'Nothing new was sent.',
    );
    expect(isShown('acceptContactRequest-question.accept')).toBe(false);
    expect(text('inflight-status')).toBe('in flight: 0');
    expect(nativeCalls().acceptContactRequest).toBeUndefined();
  });

  test('should make one accept where the button is pressed again while the wallet is asked', async () => {
    const first = deferred<null>();
    nativeModule.privateContact.mockReturnValueOnce(first.promise);
    await onContacts('acceptContactRequest')();
    await press('acceptContactRequest-button');
    await press('acceptContactRequest-button');
    await settle(() => first.resolve(null));
    expect(publicly()).toHaveLength(1);
    expect(text('inflight-status')).toBe('in flight: 0');
  });
});

/** The buttons of the older calls ask nothing themselves: they go by what the app last read. */
describe('the older calls while a request to the contact is not settled', () => {
  const calls: [string, () => Promise<void>][] = [
    [
      'sendContactRequest',
      async () => {
        await open('contacts');
        await type('sendContactRequest-recipientId-input', BOB);
        await press('sendContactRequest-button');
      },
    ],
    [
      'sendPrivateContactRequest',
      async () => {
        await open('contacts');
        await type('sendPrivateContactRequest-recipientId-input', BOB);
        await press('sendPrivateContactRequest-button');
      },
    ],
    [
      'acceptContactRequest',
      async () => {
        await open('contacts');
        await type('acceptContactRequest-senderIdentityId-input', BOB);
        nativeModule.privateContact.mockResolvedValue({
          receivedPrivately: true,
        });
        await pressPaidAccept('acceptContactRequest');
      },
    ],
    [
      'acceptPublicContactRequest',
      async () => {
        await open('contacts');
        await type('acceptPublicContactRequest-senderIdentityId-input', BOB);
        await press('acceptPublicContactRequest-button');
      },
    ],
    [
      'acceptPrivateContactRequest',
      async () => {
        await openRequest();
        await pressPaidAccept('acceptPrivateContactRequest');
      },
    ],
  ];
  const holds: [string, () => void, RegExp][] = [
    ['one through a key exchange', heldThroughKeyExchange, /still settling/],
    [
      'an older private one',
      () => {
        isUnsettled();
        nativeModule.privatePairHeld.mockResolvedValue(true);
      },
      /is pending/,
    ],
    [
      'a public one',
      () => {
        isUnsettled();
        nativeModule.publicContactRequestUnconfirmed.mockResolvedValue(true);
      },
      /being checked/,
    ],
  ];

  test.each(
    calls.flatMap(([call, tap]) =>
      holds.map(([held, hold, says]) => ({ call, tap, held, hold, says })),
    ),
  )(
    'should make no $call while the wallet holds the contact for $held',
    async ({ call, tap, hold, says }) => {
      hold();
      await openAddContact();
      await tap();
      expect(nativeCalls()[call]).toBeUndefined();
      expect(text(`${call}-output`)).toMatch(says);
      expect(text(`${call}-output`)).toContain('Nothing new was sent.');

      freeWallet();
      await openAddContact();
      await tap();
      expect(nativeCalls()[call]).toHaveLength(1);
    },
  );

  test.each(
    calls.flatMap(([call, tap]) =>
      holds.map(([held, hold, says]) => ({ call, tap, held, hold, says })),
    ),
  )(
    'should make no $call after a read that failed, where the one before said that the wallet holds the contact for $held',
    async ({ call, tap, hold, says }) => {
      hold();
      await openAddContact();
      nativeModule.privatePairHeld.mockRejectedValue(new Error('busy'));
      await press('dashpay.addContact.check');
      expect(text('dashpay.addContact.pending')).toMatch(says);
      await tap();
      expect(nativeCalls()[call]).toBeUndefined();
      expect(text(`${call}-output`)).toMatch(says);
    },
  );

  test.each([
    ['a rotation', 'rotation'],
    ['a first request', 'first'],
  ])(
    'should make no call for %s from its own button while the page says that a rotation may be paid for, held as it ended and free in a sync that failed',
    async (_name, intent) => {
      freeWallet({ sentBefore: true });
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        async () => {
          heldThroughKeyExchange();
          throw rejection(18, 'maybeSent');
        },
      );
      await openRotation();
      await rotate();
      latestRequest('keyExchange');
      nativeModule.syncPrivateContactRequests.mockRejectedValueOnce(
        new Error('stopping'),
      );
      await press('dashpay.detail.rotate.sync');
      expect(isOff('dashpay.detail.rotate')).toBe(true);

      const again = async () => {
        await open('contacts');
        await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
        await press(`sendKeyExchangeContactRequest-intent-${intent}`);
        await press('sendKeyExchangeContactRequest-button');
      };
      await again();
      expect(sends()).toHaveLength(1);
      expect(text('sendKeyExchangeContactRequest-output')).toContain(
        'A new private address',
      );

      await openRotation();
      expect(isOff('dashpay.detail.rotate')).toBe(false);
      await again();
      expect(sends()).toHaveLength(2);
    },
  );

  test.each(calls)(
    'should not say at %s that a rotation may be paid for, where it was refused for another request',
    async (call, tap) => {
      freeWallet({ sentBefore: true });
      nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
        rejection(71, 'notSent'),
      );
      await openRotation();
      await rotate();
      await tap();
      expect(nativeCalls()[call]).toBeUndefined();
      expect(text(`${call}-output`)).toContain('Another private request');
      expect(text(`${call}-output`)).not.toContain('A new private address');
    },
  );

  // It refuses the call itself then, before it pays.
  test.each(
    calls.flatMap(([call, tap]) =>
      [
        {
          why: 'its private payments are not restored',
          says: () =>
            nativeModule.privateContactReadiness.mockResolvedValue({
              privatePaymentsRestored: false,
              privateStoreRead: true,
              unresolvedPrivatePayment: false,
              privatePaymentsRestoreFailed: false,
            }),
        },
        {
          why: 'it could not say whether it holds the contact, nor did before',
          says: () => {
            const busy = new Error('busy');
            nativeModule.latestContactRequests.mockRejectedValue(busy);
            nativeModule.privatePairHeld.mockRejectedValue(busy);
          },
        },
      ].map(entry => ({ call, tap, ...entry })),
    ),
  )(
    'should leave $call to the wallet where $why',
    async ({ call, tap, says }) => {
      says();
      await openAddContact();
      expect(isOff('dashpay.addContact.send')).toBe(true);
      await tap();
      expect(nativeCalls()[call]).toHaveLength(1);
    },
  );

  test.each(calls)(
    'should make no %s after a rotation that may be paid for, though the wallet shows no hold',
    async (call, tap) => {
      freeWallet({ sentBefore: true });
      nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
        mayLand(rejection(18, 'maybeSent')),
      );
      await openRotation();
      await rotate();
      await tap();
      expect(nativeCalls()[call]).toBeUndefined();
      expect(text(`${call}-output`)).toContain('A new private address');

      latestRequest('keyExchange');
      await openRotation();
      await tap();
      expect(nativeCalls()[call]).toHaveLength(1);
    },
  );

  test.each(calls)(
    'should make no %s after one was refused as pending, until the wallet was asked',
    async (call, tap) => {
      nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
        rejection(71, 'notSent'),
      );
      await openAddContact();
      await press('dashpay.addContact.send');
      await tap();
      expect(nativeCalls()[call]).toBeUndefined();
      expect(text(`${call}-output`)).toContain('Another private request');

      await open('dashpay-add-contact');
      await press('dashpay.addContact.syncPrivate');
      await tap();
      expect(nativeCalls()[call]).toHaveLength(1);
    },
  );
});

/**
 * "Ask the wallet again" is about one request: the one this app sent. A request built anew from
 * the lists or the form could be another one than the wallet holds, and be paid for beside it.
 */
describe('what the wallet is asked about again', () => {
  const UNCERTAIN = rejection(18, 'maybeSent');
  const SETTLING =
    'Your private request to this contact is still settling. It clears once the request is read back. Sync requests to check.';
  const ask = async (page: 'addContact' | 'request') => {
    await press(`dashpay.${page}.retryHeld`);
    await press(`dashpay.${page}.retryHeld.confirm`);
  };
  /** A first request with a label that may be paid for, which the wallet holds. */
  const heldFirst = async (label = 'Main') => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        throw UNCERTAIN;
      },
    );
    await openAddContact();
    await type('dashpay.addContact.accountLabel', label);
    await press('dashpay.addContact.send');
    await press('dashpay.addContact.submitted.done');
  };
  const heldReply = async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        throw UNCERTAIN;
      },
    );
    await openRequest();
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
  };

  test('should be the first request as it went out, whatever the form and the lists show now', async () => {
    await heldFirst();
    requestWaits();
    await type('dashpay.addContact.accountLabel', 'Another');
    await ask('addContact');

    expect(accepts()).toHaveLength(0);
    expect(sends()).toHaveLength(2);
    expect(sends()[1]).toStrictEqual(sends()[0]);
    expect(sends()[1][2]).toMatchObject({
      intent: 'first',
      accountLabel: 'Main',
    });
  });

  test("should be that first request on the page of the contact's own request, too", async () => {
    await heldFirst();
    requestWaits();
    await openRequest();
    expect(isOff('dashpay.request.accept')).toBe(true);
    await ask('request');

    expect(accepts()).toHaveLength(0);
    expect(sends()[1]).toStrictEqual(sends()[0]);
    expect(text('dashpay.request.sent')).toBe(
      `Your private request to ${NAME} was sent.`,
    );
  });

  test('should be the reply where a reply went out, also from Add contact and where theirs is not listed', async () => {
    await heldReply();
    await openAddContact();
    await press('dashpay.addContact.submitted.done');
    await ask('addContact');
    expect(accepts()).toHaveLength(2);
    expect(accepts()[1]).toStrictEqual(accepts()[0]);

    contactRequests.reset();
    freeWallet();
    await heldReply();
    nativeModule.contactLists.mockResolvedValue({
      incoming: [],
      outgoing: [],
      established: [],
    });
    await openAddContact();
    await press('dashpay.addContact.submitted.done');
    await ask('addContact');
    expect(sends()).toHaveLength(0);
  });

  test("should have the account and the label of the call's own button", async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      mayLand(UNCERTAIN),
    );
    await open('contacts');
    await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
    await type('sendKeyExchangeContactRequest-account-input', '3');
    await type('sendKeyExchangeContactRequest-accountLabel-input', 'Savings');
    await press('sendKeyExchangeContactRequest-button');
    await openAddContact();
    await press('dashpay.addContact.submitted.done');
    await ask('addContact');

    expect(sends()).toHaveLength(2);
    expect(sends()[1]).toStrictEqual(sends()[0]);
    expect(sends()[1][2]).toMatchObject({
      account: 3,
      accountLabel: 'Savings',
    });
  });

  test('should have the account of an accept from its own button', async () => {
    requestWaits();
    nativeModule.acceptContactRequestThroughKeyExchange.mockImplementationOnce(
      mayLand(UNCERTAIN),
    );
    const call = 'acceptContactRequestThroughKeyExchange';
    await open('contacts');
    await type(`${call}-senderIdentityId-input`, BOB);
    await type(`${call}-account-input`, '3');
    await pressPaidAccept(call);
    await openRequest();
    await press('dashpay.request.syncPrivate');
    await ask('request');

    expect(accepts()).toHaveLength(2);
    expect(accepts()[1]).toStrictEqual(accepts()[0]);
    expect(accepts()[1][4]).toBe(3);
  });

  test.each([
    ['nothing waits', () => {}],
    ['theirs waits', requestWaits],
  ])(
    'should be nothing after a restart, where the app does not know what it sent (%s)',
    async (_what, lists) => {
      await heldFirst();
      contactRequests.reset();
      lists();

      await openAddContact();
      expect(text('dashpay.addContact.pending')).toBe(SETTLING);
      expect(isShown('dashpay.addContact.syncPrivate')).toBe(true);
      expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
      expect(isOff('dashpay.addContact.send')).toBe(true);
      await openRequest();
      expect(text('dashpay.request.message')).toBe(SETTLING);
      expect(isShown('dashpay.request.syncPrivate')).toBe(true);
      expect(isShown('dashpay.request.retryHeld')).toBe(false);
      expect(isOff('dashpay.request.accept')).toBe(true);
    },
  );

  test('should be nothing where the wallet refused the request, which sent nothing', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockImplementationOnce(
      async () => {
        heldThroughKeyExchange();
        throw rejection(71, 'notSent');
      },
    );
    await openAddContact();
    await press('dashpay.addContact.send');

    expect(text('dashpay.addContact.pending')).toBe(SETTLING);
    expect(isShown('dashpay.addContact.syncPrivate')).toBe(true);
    expect(isShown('dashpay.addContact.retryHeld')).toBe(false);
    expect(isOff('dashpay.addContact.send')).toBe(true);
  });
});

/** Whether the contact's page has the section, by its title. Another section names it in its note. */
const hasRotationSection = () =>
  screen('dashpay-contact').findAll(
    node =>
      typeof node.type === 'string' && textContent(node) === 'Private address',
  ).length > 0;

/** The testIDs of the rotation on the contact's page, in the order they stand there. */
function rotationOrder(): string[] {
  const ids = screen('dashpay-contact')
    .findAll(node => typeof node.props.testID === 'string')
    .map(node => node.props.testID as string)
    .filter(testID => testID.startsWith('dashpay.detail.rotate'));
  return [...new Set(ids)].map(testID =>
    testID.slice('dashpay.detail.'.length),
  );
}

async function rotate() {
  await press('dashpay.detail.rotate');
  await press('dashpay.detail.rotate.confirm');
}

describe('where a rotation is told', () => {
  beforeEach(() => {
    freeWallet({ sentBefore: true });
    nativeModule.dashPayContactRequests.mockResolvedValue([
      storedRequest(BOB, true, { createdAtMillis: '1765000000000' }),
    ]);
  });

  test('should end the section with the button, whatever is said', async () => {
    await openRotation();
    const before = ['rotate.check', 'rotate.lastSent'];
    expect(rotationOrder()).toStrictEqual([...before, 'rotate']);

    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValueOnce(
      payment.promise,
    );
    await rotate();
    expect(rotationOrder()).toStrictEqual([
      ...before,
      'rotate.busy',
      'rotate.running',
      'rotate',
    ]);
    await settle(() => payment.resolve('sent'));
    expect(rotationOrder()).toStrictEqual([...before, 'rotate.sent', 'rotate']);

    nativeModule.sendKeyExchangeContactRequest.mockResolvedValueOnce(
      'alreadySent',
    );
    await rotate();
    expect(rotationOrder()).toStrictEqual([
      ...before,
      'rotate.alreadySent',
      'rotate.sync',
      'rotate',
    ]);

    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(128, 'notSent'),
    );
    await rotate();
    expect(rotationOrder()).toStrictEqual([
      ...before,
      'rotate.message',
      'rotate',
    ]);

    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(18, 'maybeSent'),
    );
    await rotate();
    expect(rotationOrder()).toStrictEqual([
      ...before,
      'rotate.message',
      'rotate.sync',
      'rotate',
    ]);
  });

  const ends: [string, () => Promise<string>][] = [
    ['sent', () => Promise.resolve('sent')],
    ['alreadySent', () => Promise.resolve('alreadySent')],
    ['message', () => Promise.reject(rejection(128, 'notSent'))],
    ['message', () => Promise.reject(rejection(18, 'maybeSent'))],
  ];
  test.each(
    ends.flatMap(([kind, end]) => [
      { kind, end, away: 0 },
      { kind, end, away: 600 },
    ]),
  )(
    'should scroll from $away to $kind and its button',
    async ({ kind, end, away }) => {
      const payment = deferred<string>();
      nativeModule.sendKeyExchangeContactRequest.mockReturnValue(
        payment.promise,
      );
      await openRotation();
      const page = await layOut('dashpay-contact', 8);
      await rotate();
      await page.scroll(away);
      await settle(() => end().then(payment.resolve, payment.reject));

      expect(await page.sees(`dashpay.detail.rotate.${kind}`)).toBe(true);
      expect(await page.sees('dashpay.detail.rotate')).toBe(true);
    },
  );

  test('should show what was already sent before a tap that pays again, with the button last on the screen', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('alreadySent');
    await openRotation();
    const page = await layOut('dashpay-contact', 6);
    await page.scrollToEndAt('dashpay.detail.rotate');
    await press('dashpay.detail.rotate');
    expect(await page.sees('dashpay.detail.rotate.confirm')).toBe(true);
    await press('dashpay.detail.rotate.confirm');

    expect(await page.sees('dashpay.detail.rotate.alreadySent')).toBe(true);
    expect(await page.sees('dashpay.detail.rotate.sync')).toBe(true);
    expect(await page.sees('dashpay.detail.rotate')).toBe(true);
  });

  test('should show the answer first where the button does not fit beside it', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockResolvedValue('alreadySent');
    await openRotation();
    const page = await layOut('dashpay-contact', 2);
    await rotate();

    expect(await page.sees('dashpay.detail.rotate.alreadySent')).toBe(true);
    expect(await page.sees('dashpay.detail.rotate')).toBe(false);
  });

  test('should not move the page for an answer in view, nor for one that was there', async () => {
    await openRotation();
    const page = await layOut('dashpay-contact', 100);
    await rotate();
    expect(await page.sees('dashpay.detail.rotate.sent')).toBe(true);
    expect(page.scrolls).toStrictEqual([]);

    // Opened again with the answer still to tell, then left for another tab and shown again.
    await press('back-button');
    await open('dashpay-contact', { contactId: BOB });
    const again = await layOut('dashpay-contact', 4);
    await frame();
    await press('tab-sync');
    await press('tab-dashpay');
    await frame();
    expect(allByTestId('dashpay.detail.rotate.sent')).not.toHaveLength(0);
    expect(again.scrolls).toStrictEqual([]);
  });

  test('should scroll to the answer of one that ran before the page was opened', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValue(payment.promise);
    await openRotation();
    await rotate();
    await press('back-button');
    await open('dashpay-contact', { contactId: BOB });
    const page = await layOut('dashpay-contact', 6);
    await page.scroll(600);
    await settle(() => payment.resolve('sent'));

    expect(await page.sees('dashpay.detail.rotate.sent')).toBe(true);
    expect(await page.sees('dashpay.detail.rotate')).toBe(true);
  });

  test('should show the answer that came while another tab was shown once the page is back', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValue(payment.promise);
    await openRotation();
    const page = await layOut('dashpay-contact', 6);
    await rotate();
    await page.scroll(600);
    const before = page.scrolls.length;
    await press('tab-sync');
    await settle(() => payment.resolve('alreadySent'));
    await frame();
    expect(page.scrolls).toHaveLength(before);

    await press('tab-dashpay');
    expect(await page.sees('dashpay.detail.rotate.alreadySent')).toBe(true);
    expect(page.scrolls).toHaveLength(before + 1);
  });
});

describe("what the output of the call's own button says", () => {
  const NOTHING_NEW = {
    rotation:
      'This contact already has a newer private address from this identity. Nothing new was sent, and nothing was paid. Once requests are synced, asking again sends another one, which is paid for.',
    first:
      'This contact already has your request. Nothing new was sent, and nothing was paid.',
  };
  const answer = () => output('sendKeyExchangeContactRequest');

  test.each(['rotation', 'first'] as const)(
    'should say beside alreadySent that a %s sent nothing new and paid nothing',
    async intent => {
      const payment = deferred<string>();
      nativeModule.sendKeyExchangeContactRequest.mockReturnValue(
        payment.promise,
      );
      await open('contacts');
      await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
      await press(`sendKeyExchangeContactRequest-intent-${intent}`);
      await press('sendKeyExchangeContactRequest-button');
      // What is chosen meanwhile is not what was asked for.
      await press(
        `sendKeyExchangeContactRequest-intent-${
          intent === 'first' ? 'rotation' : 'first'
        }`,
      );
      await settle(() => payment.resolve('alreadySent'));

      expect(answer()).toStrictEqual({
        call: 1,
        ok: true,
        value: 'alreadySent',
        note: NOTHING_NEW[intent],
      });
    },
  );

  test('should add nothing to one that was sent', async () => {
    await open('contacts');
    await type('sendKeyExchangeContactRequest-recipientId-input', BOB);
    await press('sendKeyExchangeContactRequest-intent-rotation');
    await press('sendKeyExchangeContactRequest-button');

    expect(answer()).toStrictEqual({ call: 1, ok: true, value: 'sent' });
  });
});

describe('where a first request and a reply are told', () => {
  const dismiss = jest.spyOn(Keyboard, 'dismiss');
  beforeEach(() => dismiss.mockClear());
  afterAll(() => dismiss.mockRestore());

  test('should close the keyboard on Send, and scroll to a refusal below the button', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(120, 'notSent'),
    );
    await openAddContact();
    expect(dismiss).not.toHaveBeenCalled();
    const page = await layOut('dashpay-add-contact', 5);
    await page.scrollToEndAt('dashpay.addContact.send');
    await press('dashpay.addContact.send');

    expect(dismiss).toHaveBeenCalled();
    expect(await page.sees('dashpay.addContact.error')).toBe(true);
    expect(await page.sees('dashpay.addContact.send')).toBe(true);
  });

  test('should scroll to a refusal of the read before the send', async () => {
    await openAddContact();
    nativeModule.syncKeyExchangeContactRequests.mockRejectedValue(
      rejection(6, 'maybeSent', 'no node answered'),
    );
    nativeModule.contactRequestRoute.mockRejectedValue(
      rejection(74, 'notSent'),
    );
    const page = await layOut('dashpay-add-contact', 6);
    await page.scroll(600);
    await press('dashpay.addContact.send');

    expect(sends()).toHaveLength(0);
    expect(await page.sees('dashpay.addContact.error')).toBe(true);
    expect(await page.sees('dashpay.addContact.send')).toBe(true);
  });

  test.each(['sent', 'alreadySent'])(
    'should scroll to the notice that one was %s, and to a question',
    async outcome => {
      nativeModule.sendKeyExchangeContactRequest.mockResolvedValue(outcome);
      await openAddContact();
      requestWaits();
      const page = await layOut('dashpay-add-contact', 8);
      await page.scrollToEndAt('dashpay.addContact.send');
      await press('dashpay.addContact.send');
      expect(await page.sees('dashpay.addContact.collision.accept')).toBe(true);
      expect(await page.sees('dashpay.addContact.collision.cancel')).toBe(true);

      await page.scroll(0);
      await press('dashpay.addContact.collision.continue');
      expect(await page.sees('dashpay.addContact.submitted.done')).toBe(true);
    },
  );

  test('should scroll to one that may be paid for, and to the answer of the wallet asked again', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(18, 'maybeSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    const page = await layOut('dashpay-add-contact', 12);
    await press('dashpay.addContact.submitted.done');
    expect(await page.sees('dashpay.addContact.pending')).toBe(true);

    await page.scroll(0);
    await press('dashpay.addContact.retryHeld');
    expect(await page.sees('dashpay.addContact.retryHeld.confirm')).toBe(true);
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(120, 'notSent'),
    );
    await page.scroll(0);
    dismiss.mockClear();
    await press('dashpay.addContact.retryHeld.confirm');
    expect(dismiss).toHaveBeenCalled();
    expect(await page.sees('dashpay.addContact.error')).toBe(true);
  });

  test('should not move Add contact for what is said of another recipient typed in', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValue(
      rejection(120, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await type('dashpay.addContact.idInput', '33'.repeat(32));
    const page = await layOut('dashpay-add-contact', 4);
    await type('dashpay.addContact.idInput', BOB);
    await frame();

    expect(isShown('dashpay.addContact.error')).toBe(true);
    expect(page.scrolls).toStrictEqual([]);
  });

  test('should scroll to the question before a reply, then to what the reply came to', async () => {
    requestWaits();
    await openRequest();
    const page = await layOut('dashpay-request', 6);
    await page.scrollToEndAt('dashpay.request.accept');
    await press('dashpay.request.accept');
    expect(await page.sees('dashpay.request.keyExchange.accept')).toBe(true);

    await page.scroll(600);
    nativeModule.acceptContactRequestThroughKeyExchange.mockRejectedValueOnce(
      rejection(120, 'notSent'),
    );
    await press('dashpay.request.keyExchange.accept');
    expect(await page.sees('dashpay.request.message')).toBe(true);
    expect(await page.sees('dashpay.request.accept')).toBe(true);

    await press('dashpay.request.accept');
    await page.scroll(600);
    await press('dashpay.request.keyExchange.accept');
    expect(await page.sees('dashpay.request.sent')).toBe(true);
    expect(await page.sees('dashpay.request.accept')).toBe(true);
  });

  test.each([
    ['sendContactRequest', 'contacts'],
    ['sendPrivateContactRequest', 'contacts'],
    ['sendKeyExchangeContactRequest', 'contacts'],
    ['acceptContactRequestThroughKeyExchange', 'contacts'],
    ['acceptContactRequest', 'contacts'],
    ['acceptPrivateContactRequest', 'dashpay-request'],
    ['setContactInfo', 'dashpay-contact'],
    ['sendDashPayPayment', 'dashpay-contact'],
  ])(
    'should close the keyboard for %s, and scroll to what it came to',
    async (call, on) => {
      await open(on, { contactId: BOB });
      const page = await layOut(on, 8);
      await page.scrollToEndAt(`${call}-button`);
      await press(`${call}-button`);

      expect(dismiss).toHaveBeenCalled();
      expect(await page.sees(`${call}-output`)).toBe(true);
      expect(await page.sees(`${call}-button`)).toBe(true);
    },
  );

  test('should leave the page alone for a call that pays nothing', async () => {
    await open('contacts');
    const page = await layOut('contacts', 8);
    await press('contactLists-button');
    await frame();

    expect(dismiss).not.toHaveBeenCalled();
    expect(page.scrolls).toStrictEqual([]);
  });
});

/** `colourOf` for the text on Add contact that starts with `words`, which has no testID. */
function colourOfWords(words: string): string | undefined {
  const [shown] = screen('dashpay-add-contact').findAll(
    node =>
      (node.type as unknown) === 'Text' && textContent(node).startsWith(words),
  );
  const colour = StyleSheet.flatten(shown.props.style)?.color;
  return Object.entries(light).find(([, value]) => value === colour)?.[0];
}

describe('the colour of what is said', () => {
  const [REFUSED, MAY_BE_PAID] = ['error', 'running'];
  const SAID = 'text';

  test.each([
    ['sent', () => Promise.resolve('sent'), SAID],
    ['alreadySent', () => Promise.resolve('alreadySent'), SAID],
    ['message', () => Promise.reject(rejection(128, 'notSent')), REFUSED],
    ['message', () => Promise.reject(rejection(71, 'notSent')), REFUSED],
    ['message', () => Promise.reject(rejection(18, 'maybeSent')), MAY_BE_PAID],
    ['message', () => Promise.reject(rejection(71, 'maybeSent')), MAY_BE_PAID],
    ['message', () => Promise.reject(rejection(null, null)), MAY_BE_PAID],
  ] as [string, () => Promise<string>, string][])(
    'should tell a rotation that ends as %s from the others (case %#)',
    async (kind, end, colour) => {
      freeWallet({ sentBefore: true });
      nativeModule.sendKeyExchangeContactRequest.mockImplementation(end);
      await openRotation();
      await rotate();

      expect(colourOf(`dashpay.detail.rotate.${kind}`)).toBe(colour);
    },
  );

  test('should show a rotation the read before it stopped as a refusal, and a hold as one that waits', async () => {
    freeWallet({ sentBefore: true });
    await openRotation();
    nativeModule.contactRequestRoute.mockResolvedValue('classical');
    await rotate();
    expect(sends()).toHaveLength(0);
    expect(colourOf('dashpay.detail.rotate.message')).toBe(REFUSED);

    heldThroughKeyExchange();
    isUnsettled();
    await press('dashpay.detail.rotate.check');
    expect(colourOf('dashpay.detail.rotate.message')).toBe(MAY_BE_PAID);
  });

  test('should show a refusal of a first request in red, and one that may be paid for in amber', async () => {
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(120, 'notSent'),
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    expect(colourOf('dashpay.addContact.error')).toBe(REFUSED);

    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(18, 'maybeSent'),
    );
    await press('dashpay.addContact.send');
    expect(colourOfWords('This may have gone through.')).toBe(MAY_BE_PAID);
    await press('dashpay.addContact.submitted.done');
    expect(colourOf('dashpay.addContact.pending')).toBe(MAY_BE_PAID);

    // Asked again: a refusal is one, beside what still waits.
    nativeModule.sendKeyExchangeContactRequest.mockRejectedValueOnce(
      rejection(120, 'notSent'),
    );
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
    expect(colourOf('dashpay.addContact.pending')).toBe(MAY_BE_PAID);
    expect(colourOf('dashpay.addContact.error')).toBe(REFUSED);
  });

  test.each(['sent', 'alreadySent'])(
    'should show the notice that a first request was %s in no colour',
    async outcome => {
      nativeModule.sendKeyExchangeContactRequest.mockResolvedValue(outcome);
      await openAddContact();
      await press('dashpay.addContact.send');

      expect(
        colourOfWords(
          outcome === 'sent'
            ? 'Your private request to'
            : 'This contact already',
        ),
      ).toBe('muted');
    },
  );

  test('should show a reply that was answered before in no colour, and a refused one in red', async () => {
    await openRequest();
    nativeModule.contactLists.mockResolvedValue({
      incoming: [],
      outgoing: [],
      established: [BOB],
    });
    await press('dashpay.request.accept');
    expect(text('dashpay.request.message')).toContain('answered before');
    expect(colourOf('dashpay.request.message')).toBe(SAID);

    requestWaits();
    nativeModule.contactRequestRoute.mockResolvedValueOnce('classical');
    await press('dashpay.request.accept');
    expect(text('dashpay.request.message')).toContain('acceptContactRequest');
    expect(colourOf('dashpay.request.message')).toBe(SAID);

    nativeModule.acceptContactRequestThroughKeyExchange
      .mockRejectedValueOnce(rejection(120, 'notSent'))
      .mockRejectedValueOnce(rejection(18, 'maybeSent'))
      .mockRejectedValueOnce(rejection(120, 'notSent'))
      .mockResolvedValueOnce(undefined);
    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    expect(colourOf('dashpay.request.message')).toBe(REFUSED);

    await press('dashpay.request.accept');
    await press('dashpay.request.keyExchange.accept');
    expect(colourOf('dashpay.request.message')).toBe(MAY_BE_PAID);

    await press('dashpay.request.retryHeld');
    await press('dashpay.request.retryHeld.confirm');
    expect(colourOf('dashpay.request.message')).toBe(MAY_BE_PAID);
    expect(colourOf('dashpay.request.retryAnswer')).toBe(REFUSED);

    await press('dashpay.request.retryHeld');
    await press('dashpay.request.retryHeld.confirm');
    expect(colourOf('dashpay.request.sent')).toBe(SAID);
  });

  test.each([
    ['sent', () => Promise.resolve('sent'), SAID],
    ['already sent', () => Promise.resolve('alreadySent'), SAID],
    ['refused', () => Promise.reject(rejection(120, 'notSent')), REFUSED],
    [
      'maybe paid for',
      () => Promise.reject(rejection(18, 'maybeSent')),
      MAY_BE_PAID,
    ],
  ] as [string, () => Promise<string>, string][])(
    'should tell on the other screens a request that was %s from the others',
    async (_name, end, colour) => {
      nativeModule.sendKeyExchangeContactRequest.mockImplementation(end);
      await openAddContact();
      await press('dashpay.addContact.send');
      await press('back-button');
      await open('dashpay-contact-list');

      expect(colourOf('dashpay.privateRequest.notice')).toBe(colour);
    },
  );
});

describe('the keyboard over a form', () => {
  const HEIGHT = 10 * ROW;
  const platform = Platform.OS;
  const setPlatform = (os: typeof Platform.OS) =>
    Object.defineProperty(Platform, 'OS', {
      configurable: true,
      get: () => os,
    });
  afterEach(async () => {
    setPlatform(platform);
    await keyboard(null, HEIGHT);
  });

  /** The native scroll view of the form. */
  const form = () =>
    screen('dashpay-add-contact').find(
      node => (node.type as unknown) === 'RCTScrollView',
    ).props;
  /** How much further than its end the form can be scrolled. */
  const roomBelow = () =>
    StyleSheet.flatten(form().contentContainerStyle)?.paddingBottom;

  test('should let the form scroll free of a keyboard that lies over the page, on Android', async () => {
    setPlatform('android');
    await openAddContact();
    expect(roomBelow()).toBe(0);
    await keyboard(HEIGHT - 70, HEIGHT);
    expect(roomBelow()).toBe(70);
    await keyboard(null, HEIGHT);
    expect(roomBelow()).toBe(0);
  });

  test('should leave no room on an Android that makes the page smaller for the keyboard', async () => {
    setPlatform('android');
    await openAddContact();
    const page = await layOut('dashpay-add-contact', 10);
    // The keyboard is told first, the smaller page after it.
    await keyboard(HEIGHT - 70, HEIGHT);
    await page.resize(HEIGHT - 70);
    expect(roomBelow()).toBe(0);
  });

  test('should leave room on a form that is opened, or shown again, under an open keyboard', async () => {
    setPlatform('android');
    await openAddContact();
    await press('tab-sync');
    await keyboard(HEIGHT - 70, HEIGHT);
    expect(roomBelow()).toBe(0);
    await press('tab-dashpay');
    expect(roomBelow()).toBe(70);
  });

  test('should leave it to iOS to let the form scroll free of the keyboard', async () => {
    await openAddContact();
    await keyboard(HEIGHT - 70, HEIGHT);
    expect(form().automaticallyAdjustKeyboardInsets).toBe(true);
    expect(roomBelow()).toBeUndefined();

    await press('tab-sync');
    expect(form().automaticallyAdjustKeyboardInsets).toBe(false);
  });

  test.each(['ios', 'android'] as const)(
    'should show an answer above a keyboard that was opened again meanwhile, on %s',
    async os => {
      setPlatform(os);
      const payment = deferred<string>();
      nativeModule.sendKeyExchangeContactRequest.mockReturnValue(
        payment.promise,
      );
      await openAddContact();
      const page = await layOut('dashpay-add-contact', 10);
      await press('dashpay.addContact.send');
      await page.scroll(0);
      await keyboard(4 * ROW, HEIGHT);
      await settle(() => payment.reject(rejection(120, 'notSent')));

      expect(await page.sees('dashpay.addContact.error', 4)).toBe(true);
      expect(await page.sees('dashpay.addContact.send', 4)).toBe(true);
    },
  );
});

describe('a request from a contact code', () => {
  const codeSends = () =>
    nativeCalls().sendKeyExchangeContactRequestFromCode ?? [];
  const WITH_PROOF =
    'Sent, with the proof that it came from their code. They have to accept it.';
  const WITHOUT_PROOF = 'Sent. They will see it as an ordinary request.';
  const MOVED =
    'The username of this code belongs to somebody else now. Scan the code again to see whom a request would go to.';

  beforeEach(() => ownsCode());

  test('should go from the code, to the owner that was shown, only on a tap', async () => {
    const made: string[] = [];
    (
      [
        ['contactCodeUsername', 'bob'],
        ['resolveName', BOB],
        ['syncKeyExchangeContactRequests', COMPLETE],
        ['contactRequestRoute', 'keyExchange'],
        [
          'sendKeyExchangeContactRequestFromCode',
          { outcome: 'sent', hasContactCodeProof: true },
        ],
      ] as const
    ).forEach(([call, answer]) =>
      nativeModule[call].mockImplementation(async () => {
        made.push(call);
        return answer;
      }),
    );
    await readCode(` ${CODE}\n`);

    expect(made).toStrictEqual([
      'contactCodeUsername',
      'resolveName',
      'syncKeyExchangeContactRequests',
      'contactRequestRoute',
    ]);
    expect(nativeCalls().contactCodeUsername).toStrictEqual([[CODE]]);
    expect(nativeCalls().resolveName).toStrictEqual([['m', 'w', 'bob']]);
    expect(text('dashpay.qr.route.note')).toMatch(
      /paid from this wallet's shielded balance.* bob \(identity 3JF3sEqM796h…\) has to accept it\.$/,
    );
    expect(isOff('dashpay.qr.send')).toBe(false);

    await press('dashpay.qr.send');
    expect(codeSends()).toStrictEqual([
      ['m', 'w', { account: 0, senderId: OURS, recipientId: BOB, code: CODE }],
    ]);
    expect(sends()).toHaveLength(0);
  });

  test.each([
    [
      true,
      WITH_PROOF,
      `was ${WITH_PROOF[0].toLowerCase()}${WITH_PROOF.slice(1)}`,
    ],
    [
      false,
      WITHOUT_PROOF,
      `was ${WITHOUT_PROOF[0].toLowerCase()}${WITHOUT_PROOF.slice(1)}`,
    ],
    [null, 'Your private request to bob was sent.', 'was sent.'],
  ])(
    'should say whether it carries the proof as the wallet does: %s',
    async (hasContactCodeProof, said_, line) => {
      nativeModule.sendKeyExchangeContactRequestFromCode.mockResolvedValue({
        outcome: 'sent',
        hasContactCodeProof,
      });
      await readCode();
      await press('dashpay.qr.send');
      const page = textContent(screen('dashpay-add-from-qr'));
      expect(page).toContain(said_);
      [WITH_PROOF, WITHOUT_PROOF]
        .filter(other => other !== said_)
        .forEach(other => expect(page).not.toContain(other));

      await press('tab-dashpay');
      while (!isShown('home-dashpay')) {
        await press('back-button');
      }
      expect(text('dashpay.privateRequest.notice')).toBe(
        `Your private request to bob ${line}`,
      );
      // The code has a key in it.
      expect(textContent(allByTestId('home-dashpay')[0])).not.toContain(
        'secret',
      );
    },
  );

  test('should say of one that was sent before that nothing was paid, whatever its proof', async () => {
    nativeModule.sendKeyExchangeContactRequestFromCode.mockResolvedValue({
      outcome: 'alreadySent',
      hasContactCodeProof: false,
    });
    await readCode();
    await press('dashpay.qr.send');
    const page = textContent(screen('dashpay-add-from-qr'));
    expect(page).toContain('This contact already has your request.');
    expect(page).not.toContain(WITHOUT_PROOF);
  });

  test.each<[string, () => void, string]>([
    [
      'the wallet refuses the code',
      () =>
        nativeModule.contactCodeUsername.mockRejectedValue(
          rejection(3, 'notSent', 'the key was cut'),
        ),
      'This contact code could not be read, so nothing was sent. the key was cut',
    ],
    [
      'nobody has the name',
      () => ownsCode(null),
      "bob couldn't be found. Nothing was sent.",
    ],
    [
      'the name cannot be looked up',
      () =>
        nativeModule.resolveName.mockRejectedValue(
          rejection(6, 'notSent', 'no node answered'),
        ),
      'bob could not be looked up, so nothing was sent. Try again. no node answered',
    ],
  ])('should ask nothing further where %s', async (_why, says, message) => {
    says();
    await readCode();
    expect(text('dashpay.qr.refused')).toBe(message);
    expect(isShown('dashpay.qr.send')).toBe(false);
    expect(nativeCalls().contactRequestRoute).toBeUndefined();
    expect(nativeCalls().syncKeyExchangeContactRequests).toBeUndefined();
  });

  test('should leave an older request to its own button, and say nothing of a proof', async () => {
    nativeModule.contactRequestRoute.mockResolvedValue('classical');
    await readCode();
    expect(text('dashpay.qr.route.note')).toBe(
      'The owner of this code is reached with an older contact request. Send it with sendContactRequestFromQr below.',
    );
    expect(isOff('dashpay.qr.send')).toBe(true);

    await press('sendContactRequestFromQr-button');
    await press('sendContactRequestFromQr-shieldedAddress-leaveOut');
    await press('sendContactRequestFromQr-button');
    expect(nativeCalls().sendContactRequestFromQr).toStrictEqual([
      ['m', 'w', OURS, CODE, 'first', null],
      ['m', 'w', OURS, CODE, 'first', 'leaveOut'],
    ]);
    expect(textContent(screen('dashpay-add-from-qr'))).not.toMatch(
      /with the proof|ordinary request/,
    );
    expect(codeSends()).toHaveLength(0);
  });

  test('should drop what was read of a code that was changed meanwhile', async () => {
    const owner = deferred<string>();
    nativeModule.resolveName.mockReturnValueOnce(owner.promise);
    await readCode();
    await type('dashpay.qr.code', 'dash:?du=carol&dapk=other');
    await settle(() => owner.resolve(BOB));
    expect(isShown('dashpay.qr.send')).toBe(false);
    expect(nativeCalls().contactRequestRoute).toBeUndefined();
  });

  test.each([
    ['before', true],
    ['after', false],
  ])(
    'should be read anew where its text was changed and is back, also where the read before ended %s that',
    async (_when, isBefore) => {
      const owner = deferred<string>();
      nativeModule.resolveName.mockReturnValueOnce(owner.promise);
      await readCode();
      expect(isOff('dashpay.qr.read')).toBe(true);
      await type('dashpay.qr.code', 'dash:?du=carol&dapk=other');
      if (isBefore) {
        await settle(() => owner.resolve(BOB));
      }
      await type('dashpay.qr.code', CODE);
      if (!isBefore) {
        await settle(() => owner.resolve(BOB));
      }
      expect(isShown('dashpay.qr.reading')).toBe(false);
      expect(isShown('dashpay.qr.send')).toBe(false);
      expect(isOff('dashpay.qr.read')).toBe(false);

      await press('dashpay.qr.read');
      expect(isOff('dashpay.qr.send')).toBe(false);
    },
  );

  describe('whose username belongs to somebody else by now', () => {
    const CAROL = '33'.repeat(32);
    const moved = () =>
      nativeModule.sendKeyExchangeContactRequestFromCode.mockRejectedValueOnce(
        rejection(86, 'notSent', 'belongs to identity x'),
      );

    test('should say so, and send to nobody until the code was read again', async () => {
      moved();
      await readCode();
      await press('dashpay.qr.send');
      expect(text('dashpay.qr.error')).toBe(`Nothing was sent. ${MOVED}`);
      expect(isOff('dashpay.qr.send')).toBe(true);
      expect(codeSends()).toHaveLength(1);

      ownsCode(CAROL);
      await press('dashpay.qr.read');
      expect(isOff('dashpay.qr.send')).toBe(false);
      await press('dashpay.qr.send');
      expect(codeSends().map(([, , args]) => args)).toStrictEqual([
        { account: 0, senderId: OURS, recipientId: BOB, code: CODE },
        { account: 0, senderId: OURS, recipientId: CAROL, code: CODE },
      ]);
    });

    test.each([
      ['its text', 'dashpay.qr.code', 'dash:?du=carol&dapk=other', CODE],
      ['the identity', 'session-identityId-input', CAROL, OURS],
    ])(
      'should show the earlier owner no more where %s was changed and is back',
      async (_what, field, other, back) => {
        moved();
        await readCode();
        await press('dashpay.qr.send');
        await type(field, other);
        await type(field, back);
        expect(isShown('dashpay.qr.send')).toBe(false);

        ownsCode(CAROL);
        await press('dashpay.qr.read');
        await press('dashpay.qr.send');
        expect(
          codeSends().map(
            ([, , args]) => (args as { recipientId: string }).recipientId,
          ),
        ).toStrictEqual([BOB, CAROL]);
      },
    );

    test('should be sent from again once it was read again and names the same one', async () => {
      moved();
      await readCode();
      await press('dashpay.qr.send');
      await press('dashpay.qr.read');
      expect(isShown('dashpay.qr.error')).toBe(false);
      expect(isOff('dashpay.qr.send')).toBe(false);
    });

    test('should not be turned on again by a Check, and stand in the way of no request that is sent by the id', async () => {
      moved();
      await readCode();
      await press('dashpay.qr.send');
      expect(isOff('dashpay.qr.check')).toBe(true);

      await open('dashpay-add-contact');
      await type('dashpay.addContact.idInput', BOB);
      expect(isOff('dashpay.addContact.check')).toBe(false);
      await press('dashpay.addContact.check');
      expect(isOff('dashpay.addContact.send')).toBe(false);
      await open('dashpay-add-from-qr');
      expect(isOff('dashpay.qr.send')).toBe(true);
      expect(text('dashpay.qr.error')).toBe(`Nothing was sent. ${MOVED}`);

      // It can be theirs again.
      await press('dashpay.qr.read');
      expect(isOff('dashpay.qr.send')).toBe(false);
    });

    test('should keep the hold of an earlier request that may have been sent', async () => {
      nativeModule.sendKeyExchangeContactRequestFromCode.mockImplementationOnce(
        mayLand(rejection(18, 'maybeSent')),
      );
      await readCode();
      await press('dashpay.qr.send');
      await press('dashpay.qr.submitted.done');
      moved();
      await press('dashpay.qr.retryHeld');
      await press('dashpay.qr.retryHeld.confirm');

      expect(textContent(screen('dashpay-add-from-qr'))).toContain(
        `Nothing new was sent. ${MOVED}`,
      );
      expect(text('dashpay.qr.pending')).toMatch(/may have gone through/);
      expect(contactRequests.current().unsettled.has(KEY)).toBe(true);
      await press('dashpay.qr.read');
      expect(isOff('dashpay.qr.send')).toBe(true);
    });
  });

  test('should hold the contact on every page while it may have been sent, and be asked about again from the same code', async () => {
    nativeModule.sendKeyExchangeContactRequestFromCode.mockImplementationOnce(
      mayLand(rejection(18, 'maybeSent')),
    );
    await readCode();
    await press('dashpay.qr.send');
    await press('dashpay.qr.submitted.done');
    expect(isOff('dashpay.qr.send')).toBe(true);
    await press('dashpay.qr.read');
    expect(isOff('dashpay.qr.send')).toBe(true);

    await openAddContact();
    expect(isOff('dashpay.addContact.send')).toBe(true);
    await press('dashpay.addContact.retryHeld');
    await press('dashpay.addContact.retryHeld.confirm');
    expect(sends()).toHaveLength(0);
    expect(codeSends()).toHaveLength(2);
    expect(codeSends()[1]).toStrictEqual(codeSends()[0]);
    expect(textContent(screen('dashpay-add-contact'))).toContain(WITH_PROOF);
  });

  test('should say of one that is found when asked about again what the wallet says of it', async () => {
    nativeModule.sendKeyExchangeContactRequestFromCode.mockImplementationOnce(
      mayLand(rejection(18, 'maybeSent')),
    );
    await readCode();
    await press('dashpay.qr.send');
    await press('dashpay.qr.submitted.done');
    nativeModule.sendKeyExchangeContactRequestFromCode.mockResolvedValue({
      outcome: 'alreadySent',
      hasContactCodeProof: true,
    });
    await press('dashpay.qr.retryHeld');
    await press('dashpay.qr.retryHeld.confirm');
    expect(textContent(screen('dashpay-add-from-qr'))).toContain(WITH_PROOF);
  });

  test('should still go from the code where the owner sent a request first, and the user goes on', async () => {
    requestWaits();
    await readCode();
    await press('dashpay.qr.send');
    expect(codeSends()).toHaveLength(0);
    await press('dashpay.qr.collision.continue');
    expect(codeSends()).toHaveLength(1);
    expect(sends()).toHaveLength(0);
  });

  test('should count as possibly sent where the answer cannot be understood', async () => {
    nativeModule.sendKeyExchangeContactRequestFromCode.mockResolvedValue(null);
    await readCode();
    await press('dashpay.qr.send');
    expect(textContent(screen('dashpay-add-from-qr'))).toContain(
      'This may have gone through.',
    );
    expect(contactRequests.current().unsettled.has(KEY)).toBe(true);
  });

  test('should be offered to nobody a request runs to, wherever that began', async () => {
    const payment = deferred<string>();
    nativeModule.sendKeyExchangeContactRequest.mockReturnValueOnce(
      payment.promise,
    );
    await openAddContact();
    await press('dashpay.addContact.send');
    await readCode();
    expect(isOff('dashpay.qr.send')).toBe(true);
    expect(text('dashpay.qr.running')).toContain(
      'Sending your private request',
    );
    await settle(() => payment.resolve('sent'));
    expect(codeSends()).toHaveLength(0);
  });

  test('should be one at a time from its own button too, and say there what the wallet says', async () => {
    const payment = deferred<unknown>();
    nativeModule.sendKeyExchangeContactRequestFromCode.mockReturnValueOnce(
      payment.promise,
    );
    await open('dashpay-add-from-qr');
    await type('dashpay.qr.code', CODE);
    await type('sendKeyExchangeContactRequestFromCode-recipientId-input', BOB);
    await press('sendKeyExchangeContactRequestFromCode-button');
    await press('sendKeyExchangeContactRequestFromCode-button');
    expect(codeSends()).toHaveLength(1);
    await settle(() =>
      payment.resolve({ outcome: 'sent', hasContactCodeProof: false }),
    );
    expect(text('sendKeyExchangeContactRequestFromCode-output')).toContain(
      WITHOUT_PROOF,
    );
  });
});

describe('what a call says of the request before it goes out', () => {
  const PUBLIC =
    'This request is public: anybody can see on chain which two identities it connects.';
  const note = (key: string, call: string) =>
    textContent(allByTestId(`${call}-section`, screen(key))[0]);

  test.each([
    ['contacts', 'sendContactRequest'],
    ['dashpay-add-from-qr', 'sendContactRequestFromQr'],
  ])('should be that it is public, on %s for %s', async (key, call) => {
    await open(key);
    expect(note(key, call)).toContain(PUBLIC);
  });

  test.each([
    ['contacts', 'sendPrivateContactRequest'],
    ['contacts', 'sendKeyExchangeContactRequest'],
    ['dashpay-add-from-qr', 'sendKeyExchangeContactRequestFromCode'],
  ])(
    'should be that it is paid from the shielded account, on %s for %s',
    async (key, call) => {
      await open(key);
      expect(note(key, call)).toContain('Paid from the shielded account');
      expect(note(key, call)).not.toContain('public');
    },
  );
});

describe('the contact code an identity shows', () => {
  const shown = (over: Record<string, unknown> = {}) => ({
    code: CODE,
    kind: 'keyExchangeRequest',
    validUntil: 1_798_243_200,
    recorded: true,
    ...over,
  });
  const show = async (over?: Record<string, unknown>) => {
    nativeModule.showContactCode.mockResolvedValue(shown(over));
    await open('dashpay-profile');
    await press('showContactCode-button');
  };

  test('should stand with what a scan of it does, and until when it is valid', async () => {
    await show();
    expect(isShown('dashpay.profile.qr')).toBe(true);
    expect(text('dashpay.profile.qrKind')).toBe(
      'Scan to send me a private contact request. Requests that came from your code are shown first, and nothing is paid without a tap.',
    );
    const time = new Date(1_798_243_200_000).toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
    });
    expect(text('dashpay.profile.qrValidUntil')).toBe(`Valid until ${time}.`);
    expect(isShown('dashpay.profile.qrNotRecorded')).toBe(false);

    await type('session-identityId-input', BOB);
    expect(isShown('dashpay.profile.qr')).toBe(false);
  });

  test('should be shown without a record too, with a line that its requests arrive as ordinary ones', async () => {
    await show({ recorded: false });
    expect(isShown('dashpay.profile.qr')).toBe(true);
    expect(text('dashpay.profile.qrNotRecorded')).toContain(
      'requests from it will arrive as ordinary ones here',
    );
  });

  test('should miss no record where it is for the older requests, which have none', async () => {
    await show({ kind: 'olderRequest', recorded: false });
    expect(text('dashpay.profile.qrKind')).toBe(
      'Scan to send me a contact request. It is accepted automatically for 1 hour.',
    );
    expect(isShown('dashpay.profile.qrNotRecorded')).toBe(false);
  });
});

describe('the requests that came from the contact code', () => {
  const ids = ['55', '44', '33', '22'].map(byte => byte.repeat(32));
  const titles = () =>
    ids.map((_, index) => {
      const row = `incoming-requests-row-${index}`;
      return `${text(`${row}-title`).slice(0, 2)}${
        textContent(allByTestId(row)[0]).includes('From your code') ? '*' : ''
      }`;
    });
  const refresh = () => press('contactRequests-refresh-button');

  beforeEach(() => {
    nativeModule.inMemoryIdentityIds.mockResolvedValue([OURS]);
    nativeModule.dashPayContactRequests.mockResolvedValue(
      ids.map(id => storedRequest(id, false)),
    );
  });

  test('should stand first with their mark, each group in the order it had, and wait for a tap', async () => {
    // The wallet's order says nothing of time.
    nativeModule.contactRequestsFromCode.mockResolvedValue([
      ids[3].toUpperCase(),
      ids[1],
    ]);
    await open('dashpay-contact-list');
    await refresh();
    expect(nativeCalls().contactRequestsFromCode).toContainEqual([
      'm',
      'w',
      OURS,
    ]);
    expect(titles()).toStrictEqual(['44*', '22*', '55', '33']);
    expect(accepts()).toHaveLength(0);
    expect(nativeCalls().acceptContactRequest).toBeUndefined();

    await press('incoming-requests-row-0');
    expect(isShown('dashpay.request.accept')).toBe(true);
    expect(accepts()).toHaveLength(0);
  });

  test('should be asked for with every refresh and whenever the list is shown again, with no answer kept', async () => {
    nativeModule.contactRequestsFromCode.mockResolvedValue([ids[3]]);
    await open('dashpay-contact-list');
    expect(nativeCalls().contactRequestsFromCode).toBeUndefined();
    await refresh();
    expect(titles()[0]).toBe('22*');

    nativeModule.contactRequestsFromCode.mockResolvedValue([]);
    await press('incoming-requests-row-0');
    await press('back-button');
    expect(titles()).toStrictEqual(['55', '44', '33', '22']);
  });

  test('should be ordinary ones where the wallet cannot say, with nothing to warn about', async () => {
    nativeModule.contactRequestsFromCode.mockResolvedValue([ids[3]]);
    await open('dashpay-contact-list');
    await refresh();
    nativeModule.contactRequestsFromCode.mockRejectedValue(
      new Error('the store is closed'),
    );
    await refresh();
    expect(titles()).toStrictEqual(['55', '44', '33', '22']);
    expect(textContent(screen('dashpay-contact-list'))).not.toContain(
      'the store is closed',
    );
  });

  test('should follow the last ask, also where the one before ends after it', async () => {
    const older = deferred<string[]>();
    await open('dashpay-contact-list');
    nativeModule.contactRequestsFromCode.mockReturnValueOnce(older.promise);
    await refresh();
    nativeModule.contactRequestsFromCode.mockResolvedValue([ids[3]]);
    await refresh();
    await settle(() => older.resolve([]));
    expect(titles()[0]).toBe('22*');
  });

  test('should follow the last ask, also where its own button asked before and ends after it', async () => {
    const older = deferred<string[]>();
    await open('dashpay-contact-list');
    nativeModule.contactRequestsFromCode.mockReturnValueOnce(older.promise);
    await press('contactRequestsFromCode-button');
    nativeModule.contactRequestsFromCode.mockResolvedValue([ids[3]]);
    await refresh();
    await settle(() => older.resolve([ids[1]]));
    expect(titles()).toStrictEqual(['22*', '55', '44', '33']);

    // Its answer counts like any other where it is the last one.
    nativeModule.contactRequestsFromCode.mockResolvedValue([ids[1]]);
    await press('contactRequestsFromCode-button');
    expect(titles()).toStrictEqual(['44*', '55', '33', '22']);
    nativeModule.contactRequestsFromCode.mockRejectedValue(
      new Error('the store is closed'),
    );
    await press('contactRequestsFromCode-button');
    expect(titles()).toStrictEqual(['55', '44', '33', '22']);
    expect(text('contactRequestsFromCode-output')).toContain(
      'the store is closed',
    );
  });

  describe.each([
    ['time', { createdAtMillis: '1700000999000' }],
    ['proof', { autoAcceptProof: 'ab' }],
  ])(
    'with a row of another %s than the wallet was asked for',
    (_what, other) => {
      /** The sender of the last row sent another request. */
      const another = () =>
        nativeModule.dashPayContactRequests.mockResolvedValue(
          ids.map(id => ({
            ...storedRequest(id, false),
            ...(id === ids[3] ? other : {}),
          })),
        );

      beforeEach(async () => {
        nativeModule.contactRequestsFromCode.mockResolvedValue([
          ids[1],
          ids[3],
        ]);
        await open('dashpay-contact-list');
        await refresh();
        expect(titles()).toStrictEqual(['44*', '22*', '55', '33']);
        another();
      });

      test('should stay marked alone where the row is the same, until the wallet said it for these', async () => {
        const answer = deferred<string[]>();
        nativeModule.contactRequestsFromCode.mockReturnValueOnce(
          answer.promise,
        );
        await refresh();
        expect(titles()).toStrictEqual(['44*', '55', '33', '22']);
        await settle(() => answer.resolve([ids[3]]));
        expect(titles()).toStrictEqual(['22*', '55', '44', '33']);
      });

      test('should not be marked by the load of the rows alone, or by an answer that was asked for before it', async () => {
        const before = deferred<string[]>();
        nativeModule.contactRequestsFromCode.mockReturnValueOnce(
          before.promise,
        );
        await press('contactRequestsFromCode-button');
        await press('dashPayContactRequests-button');
        expect(titles()).toStrictEqual(['44*', '55', '33', '22']);
        await settle(() => before.resolve([ids[3]]));
        expect(titles()).toStrictEqual(['44*', '55', '33', '22']);
      });
    },
  );

  test('should not be listed or marked for a restored wallet by a button pressed before the deletion', async () => {
    const rows = deferred<unknown[]>();
    const answer = deferred<string[]>();
    await open('dashpay-contact-list');
    nativeModule.dashPayContactRequests.mockReturnValueOnce(rows.promise);
    await press('dashPayContactRequests-button');
    nativeModule.contactRequestsFromCode.mockReturnValue(answer.promise);
    await press('contactRequestsFromCode-button');
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => rows.resolve(ids.map(id => storedRequest(id, false))));
    await settle(() => answer.resolve([ids[3]]));
    const { rows: kept, fromCode } = contactRequestReads.current();
    expect([kept, fromCode]).toStrictEqual([{}, {}]);

    await open('dashpay-contact-list');
    expect(isShown('incoming-requests-row-0')).toBe(false);
  });

  test('should each have a mark of its own to be found by', async () => {
    nativeModule.contactRequestsFromCode.mockResolvedValue([ids[1], ids[3]]);
    await open('dashpay-contact-list');
    await refresh();
    [ids[1], ids[3]].forEach(id =>
      expect(text(`dashpay.request.fromCode.${id}`)).toBe('From your code'),
    );
  });

  test('should not be marked for a restored wallet by what the deleted one said', async () => {
    const answer = deferred<string[]>();
    await open('dashpay-contact-list');
    nativeModule.contactRequestsFromCode.mockResolvedValueOnce([ids[2]]);
    await refresh();
    expect(titles()[0]).toBe('33*');
    nativeModule.contactRequestsFromCode.mockReturnValue(answer.promise);
    await refresh();
    await open('wallet');
    await press('deleteWallet-button');
    await settle(() => answer.resolve([ids[3]]));

    expect(contactRequestReads.current().fromCode).toStrictEqual({});

    // Its rows are loaded alone, before the restored wallet was asked.
    await open('dashpay-contact-list');
    await press('dashPayContactRequests-button');
    expect(titles()).toStrictEqual(['55', '44', '33', '22']);
  });
});
