/**
 * The searches for the wallets' post-quantum Platform addresses, and how the
 * last one of each wallet ended. ← `P2pqkhDiscoveryCoordinator` of both
 * reference apps.
 *
 * Each search is one `discoverPostQuantumAddresses` call: what it derives and
 * syncs is Rust's to decide. This says only when the app asks: once for each
 * wallet a manager loads, creates or restores, after an unlock, and when the
 * user asks. One that did not complete is not run again by itself.
 *
 * Not state of a screen: a search goes on when its screen is left. The
 * searches of one manager run one after another.
 */
import { useSyncExternalStore } from 'react';
import {
  discoverPostQuantumAddresses,
  PostQuantumDiscoveryStop,
} from '@dashevo/react-native-sdk';
import type {
  PostQuantumDiscovery,
  PostQuantumDiscoveryEnd,
  PostQuantumKeyTypeOptions,
} from '@dashevo/react-native-sdk';

export type PostQuantumSearch =
  /** Running, or waiting for the one before it. */
  | { kind: 'searching' }
  | { kind: 'ended'; discovery: PostQuantumDiscovery }
  | { kind: 'failed'; message: string };

interface Run {
  managerId: string;
  walletId: string;
  options: PostQuantumKeyTypeOptions;
  stop: PostQuantumDiscoveryStop;
  /** Stopped to let another call run, so it is started again after it. */
  interrupted: boolean;
}

let searches: ReadonlyMap<string, PostQuantumSearch> = new Map();
const listeners = new Set<() => void>();
/** The managers opened with `storesPostQuantumAddresses`; any other refuses a search. */
const storing = new Set<string>();
/** The searches that have not ended. */
const runs = new Set<Run>();
/** The newest search of each wallet, the one `searches` speaks for. */
const newest = new Map<string, Run>();
/** Settles when everything a manager was asked for so far has. */
const lastTurn = new Map<string, Promise<unknown>>();

const keyOf = (managerId: string, walletId: string) =>
  `${managerId}|${walletId.trim().toLowerCase()}`;

function record(key: string, state: PostQuantumSearch | null): void {
  const next = new Map(searches);
  if (state === null) {
    next.delete(key);
  } else {
    next.set(key, state);
  }
  searches = next;
  listeners.forEach(listener => listener());
}

/** Runs `task` once everything asked of the manager before has settled; at once when nothing is left. */
function inTurn<T>(managerId: string, task: () => Promise<T>): Promise<T> {
  const before = lastTurn.get(managerId);
  const turn = before === undefined ? task() : before.then(task);
  const settled: Promise<void> = turn
    .then(
      () => undefined,
      () => undefined,
    )
    .then(() => {
      if (lastTurn.get(managerId) === settled) {
        lastTurn.delete(managerId);
      }
    });
  lastTurn.set(managerId, settled);
  return turn;
}

/** Searches a wallet now, after the searches already asked for. Resolves what the one call did. */
async function search(
  managerId: string,
  walletId: string,
  options: PostQuantumKeyTypeOptions = {},
): Promise<PostQuantumDiscovery> {
  const key = keyOf(managerId, walletId);
  const run: Run = {
    managerId,
    walletId,
    options,
    stop: new PostQuantumDiscoveryStop(),
    interrupted: false,
  };
  runs.add(run);
  newest.set(key, run);
  record(key, { kind: 'searching' });
  const finish = (end: PostQuantumSearch) => {
    runs.delete(run);
    // A later search, a deleted wallet or a closed manager: not its to say.
    if (newest.get(key) === run) {
      record(key, end);
    }
  };
  try {
    const discovery = await inTurn(managerId, () =>
      discoverPostQuantumAddresses(managerId, walletId, {
        ...options,
        stop: run.stop,
      }),
    );
    finish({ kind: 'ended', discovery });
    return discovery;
  } catch (error) {
    finish({
      kind: 'failed',
      message: error instanceof Error ? error.message : String(error),
    });
    throw error;
  }
}

/** `search` for a caller that shows nothing of it: the end is kept here. */
function start(
  managerId: string,
  walletId: string,
  options?: PostQuantumKeyTypeOptions,
): void {
  search(managerId, walletId, options).catch(() => undefined);
}

export const postQuantumSearches = {
  search,

  /** `openManager` resolved, for a manager that stores these addresses. */
  managerStoresAddresses(managerId: string): void {
    storing.add(managerId);
  },

  /** Searches each wallet the manager loaded and was not searched for yet. */
  searchLoaded(managerId: string, walletIds: readonly string[]): void {
    if (!storing.has(managerId)) {
      return;
    }
    for (const walletId of walletIds) {
      if (!newest.has(keyOf(managerId, walletId))) {
        start(managerId, walletId);
      }
    }
  },

  /** Searches a wallet that was just created, restored or unlocked. */
  searchAgain(managerId: string, walletId: string): void {
    if (storing.has(managerId)) {
      start(managerId, walletId);
    }
  },

  /** Ends the wallet's searches; each resolves `stopped`. */
  stop(managerId: string, walletId: string): void {
    const key = keyOf(managerId, walletId);
    for (const run of runs) {
      if (keyOf(run.managerId, run.walletId) === key) {
        run.interrupted = false;
        run.stop.stop();
      }
    }
  },

  /**
   * Runs `body` while no search of the manager runs, and starts the ones it
   * stopped again after it. For `deleteWallet` and `removeIdentityFromDevice`,
   * which iOS refuses while a search runs. Waits for the balance pass under
   * way, if any.
   */
  async withNoneRunning<T>(
    managerId: string,
    body: () => Promise<T>,
  ): Promise<T> {
    const stopped = [...runs].filter(run => run.managerId === managerId);
    for (const run of stopped) {
      run.interrupted = true;
      run.stop.stop();
    }
    try {
      return await inTurn(managerId, body);
    } finally {
      for (const run of stopped) {
        const key = keyOf(run.managerId, run.walletId);
        const last = searches.get(key);
        if (
          run.interrupted &&
          newest.get(key) === run &&
          last?.kind === 'ended' &&
          last.discovery.end === 'stopped'
        ) {
          start(run.managerId, run.walletId, run.options);
        }
      }
    }
  },

  /** The wallet was deleted. */
  forgetWallet(managerId: string, walletId: string): void {
    const key = keyOf(managerId, walletId);
    newest.delete(key);
    record(key, null);
  },

  /** The manager was closed, which ended its searches. */
  forgetManager(managerId: string): void {
    storing.delete(managerId);
    lastTurn.delete(managerId);
    for (const key of [...newest.keys()]) {
      if (key.startsWith(`${managerId}|`)) {
        newest.delete(key);
        record(key, null);
      }
    }
  },

  /** Forgets everything, as a new app does. For tests. */
  reset(): void {
    searches = new Map();
    storing.clear();
    runs.clear();
    newest.clear();
    lastTurn.clear();
    listeners.forEach(listener => listener());
  },
};

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The wallet's last search, or `null` when none was started since its manager was opened. */
export function usePostQuantumSearch(
  managerId: string,
  walletId: string,
): PostQuantumSearch | null {
  return useSyncExternalStore(
    subscribe,
    () => searches.get(keyOf(managerId, walletId)) ?? null,
  );
}

/** The state of the last search in a few words. */
export function searchStatus(last: PostQuantumSearch | null): string {
  switch (last?.kind) {
    case undefined:
      return 'Not run yet';
    case 'searching':
      return 'Searching';
    case 'failed':
      return 'Failed';
    case 'ended':
      if (last.discovery.isComplete) {
        return 'Complete';
      }
      return last.discovery.showsEveryCredit
        ? 'Nothing to find yet'
        : 'Not complete';
  }
}

/** Why a search that ended may have left credits out. Only words: whether it did is `showsEveryCredit`. */
const REASONS: Readonly<Record<PostQuantumDiscoveryEnd, string>> = {
  notEnded: 'the search did not say how it ended.',
  complete: 'the search did not say that the balance shows every credit.',
  networkWithoutAddressType:
    'the search did not say that the balance shows every credit.',
  unresolved: 'the network did not answer for every address.',
  passLimit:
    'the search reached its limit before it was done. Search again to go on from there.',
  stopped: 'the search was stopped.',
  syncClosed:
    'the Platform address sync was reset or shut down during the search.',
};

/**
 * The warning that credits may be missing from the balance, or `null`: only
 * for a search that ended without Rust's word that the balance shows every
 * credit (`showsEveryCredit`), or that failed and so gave none.
 */
export function searchWarning(last: PostQuantumSearch | null): string | null {
  if (last?.kind === 'failed') {
    return `The post-quantum balance may be missing credits: the search failed. ${last.message}`;
  }
  if (last?.kind !== 'ended' || last.discovery.showsEveryCredit) {
    return null;
  }
  return `The post-quantum balance may be missing credits: ${
    REASONS[last.discovery.end]
  }`;
}

/** What to know of a search that is no reason to worry about the balance, or `null`. */
export function searchNote(last: PostQuantumSearch | null): string | null {
  return last?.kind === 'ended' &&
    last.discovery.showsEveryCredit &&
    last.discovery.end === 'networkWithoutAddressType'
    ? 'This network does not have post-quantum addresses yet.'
    : null;
}
