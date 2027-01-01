/**
 * How the requests between an identity and a contact stand, by the wallet's one
 * answer (`latestContactRequests`). Every control that sends to the contact, and the
 * sentence beside it, follows this and which call of the app runs
 * (`contactRequests`). The app holds a contact for no other reason.
 * ← SwiftExampleApp's `ContactStanding`.
 */
import {
  keyExchangeRequestPending,
  latestContactRequests,
  privateContactReadiness,
  privatePairHeld,
  privatePaymentsRestoreFailure,
  publicContactRequestUnconfirmed,
} from '@dashevo/react-native-sdk';
import type {
  LatestContactRequests,
  PrivateContactReadiness,
} from '@dashevo/react-native-sdk';
import {
  EARLIER_UNSETTLED_MESSAGE,
  KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
  PRIVATE_REQUEST_PENDING_MESSAGE,
  PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
  restoreFailedMessage,
  SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
  STANDING_UNKNOWN_MESSAGE,
} from './contactRequestOutcomes';
import type { ContactPair } from './contactRequestRoutes';

/**
 * What an unsettled request is, for the text about it alone. That there is one is
 * the word of `latestContactRequests`.
 */
export type UnsettledRequest =
  | 'public'
  | 'olderPrivate'
  | 'throughKeyExchange'
  /** The wallet did not say which. */
  | 'notNamed';

/** What the wallet said when it was asked about a pair last. */
export interface WalletAnswer {
  /** The manager that was asked. One opened again starts with nothing read. */
  managerId: string;
  /** `null` when it could not say. */
  latest: LatestContactRequests | null;
  /**
   * The last `latest` that said something, for what a page shows of the past and
   * never for a control: how a request went does not change by a question that failed.
   */
  known: LatestContactRequests | null;
  unsettled: UnsettledRequest;
  /** `null` until it could be read. */
  readiness: PrivateContactReadiness | null;
  /** Why the last restoration of the private payments failed, or `null`. */
  restoreFailure: string | null;
  /** Whether no call of the app for the pair began or ended since it was asked. */
  isCurrent: boolean;
}

export type ContactStanding =
  /** The wallet was not asked since the last call for the pair began or ended. */
  | { kind: 'notAsked' }
  /** It could not say, or gave an answer this app does not know. */
  | { kind: 'unknown' }
  /** It has to restore its private payments first, and `text` says how that goes. */
  | { kind: 'restoring'; text: string }
  /** A request to the contact, of any kind, is on its way or may still arrive. */
  | { kind: 'unsettled'; request: UnsettledRequest }
  /** Nothing is on its way as far as the wallet has read, and it has not read everything. */
  | { kind: 'notReadYet'; latest: LatestContactRequests }
  /** Nothing is on its way, and everything is read. */
  | { kind: 'settled'; latest: LatestContactRequests };

/**
 * Whether nothing from the identity to the contact, of any kind, is on its way, and
 * every request between the two is read. The wallet gives these three answers only then.
 */
export const isSettled = ({ rotation }: LatestContactRequests): boolean =>
  rotation === 'possible' ||
  rotation === 'nothingToFollow' ||
  rotation === 'referencesUsedUp';

/** What to say while the wallet's private payments are not restored, or `null`. */
function restoringText({
  readiness,
  restoreFailure,
}: WalletAnswer): string | null {
  if (readiness?.privatePaymentsRestored !== false) {
    return null;
  }
  return restoreFailure === null
    ? SETTING_UP_PRIVATE_PAYMENTS_MESSAGE
    : restoreFailedMessage(restoreFailure);
}

export function standingFrom(
  answer: WalletAnswer | undefined,
): ContactStanding {
  if (answer === undefined || !answer.isCurrent) {
    return { kind: 'notAsked' };
  }
  // First of all: it was read after the answer, which then may not know of payments that
  // can still arrive.
  const restoring = restoringText(answer);
  if (restoring !== null) {
    return { kind: 'restoring', text: restoring };
  }
  const { latest, unsettled } = answer;
  if (latest !== null && isSettled(latest)) {
    return { kind: 'settled', latest };
  }
  if (latest?.rotation === 'notReadYet') {
    return { kind: 'notReadYet', latest };
  }
  return latest?.rotation === 'earlierUnsettled'
    ? { kind: 'unsettled', request: unsettled }
    : { kind: 'unknown' };
}

/**
 * Whether a first request, or a reply, may be offered. Also where the wallet has not
 * read everything yet: each of them reads the requests before it decides, and the
 * older kinds do not need every read.
 */
export const offersSubmission = ({ kind }: ContactStanding): boolean =>
  kind === 'settled' || kind === 'notReadYet';

/**
 * Whether the wallet has a request of the identity to the contact, of any kind. Also where
 * it has not read everything yet: what it has by then, no later read takes away.
 */
export const hasOurRequest = (standing: ContactStanding): boolean =>
  (standing.kind === 'settled' || standing.kind === 'notReadYet') &&
  standing.latest.sent !== 'none';

/**
 * Whether an accept of the contact's request may be offered. Not once the wallet has one of
 * ours to them, whichever came first and of whatever kind: the two are contacts then, and the
 * wallet takes ours for the reply and sends nothing.
 */
export const offersAccept = (standing: ContactStanding): boolean =>
  offersSubmission(standing) && !hasOurRequest(standing);

/** Whether another request may follow the latest one. */
export const offersRotation = (standing: ContactStanding): boolean =>
  standing.kind === 'settled' && standing.latest.rotation === 'possible';

/**
 * Whether what the contact waits for (`waitOf`) says all there is about an earlier
 * request. What the last call was told of one adds nothing then.
 */
export const speaksForEarlierRequest = ({ kind }: ContactStanding): boolean =>
  kind === 'unsettled' || kind === 'restoring';

/** What a contact waits for. */
export interface ContactWait {
  text: string;
  /** Not where no sync settles it: private payments that are being restored. */
  offersSync: boolean;
}

const UNSETTLED_MESSAGES: Record<UnsettledRequest, string> = {
  public: PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
  olderPrivate: PRIVATE_REQUEST_PENDING_MESSAGE,
  throughKeyExchange: KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
  notNamed: EARLIER_UNSETTLED_MESSAGE,
};

/** What stands in the way of a request to the contact, or `null` where nothing does. */
export function waitOf(standing: ContactStanding): ContactWait | null {
  switch (standing.kind) {
    case 'unknown':
      return { text: STANDING_UNKNOWN_MESSAGE, offersSync: true };
    case 'restoring':
      return { text: standing.text, offersSync: false };
    case 'unsettled':
      return { text: UNSETTLED_MESSAGES[standing.request], offersSync: true };
    default:
      return null;
  }
}

async function answerOr<T>(fallback: T, ask: () => Promise<T>): Promise<T> {
  try {
    return await ask();
  } catch {
    return fallback;
  }
}

type Handles = [
  managerId: string,
  walletId: string,
  identityId: string,
  contactId: string,
];

const handlesOf = (pair: ContactPair): Handles => [
  pair.managerId,
  pair.walletId,
  pair.identityId,
  pair.contactId,
];

/** Which request the wallet waits for. A read that fails here frees nothing. Never rejects. */
export const unsettledRequest = (pair: ContactPair) =>
  answerOr<UnsettledRequest>('notNamed', async () => {
    const handles = handlesOf(pair);
    if (await publicContactRequestUnconfirmed(...handles)) {
      return 'public';
    }
    if (await keyExchangeRequestPending(...handles)) {
      return 'throughKeyExchange';
    }
    return (await privatePairHeld(...handles)) ? 'olderPrivate' : 'notNamed';
  });

/** Asks the wallet about `pair`. `before`: what it said last. Never rejects. */
export async function askWallet(
  pair: ContactPair,
  before: WalletAnswer | undefined,
): Promise<WalletAnswer> {
  const { managerId, walletId, identityId } = pair;
  const latest = await answerOr<LatestContactRequests | null>(
    null,
    async () => (await latestContactRequests(...handlesOf(pair))) ?? null,
  );
  // After it, as that question itself tries again to restore the private payments.
  // A readiness that could not be read keeps what the last one said.
  const lastReadiness = before?.readiness ?? null;
  const readiness = await answerOr(
    lastReadiness,
    async () =>
      (await privateContactReadiness(managerId, walletId, identityId)) ??
      lastReadiness,
  );
  return {
    managerId,
    latest,
    known: latest ?? before?.known ?? null,
    unsettled:
      latest?.rotation === 'earlierUnsettled'
        ? await unsettledRequest(pair)
        : 'notNamed',
    readiness,
    restoreFailure:
      readiness?.privatePaymentsRestoreFailed === true
        ? await answerOr(before?.restoreFailure ?? null, () =>
            privatePaymentsRestoreFailure(managerId, walletId, identityId),
          )
        : null,
    isCurrent: true,
  };
}
