/**
 * The two reads of private contact requests that the DashPay sync does not
 * make: the older private store, and the requests that came through a key
 * exchange. Each says why some requests may be left unread, with the reference
 * apps' words. `contactRequestReads.ts` runs them for the lists.
 */
import {
  syncKeyExchangeContactRequests,
  syncPrivateContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  KeyExchangeContactSyncReport,
  PrivateContactSyncReport,
} from '@dashevo/react-native-sdk';
import { errorToJson } from '../../format';
import { contactRequests } from './contactRequests';
import {
  errorText,
  MISSING_RECOVERY_PHRASE_MESSAGE,
  SDK_PINNED_MESSAGE,
  WALLET_CODES,
  walletCode,
} from './contactRequestOutcomes';

/** Rust left some for a later read, as when a node was behind. */
export const NOT_COMPLETE_MESSAGE =
  'Not every contact request could be read yet, so some may be missing. Try again in a moment.';

export const SECRET_STORE_LOCKED_MESSAGE =
  "Some contact requests could not be opened because this device's secure storage was locked. " +
  'Unlock the device, then refresh again.';

/**
 * Why a read may have left some requests. `notice` says it where only that read
 * was asked for. `failure` is the wallet's own text for a read that failed, and
 * `null` where the app has better words, which `notice` then holds.
 */
export interface UnreadContactRequests {
  notice: string;
  failure: string | null;
}

const said = (notice: string | null): UnreadContactRequests | null =>
  notice === null ? null : { notice, failure: null };

/** What a read that failed leaves, or `null` on a network that has no such requests yet, which is expected. */
export function unreadAfterFailure(
  error: unknown,
  what: 'Contact requests' | 'Private requests',
): UnreadContactRequests | null {
  switch (walletCode(error)) {
    case WALLET_CODES.protocolVersionNotActive:
      return null;
    case WALLET_CODES.sdkPinnedBelowProtocolVersion:
      return said(SDK_PINNED_MESSAGE);
    case WALLET_CODES.signingKeyUnavailable:
      return said(
        `Contact requests could not be read: ${MISSING_RECOVERY_PHRASE_MESSAGE}`,
      );
    default: {
      const failure = errorText(error);
      return { notice: `${what} could not be read: ${failure}`, failure };
    }
  }
}

function unsavedNotice(kind: string, identities: number): string {
  return `${kind} for ${identities} ${
    identities === 1 ? 'identity were' : 'identities were'
  } read but not saved. Refresh again.`;
}

/** What one of the reads ended with. */
export type Outcome<T> = { report: T } | { error: unknown };

export async function outcomeOfRead<T>(
  run: () => Promise<T>,
): Promise<Outcome<T>> {
  try {
    return { report: await run() };
  } catch (error) {
    return { error };
  }
}

/** An outcome as the output shows it: the report, or the error's fields. */
export function shownRead(outcome: Outcome<unknown>): unknown {
  return 'error' in outcome
    ? { error: errorToJson(outcome.error) }
    : outcome.report;
}

/** Whether Rust counted nothing it left for a later read: six counts, all zero. */
export function isCompleteRead(report: KeyExchangeContactSyncReport): boolean {
  return (
    report.entriesNotYet === '0' &&
    report.entriesNotServed === '0' &&
    report.identitiesWaitingCount === 0 &&
    report.unpersistedIdentityCount === 0 &&
    report.identitiesReplacedCount === 0 &&
    !report.wrappingKeyUnavailable
  );
}

/** What a read of the older private store left. */
export function unreadOlderPrivate(
  outcome: Outcome<PrivateContactSyncReport>,
): UnreadContactRequests | null {
  if ('error' in outcome) {
    return unreadAfterFailure(outcome.error, 'Private requests');
  }
  const { report } = outcome;
  if ((report?.unpersistedIdentityCount ?? 0) > 0) {
    return said(
      unsavedNotice('Private requests', report.unpersistedIdentityCount),
    );
  }
  return said(report?.complete === false ? NOT_COMPLETE_MESSAGE : null);
}

/** What a read of the requests through key exchanges left. */
export function unreadThroughKeyExchanges(
  outcome: Outcome<KeyExchangeContactSyncReport>,
): UnreadContactRequests | null {
  if ('error' in outcome) {
    return unreadAfterFailure(outcome.error, 'Contact requests');
  }
  const { report } = outcome;
  if (report == null) {
    return null;
  }
  if (report.wrappingKeyUnavailable) {
    return said(SECRET_STORE_LOCKED_MESSAGE);
  }
  if (report.unpersistedIdentityCount > 0) {
    return said(
      unsavedNotice('Contact requests', report.unpersistedIdentityCount),
    );
  }
  return said(isCompleteRead(report) ? null : NOT_COMPLETE_MESSAGE);
}

export async function readOlderPrivateRequests(
  managerId: string,
  walletId: string,
) {
  const outcome = await outcomeOfRead(() =>
    syncPrivateContactRequests(managerId, walletId),
  );
  return { outcome, unread: unreadOlderPrivate(outcome) };
}

/**
 * Reads the requests through key exchanges, and once more where the read left
 * only entries that arrived while it ran. Rust counts those before it can know
 * whose they are, so they may be other people's: the user is told only of what
 * a second read leaves too. One that went to the end ends what a read that failed
 * left to say.
 */
export async function readRequestsThroughKeyExchanges(
  managerId: string,
  walletId: string,
) {
  const read = () =>
    outcomeOfRead(() => syncKeyExchangeContactRequests(managerId, walletId));
  let outcome = await read();
  if (
    'report' in outcome &&
    outcome.report != null &&
    !isCompleteRead(outcome.report) &&
    isCompleteRead({ ...outcome.report, entriesNotYet: '0' })
  ) {
    outcome = await read();
  }
  const unread = unreadThroughKeyExchanges(outcome);
  if ('report' in outcome && unread === null) {
    contactRequests.wereRead(managerId, walletId);
  }
  return { outcome, unread };
}

/**
 * Reads both private stores, as another sync ends a pending request of each.
 * Returns what the user should know, or `null`.
 */
export async function syncPrivateRequests(
  managerId: string,
  walletId: string,
): Promise<string | null> {
  const older = await readOlderPrivateRequests(managerId, walletId);
  const throughKeyExchanges = await readRequestsThroughKeyExchanges(
    managerId,
    walletId,
  );
  const notices = [older.unread, throughKeyExchanges.unread]
    .filter(entry => entry !== null)
    .map(entry => entry.notice);
  return notices.length === 0 ? null : [...new Set(notices)].join('\n');
}
