/**
 * How a contact is reached, as Rust says it (`contactRequestRoute`), and what a
 * screen does with the answer. ← KotlinExampleApp's `ContactRequestRoutes.kt`,
 * SwiftExampleApp's `ContactRequestRoutes.swift`.
 *
 * The order is always the same: the requests through key exchanges are read
 * first, then the route is asked for. Until that read has run since the manager
 * was opened Rust can refuse the route (code 74), and asking again alone does
 * not help.
 */
import {
  contactLists,
  contactRequestRoute,
  privateContact,
  syncKeyExchangeContactRequests,
  syncPrivateContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  ContactRequestRoute,
  KeyExchangeContactSyncReport,
} from '@dashevo/react-native-sdk';
import { contactRequests } from './contactRequests';
import {
  addKeysFirstMessage,
  errorText,
  MISSING_RECOVERY_PHRASE_MESSAGE,
  PRIVATE_STORE_NOT_READ_MESSAGE,
  WALLET_CODES,
  walletCode,
} from './contactRequestOutcomes';

/** The handles a request between one of our identities and a contact goes by, fixed when a button is pressed. */
export interface ContactPair {
  managerId: string;
  walletId: string;
  /** Ours. */
  identityId: string;
  contactId: string;
}

/** Why the requests, or the route, could not be read. */
export interface FailedRead {
  /** Where only the read was asked for. */
  message: string;
  /** The answer to a tap that asked to send: that nothing was sent, too. */
  refusal: string;
}

/** What one read of the route gave. */
export type RouteRead =
  /** `isUnread`: the read of the requests before it failed. */
  | { kind: 'loaded'; route: ContactRequestRoute; isUnread?: true }
  | ({ kind: 'failed' } & FailedRead);

export type RouteState = { kind: 'loading' } | RouteRead;

/** Whether nothing failed that was to bring the wallet up to date (`contactRequests.readHolds`). */
export const isAskedBy = (read: RouteRead) =>
  read.kind === 'loaded' && read.isUnread !== true;

export const PRIVATE_AND_PAID_NOTE =
  "This request is private and paid from this wallet's shielded balance. Nothing on chain names " +
  'either of you.';

/** This app sends the older kinds with one button for each call, as it does every other call. */
export const OLDER_REQUEST_NOTE =
  'This contact is reached with an older contact request. Send it with sendContactRequest or ' +
  'sendPrivateContactRequest on DashPay > Contacts.';

export const OLDER_REQUEST_FROM_CODE_NOTE =
  'The owner of this code is reached with an older contact request. Send it with ' +
  'sendContactRequestFromQr below.';

export const OLDER_ACCEPT_NOTE =
  'This request is answered with an older contact request. Nothing was sent. Accept it with ' +
  'acceptContactRequest on DashPay > Contacts, which asks first where the answer is paid for.';

/** Shown when the route right before a send is not the one the user saw. */
export const ROUTE_CHANGED_MESSAGE =
  'How this contact can be reached has changed, so nothing was sent. Look at it again, then try ' +
  'once more.';

/** Why no request can go out before keys are added, or `null` where one can. */
export function missingKeysMessage(route: ContactRequestRoute): string | null {
  switch (route) {
    case 'keyExchangeKeysMissing':
      return addKeysFirstMessage('keyExchangeKeys');
    case 'classicalKeysMissing':
      return addKeysFirstMessage('classicalKeys');
    default:
      return null;
  }
}

/** What a form says beside its send. `codeOf`: whose contact code it sends from. */
export function routeNote(route: ContactRequestRoute, codeOf?: string): string {
  const missing = missingKeysMessage(route);
  if (missing !== null) {
    return missing;
  }
  if (route !== 'keyExchange') {
    return codeOf === undefined
      ? OLDER_REQUEST_NOTE
      : OLDER_REQUEST_FROM_CODE_NOTE;
  }
  return codeOf === undefined
    ? PRIVATE_AND_PAID_NOTE
    : `${PRIVATE_AND_PAID_NOTE} ${codeOf} has to accept it.`;
}

export type RouteStep =
  | { kind: 'go'; route: ContactRequestRoute }
  /** The request is paid for, and the user was not told yet. */
  | { kind: 'askFirst' }
  | { kind: 'stop'; message: string };

/**
 * Follows the route Rust gave, without choosing one. `agreedTo` is the route
 * the user saw when they decided, `null` when they were shown none: a request
 * never goes out on a decision made about another route.
 */
export function nextStep(
  read: RouteRead,
  agreedTo: ContactRequestRoute | null,
): RouteStep {
  if (read.kind === 'failed') {
    return { kind: 'stop', message: read.refusal };
  }
  const missing = missingKeysMessage(read.route);
  if (missing !== null) {
    return { kind: 'stop', message: missing };
  }
  if (agreedTo !== null && agreedTo !== read.route) {
    return { kind: 'stop', message: ROUTE_CHANGED_MESSAGE };
  }
  return agreedTo === null && read.route === 'keyExchange'
    ? { kind: 'askFirst' }
    : { kind: 'go', route: read.route };
}

const unread = (what: string, advice: string): FailedRead => ({
  message: `${what}. ${advice}`,
  refusal: `${what}, so nothing was sent. ${advice}`,
});

/** Why a read that ended without an error is unfinished, where the user can try again. */
function unfinishedRead(
  report: KeyExchangeContactSyncReport | undefined,
): FailedRead | null {
  if (report?.disposition === 'complete') {
    return null;
  }
  if (report?.wrappingKeyUnavailable === true) {
    const locked =
      "Your contact requests could not be opened because this device's secure storage was locked.";
    const unlock = 'Unlock the device, then try again.';
    return {
      message: `${locked} ${unlock}`,
      refusal: `${locked} Nothing was sent. ${unlock}`,
    };
  }
  if ((report?.unpersistedIdentityCount ?? 0) > 0) {
    return unread(
      'Your contact requests were read but could not be saved',
      'Try again.',
    );
  }
  // Where another read may reach them, what is said of a route that waits for it is enough.
  return report?.disposition === 'blocked'
    ? unread(
        'Some of your contact requests cannot be read right now',
        'Try again later.',
      )
    : null;
}

const STILL_READING: FailedRead = {
  message: 'Still reading private contact requests. Try again in a moment.',
  refusal: PRIVATE_STORE_NOT_READ_MESSAGE,
};

function couldNotBeRead(error: unknown): FailedRead {
  return unread(
    'Your contact requests could not be read',
    walletCode(error) === WALLET_CODES.signingKeyUnavailable
      ? MISSING_RECOVERY_PHRASE_MESSAGE
      : `Try again. ${errorText(error)}`,
  );
}

/**
 * Reads the requests, then asks for the route. An unfinished read stops nothing
 * by itself: Rust says whether the route needs it. One that
 * finished ends what an earlier one that failed left to say. Never rejects.
 */
export async function readContactRequestRoute(
  pair: ContactPair,
): Promise<RouteRead> {
  let unfinished: FailedRead | null;
  // Also on a network without key exchanges, where there is nothing to read.
  let gotAll = true;
  let hasFailed = false;
  try {
    const report = await syncKeyExchangeContactRequests(
      pair.managerId,
      pair.walletId,
    );
    unfinished = unfinishedRead(report);
    gotAll = report?.disposition === 'complete';
  } catch (error) {
    // A network without key exchanges is expected: the older requests go out.
    hasFailed = walletCode(error) !== WALLET_CODES.protocolVersionNotActive;
    unfinished = hasFailed ? couldNotBeRead(error) : null;
  }
  try {
    const route = await contactRequestRoute(
      pair.managerId,
      pair.walletId,
      pair.identityId,
      pair.contactId,
    );
    if (gotAll && unfinished === null) {
      contactRequests.wereRead(pair.managerId, pair.walletId);
    }
    return hasFailed
      ? { kind: 'loaded', route, isUnread: true }
      : { kind: 'loaded', route };
  } catch (error) {
    return {
      kind: 'failed',
      ...(walletCode(error) === WALLET_CODES.privateContactStoreNotRead
        ? unfinished ?? STILL_READING
        : couldNotBeRead(error)),
    };
  }
}

/**
 * Whether the wallet answers the contact's request privately, and so from the
 * shielded balance, where it is accepted with `acceptContactRequest`: it says so of
 * a request that came privately (`receivedPrivately`).
 *
 * The private requests are read first, as that accept does before it decides: the
 * contact can have sent a private one that the wallet has not read yet. Where they
 * cannot be read this rejects, and the accept would be refused too.
 */
export async function walletRepliesPrivately(
  pair: ContactPair,
): Promise<boolean> {
  try {
    const report = await syncPrivateContactRequests(
      pair.managerId,
      pair.walletId,
    );
    if (report?.complete === false) {
      throw new Error(PRIVATE_STORE_NOT_READ_MESSAGE);
    }
  } catch (error) {
    // A network without private requests is expected: there is none to answer.
    if (walletCode(error) !== WALLET_CODES.protocolVersionNotActive) {
      throw error;
    }
  }
  const contact = await privateContact(
    pair.managerId,
    pair.walletId,
    pair.identityId,
    pair.contactId,
  );
  return contact?.receivedPrivately === true;
}

/**
 * What the wallet has of a request from the contact, looked up after the read
 * that comes before every route: that read can find a reply this identity sent
 * before, and the two are contacts from then on.
 *
 * - `waiting`: it waits for an answer.
 * - `answered`: the wallet has its sender as a contact. Nothing is left to send.
 * - `missing`: the wallet has neither.
 */
export async function requestFrom(
  pair: ContactPair,
): Promise<'waiting' | 'answered' | 'missing'> {
  const lists = await contactLists(
    pair.managerId,
    pair.walletId,
    pair.identityId,
  );
  const contact = pair.contactId.toLowerCase();
  const has = (ids: readonly string[] | undefined) =>
    ids?.some(id => id.toLowerCase() === contact) === true;
  if (has(lists?.incoming)) {
    return 'waiting';
  }
  return has(lists?.established) ? 'answered' : 'missing';
}
