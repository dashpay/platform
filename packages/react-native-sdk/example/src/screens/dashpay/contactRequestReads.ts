/**
 * How far the contact requests of each wallet were read since its manager was
 * opened, and the stored rows of its identities. The private requests are read
 * only when a list is refreshed, and the first read takes a while, so an empty
 * list alone does not say that there are none. Not state of a screen: a read
 * goes on when its list is left. ← `ContactRequestReads` of both reference apps.
 */
import { useSyncExternalStore } from 'react';
import {
  contactRequestsFromCode,
  dashPayContactRequests,
  dashPaySyncNow,
  inMemoryIdentityIds,
  privateContactReadiness,
  syncContactRequestsReporting,
} from '@dashevo/react-native-sdk';
import type { StoredContactRequest } from '@dashevo/react-native-sdk';
import { errorText } from './contactRequestOutcomes';
import { contactRequests, untilDeleted } from './contactRequests';
import { thenAskShown } from './contactRequestWatch';
import {
  BLOCKED_MESSAGE,
  NOT_COMPLETE_MESSAGE,
  outcomeOfRead,
  readOlderPrivateRequests,
  readRequestsThroughKeyExchanges,
  runSettlingShieldedPass,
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
  /** The senders (lowercase) of the requests that came from an identity's contact code, as the wallet said when its rows were loaded. */
  fromCode: Readonly<Record<string, ReadonlySet<string>>>;
}

const initial: ContactRequestReadsState = {
  running: {},
  last: {},
  rows: {},
  fromCode: {},
};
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

const NONE: ReadonlySet<string> = new Set();

/** The senders (lowercase) of the pending requests that came from the identity's contact code, as the wallet said last. */
export function fromCodeOfIdentity(
  current: ContactRequestReadsState,
  managerId: string,
  walletId: string,
  identityId: string,
): ReadonlySet<string> {
  return current.fromCode[rowsKey(managerId, walletId, identityId)] ?? NONE;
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

/** Counts the asks for the requests from a code: an answer that comes after a later one is dropped. */
let asks = 0;
const lastAsks = new Map<string, number>();

/** Takes the answer to `ask`, unless a later one was answered. */
function setFromCode(key: string, ask: number, senders: unknown): void {
  if (ask <= (lastAsks.get(key) ?? 0)) {
    return;
  }
  lastAsks.set(key, ask);
  const ids: string[] = Array.isArray(senders) ? senders : [];
  update(current => ({
    ...current,
    fromCode: {
      ...current.fromCode,
      [key]: new Set(ids.map(id => id.toLowerCase())),
    },
  }));
}

/** What tells a request from others apart from another of the same sender, by the sender (lowercase). */
const requestsBySender = (rows: readonly StoredContactRequest[]) =>
  new Map(
    rows
      .filter(row => !row.isOutgoing)
      .map(row => [
        row.contactIdentityId.toLowerCase(),
        `${row.createdAtMillis} ${row.autoAcceptProof}`,
      ]),
  );

/**
 * Takes the stored rows of an identity. A mark stays only on the row it was read for,
 * and an answer still to come was asked for the rows before.
 */
function setRows(key: string, rows: readonly StoredContactRequest[]): void {
  lastAsks.set(key, asks);
  update(current => {
    const before = requestsBySender(current.rows[key] ?? []);
    const now = requestsBySender(rows);
    const marked = [...(current.fromCode[key] ?? [])];
    return {
      ...current,
      rows: { ...current.rows, [key]: rows },
      fromCode: {
        ...current.fromCode,
        [key]: new Set(marked.filter(id => before.get(id) === now.get(id))),
      },
    };
  });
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

/** Whether the wallet says now that a private request the identity paid for may be unresolved, also one of before this start. */
const hasUnresolvedPayment = (
  managerId: string,
  walletId: string,
  identityId: string,
): Promise<boolean> =>
  privateContactReadiness(managerId, walletId, identityId).then(
    readiness => readiness?.unresolvedPrivatePayment === true,
    () => false,
  );

export const contactRequestReads = {
  current: (): ContactRequestReadsState => state,

  /**
   * Asks the wallet which pending requests to the identity came from its contact code.
   * With each load of the rows, as the wallet makes the answer anew each time. Where it
   * cannot say, which rejects, they are ordinary ones. What a deleted wallet was asked
   * does not count.
   */
  async askFromCode(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<readonly string[]> {
    const key = rowsKey(managerId, walletId, identityId);
    const isSameWallet = untilDeleted(walletId);
    asks += 1;
    const ask = asks;
    const answer = await outcomeOfRead(() =>
      contactRequestsFromCode(managerId, walletId, identityId),
    );
    if (isSameWallet()) {
      setFromCode(key, ask, 'report' in answer ? answer.report : []);
    }
    if ('error' in answer) {
      throw answer.error;
    }
    return answer.report;
  },

  /** `askFromCode` on its own, as it can wait for the shielded store. Never rejects. */
  async loadFromCode(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<void> {
    await outcomeOfRead(() =>
      contactRequestReads.askFromCode(managerId, walletId, identityId),
    );
  },

  /**
   * Loads the stored rows of an identity: a local read. By itself it does not ask which
   * came from the contact code, so one that is new has no mark.
   */
  async loadRowsAlone(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<readonly StoredContactRequest[]> {
    const isSameWallet = untilDeleted(walletId);
    const rows = await dashPayContactRequests(managerId, identityId);
    if (isSameWallet()) {
      setRows(
        rowsKey(managerId, walletId, identityId),
        Array.isArray(rows) ? rows : [],
      );
    }
    return rows;
  },

  /** Loads the stored rows of an identity, and asks which came from its contact code. */
  async loadRows(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<void> {
    const isSameWallet = untilDeleted(walletId);
    await contactRequestReads.loadRowsAlone(managerId, walletId, identityId);
    if (isSameWallet()) {
      contactRequestReads.loadFromCode(managerId, walletId, identityId);
    }
  },

  /**
   * Reads what the lists show for every identity of the wallet: the DashPay
   * sync first, as it settles a public request awaiting its outcome, then both
   * private stores, then the stored rows. The public requests are read by
   * themselves every time: the DashPay sync does not say which identities it did
   * not reach. Where a request may still be on its way, by what this app was told or by
   * the wallet's readiness, a shielded pass settles it (`settleRequests`). Goes on when the
   * screen is left.
   * Returns what each call ended with. Never rejects.
   */
  async refresh(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Record<string, unknown>> {
    const wallet = walletKey(managerId, walletId);
    const isSameWallet = untilDeleted(walletId);
    setRunning(wallet, 1);
    const calls: Record<string, unknown> = {};
    const unread: (UnreadContactRequests | null)[] = [];
    let readFor: string[] = [];
    let missingOf: Record<string, Incomplete> = {};
    try {
      const dashPay = await outcomeOfRead(() =>
        thenAskShown(() => dashPaySyncNow(managerId)),
      );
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
        thenAskShown(() => syncContactRequestsReporting(managerId, walletId)),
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
      const waitsForOne =
        contactRequests.waitsForOne(walletId) ||
        (await hasUnresolvedPayment(managerId, walletId, identityId));
      if (waitsForOne) {
        calls.syncShieldedNow = {
          failure: await runSettlingShieldedPass(managerId),
        };
      }
      const throughKeyExchanges = await readRequestsThroughKeyExchanges(
        managerId,
        walletId,
      );
      calls.syncKeyExchangeContactRequests = shownRead(
        throughKeyExchanges.outcome,
      );
      unread.push(older.unread, throughKeyExchanges.unread);

      for (const owner of new Set([...readFor, identityId.toLowerCase()])) {
        if (!isSameWallet()) {
          break;
        }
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
      if (isSameWallet()) {
        update(current => ({
          ...current,
          last: { ...current.last, [wallet]: read },
        }));
      }
      setRunning(wallet, -1);
    }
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
      fromCode: Object.fromEntries(
        Object.entries(current.fromCode).filter(
          ([key]) => !key.startsWith(`${wallet}\n`),
        ),
      ),
    }));
  },

  /** Back to the state of an app just started, for tests. */
  reset(): void {
    lastAsks.clear();
    update(() => initial);
  },
};
