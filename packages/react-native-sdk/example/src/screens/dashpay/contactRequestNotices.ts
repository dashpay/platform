/**
 * What is left to say of a contact's requests, from how they ended
 * (`contactRequests`) and what the wallet holds. ← the notices of
 * KotlinExampleApp's `ContactRequestRuns.kt`.
 */
import type {
  AcceptedContactRequest,
  ContactRequestResult,
  MissingShieldedAddressReason,
} from '@dashevo/react-native-sdk';
import {
  hasNothingToFollow,
  holdsMessage,
  isAwaitingOutcome,
  isLatestUnknown,
  isPending,
  isRestoring,
} from './contactRequestHolds';
import type { PairHolds } from './contactRequestHolds';
import type { ContactPair } from './contactRequestRoutes';
import {
  ALREADY_SENT_MESSAGE,
  HOLDS_UNAVAILABLE_MESSAGE,
  mayHaveBeenSent,
  nothingNewSent,
  nothingSent,
  PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
  REQUESTS_USED_UP_MESSAGE,
} from './contactRequestOutcomes';
import {
  endMessage,
  holdsOf,
  isRefusedForAnother,
  isUnsettled,
  pairKey,
  runningMessage,
  saysThatOneMayBeSent,
  sentFromCodeMessage,
} from './contactRequests';
import type {
  ContactRequest,
  ContactRequestsState,
  EndedRequest,
} from './contactRequests';

/**
 * The colour of what is said. `error`: nothing was sent, though it was asked for.
 * `waiting`: something may have been sent or paid for, or is not settled. `plain`:
 * it was sent, or was there before, so nothing was paid.
 */
export type Tone = 'plain' | 'waiting' | 'error';

export interface Said {
  text: string;
  tone: Tone;
}

/** `text` in its tone, or `null` where there is none. */
export const said = (text: string | null, tone: Tone): Said | null =>
  text === null ? null : { text, tone };

/** The tone of how a request ended. */
export function toneOf({ end }: EndedRequest): Tone {
  switch (end.kind) {
    case 'sent':
    case 'alreadySent':
      return 'plain';
    case 'notSent':
      return 'error';
    case 'failed':
      return mayHaveBeenSent(end.outcome) ||
        end.outcome.kind === 'publicRequestUnconfirmed'
        ? 'waiting'
        : 'error';
  }
}

export const ROTATION_SENT_MESSAGE =
  'Sent. Once they read it, this contact pays you at the new address.';

export const ROTATION_ALREADY_SENT_MESSAGE =
  'This contact already has a newer private address from this identity. Nothing new was sent, and ' +
  'nothing was paid. Once requests are synced, asking again sends another one, which is paid for.';

export const alreadySentMessage = (kind: ContactRequest['kind']): string =>
  kind === 'rotation' ? ROTATION_ALREADY_SENT_MESSAGE : ALREADY_SENT_MESSAGE;

/** Says before a tap what the intent of an older request does, and what it costs. */
export const OLDER_REQUEST_INTENT_NOTE =
  'first finds a request that this identity sent to them before, and sends and pays nothing then. ' +
  'again sends another one and pays for it each time: use it when a contact cannot pay you. It ' +
  'carries the same Dash addresses as before; only the shielded address in it is new. ' +
  'shieldedAddress leaveOut sends one without a shielded address, for a contact who is not to pay ' +
  'you at one; an earlier one that they have from you is then taken away.';

const NO_ADDRESS_REASONS: Record<MissingShieldedAddressReason, string> = {
  networkDoesNotCarryIt: 'the network does not support it yet',
  builtWithoutShielded: 'this app was built without shielded support',
  shieldedNotSetUp:
    "this wallet's shielded balance was not set up when the request was sent",
  identityNotProved:
    'this wallet could not confirm that the identity comes from its recovery phrase',
  identityChanged: 'the identity changed while the request was being made',
  noShieldedAccount: 'this identity has no shielded account',
  notWanted: 'you chose not to give them one',
};

/**
 * What the output of an accept with an older reply says beside its value: why the reply
 * carries no shielded address, or `null` where there is nothing to tell. Rust says which
 * reasons are news (`isExpected`).
 */
export function olderAcceptNote(
  accepted: AcceptedContactRequest | undefined,
): string | null {
  const missing = accepted?.missingShieldedAddress;
  return missing && !missing.isExpected
    ? `This contact did not get a shielded address to pay you at, because ${
        NO_ADDRESS_REASONS[missing.reason]
      }.`
    : null;
}

/** The same for an older send, which can also have sent nothing. */
export const olderSendNote = (
  result: ContactRequestResult | undefined,
): string | null =>
  result?.outcome === 'alreadySent'
    ? ALREADY_SENT_MESSAGE
    : olderAcceptNote(result);

const NOT_READ_YET_MESSAGE =
  'The wallet has not read all requests to this contact yet. Sync private requests first.';

const EARLIER_UNSETTLED_MESSAGE =
  'An earlier request to this contact is not settled yet. Sync private requests to check.';

/**
 * What a request that ended says of one that may be on its way, for where no hold
 * says it, or `null`. One that was refused as pending is told as that refusal
 * (`messageBesideHolds`).
 */
const unheldText = ({ end }: EndedRequest): string | null =>
  end.kind === 'failed' &&
  (mayHaveBeenSent(end.outcome) ||
    end.outcome.kind === 'publicRequestUnconfirmed')
    ? end.text
    : null;

/**
 * What the pair waits for: what the wallet holds, else that a first request or a
 * reply may have gone through, or `null`. That stands until the wallet has the
 * request, also after a retry that sent nothing, whose own answer is said beside
 * it (`messageBesideHolds`).
 */
export function pendingMessage(
  state: ContactRequestsState,
  key: string,
): string | null {
  if (state.running[key] !== undefined) {
    return null;
  }
  const held = holdsMessage(holdsOf(state, key));
  // That it could not be read says less than that one may be paid for.
  if (held !== null && held !== HOLDS_UNAVAILABLE_MESSAGE) {
    return held;
  }
  const last = state.ended[key];
  if (isUnsettled(state, key)) {
    return last?.end.kind === 'failed' && mayHaveBeenSent(last.end.outcome)
      ? last.end.text
      : PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE;
  }
  return last === undefined || last.request.kind === 'rotation'
    ? held
    : unheldText(last) ?? held;
}

/** Whether another request to the contact is known that may be in flight. */
export function mayBeInFlight(
  state: ContactRequestsState,
  key: string,
): boolean {
  const holds = holdsOf(state, key);
  return (
    isUnsettled(state, key) || isPending(holds) || isAwaitingOutcome(holds)
  );
}

/** An answer to a tap that sent nothing. While another request may be in flight it says that nothing new was sent. */
export const answerTo = (
  state: ContactRequestsState,
  key: string,
  answer: Said | null,
): Said | null =>
  answer !== null && mayBeInFlight(state, key)
    ? { ...answer, text: nothingNewSent(answer.text) }
    : answer;

/**
 * What a first request or a reply that ended leaves to say beside what the pair
 * waits for (`pendingMessage`), or `null` where that says it. A retry always
 * says what the wallet answered: the hold alone would not show that it was
 * asked.
 */
export function messageBesideHolds(
  ended: EndedRequest,
  holds: PairHolds,
): string | null {
  const { request, end } = ended;
  if (end.kind === 'sent' || end.kind === 'alreadySent') {
    return null;
  }
  if (end.kind === 'notSent') {
    return end.reason === null ? null : nothingSent(end.reason);
  }
  if (request.isRetry) {
    return end.text;
  }
  if (
    mayHaveBeenSent(end.outcome) ||
    end.outcome.kind === 'publicRequestUnconfirmed'
  ) {
    return null;
  }
  if (isPending(holds) || isAwaitingOutcome(holds) || isRestoring(holds)) {
    return null;
  }
  if (end.outcome.kind === 'privatePaymentsNotRestored') {
    return null;
  }
  return end.outcome.kind === 'failed' && request.kind === 'reply'
    ? `Accept failed: ${end.text}`
    : end.text;
}

/**
 * Whether what is said of the pair asks for a sync, which is then offered beside
 * it. `isUncertain`: a request of it may be paid for.
 */
export function asksForSync(
  ended: EndedRequest | undefined,
  holds: PairHolds,
  isUncertain: boolean,
): boolean {
  if (isRestoring(holds)) {
    // No sync restores private payments.
    return false;
  }
  return (
    isPending(holds) ||
    isAwaitingOutcome(holds) ||
    holds.read === 'failed' ||
    isUncertain ||
    isRefusedForAnother(ended)
  );
}

/** What a form that sent a first request, or a reply, says once there is nothing left to submit. */
export interface FinalNotice {
  title: 'Sent' | 'Already sent' | 'Submitted';
  message: string;
  /** Whether it may have been paid for, and is not known to have arrived. */
  isUncertain: boolean;
}

export function finalNotice(
  ended: EndedRequest | undefined,
): FinalNotice | null {
  if (
    ended === undefined ||
    ended.isTold ||
    ended.request.kind === 'rotation'
  ) {
    return null;
  }
  const { end } = ended;
  switch (end.kind) {
    case 'sent':
      return {
        title: 'Sent',
        message: sentFromCodeMessage(end) ?? endMessage(ended),
        isUncertain: false,
      };
    case 'alreadySent':
      return {
        title: 'Already sent',
        message: ALREADY_SENT_MESSAGE,
        isUncertain: false,
      };
    case 'failed':
      return mayHaveBeenSent(end.outcome)
        ? { title: 'Submitted', message: end.text, isUncertain: true }
        : null;
    case 'notSent':
      return null;
  }
}

/**
 * What a request that ended left to say (`ending`) with what the last sync did. A
 * sync that left something never takes the place of the text that another request
 * may be on its way.
 */
export function besideSync(
  ended: EndedRequest | undefined,
  ending: Said | null,
  syncNotice: string | null,
): Said | null {
  if (syncNotice === null) {
    return ending;
  }
  return ending !== null && isRefusedForAnother(ended)
    ? { ...ending, text: `${ending.text}\n${syncNotice}` }
    : said(syncNotice, 'waiting');
}

/** What a contact's page says of a rotation. `kind` ends the testID of the text. */
export interface RotationNotice {
  kind: 'running' | 'sent' | 'alreadySent' | 'message';
  text: string | null;
  tone: Tone;
  offersSync: boolean;
}

/** Something said of a rotation, and whether reading the requests can end it. */
type RotationNote = Said & { offersSync: boolean };

/** Why the wallet says that no rotation can follow our latest request, or that it could not say. */
function reasonForNone(holds: PairHolds): RotationNote | null {
  if (holds.read === 'failed' || isLatestUnknown(holds)) {
    return {
      text: HOLDS_UNAVAILABLE_MESSAGE,
      tone: 'waiting',
      offersSync: true,
    };
  }
  switch (holds.latest?.rotation) {
    case 'earlierUnsettled':
      return {
        text: EARLIER_UNSETTLED_MESSAGE,
        tone: 'waiting',
        offersSync: true,
      };
    case 'referencesUsedUp':
      return {
        text: REQUESTS_USED_UP_MESSAGE,
        tone: 'plain',
        offersSync: false,
      };
    case 'notReadYet':
      return { text: NOT_READ_YET_MESSAGE, tone: 'plain', offersSync: true };
    default:
      return null;
  }
}

/**
 * What runs, else that one was already sent, else in one text: what the contact
 * waits for or why the wallet lets no rotation follow, and what the last sync
 * (`syncNotice`) or the last rotation left to say. What may be paid for, or is not
 * settled, comes first; after one that was sent, the reason why no other follows
 * stands on a new line. ← SwiftExampleApp's `KeyExchangeRotationState`.
 */
export function rotationNotice(
  state: ContactRequestsState,
  key: string,
  syncNotice: string | null,
): RotationNotice {
  const running = state.running[key];
  if (running !== undefined) {
    return {
      kind: 'running',
      text: runningMessage(running),
      tone: 'plain',
      offersSync: false,
    };
  }
  const holds = holdsOf(state, key);
  const last = state.ended[key];
  const ended = last?.request.kind === 'rotation' ? last : undefined;
  if (ended?.end.kind === 'alreadySent' && syncNotice === null) {
    return {
      kind: 'alreadySent',
      text: ROTATION_ALREADY_SENT_MESSAGE,
      tone: 'plain',
      offersSync: true,
    };
  }

  const mayBePaid = state.unsettledRotations.has(key);
  const held = holdsMessage(holds);
  // That it could not be read says less than that one may be paid for.
  const unheld =
    (ended === undefined ? null : unheldText(ended)) ??
    (mayBePaid ? PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE : null);
  const waitsFor =
    held !== null && held !== HOLDS_UNAVAILABLE_MESSAGE ? held : unheld;
  const reason = waitsFor === null ? reasonForNone(holds) : null;
  const note = said(waitsFor, 'waiting') ?? reason;

  const isSent =
    ended?.end.kind === 'sent' && syncNotice === null && waitsFor === null;
  const ending =
    ended === undefined || waitsFor !== null
      ? null
      : said(messageBesideHolds(ended, holds), toneOf(ended));
  const answer = isSent
    ? said(ROTATION_SENT_MESSAGE, 'plain')
    : besideSync(ended, ending, syncNotice);

  const lines = (
    note?.tone === 'waiting' && !isSent
      ? [note, answer]
      : // The answer to a tap can say it already.
        [answer, answer?.text.includes(note?.text ?? '') === true ? null : note]
  ).filter(line => line !== null);
  return {
    kind: isSent ? 'sent' : 'message',
    text: lines.map(line => line.text).join('\n') || null,
    tone: lines[0]?.tone ?? 'plain',
    offersSync:
      syncNotice !== null ||
      reason?.offersSync === true ||
      asksForSync(ended, holds, unheld !== null),
  };
}

/**
 * Whether the contact's page has a section for a rotation: only where the wallet
 * says that there is a request of ours to follow, or could not say. What became
 * of a rotation of this app is always told there.
 */
export function showsRotation(
  state: ContactRequestsState,
  key: string,
): boolean {
  const holds = holdsOf(state, key);
  return (
    (holds.latest !== null && !hasNothingToFollow(holds)) ||
    isLatestUnknown(holds) ||
    state.running[key]?.kind === 'rotation' ||
    state.ended[key]?.request.kind === 'rotation' ||
    state.unsettledRotations.has(key)
  );
}

/** Beside "was not sent", where the request before it may have been. */
const EARLIER_MAY_HAVE_GONE_THROUGH_MESSAGE =
  'An earlier one may have gone through. Do not send it again.';

/** A line about a request that runs, or ended and was not dismissed yet. */
export interface RequestLine {
  key: string;
  /** Ours, whose request it is. */
  identityId: string;
  text: string;
  tone: Tone;
  isRunning: boolean;
}

/**
 * The lines about the first requests and replies of an identity, or of every
 * one without `ours`, but for the pair in `except`, which the screen tells
 * of itself. A rotation is told on the contact's page.
 */
export function requestLines(
  state: ContactRequestsState,
  ours?: Pick<ContactPair, 'walletId' | 'identityId'>,
  except?: string,
): RequestLine[] {
  const prefix = ours === undefined ? '' : pairKey({ ...ours, contactId: '' });
  const isShown = (key: string, kind: string) =>
    kind !== 'rotation' && key.startsWith(prefix) && key !== except;
  return [
    ...Object.entries(state.running)
      .filter(([key, request]) => isShown(key, request.kind))
      .map(([key, request]) => ({
        key,
        identityId: request.pair.identityId,
        text: runningMessage(request),
        tone: 'plain' as const,
        isRunning: true,
      })),
    ...Object.entries(state.ended)
      .filter(
        ([key, ended]) => !ended.isTold && isShown(key, ended.request.kind),
      )
      .map(([key, ended]) => ({
        key,
        identityId: ended.request.pair.identityId,
        text:
          isUnsettled(state, key) && !saysThatOneMayBeSent(ended)
            ? `${nothingNewSent(
                endMessage(ended),
              )}\n${EARLIER_MAY_HAVE_GONE_THROUGH_MESSAGE}`
            : endMessage(ended),
        tone: toneOf(ended),
        isRunning: false,
      })),
  ];
}
