/**
 * What is left to say of a contact's requests, from how they ended
 * (`contactRequests`) and what the wallet holds. ← the notices of
 * KotlinExampleApp's `KeyExchangeRequests.kt`.
 */
import {
  hasNothingToFollow,
  holdsMessage,
  isAwaitingOutcome,
  isLatestUnknown,
  isPending,
  isRestoring,
} from './contactRequestHolds';
import type { PairHolds } from './contactRequestHolds';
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
  isUnsettled,
  pairKey,
  runningMessage,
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

const NOT_READ_YET_MESSAGE =
  'The wallet has not read all requests to this contact yet. Sync private requests first.';

const EARLIER_UNSETTLED_MESSAGE =
  'An earlier request to this contact is not settled yet. Sync private requests to check.';

/** Whether it may be paid for while the wallet holds nothing for it. */
const isUnheld = ({ end }: EndedRequest) =>
  end.kind === 'failed' && mayHaveBeenSent(end.outcome) && !end.isHeld;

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
  const isKnown = held !== null && held !== HOLDS_UNAVAILABLE_MESSAGE;
  if (isKnown || !isUnsettled(state, key)) {
    return held;
  }
  const end = state.ended[key]?.end;
  return end?.kind === 'failed' && mayHaveBeenSent(end.outcome)
    ? end.text
    : PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE;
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
    (ended?.end.kind === 'failed' &&
      ended.end.outcome.kind === 'anotherRequestPending')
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
        message: endMessage(ended),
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
  const waitsFor =
    held !== null && held !== HOLDS_UNAVAILABLE_MESSAGE
      ? held
      : mayBePaid
      ? // One marked as Platform's refusal says so instead.
        ended?.end.kind === 'failed' && isUnheld(ended)
        ? ended.end.text
        : PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
      : null;
  const reason = waitsFor === null ? reasonForNone(holds) : null;
  const note = said(waitsFor, 'waiting') ?? reason;

  const isSent =
    ended?.end.kind === 'sent' && syncNotice === null && waitsFor === null;
  let answer = said(syncNotice, 'waiting');
  if (isSent) {
    answer = said(ROTATION_SENT_MESSAGE, 'plain');
  } else if (answer === null && ended !== undefined && waitsFor === null) {
    answer = said(messageBesideHolds(ended, holds), toneOf(ended));
  }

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
      asksForSync(ended, holds, mayBePaid),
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

/** Whether `endMessage` says of this request, or of the one it was refused for, that it may have been sent. */
const saysThatOneMayBeSent = ({ end }: EndedRequest) =>
  end.kind === 'failed' &&
  (mayHaveBeenSent(end.outcome) ||
    end.outcome.kind === 'anotherRequestPending' ||
    end.outcome.kind === 'publicRequestUnconfirmed');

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
 * one without `identityId`, but for the pair in `except`, which the screen tells
 * of itself. A rotation is told on the contact's page.
 */
export function requestLines(
  state: ContactRequestsState,
  identityId?: string,
  except?: string,
): RequestLine[] {
  const prefix =
    identityId === undefined ? '' : pairKey({ identityId, contactId: '' });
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
