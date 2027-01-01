/**
 * What is left to say of a contact's requests: how the last call ended
 * (`contactRequests`), beside how the wallet says that they stand
 * (`contactStanding.ts`). ← SwiftExampleApp's `ContactRequestActivity.Ending`,
 * `AddContactNotes` and `KeyExchangeRotationState`.
 */
import type {
  AcceptedContactRequest,
  ContactRequestResult,
  MissingShieldedAddressReason,
} from '@dashevo/react-native-sdk';
import type { ContactPair } from './contactRequestRoutes';
import {
  ALREADY_SENT_MESSAGE,
  HAS_OUR_REQUEST_MESSAGE,
  mayHaveBeenSent,
  NOT_READ_YET_MESSAGE,
  nothingNewSent,
  nothingSent,
  REPLY_NOT_READ_YET_MESSAGE,
  REQUESTS_USED_UP_MESSAGE,
} from './contactRequestOutcomes';
import {
  endMessage,
  isUnsettled,
  lastKnownOf,
  pairKey,
  runningMessage,
  sentFromCodeMessage,
  settledMessage,
  standingOf,
} from './contactRequests';
import type {
  ContactRequest,
  ContactRequestsState,
  EndedRequest,
} from './contactRequests';
import { speaksForEarlierRequest, waitOf } from './contactStanding';
import type { ContactStanding } from './contactStanding';

/**
 * The colour of what is said. `error`: nothing was sent, though it was asked for, or a
 * sync failed. `waiting`: something may have been sent or paid for, or is not settled.
 * `plain`: it was sent, or was there before, or nothing is on its way any more.
 */
export type Tone = 'plain' | 'waiting' | 'error';

export interface Said {
  text: string;
  tone: Tone;
}

/** Something said, and whether it asks for a sync, which is then offered beside it. */
export type Notice = Said & { offersSync: boolean };

/** The tone of how a request ended. */
export function toneOf(ended: EndedRequest): Tone {
  if (isUnsettled(ended)) {
    return 'waiting';
  }
  return ended.end.kind === 'failed' || ended.end.kind === 'notSent'
    ? 'error'
    : 'plain';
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

/** What a request that ended says by itself, or `null` where it went through or has nothing to say. */
function noticeOf(ended: EndedRequest): Notice | null {
  const { request, end } = ended;
  const notice = (text: string): Notice => ({
    text,
    tone: toneOf(ended),
    offersSync: isUnsettled(ended),
  });
  switch (end.kind) {
    case 'sent':
    case 'alreadySent':
      return null;
    case 'settled':
      return notice(settledMessage(request, end.as));
    case 'notSent':
      return end.reason === null ? null : notice(nothingSent(end.reason));
    case 'failed':
      if (end.outcome.kind === 'privatePaymentsNotRestored') {
        // The wallet's answer says that, and how it goes.
        return null;
      }
      return notice(
        end.outcome.kind === 'failed' && request.kind === 'reply'
          ? `Accept failed: ${end.text}`
          : end.text,
      );
  }
}

/**
 * What is left to say beside how the wallet says that the requests stand (`waitOf`).
 * `syncFailure`: what the last sync that was asked for here left. A text that a request may
 * be on its way never stands beside a wallet that knows better: where the wallet tells of an
 * earlier request itself, only what the sync left is said, and where it knows of none and
 * has not read everything, that is.
 */
export function leftToSay(
  ended: EndedRequest | undefined,
  standing: ContactStanding,
  syncFailure: string | null,
): Notice | null {
  const failed: Notice | null =
    syncFailure === null
      ? null
      : { text: syncFailure, tone: 'error', offersSync: true };
  const notice = ended === undefined ? null : noticeOf(ended);
  if (ended?.end.kind === 'settled' && notice !== null) {
    // What became of a request stays, whatever a later sync came to.
    return failed === null
      ? notice
      : { ...failed, text: `${notice.text}\n${failed.text}` };
  }
  if (ended === undefined || notice === null || !isUnsettled(ended)) {
    return failed ?? notice;
  }
  const above = (said: Notice): Notice =>
    failed === null ? said : { ...said, text: `${said.text}\n${failed.text}` };
  switch (standing.kind) {
    case 'restoring':
    case 'unsettled':
      return failed;
    case 'notReadYet':
      return above({
        text: NOT_READ_YET_MESSAGE,
        tone: 'plain',
        offersSync: true,
      });
    default:
      return above(notice);
  }
}

/**
 * What is left to say on the page of the contact's request once the wallet has one of ours to
 * them (`hasOurRequest`), and nothing is offered: that they have it, and what the last sync left.
 * A text that nothing was sent, or that it can be sent again, is over then. `isSentShown`: how
 * the last call ended says already that they have it.
 */
export function oursToSay(
  ended: EndedRequest | undefined,
  syncFailure: string | null,
  isSentShown: boolean,
): Notice | null {
  const arrived =
    ended?.end.kind === 'settled' &&
    (ended.end.as === 'arrived' || ended.end.as === 'arrivedBefore')
      ? settledMessage(ended.request, ended.end.as)
      : HAS_OUR_REQUEST_MESSAGE;
  const text = [isSentShown ? null : arrived, syncFailure]
    .filter(line => line !== null)
    .join('\n');
  return text === ''
    ? null
    : {
        text,
        tone: syncFailure === null ? 'plain' : 'error',
        offersSync: syncFailure !== null,
      };
}

/**
 * What the page of the contact's request says where nothing else is left to say and the wallet
 * has not read everything: a reply of an earlier start of the app may be among it.
 */
export const replyNotRead = ({ kind }: ContactStanding): Notice | null =>
  kind === 'notReadYet'
    ? { text: REPLY_NOT_READ_YET_MESSAGE, tone: 'plain', offersSync: true }
    : null;

/** An answer to a tap that sent nothing. Beside a request that is not settled it says that nothing new was sent. */
export const answerBeside = <T extends Said>(
  standing: ContactStanding,
  answer: T | null,
): T | null =>
  answer !== null && standing.kind === 'unsettled'
    ? { ...answer, text: nothingNewSent(answer.text) }
    : answer;

/** What a form that sent a first request, or a reply, says once there is nothing left to submit. */
export interface FinalNotice {
  title: 'Sent' | 'Already sent' | 'Submitted';
  message: string;
  /** Whether it may have been paid for, and is not known to have arrived. */
  isUncertain: boolean;
}

export function finalNotice(
  ended: EndedRequest | undefined,
  standing: ContactStanding,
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
      // Beside a wallet that knows of none and has not read everything, that is said.
      return mayHaveBeenSent(end.outcome) && standing.kind !== 'notReadYet'
        ? { title: 'Submitted', message: end.text, isUncertain: true }
        : null;
    case 'notSent':
    case 'settled':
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

/** What the contact waits for, or why the wallet says that no rotation can follow. */
function rotationWait(standing: ContactStanding): Notice | null {
  if (standing.kind === 'notReadYet') {
    return { text: NOT_READ_YET_MESSAGE, tone: 'plain', offersSync: true };
  }
  if (
    standing.kind === 'settled' &&
    standing.latest.rotation === 'referencesUsedUp'
  ) {
    return { text: REQUESTS_USED_UP_MESSAGE, tone: 'plain', offersSync: false };
  }
  const wait = waitOf(standing);
  return wait === null ? null : { ...wait, tone: 'waiting' };
}

/**
 * What runs, else that one was already sent, else in one text what the wallet says that the
 * contact waits for, or why no rotation can follow, and what the last rotation or the last
 * sync (`syncFailure`) left to say. What may be paid for comes first. A button that is off
 * never stands without a word. ← SwiftExampleApp's `KeyExchangeRotationState`.
 */
export function rotationNotice(
  state: ContactRequestsState,
  key: string,
  syncFailure: string | null,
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
  const standing = standingOf(state, key);
  const last = state.ended[key];
  const ended = last?.request.kind === 'rotation' ? last : undefined;
  if (ended?.end.kind === 'alreadySent' && syncFailure === null) {
    // Before what the wallet waits for: that would only say that the earlier one is settling.
    return {
      kind: 'alreadySent',
      text: ROTATION_ALREADY_SENT_MESSAGE,
      tone: 'plain',
      offersSync: true,
    };
  }

  const isHeld = speaksForEarlierRequest(standing);
  const isSent = ended?.end.kind === 'sent' && syncFailure === null && !isHeld;
  const wait = rotationWait(standing);
  const answer: Notice | null = isSent
    ? { text: ROTATION_SENT_MESSAGE, tone: 'plain', offersSync: false }
    : leftToSay(ended, standing, syncFailure);

  // What waits comes first, but below what the last tap was told of its own request. A
  // rotation that sent nothing adds nothing to a request that is not settled.
  const waitsFirst =
    wait?.tone === 'waiting' && !isSent && answer?.tone !== 'waiting';
  const lines = (
    waitsFirst
      ? [wait, isHeld && answer?.offersSync !== true ? null : answer]
      : // The answer to a tap can say it already.
        [answer, answer?.text.includes(wait?.text ?? '') === true ? null : wait]
  ).filter(line => line !== null);
  return {
    kind: isSent ? 'sent' : 'message',
    text: lines.map(line => line.text).join('\n') || null,
    tone: lines[0]?.tone ?? 'plain',
    offersSync: wait?.offersSync === true || answer?.offersSync === true,
  };
}

/**
 * Whether the contact's page has a section for a rotation: where the wallet says that our
 * latest request went through a key exchange, or could never say yet how the one we sent
 * went (`hasSentRequest`). What became of a rotation of this app is always told there.
 */
export function showsRotation(
  state: ContactRequestsState,
  key: string,
  hasSentRequest: boolean,
): boolean {
  if (
    state.running[key]?.kind === 'rotation' ||
    state.ended[key]?.request.kind === 'rotation'
  ) {
    return true;
  }
  const known = lastKnownOf(state, key);
  return known === null
    ? hasSentRequest && state.answers[key] !== undefined
    : known.sent === 'keyExchange';
}

/** A line about a request that runs, or ended and was not dismissed yet. */
export interface RequestLine {
  key: string;
  /** Ours, whose request it is. */
  identityId: string;
  text: string;
  tone: Tone;
  isRunning: boolean;
}

/** Whether the lines of the identity `ours`, or of every one, tell of the pair `key`. */
const isListed = (
  key: string,
  ours: Pick<ContactPair, 'walletId' | 'identityId'> | undefined,
  except: string | undefined,
) =>
  key !== except &&
  (ours === undefined || key.startsWith(pairKey({ ...ours, contactId: '' })));

/**
 * The lines about the first requests and replies of an identity, or of every
 * one without `ours`, but for the pair in `except`, which the screen tells
 * of itself. A rotation is told on the contact's page, and a call of an older kind by its
 * own button.
 */
export function requestLines(
  state: ContactRequestsState,
  ours?: Pick<ContactPair, 'walletId' | 'identityId'>,
  except?: string,
): RequestLine[] {
  return [
    ...Object.entries(state.running).flatMap(([key, request]) =>
      isListed(key, ours, except) &&
      (request.kind === 'first' || request.kind === 'reply')
        ? [
            {
              key,
              identityId: request.pair.identityId,
              text: runningMessage(request),
              tone: 'plain' as const,
              isRunning: true,
            },
          ]
        : [],
    ),
    ...Object.entries(state.ended)
      .filter(
        ([key, ended]) =>
          isListed(key, ours, except) &&
          !ended.isTold &&
          ended.request.kind !== 'rotation',
      )
      .map(([key, ended]) => ({
        key,
        identityId: ended.request.pair.identityId,
        text: endMessage(ended),
        tone: toneOf(ended),
        isRunning: false,
      })),
  ];
}

/** The pairs whose lines, dismissed ones too, wait for the wallet to say what became of the request. */
export const unsettledPairs = (
  state: ContactRequestsState,
  ours?: Pick<ContactPair, 'walletId' | 'identityId'>,
  except?: string,
): ContactPair[] =>
  Object.entries(state.ended)
    .filter(
      ([key, ended]) =>
        isListed(key, ours, except) &&
        ended.request.kind !== 'rotation' &&
        isUnsettled(ended),
    )
    .map(([, ended]) => ended.request.pair);
