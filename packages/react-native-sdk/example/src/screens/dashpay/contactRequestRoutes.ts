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
  syncKeyExchangeContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  ContactRequestRoute,
  KeyExchangeContactSyncReport,
} from '@dashevo/react-native-sdk';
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

/** What one read of the route gave. */
export type RouteRead =
  | { kind: 'loaded'; route: ContactRequestRoute }
  /** It could not be read; the message says why. Nothing was sent. */
  | { kind: 'failed'; message: string };

export type RouteState = { kind: 'loading' } | RouteRead;

export const PRIVATE_AND_PAID_NOTE =
  "This request is private and paid from this wallet's shielded balance. Nothing on chain names " +
  'either of you.';

/** This app sends the older kinds with one button for each call, as it does every other call. */
export const OLDER_REQUEST_NOTE =
  'This contact is reached with an older contact request. Send it with sendContactRequest or ' +
  'sendPrivateContactRequest on DashPay > Contacts.';

export const OLDER_ACCEPT_NOTE =
  'This request is answered with an older contact request. Nothing was sent. Accept it with ' +
  'acceptContactRequest on DashPay > Contacts.';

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

/** What a form says beside its send. */
export function routeNote(route: ContactRequestRoute): string {
  return (
    missingKeysMessage(route) ??
    (route === 'keyExchange' ? PRIVATE_AND_PAID_NOTE : OLDER_REQUEST_NOTE)
  );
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
    return { kind: 'stop', message: read.message };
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

/** Why a read that ended without an error is unfinished, where the user can try again. */
function unfinishedRead(
  report: KeyExchangeContactSyncReport | undefined,
): string | null {
  if (report?.wrappingKeyUnavailable === true) {
    return (
      "Your contact requests could not be opened because this device's secure storage was locked. " +
      'Nothing was sent. Unlock the device, then try again.'
    );
  }
  return (report?.unpersistedIdentityCount ?? 0) > 0
    ? 'Your contact requests were read but could not be saved, so nothing was sent. Try again.'
    : null;
}

function couldNotBeRead(error: unknown): string {
  const why =
    walletCode(error) === WALLET_CODES.signingKeyUnavailable
      ? MISSING_RECOVERY_PHRASE_MESSAGE
      : `Try again. ${errorText(error)}`;
  return `Your contact requests could not be read, so nothing was sent. ${why}`;
}

/**
 * Reads the requests, then asks for the route. An unfinished read stops nothing
 * by itself: Rust says whether the route needs it. Never rejects.
 */
export async function readContactRequestRoute(
  pair: ContactPair,
): Promise<RouteRead> {
  let unfinished: string | null;
  try {
    unfinished = unfinishedRead(
      await syncKeyExchangeContactRequests(pair.managerId, pair.walletId),
    );
  } catch (error) {
    // A network without key exchanges is expected: the older requests go out.
    unfinished =
      walletCode(error) === WALLET_CODES.protocolVersionNotActive
        ? null
        : couldNotBeRead(error);
  }
  try {
    const route = await contactRequestRoute(
      pair.managerId,
      pair.walletId,
      pair.identityId,
      pair.contactId,
    );
    return { kind: 'loaded', route };
  } catch (error) {
    return {
      kind: 'failed',
      message:
        walletCode(error) === WALLET_CODES.privateContactStoreNotRead
          ? unfinished ?? PRIVATE_STORE_NOT_READ_MESSAGE
          : couldNotBeRead(error),
    };
  }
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
