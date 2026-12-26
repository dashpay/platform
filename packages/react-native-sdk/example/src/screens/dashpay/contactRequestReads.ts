/**
 * How far the contact requests of each wallet were read since its manager was
 * opened, and the stored rows of its identities. The private requests are read
 * only when a list is refreshed, and the first read takes a while, so an empty
 * list alone does not say that there are none. Not state of a screen: a read
 * goes on when its list is left. ← `ContactRequestReads` of both reference apps.
 */
import { useSyncExternalStore } from 'react';
import {
  dashPayContactRequests,
  dashPaySyncNow,
  inMemoryIdentityIds,
  syncContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  DashPaySyncSummary,
  StoredContactRequest,
} from '@dashevo/react-native-sdk';
import { errorText } from './contactRequestOutcomes';
import { contactRequests } from './contactRequests';
import {
  NOT_COMPLETE_MESSAGE,
  outcomeOfRead,
  readOlderPrivateRequests,
  readRequestsThroughKeyExchanges,
  shownRead,
  unreadAfterFailure,
} from './refresh';
import type { UnreadContactRequests } from './refresh';

export type ContactRequestReadState =
  | { kind: 'notRead' }
  | { kind: 'reading' }
  /** The last read left some. `hasFailed`: a part of it could not be read at all. */
  | { kind: 'incomplete'; reason: string; hasFailed: boolean }
  /** The last read went to the end. Only then does an empty list mean that there is nothing. */
  | { kind: 'complete' };

type Incomplete = Extract<ContactRequestReadState, { kind: 'incomplete' }>;

/** What a list says of it, or `null`. One with rows does not mention that nothing was read yet. */
export function readStateText(
  read: ContactRequestReadState,
  isListEmpty: boolean,
): string | null {
  switch (read.kind) {
    case 'notRead':
      return isListEmpty
        ? 'Not read yet. Private contact requests are read when this list is refreshed, and that has not happened since the app was started.'
        : null;
    case 'reading':
      return 'Reading contact requests. The first time can take a minute.';
    case 'incomplete':
      return read.reason;
    case 'complete':
      return null;
  }
}

/** The control to read, or `null` where there is none to offer. */
export function readStateControl(
  read: ContactRequestReadState,
  isListEmpty: boolean,
): string | null {
  switch (read.kind) {
    case 'notRead':
      return isListEmpty ? 'Read now' : null;
    case 'incomplete':
      return 'Read again';
    default:
      return null;
  }
}

/** The testID of the text, the same as in both reference apps. */
export function readStateTestId(read: ContactRequestReadState): string {
  switch (read.kind) {
    case 'reading':
      return 'dashpay.requests.reading';
    case 'notRead':
      return 'dashpay.requests.notRead';
    default:
      return read.kind === 'incomplete' && read.hasFailed
        ? 'dashpay.requests.readFailed'
        : 'dashpay.requests.privateRefreshNotice';
  }
}

/** What a list says of what the reads left, or `null` when they left nothing. */
export function incompleteOf(
  unread: readonly (UnreadContactRequests | null)[],
): Incomplete | null {
  const left = unread.filter(entry => entry !== null);
  const failed = left.find(entry => entry.failure !== null);
  const others = left
    .filter(entry => entry.failure === null)
    .map(entry => entry.notice)
    // A failure says that already.
    .filter(notice => failed === undefined || notice !== NOT_COMPLETE_MESSAGE);
  const lines = [
    ...(failed === undefined
      ? []
      : [
          `Contact requests could not be read, so this list may be incomplete. ${failed.failure}`,
        ]),
    ...new Set(others),
  ];
  return lines.length === 0
    ? null
    : {
        kind: 'incomplete',
        reason: lines.join('\n'),
        hasFailed: failed !== undefined,
      };
}

interface WalletRead {
  /** The identities (lowercase) the wallet had loaded: the read was made for no other. */
  readFor: readonly string[];
  missing: Incomplete | null;
}

export interface ContactRequestReadsState {
  running: Readonly<Record<string, number>>;
  last: Readonly<Record<string, WalletRead>>;
  rows: Readonly<Record<string, readonly StoredContactRequest[]>>;
}

const initial: ContactRequestReadsState = { running: {}, last: {}, rows: {} };
let state = initial;
const listeners = new Set<() => void>();

function update(
  change: (current: ContactRequestReadsState) => ContactRequestReadsState,
): void {
  state = change(state);
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useContactRequestReads(): ContactRequestReadsState {
  return useSyncExternalStore(
    subscribe,
    () => state,
    () => state,
  );
}

const walletKey = (managerId: string, walletId: string) =>
  `${managerId}\n${walletId.toLowerCase()}`;
const rowsKey = (managerId: string, walletId: string, identityId: string) =>
  `${walletKey(managerId, walletId)}\n${identityId.toLowerCase()}`;

/** The stored rows of an identity, or `null` when they were not loaded. */
export function rowsOfIdentity(
  current: ContactRequestReadsState,
  managerId: string,
  walletId: string,
  identityId: string,
): readonly StoredContactRequest[] | null {
  return current.rows[rowsKey(managerId, walletId, identityId)] ?? null;
}

export function readStateOf(
  current: ContactRequestReadsState,
  managerId: string,
  walletId: string,
  identityId: string,
): ContactRequestReadState {
  const wallet = walletKey(managerId, walletId);
  if ((current.running[wallet] ?? 0) > 0) {
    return { kind: 'reading' };
  }
  const last = current.last[wallet];
  if (last === undefined) {
    return { kind: 'notRead' };
  }
  if (last.missing !== null) {
    return last.missing;
  }
  // Rust answers a read that had no identity to read for as one that left
  // nothing, and rows that were never loaded are not an empty list.
  return last.readFor.includes(identityId.toLowerCase()) &&
    rowsOfIdentity(current, managerId, walletId, identityId) !== null
    ? { kind: 'complete' }
    : { kind: 'notRead' };
}

/** Whether the sync ran and read every wallet. One that found another running did not, and has no time then. */
function readEveryWallet(
  summary: DashPaySyncSummary | null | undefined,
): boolean {
  return summary?.errors === 0 && summary.syncUnixSeconds !== '0';
}

function setRunning(wallet: string, by: 1 | -1): void {
  update(current => ({
    ...current,
    running: {
      ...current.running,
      [wallet]: (current.running[wallet] ?? 0) + by,
    },
  }));
}

export const contactRequestReads = {
  current: (): ContactRequestReadsState => state,

  setRows(
    managerId: string,
    walletId: string,
    identityId: string,
    rows: readonly StoredContactRequest[],
  ): void {
    update(current => ({
      ...current,
      rows: {
        ...current.rows,
        [rowsKey(managerId, walletId, identityId)]: rows,
      },
    }));
  },

  /** Loads the stored rows of an identity: a local read. */
  async loadRows(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<void> {
    const rows = await dashPayContactRequests(managerId, identityId);
    contactRequestReads.setRows(
      managerId,
      walletId,
      identityId,
      Array.isArray(rows) ? rows : [],
    );
  },

  /**
   * Reads what the lists show for every identity of the wallet: the DashPay
   * sync first, as it settles a public request awaiting its outcome, then both
   * private stores, then the stored rows. Where the DashPay sync is not known to
   * have read the public requests, they are read by themselves, unless a private
   * read failed: one failure is enough to say. Goes on when the screen is left.
   * Returns what each call ended with. Never rejects.
   */
  async refresh(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Record<string, unknown>> {
    const wallet = walletKey(managerId, walletId);
    setRunning(wallet, 1);
    const calls: Record<string, unknown> = {};
    const unread: (UnreadContactRequests | null)[] = [];
    let readFor: string[] = [];
    try {
      const dashPay = await outcomeOfRead(() => dashPaySyncNow(managerId));
      calls.dashPaySyncNow = shownRead(dashPay);

      // Taken before the reads, which read for no other.
      const loaded = await outcomeOfRead(() =>
        inMemoryIdentityIds(managerId, walletId),
      );
      readFor =
        'report' in loaded && Array.isArray(loaded.report)
          ? loaded.report.map(id => id.toLowerCase())
          : [];

      const older = await readOlderPrivateRequests(managerId, walletId);
      calls.syncPrivateContactRequests = shownRead(older.outcome);
      const throughKeyExchanges = await readRequestsThroughKeyExchanges(
        managerId,
        walletId,
      );
      calls.syncKeyExchangeContactRequests = shownRead(
        throughKeyExchanges.outcome,
      );
      unread.push(older.unread, throughKeyExchanges.unread);

      const hasReadPublic =
        'report' in dashPay && readEveryWallet(dashPay.report);
      if (
        !hasReadPublic &&
        !unread.some(entry => entry !== null && entry.failure !== null)
      ) {
        const publicRequests = await outcomeOfRead(() =>
          syncContactRequests(managerId, walletId),
        );
        calls.syncContactRequests = shownRead(publicRequests);
        unread.push(
          'error' in publicRequests
            ? unreadAfterFailure(publicRequests.error, 'Contact requests')
            : null,
        );
      }

      for (const owner of new Set([...readFor, identityId.toLowerCase()])) {
        const stored = await outcomeOfRead(() =>
          contactRequestReads.loadRows(managerId, walletId, owner),
        );
        if ('error' in stored) {
          calls.dashPayContactRequests = shownRead(stored);
          unread.push({
            notice: `The stored contact requests could not be loaded: ${errorText(
              stored.error,
            )}`,
            failure: null,
          });
        }
      }
    } finally {
      const read = { readFor, missing: incompleteOf(unread) };
      update(current => ({
        ...current,
        last: { ...current.last, [wallet]: read },
      }));
      setRunning(wallet, -1);
    }
    await contactRequests.refreshed(
      { managerId, walletId, identityId },
      incompleteOf(unread) === null,
    );
    return calls;
  },

  /** Forgets a wallet that was deleted: nothing was read for one restored in its place. */
  forgetWallet(managerId: string, walletId: string): void {
    const wallet = walletKey(managerId, walletId);
    update(current => ({
      running: current.running,
      last: Object.fromEntries(
        Object.entries(current.last).filter(([key]) => key !== wallet),
      ),
      rows: Object.fromEntries(
        Object.entries(current.rows).filter(
          ([key]) => !key.startsWith(`${wallet}\n`),
        ),
      ),
    }));
  },

  /** Back to the state of an app just started, for tests. */
  reset(): void {
    update(() => initial);
  },
};
