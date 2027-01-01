/**
 * From the wallet's answer about a contact to what every screen offers and says
 * (TEST_PLAN DP-26 to DP-29, DP-63, DP-65). The app has no rule of its own but that
 * nothing is offered while a call of this session runs.
 * ← SwiftExampleApp's `ContactStandingTests`.
 *
 * @format
 */
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type {
  LatestContactRequest,
  LatestContactRequests,
  PaymentDelivery,
} from '@dashevo/react-native-sdk';
import { nativeModule, resetNativeModule } from '../jest/nativeDashSdkMock';
import {
  finalNotice,
  leftToSay,
  requestLines,
  rotationNotice,
  showsRotation,
} from '../src/screens/dashpay/contactRequestNotices';
import {
  EARLIER_SETTLED_MESSAGE,
  EARLIER_UNSETTLED_MESSAGE,
  KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
  NOT_READ_YET_MESSAGE,
  PRIVATE_REQUEST_PENDING_MESSAGE,
  PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
  REQUESTS_USED_UP_MESSAGE,
  restoreFailedMessage,
  ROTATION_SETTLED_MESSAGE,
  SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
  STANDING_UNKNOWN_MESSAGE,
} from '../src/screens/dashpay/contactRequestOutcomes';
import {
  contactRequests,
  endOfSend,
  isUnsettled,
  offersOf,
  pairKey,
  standingOf,
} from '../src/screens/dashpay/contactRequests';
import type { RequestKind } from '../src/screens/dashpay/contactRequests';
import { waitOf } from '../src/screens/dashpay/contactStanding';

const pair = {
  managerId: 'm',
  walletId: 'w',
  identityId: '11'.repeat(32),
  contactId: '22'.repeat(32),
};
const KEY = pairKey(pair);
const SENTS: LatestContactRequest[] = ['none', 'olderType', 'keyExchange'];

function answers(rotation: string, sent: LatestContactRequest = 'none') {
  nativeModule.latestContactRequests.mockResolvedValue({
    sent,
    received: 'none',
    rotation,
  } as LatestContactRequests);
}

function isRestored(restored: boolean, failure: string | null = null) {
  nativeModule.privateContactReadiness.mockResolvedValue({
    privatePaymentsRestored: restored,
    privateStoreRead: true,
    unresolvedPrivatePayment: false,
    privatePaymentsRestoreFailed: failure !== null,
  });
  nativeModule.privatePaymentsRestoreFailure.mockResolvedValue(failure);
}

function names(held: 'public' | 'keyExchange' | 'older' | 'nothing') {
  nativeModule.publicContactRequestUnconfirmed.mockResolvedValue(
    held === 'public',
  );
  nativeModule.keyExchangeRequestPending.mockResolvedValue(
    held === 'keyExchange',
  );
  nativeModule.privatePairHeld.mockResolvedValue(
    held === 'older' || held === 'keyExchange',
  );
}

const NOTHING = { submit: false, accept: false, rotation: false };

const ask = () => contactRequests.ask(pair);
const state = () => contactRequests.current();
const offers = () => offersOf(state(), KEY);
const standing = () => standingOf(state(), KEY);
const page = (failure: string | null = null) =>
  rotationNotice(state(), KEY, failure);
const beside = (failure: string | null = null) =>
  leftToSay(state().ended[KEY], standing(), failure);

function rejection(code: number | null, delivery: PaymentDelivery | null) {
  return Object.assign(new Error('the wallet says why'), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: code === null ? 'bridge' : 'wallet',
      code,
      consensusCode: null,
      consensusKind: null,
      delivery,
      retryable: false,
      platformRefusal: false,
      message: 'the wallet says why',
    },
  });
}

/** A call that throws `error`, as the package gives it. */
async function ends(kind: RequestKind, error: unknown) {
  await contactRequests
    .track(
      { pair, kind, contactName: 'alice' },
      async () => {
        nativeModule.sendContactRequest.mockRejectedValueOnce(error);
        const sdk = jest.requireActual<
          typeof import('@dashevo/react-native-sdk')
        >('@dashevo/react-native-sdk');
        return sdk.sendContactRequest('m', 'w', {
          senderId: pair.identityId,
          recipientId: pair.contactId,
          intent: 'first',
        });
      },
      endOfSend,
    )
    .catch(() => undefined);
}

/** The ends that say that a request may be on its way. `may`: this one. */
const UNSETTLED: [string, () => unknown, boolean][] = [
  ['18, maybe sent', () => rejection(18, 'maybeSent'), true],
  ['no class', () => rejection(null, null), true],
  ['71, maybe sent', () => rejection(71, 'maybeSent'), true],
  ['71, not sent', () => rejection(71, 'notSent'), false],
  ['124, not sent', () => rejection(124, 'notSent'), false],
  ['76, not sent', () => rejection(76, 'notSent'), false],
];

beforeEach(() => {
  resetNativeModule();
  contactRequests.reset();
  isRestored(true);
  names('nothing');
});

describe('the controls', () => {
  test.each([
    ['possible', true, true],
    ['nothingToFollow', true, false],
    ['referencesUsedUp', true, false],
    // A send and an accept read on before they decide.
    ['notReadYet', true, false],
    ['earlierUnsettled', false, false],
    ['somethingNew', false, false],
  ])(
    'should offer what the wallet allows with %s: a request %s, a rotation %s',
    async (rotation, submit, rotates) => {
      for (const sent of SENTS) {
        answers(rotation, sent);
        await ask();
        expect(offers()).toStrictEqual({
          submit,
          // The wallet takes one of ours of any kind for the reply, and sends nothing.
          accept: submit && sent === 'none',
          rotation: rotates,
        });
      }
    },
  );

  test('should offer nothing where the wallet was not asked, or could not say', async () => {
    expect(standing().kind).toBe('notAsked');
    expect(offers()).toStrictEqual(NOTHING);
    nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
    await ask();
    expect(standing().kind).toBe('unknown');
    expect(offers()).toStrictEqual(NOTHING);
  });

  test('should offer nothing while a call runs, and say only that', async () => {
    answers('possible', 'keyExchange');
    await ask();
    contactRequests.track(
      { pair, kind: 'older' },
      () => new Promise(() => undefined),
    );
    await ask();
    expect(offers()).toStrictEqual(NOTHING);
    expect(page()).toMatchObject({ kind: 'running', offersSync: false });
    await expect(
      contactRequests.unlessBusy(pair, async () => 'made'),
    ).rejects.toThrow('Nothing new was sent.');
  });

  test('should count only an answer that was asked for since the last call began or ended', async () => {
    answers('possible', 'keyExchange');
    await ask();
    let finish: (value: string) => void = () => undefined;
    const call = contactRequests.track(
      { pair, kind: 'older' },
      () =>
        new Promise<string>(resolve => {
          finish = resolve;
        }),
    );
    expect(standing().kind).toBe('notAsked');
    finish('sent');
    await call;
    expect(standing().kind).toBe('notAsked');

    // Asked before the next one, answered after it.
    let answer: (value: unknown) => void = () => undefined;
    nativeModule.latestContactRequests.mockReturnValueOnce(
      new Promise(resolve => {
        answer = resolve;
      }),
    );
    const asked = ask();
    await contactRequests.track({ pair, kind: 'older' }, async () => 'sent');
    answer({ sent: 'none', received: 'none', rotation: 'possible' });
    await asked;
    expect(standing().kind).toBe('notAsked');
    await ask();
    expect(offers().rotation).toBe(true);
  });

  test('should leave a later call for the contact running where an earlier one ends', async () => {
    const running = (kind: RequestKind) => {
      let finish: (value: string) => void = () => undefined;
      const call = contactRequests.track(
        { pair, kind, contactName: 'alice' },
        () =>
          new Promise<string>(resolve => {
            finish = resolve;
          }),
        endOfSend,
      );
      return () => {
        finish('sent');
        return call;
      };
    };
    const endFirst = running('first');
    // Nothing in the app lets a second one begin meanwhile, which the end does not rely on.
    contactRequests.reset();
    const endReply = running('reply');
    await endFirst();
    expect(state().running[KEY].kind).toBe('reply');
    expect([state().ended, state().reads]).toStrictEqual([{}, {}]);
    await endReply();
    expect(state().running).toStrictEqual({});
    expect(state().ended[KEY].request.kind).toBe('reply');
  });

  test('should count no read for a request of a wallet that was deleted meanwhile', async () => {
    let finish: (value: string) => void = () => undefined;
    const call = contactRequests.track(
      { pair, kind: 'first', contactName: 'alice' },
      () =>
        new Promise<string>(resolve => {
          finish = resolve;
        }),
      endOfSend,
    );
    contactRequests.forgetWallet('w');
    finish('sent');
    await call;
    const { running, ended, reads } = state();
    expect({ running, ended, reads }).toStrictEqual({
      running: {},
      ended: {},
      reads: {},
    });
  });

  test('should ask once more for what came while the wallet was asked', async () => {
    answers('nothingToFollow');
    await Promise.all([ask(), ask(), ask()]);
    expect(nativeModule.latestContactRequests).toHaveBeenCalledTimes(2);
  });

  test('should count no answer that another manager of the wallet gave', async () => {
    answers('possible', 'keyExchange');
    await ask();
    nativeModule.latestContactRequests.mockReturnValueOnce(
      new Promise(() => undefined),
    );
    contactRequests.ask({ ...pair, managerId: 'opened again' });
    expect(standing().kind).toBe('notAsked');
  });
});

describe('the sentence beside them', () => {
  test.each([
    ['public', PUBLIC_REQUEST_UNCONFIRMED_MESSAGE],
    ['keyExchange', KEY_EXCHANGE_REQUEST_PENDING_MESSAGE],
    ['older', PRIVATE_REQUEST_PENDING_MESSAGE],
    ['nothing', EARLIER_UNSETTLED_MESSAGE],
  ] as const)(
    'should word what the contact waits for by what the wallet holds (%s), which decides nothing',
    async (held, message) => {
      names(held);
      answers('earlierUnsettled', 'keyExchange');
      await ask();
      expect(waitOf(standing())).toStrictEqual({
        text: message,
        offersSync: true,
      });
      expect(page()).toStrictEqual({
        kind: 'message',
        text: message,
        tone: 'waiting',
        offersSync: true,
      });
      expect(offers()).toStrictEqual(NOTHING);

      // The wallet can keep a hold for a payment that never landed.
      answers('possible', 'keyExchange');
      await ask();
      expect(waitOf(standing())).toBeNull();
      expect(page().text).toBeNull();
      expect(offers()).toStrictEqual({
        submit: true,
        accept: false,
        rotation: true,
      });
    },
  );

  test('should not name the request where that cannot be read', async () => {
    answers('earlierUnsettled');
    nativeModule.keyExchangeRequestPending.mockRejectedValue(new Error('x'));
    await ask();
    expect(waitOf(standing())?.text).toBe(EARLIER_UNSETTLED_MESSAGE);
  });

  test.each([
    ['says "unsettled" meanwhile', () => answers('earlierUnsettled')],
    // The readiness is read after the answer, so it can be the newer one.
    ...['possible', 'nothingToFollow', 'referencesUsedUp', 'notReadYet'].map(
      (rotation): [string, () => void] => [
        `had answered ${rotation} right before`,
        () => answers(rotation, 'keyExchange'),
      ],
    ),
    [
      'cannot say, as its shielded store is not configured',
      () =>
        nativeModule.latestContactRequests.mockRejectedValue(new Error('no')),
    ],
  ])(
    'should say how the restoration goes where the wallet %s',
    async (_what, says) => {
      says();
      isRestored(false);
      await ask();
      expect(waitOf(standing())).toStrictEqual({
        text: SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
        offersSync: false,
      });
      isRestored(false, 'disk full');
      await ask();
      expect(waitOf(standing())?.text).toBe(restoreFailedMessage('disk full'));
      expect(offers()).toStrictEqual(NOTHING);
      // The wallet refuses such a call itself, and tries again to restore them.
      await expect(
        contactRequests.unlessBusy(pair, async () => 'made'),
      ).resolves.toBe('made');

      isRestored(true);
      answers('nothingToFollow');
      await ask();
      expect(offers().submit).toBe(true);
    },
  );

  test('should say that it could not be read where the readiness says nothing', async () => {
    nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
    nativeModule.privateContactReadiness.mockRejectedValue(new Error('closed'));
    await ask();
    expect(waitOf(standing())).toStrictEqual({
      text: STANDING_UNKNOWN_MESSAGE,
      offersSync: true,
    });
  });

  test.each([
    ['notReadYet', NOT_READ_YET_MESSAGE, true],
    ['referencesUsedUp', REQUESTS_USED_UP_MESSAGE, false],
  ])(
    "should say on the contact's page alone why no rotation follows: %s",
    async (rotation, text, offersSync) => {
      answers(rotation, 'keyExchange');
      await ask();
      expect(page()).toStrictEqual({
        kind: 'message',
        text,
        tone: 'plain',
        offersSync,
      });
      expect(waitOf(standing())).toBeNull();
      expect(beside()).toBeNull();
    },
  );

  test('should have a section for a rotation by what the wallet last said, also where it cannot say now', async () => {
    const isShown = (hasSentRequest: boolean) =>
      showsRotation(state(), KEY, hasSentRequest);
    expect(isShown(true)).toBe(false);
    nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
    await ask();
    expect([isShown(true), isShown(false)]).toStrictEqual([true, false]);
    for (const sent of SENTS) {
      answers('nothingToFollow', sent);
      await ask();
      nativeModule.latestContactRequests.mockRejectedValue(new Error('closed'));
      await ask();
      expect(standing().kind).toBe('unknown');
      expect(isShown(true)).toBe(sent === 'keyExchange');
    }
  });
});

describe('how the last call ended', () => {
  const kinds: RequestKind[] = ['first', 'reply', 'rotation'];

  test.each(
    UNSETTLED.flatMap(([name, error]) =>
      kinds.map(kind => ({ name, error, kind })),
    ),
  )(
    'should keep no text of a request on its way beside a control that sends: a $kind that ended with $name',
    async ({ error, kind }) => {
      for (const sent of SENTS) {
        for (const rotation of [
          'possible',
          'nothingToFollow',
          'referencesUsedUp',
          'notReadYet',
          'earlierUnsettled',
          'somethingNew',
        ]) {
          contactRequests.reset();
          await ends(kind, error());
          const ended = state().ended[KEY];
          expect(isUnsettled(ended)).toBe(true);
          const { text } = ended.end as { text: string };
          expect(beside()).toMatchObject({ text, tone: 'waiting' });
          expect(offers()).toStrictEqual(NOTHING);

          answers(rotation, sent);
          await ask();
          const said = [
            beside()?.text,
            page().text,
            finalNotice(state().ended[KEY], standing())?.message,
            ...(offers().submit && rotation !== 'notReadYet'
              ? requestLines(state()).map(line => line.text)
              : []),
          ].join('\n');
          if (offers().submit || offers().rotation) {
            expect(said).not.toContain(text);
          }
          expect(offers().submit).toBe(
            !['earlierUnsettled', 'somethingNew'].includes(rotation),
          );
          expect(offers().rotation).toBe(rotation === 'possible');
        }
      }
    },
  );

  test.each(
    UNSETTLED.flatMap(([name, error, may]) =>
      (
        [
          ['first', 'none', false],
          ['first', 'olderType', false],
          ['first', 'keyExchange', true],
          ['reply', 'keyExchange', true],
          // That the contact has one says nothing of another.
          ['rotation', 'keyExchange', false],
        ] as [RequestKind, LatestContactRequest, boolean][]
      ).map(([kind, sent, arrived]) => ({
        name,
        error,
        may,
        kind,
        sent,
        arrived,
      })),
    ),
  )(
    'should say what became of a $kind that ended with $name, once the wallet settled it with ours $sent',
    async ({ error, may, kind, sent, arrived }) => {
      const noun = kind === 'reply' ? 'private reply' : 'private request';
      const notFound =
        kind === 'rotation'
          ? ROTATION_SETTLED_MESSAGE
          : `Your ${noun} to alice did not arrive, and nothing is on its way any more. You can send it again.`;
      const words = may
        ? arrived
          ? `Your ${noun} to alice was sent.`
          : notFound
        : arrived
        ? 'This contact already has your request. Nothing new was sent, and nothing was paid.'
        : EARLIER_SETTLED_MESSAGE;

      await ends(kind, error());
      answers('earlierUnsettled', sent);
      await ask();
      expect(isUnsettled(state().ended[KEY])).toBe(true);
      contactRequests.told(KEY);
      answers('possible', sent);
      await ask();
      expect(beside()).toStrictEqual({
        text: words,
        tone: 'plain',
        offersSync: false,
      });
      // The lines on the other screens name the contact, and say it also where the first text was dismissed.
      if (kind !== 'rotation') {
        const [line] = requestLines(state());
        expect(line.text).toContain(`Your ${noun} to alice`);
        expect(line.tone).toBe('plain');
      }
    },
  );

  test('should keep why an ordinary call failed, whatever the wallet answers', async () => {
    await ends('reply', rejection(6, 'notSent'));
    answers('nothingToFollow');
    await ask();
    expect(beside()).toStrictEqual({
      text: 'Accept failed: Nothing was sent. the wallet says why',
      tone: 'error',
      offersSync: false,
    });
    expect(offers().submit).toBe(true);
  });

  test('should not say that a request did not arrive while private payments are being restored', async () => {
    await ends('first', rejection(18, 'maybeSent'));
    isRestored(false);
    answers('nothingToFollow');
    await ask();
    expect(isUnsettled(state().ended[KEY])).toBe(true);
    isRestored(true);
    await ask();
    expect(beside()?.text).toContain('did not arrive');
  });

  test('should leave it to the answer to say that private payments are not restored', async () => {
    await ends('first', rejection(72, 'notSent'));
    expect(beside()).toBeNull();
  });

  test('should say what the last sync left below what may be paid for, until the wallet settled it', async () => {
    const failure = 'no node answered';
    for (const [, error] of UNSETTLED) {
      contactRequests.reset();
      names('keyExchange');
      await ends('rotation', error());
      const { text } = state().ended[KEY].end as { text: string };
      expect(page(failure)).toMatchObject({
        text: `${text}\n${failure}`,
        tone: 'waiting',
      });
      answers('earlierUnsettled', 'keyExchange');
      await ask();
      expect(page(failure)).toMatchObject({
        text: `${KEY_EXCHANGE_REQUEST_PENDING_MESSAGE}\n${failure}`,
        tone: 'waiting',
      });
      answers('possible', 'keyExchange');
      await ask();
      // What became of it stays, with why the sync failed below it, and is alone again later.
      const became = page().text;
      expect(became).toMatch(/Nothing is on its way|Nothing new was sent/);
      expect(page(failure)).toStrictEqual({
        kind: 'message',
        text: `${became}\n${failure}`,
        tone: 'error',
        offersSync: true,
      });
      await ask();
      expect(page().text).toBe(became);
      expect(offers().rotation).toBe(true);
    }
    // Nothing may be paid for: the button stays, with the sync beside it.
    contactRequests.reset();
    await ask();
    expect(page(failure)).toStrictEqual({
      kind: 'message',
      text: failure,
      tone: 'error',
      offersSync: true,
    });
  });
});
