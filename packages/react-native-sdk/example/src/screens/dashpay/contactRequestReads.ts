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
  syncContactRequestsReporting,
} from '@dashevo/react-native-sdk';
import type { StoredContactRequest } from '@dashevo/react-native-sdk';
import { errorText } from './contactRequestOutcomes';
import { contactRequests } from './contactRequests';
import {
  BLOCKED_MESSAGE,
  dashPayPassEnd,
  hasFailed,
  NOT_COMPLETE_MESSAGE,
  outcomeOfRead,
  readOlderPrivateRequests,
  readRequestsThroughKeyExchanges,
  shownRead,
  unreadPublic,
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
    .filter(
      notice =>
        failed === undefined ||
        (notice !== NOT_COMPLETE_MESSAGE && notice !== BLOCKED_MESSAGE),
    );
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
  /** What is missing for one identity (lowercase) alone: its public requests. */
  missingOf: Readonly<Record<string, Incomplete>>;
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
  const missing = last.missing ?? last.missingOf[identityId.toLowerCase()];
  if (missing !== undefined) {
    return missing;
  }
  // Rust answers a read that had no identity to read for as one that left
  // nothing, and rows that were never loaded are not an empty list.
  return last.readFor.includes(identityId.toLowerCase()) &&
    rowsOfIdentity(current, managerId, walletId, identityId) !== null
    ? { kind: 'complete' }
    : { kind: 'notRead' };
}

/** Counts the deletions of each wallet: a read that began before one says nothing of the wallet restored since. */
const deletions = new Map<string, number>();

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
    const wallet = walletKey(managerId, walletId);
    const deleted = deletions.get(wallet);
    const rows = await dashPayContactRequests(managerId, identityId);
    if (deletions.get(wallet) !== deleted) {
      return;
    }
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
   * private stores, then the stored rows. The public requests are read by
   * themselves every time: the DashPay sync does not say which identities it did
   * not reach. Goes on when the screen is left.
   * Returns what each call ended with. Never rejects.
   */
  async refresh(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Record<string, unknown>> {
    const wallet = walletKey(managerId, walletId);
    const deleted = deletions.get(wallet);
    setRunning(wallet, 1);
    const calls: Record<string, unknown> = {};
    const unread: (UnreadContactRequests | null)[] = [];
    let readFor: string[] = [];
    let missingOf: Record<string, Incomplete> = {};
    let isAsked = false;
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

      const publicRequests = await outcomeOfRead(() =>
        syncContactRequestsReporting(managerId, walletId),
      );
      calls.syncContactRequestsReporting = shownRead(publicRequests);
      const left = unreadPublic(publicRequests);
      unread.push(left.all);
      missingOf = Object.fromEntries(
        Object.entries(left.byIdentity).flatMap(([id, entries]) => {
          const missing = incompleteOf(entries);
          return missing === null ? [] : [[id, missing]];
        }),
      );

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
      isAsked =
        left.all === null &&
        missingOf[identityId.toLowerCase()]?.hasFailed !== true &&
        'report' in dashPay &&
        dashPayPassEnd(dashPay.report) === 'ran' &&
        ![older.outcome, throughKeyExchanges.outcome].some(hasFailed);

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
      const read = { readFor, missing: incompleteOf(unread), missingOf };
      if (deletions.get(wallet) === deleted) {
        update(current => ({
          ...current,
          last: { ...current.last, [wallet]: read },
        }));
      }
      setRunning(wallet, -1);
    }
    if (deletions.get(wallet) !== deleted) {
      return calls;
    }
    await contactRequests.refreshed(
      { managerId, walletId, identityId },
      incompleteOf(unread) === null &&
        missingOf[identityId.toLowerCase()] === undefined,
      isAsked,
    );
    return calls;
  },

  /** Forgets a wallet that was deleted: nothing was read for one restored in its place. */
  forgetWallet(managerId: string, walletId: string): void {
    const wallet = walletKey(managerId, walletId);
    deletions.set(wallet, (deletions.get(wallet) ?? 0) + 1);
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
    deletions.clear();
    update(() => initial);
  },
};
