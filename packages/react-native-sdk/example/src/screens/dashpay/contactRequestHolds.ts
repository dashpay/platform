/**
 * What the wallet holds for the pair of an identity and a contact, as last
 * read, and what a refusal has said of it since. While a pair is held Rust
 * refuses another request to the contact, so the screens offer none.
 * ← KotlinExampleApp's `PrivateRepliesPendingSnapshot`.
 *
 * The wallet alone ends a hold; no sync that merely ended does. A read that
 * failed is not "nothing held": what the last one said stays, and nothing is
 * offered until a read succeeds.
 */
import {
  keyExchangeRequestPending,
  privateContactReadiness,
  privatePairHeld,
  privatePaymentsRestoreFailure,
  publicContactRequestUnconfirmed,
  sentThroughKeyExchange,
} from '@dashevo/react-native-sdk';
import type { PrivateContactReadiness } from '@dashevo/react-native-sdk';
import {
  HOLDS_UNAVAILABLE_MESSAGE,
  KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
  PRIVATE_REQUEST_PENDING_MESSAGE,
  PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
  restoreFailedMessage,
  SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
} from './contactRequestOutcomes';
import type { ContactRequestOutcome } from './contactRequestOutcomes';
import type { ContactPair } from './contactRequestRoutes';

export interface PairHolds {
  /** How the last read of the three holds below ended. */
  read: 'notRead' | 'read' | 'failed';
  /** Held for a private request, one through a key exchange included. */
  privatelyHeld: boolean;
  /** That one is through a key exchange, which another sync ends. */
  throughKeyExchange: boolean;
  /** Held for a public request that awaits its outcome. */
  publicUnconfirmed: boolean;
  /** A send or an accept was refused as pending since the last successful read. */
  refusedAsPending: boolean;
  /** One may have gone through, or was refused for a public one, since then. */
  awaitingOutcome: boolean;
  /** One was refused because private payments are not restored (code 72). */
  refusedAsRestoring: boolean;
  /** The wallet's readiness, as last read; `null` until a read succeeds. */
  readiness: PrivateContactReadiness | null;
  /** Why the last restoration failed, or `null`. */
  restoreFailure: string | null;
  /**
   * Whether our latest request to the contact went through a key exchange, so
   * that what is held is a rotation. `false` where there is none, `null` when
   * it is not known.
   */
  sentThroughKeyExchange: boolean | null;
}

export const NO_HOLDS_READ: PairHolds = {
  read: 'notRead',
  privatelyHeld: false,
  throughKeyExchange: false,
  publicUnconfirmed: false,
  refusedAsPending: false,
  awaitingOutcome: false,
  refusedAsRestoring: false,
  readiness: null,
  restoreFailure: null,
  sentThroughKeyExchange: null,
};

export const isPending = (holds: PairHolds) =>
  holds.privatelyHeld || holds.refusedAsPending;

export const isAwaitingOutcome = (holds: PairHolds) =>
  holds.publicUnconfirmed || holds.awaitingOutcome;

export const isRestoring = (holds: PairHolds) =>
  holds.refusedAsRestoring ||
  holds.readiness?.privatePaymentsRestored === false;

/** Whether a read says that the wallet holds the pair. One that failed does not. */
export const isKnownToHold = (holds: PairHolds) =>
  holds.read === 'read' && (holds.privatelyHeld || holds.publicUnconfirmed);

/** Whether a request may be offered: the last read succeeded and found the pair free. */
export const allowsSubmission = (holds: PairHolds) =>
  holds.read === 'read' &&
  !isPending(holds) &&
  !isAwaitingOutcome(holds) &&
  !isRestoring(holds);

/**
 * Whether the user may have the wallet look again at the first request, or the
 * reply, the contact is held for. Never for a rotation, which would be paid for
 * again, nor when it is not known whether it is one.
 */
export const offersKeyExchangeRetry = (holds: PairHolds) =>
  holds.read === 'read' &&
  holds.throughKeyExchange &&
  holds.sentThroughKeyExchange === false &&
  !isAwaitingOutcome(holds) &&
  !isRestoring(holds);

/** What the pair waits for, or `null` when it waits for nothing. */
export function holdsMessage(holds: PairHolds): string | null {
  if (isRestoring(holds)) {
    return holds.restoreFailure === null
      ? SETTING_UP_PRIVATE_PAYMENTS_MESSAGE
      : restoreFailedMessage(holds.restoreFailure);
  }
  if (isAwaitingOutcome(holds)) {
    return PUBLIC_REQUEST_UNCONFIRMED_MESSAGE;
  }
  if (holds.throughKeyExchange) {
    return KEY_EXCHANGE_REQUEST_PENDING_MESSAGE;
  }
  if (isPending(holds)) {
    return PRIVATE_REQUEST_PENDING_MESSAGE;
  }
  return holds.read === 'failed' ? HOLDS_UNAVAILABLE_MESSAGE : null;
}

/** `holds` after a send or an accept ended so. The next successful read decides. */
export function withOutcome(
  holds: PairHolds,
  outcome: ContactRequestOutcome,
): PairHolds {
  switch (outcome.kind) {
    case 'anotherRequestPending':
    case 'paidNotReadBack':
      return { ...holds, refusedAsPending: true };
    case 'mayHaveGoneThrough':
    case 'publicRequestUnconfirmed':
      return { ...holds, awaitingOutcome: true };
    case 'privatePaymentsNotRestored':
      return { ...holds, refusedAsRestoring: true };
    case 'failed':
      return holds;
  }
}

async function answerOr<T>(fallback: T, ask: () => Promise<T>): Promise<T> {
  try {
    return await ask();
  } catch {
    return fallback;
  }
}

/** `before` after a read of everything above. Never rejects. */
export async function readPairHolds(
  pair: ContactPair,
  before: PairHolds,
): Promise<PairHolds> {
  const ours = [pair.managerId, pair.walletId, pair.identityId] as const;
  const withContact = [...ours, pair.contactId] as const;

  // Rejects for an identity the wallet does not hold. On Android the reads below
  // answer for such a one as if nothing were there.
  const answered = await answerOr<PrivateContactReadiness | null>(null, () =>
    privateContactReadiness(...ours),
  );
  const readiness = answered ?? before.readiness;
  const restoreFailure =
    readiness?.privatePaymentsRestoreFailed === true
      ? await answerOr(before.restoreFailure, () =>
          privatePaymentsRestoreFailure(...ours),
        )
      : null;
  const next: PairHolds = {
    ...before,
    readiness,
    restoreFailure,
    refusedAsRestoring:
      before.refusedAsRestoring && readiness?.privatePaymentsRestored !== true,
    sentThroughKeyExchange: await answerOr<boolean | null>(
      null,
      async () =>
        (await sentThroughKeyExchange(...withContact)) ??
        (answered === null ? null : false),
    ),
  };
  try {
    const privatelyHeld = (await privatePairHeld(...withContact)) === true;
    const throughKeyExchange =
      (await keyExchangeRequestPending(...withContact)) === true;
    const publicUnconfirmed =
      (await publicContactRequestUnconfirmed(...withContact)) === true;
    return {
      ...next,
      read: 'read',
      privatelyHeld,
      // The first read says whether a send is offered: only what it holds too.
      throughKeyExchange: privatelyHeld && throughKeyExchange,
      publicUnconfirmed,
      refusedAsPending: false,
      awaitingOutcome: false,
    };
  } catch {
    return { ...next, read: 'failed' };
  }
}
