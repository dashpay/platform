/**
 * The searches for the wallets' post-quantum Platform addresses, and how the
 * last one of each wallet ended. ← `P2pqkhDiscoveryCoordinator` of both
 * reference apps.
 *
 * Each search is one `discoverPostQuantumAddresses` call: what it derives and
 * syncs is Rust's to decide. This says only when the app asks: once for each
 * wallet a manager loads, creates or restores, after an unlock, and when the
 * user asks. One that did not complete is not run again by itself, with two
 * exceptions: one the app paused, and one that failed, once, after a balance
 * pass succeeded for its wallet (`passSucceeded`).
 *
 * Not state of a screen: a search goes on when its screen is left. The
 * searches of one manager run one after another, and none runs while the app
 * is in the background, because a search may hold the wallet's seed
 * (`setInBackground`). `PostQuantumSearchesWatcher.tsx` tells this of both.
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
  /** Running, or waiting for the one before it or for the app to be active again. */
  | { kind: 'searching' }
  | { kind: 'ended'; discovery: PostQuantumDiscovery }
  | { kind: 'failed'; message: string };

interface Run {
  managerId: string;
  walletId: string;
  options: PostQuantumKeyTypeOptions;
  /** The stop of its call; a call made again gets a new one. */
  stop: PostQuantumDiscoveryStop;
  /** Its native call while it is in flight. */
  call: Promise<PostQuantumDiscovery> | null;
  /** Stopped by the app and not by the user, so it goes to the back of the queue and is called again. */
  isPaused: boolean;
  /** Stopped by the user, a lock or a reset: nothing calls it again. */
  isStopped: boolean;
  /** Its wallet was deleted or its manager closed: it is not called any more. */
  isForgotten: boolean;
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
/**
 * The wallets whose last search is started again by itself, once, if it fails.
 * The one record of that: every search asked for adds its wallet, and the
 * retry, a stop, a lock and a reset take it away.
 */
const retryable = new Set<string>();
let inBackground = false;
/** Wakes the searches that wait for the app to be active again. */
const waiting = new Set<() => void>();

/** The end of a search that was stopped before its call was made. */
const NEVER_CALLED: PostQuantumDiscovery = {
  end: 'stopped',
  derived: '0',
  passes: 0,
  showsEveryCredit: false,
  isComplete: false,
};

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

function wakeWaiting(): void {
  const wakes = [...waiting];
  waiting.clear();
  wakes.forEach(wake => wake());
}

/** Stops the call of `run`, if it is in flight, to make it again later. */
function pause(run: Run): void {
  run.isPaused = !run.isStopped;
  if (run.call !== null) {
    run.stop.stop();
  }
}

function forget(isForgotten: (run: Run) => boolean): void {
  for (const run of runs) {
    if (isForgotten(run)) {
      run.isForgotten = true;
    }
  }
  wakeWaiting();
}

/** The one call of `run`, in its turn; `null` when it was paused before it was made. */
async function callInTurn(run: Run): Promise<PostQuantumDiscovery | null> {
  while (
    inBackground &&
    !run.isPaused &&
    !run.isStopped &&
    !run.isForgotten
  ) {
    await new Promise<void>(resolve => {
      waiting.add(resolve);
    });
  }
  if (run.isForgotten) {
    throw new Error('the wallet or its manager is gone');
  }
  if (run.isPaused) {
    return null;
  }
  // One the user stopped has used its stop, so this ends without native.
  run.call = discoverPostQuantumAddresses(run.managerId, run.walletId, {
    ...run.options,
    stop: run.stop,
  });
  try {
    return await run.call;
  } finally {
    run.call = null;
  }
}

/** Calls `run` in its turn, and again as long as a pause ended it. */
async function callUntilDone(run: Run): Promise<PostQuantumDiscovery> {
  for (;;) {
    try {
      const discovery = await inTurn(run.managerId, () => callInTurn(run));
      if (
        discovery !== null &&
        !(run.isPaused && discovery.end === 'stopped' && !run.isForgotten)
      ) {
        return discovery;
      }
    } catch (error) {
      // A pass can fail before the search sees its stop.
      if (run.isForgotten || !run.isPaused) {
        throw error;
      }
    }
    if (run.isPaused) {
      run.isPaused = false;
      run.stop = new PostQuantumDiscoveryStop();
    }
  }
}

/**
 * Searches a wallet, after the searches already asked for. Resolves what the
 * call did, the last one when a pause made it be called again.
 */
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
    call: null,
    isPaused: false,
    isStopped: false,
    isForgotten: false,
  };
  runs.add(run);
  newest.set(key, run);
  retryable.add(key);
  record(key, { kind: 'searching' });
  const finish = (end: PostQuantumSearch) => {
    runs.delete(run);
    // A later search, a deleted wallet or a closed manager: not its to say.
    if (newest.get(key) === run) {
      record(key, end);
    }
  };
  try {
    const discovery = await callUntilDone(run);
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

/** Ends the searches `isMeant` picks for good, those that wait for their turn included. */
function end(isMeant: (run: Run) => boolean): void {
  for (const run of runs) {
    if (!isMeant(run)) {
      continue;
    }
    const key = keyOf(run.managerId, run.walletId);
    run.isStopped = true;
    run.isPaused = false;
    run.stop.stop();
    if (run.call === null && newest.get(key) === run) {
      record(key, { kind: 'ended', discovery: NEVER_CALLED });
    }
  }
  wakeWaiting();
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

  /**
   * Ends the wallet's searches because the user asked, those that wait for
   * their turn included, and has none started again by itself.
   */
  stop(managerId: string, walletId: string): void {
    const key = keyOf(managerId, walletId);
    retryable.delete(key);
    end(run => keyOf(run.managerId, run.walletId) === key);
  },

  /**
   * Ends the wallet's searches as `stop` does, runs `lock` (`lockWallet`),
   * and settles only once the wallet's running search has returned: until
   * then Rust may hold the seed.
   */
  async locking<T>(
    managerId: string,
    walletId: string,
    lock: () => Promise<T>,
  ): Promise<T> {
    const key = keyOf(managerId, walletId);
    const calls = [...runs]
      .filter(run => keyOf(run.managerId, run.walletId) === key)
      .map(run => run.call?.catch(() => undefined));
    this.stop(managerId, walletId);
    try {
      return await lock();
    } finally {
      await Promise.all(calls);
    }
  },

  /**
   * Runs `body` while no search of the manager runs, and goes on with the
   * paused ones after it. For `deleteWallet` and `removeIdentityFromDevice`,
   * which iOS refuses while a search runs. Waits for the balance pass under
   * way, if any.
   */
  withNoneRunning<T>(managerId: string, body: () => Promise<T>): Promise<T> {
    const result = inTurn(managerId, body);
    for (const run of runs) {
      if (run.managerId === managerId) {
        pause(run);
      }
    }
    wakeWaiting();
    return result;
  },

  /**
   * Whether the app is in the background. Stops the running searches when it
   * goes there, and holds back every other one; all go on when it returns.
   */
  setInBackground(background: boolean): void {
    if (inBackground === background) {
      return;
    }
    inBackground = background;
    if (!background) {
      wakeWaiting();
      return;
    }
    for (const run of runs) {
      if (run.call !== null) {
        pause(run);
      }
    }
  },

  /**
   * A balance pass of the manager succeeded for the wallet, so a search that
   * failed may work now: with SPV as the only quorum source (`setQuorumMode`
   * `spv`) every one fails until SPV can serve the quorum keys. A pass that
   * succeeded is the best sign the app gets of that and no proof: Rust lets a
   * pass succeed whose query for the recent changes failed. It is started
   * again, once: see `retryable`; after that the screen shows it as failed. A
   * search still running is left alone, as a later pass finds it failed.
   */
  passSucceeded(managerId: string, walletId: string): void {
    const key = keyOf(managerId, walletId);
    const last = newest.get(key);
    if (
      last === undefined ||
      searches.get(key)?.kind !== 'failed' ||
      !retryable.has(key)
    ) {
      return;
    }
    start(managerId, walletId, last.options);
    retryable.delete(key);
  },

  /**
   * The Platform address sync state of the manager is about to be reset. It
   * stays cleared until the user syncs or searches, so every search of the
   * manager ends and none is started again by itself. That holds when the
   * reset fails too: it ended the running search, and may have cleared some
   * of the wallets.
   */
  syncStateReset(managerId: string): void {
    for (const key of [...retryable]) {
      if (key.startsWith(`${managerId}|`)) {
        retryable.delete(key);
      }
    }
    end(run => run.managerId === managerId);
  },

  /** The wallet was deleted. */
  forgetWallet(managerId: string, walletId: string): void {
    const key = keyOf(managerId, walletId);
    forget(run => keyOf(run.managerId, run.walletId) === key);
    newest.delete(key);
    retryable.delete(key);
    record(key, null);
  },

  /** The manager was closed, which ended its searches. */
  forgetManager(managerId: string): void {
    storing.delete(managerId);
    forget(run => run.managerId === managerId);
    lastTurn.delete(managerId);
    for (const key of [...newest.keys()]) {
      if (key.startsWith(`${managerId}|`)) {
        newest.delete(key);
        retryable.delete(key);
        record(key, null);
      }
    }
  },

  /** Forgets everything, as a new app does. For tests. */
  reset(): void {
    forget(() => true);
    inBackground = false;
    searches = new Map();
    storing.clear();
    retryable.clear();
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
