/**
 * The refresh of the Contacts and requests list, as the reference apps' pull
 * to refresh on their Requests screen: the DashPay sync, then the two reads
 * it does not make (the private store, and the requests that came through a
 * key exchange), then the stored rows. A sync that fails does not stop the
 * next one, as in both apps.
 *
 * `dashPaySyncNow` starts no pass while one runs and then resolves at once, so
 * the rows can be older than that pass: refresh again once it has ended.
 */
import {
  dashPayContactRequests,
  dashPaySyncNow,
  isDashSdkError,
  syncKeyExchangeContactRequests,
  syncPrivateContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  KeyExchangeContactSyncReport,
  PrivateContactSyncReport,
  StoredContactRequest,
} from '@dashevo/react-native-sdk';
import { errorToJson } from '../../format';

/** `ErrorProtocolVersionNotActive`: the network does not serve such requests yet. */
const PROTOCOL_VERSION_NOT_ACTIVE = 70;
/** `ErrorSdkPinnedBelowProtocolVersion`. */
const SDK_PINNED_BELOW_PROTOCOL_VERSION = 75;

const SDK_PINNED_MESSAGE =
  "This build's SDK is pinned below the protocol version private contact requests need. " +
  "Raise or remove the SDK's protocol version pin.";

export const SECRET_STORE_LOCKED_MESSAGE =
  "Some contact requests could not be opened because this device's secure storage was locked. " +
  'Unlock the device, then refresh again.';

/** The notice of requests that were read and not saved, or `null` when all were. */
function unsavedNotice(kind: string, identities: number): string | null {
  return identities > 0
    ? `${kind} for ${identities} ${
        identities === 1 ? 'identity were' : 'identities were'
      } read but not saved. Refresh again.`
    : null;
}

/**
 * The notice of a read that failed, or `null` on a network that does not
 * serve such requests yet, which is expected.
 */
function failureNotice(kind: string, error: unknown): string | null {
  if (isDashSdkError(error) && error.domain === 'wallet') {
    if (error.code === PROTOCOL_VERSION_NOT_ACTIVE) {
      return null;
    }
    if (error.code === SDK_PINNED_BELOW_PROTOCOL_VERSION) {
      return SDK_PINNED_MESSAGE;
    }
  }
  return `${kind} could not be read: ${messageOf(error)}`;
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** What one of the reads ended with. */
export type Outcome<T> = { report: T } | { error: unknown };

/** What the user should know of a read of the private store, or `null`. */
export function privateContactNotice(
  outcome: Outcome<PrivateContactSyncReport>,
): string | null {
  return 'error' in outcome
    ? failureNotice('Private requests', outcome.error)
    : unsavedNotice('Private requests', outcome.report.unpersistedIdentityCount);
}

/**
 * What the user should know of a read of the requests through a key exchange,
 * or `null`. An entry left for a later read because a node was behind is not
 * told: the next refresh reads it, and the user has nothing to do.
 */
export function keyExchangeContactNotice(
  outcome: Outcome<KeyExchangeContactSyncReport>,
): string | null {
  if ('error' in outcome) {
    return failureNotice('Contact requests', outcome.error);
  }
  return outcome.report.wrappingKeyUnavailable
    ? SECRET_STORE_LOCKED_MESSAGE
    : unsavedNotice('Contact requests', outcome.report.unpersistedIdentityCount);
}

async function outcomeOf<T>(run: () => Promise<T>): Promise<Outcome<T>> {
  try {
    return { report: await run() };
  } catch (error) {
    return { error };
  }
}

/** An outcome as the output shows it: the report, or the error's fields. */
function shown(outcome: Outcome<unknown>): unknown {
  return 'error' in outcome
    ? { error: errorToJson(outcome.error) }
    : outcome.report;
}

export interface ContactRequestsRefresh {
  /** The stored rows, or `null` when they could not be read. */
  rows: StoredContactRequest[] | null;
  /** What the user should act on, one line each, or `null`. */
  notice: string | null;
  /** What each sync ended with, by call, and the read of the rows when it failed. */
  calls: Record<string, unknown>;
}

/**
 * Runs the three syncs one after the other, then reads the stored rows of
 * `identityId`. Never rejects: what the syncs found is told also when the rows
 * cannot be read.
 */
export async function refreshContactRequests(
  managerId: string,
  walletId: string,
  identityId: string,
): Promise<ContactRequestsRefresh> {
  const dashPay = await outcomeOf(() => dashPaySyncNow(managerId));
  const privateStore = await outcomeOf(() =>
    syncPrivateContactRequests(managerId, walletId),
  );
  const keyExchange = await outcomeOf(() =>
    syncKeyExchangeContactRequests(managerId, walletId),
  );
  const stored = await outcomeOf(() =>
    dashPayContactRequests(managerId, identityId),
  );
  const notices = [
    privateContactNotice(privateStore),
    keyExchangeContactNotice(keyExchange),
    'error' in stored
      ? `The stored contact requests could not be loaded: ${messageOf(stored.error)}`
      : null,
  ].filter(notice => notice !== null);
  return {
    rows: 'error' in stored ? null : stored.report,
    notice: notices.length === 0 ? null : notices.join('\n'),
    calls: {
      dashPaySyncNow: shown(dashPay),
      syncPrivateContactRequests: shown(privateStore),
      syncKeyExchangeContactRequests: shown(keyExchange),
      ...('error' in stored ? { dashPayContactRequests: shown(stored) } : {}),
    },
  };
}
