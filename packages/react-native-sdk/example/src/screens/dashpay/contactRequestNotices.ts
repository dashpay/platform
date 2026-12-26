/**
 * What is left to say of a contact's requests, from how they ended
 * (`contactRequests`) and what the wallet holds. ← the notices of
 * KotlinExampleApp's `KeyExchangeRequests.kt`.
 */
import {
  holdsMessage,
  isAwaitingOutcome,
  isPending,
  isRestoring,
} from './contactRequestHolds';
import type { PairHolds } from './contactRequestHolds';
import {
  ALREADY_SENT_MESSAGE,
  mayHaveBeenSent,
  nothingSent,
  PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
} from './contactRequestOutcomes';
import {
  endMessage,
  holdsOf,
  pairKey,
  runningMessage,
} from './contactRequests';
import type { ContactRequestsState, EndedRequest } from './contactRequests';

export const ROTATION_SENT_MESSAGE =
  'Sent. Once they read it, this contact pays you at the new address.';

export const ROTATION_ALREADY_SENT_MESSAGE =
  'This contact already has a newer private address from this identity. Nothing new was sent, and ' +
  'nothing was paid. Once requests are synced, asking again sends another one, which is paid for.';

/** Whether it may be paid for while the wallet holds nothing for it. */
const isUnheld = ({ end }: EndedRequest) =>
  end.kind === 'failed' && mayHaveBeenSent(end.outcome) && !end.isHeld;

/**
 * What a first request or a reply that ended leaves to say beside what the
 * wallet holds (`holdsMessage`), or `null` where that says it. A retry always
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
    return nothingSent(end.reason);
  }
  if (request.isRetry || isUnheld(ended)) {
    return end.text;
  }
  // Held when it ended: that hold said how it stood, until it was over.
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

/** Whether what is said of the pair asks for a sync, which is then offered beside it. */
export function asksForSync(
  ended: EndedRequest | undefined,
  holds: PairHolds,
): boolean {
  if (isRestoring(holds)) {
    // No sync restores private payments.
    return false;
  }
  return (
    isPending(holds) ||
    isAwaitingOutcome(holds) ||
    holds.read === 'failed' ||
    (ended !== undefined &&
      (isUnheld(ended) ||
        (ended.end.kind === 'failed' &&
          ended.end.outcome.kind === 'anotherRequestPending')))
  );
}

/** What a form that sent a first request, or a reply, says once there is nothing left to submit. */
export interface FinalNotice {
  title: 'Sent' | 'Already sent' | 'Submitted';
  message: string;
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
      return { title: 'Sent', message: endMessage(ended) };
    case 'alreadySent':
      return { title: 'Already sent', message: ALREADY_SENT_MESSAGE };
    case 'failed':
      return mayHaveBeenSent(end.outcome)
        ? { title: 'Submitted', message: end.text }
        : null;
    case 'notSent':
      return null;
  }
}

/** What a contact's page says of a rotation. `kind` ends the testID of the text. */
export interface RotationNotice {
  kind: 'running' | 'sent' | 'alreadySent' | 'message';
  text: string | null;
  offersSync: boolean;
}

/**
 * What runs, else that one was already sent, else what the wallet holds, else
 * what the last sync (`syncNotice`) or the last rotation left to say.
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
      offersSync: true,
    };
  }
  const isUnsettled = state.unsettledRotations.has(key);
  const offersSync =
    syncNotice !== null || isUnsettled || asksForSync(ended, holds);
  const message =
    holdsMessage(holds) ??
    syncNotice ??
    (ended === undefined ? null : messageBesideHolds(ended, holds)) ??
    (isUnsettled ? PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE : null);
  return message === null && ended?.end.kind === 'sent'
    ? { kind: 'sent', text: ROTATION_SENT_MESSAGE, offersSync }
    : { kind: 'message', text: message, offersSync };
}

/** A line about a request that runs, or ended and was not dismissed yet. */
export interface RequestLine {
  key: string;
  text: string;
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
        text: runningMessage(request),
        isRunning: true,
      })),
    ...Object.entries(state.ended)
      .filter(
        ([key, ended]) => !ended.isTold && isShown(key, ended.request.kind),
      )
      .map(([key, ended]) => ({
        key,
        text: endMessage(ended),
        isRunning: false,
      })),
  ];
}
