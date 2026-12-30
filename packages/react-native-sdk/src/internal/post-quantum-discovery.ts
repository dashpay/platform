/**
 * The JavaScript half of the search for a wallet's post-quantum (P2PQKH)
 * addresses (`discoverPostQuantumAddresses` in `addresses.ts`) and of its
 * stop. It marshals only: when to derive, when to sync and when the search is
 * done are Rust's to decide.
 *
 * - **The stop.** Each search gets an id here, unique in this JavaScript
 *   instance, before native is called. Native registers the id as it takes
 *   the call, before the search starts, and React Native hands a module its
 *   calls in the order they were made. So a stop sent at any time after the
 *   call finds the search. With a stop used before, native is not called:
 *   it could read the seed, or begin a balance pass, before a stop sent after
 *   the call reached it.
 * - **Its end.** Native owns the SDK's stop object and frees it when the
 *   search returns. A stop sent after that names no search and is ignored.
 *   A JavaScript reload stops every search of the torn-down module itself.
 * - **A reset.** The SDKs end every search they were called for before a
 *   reset of the Platform address sync state returns. A search called here
 *   whose native task has not reached its SDK yet is not among those, and
 *   could write balances back after the reset, so
 *   {@link withSearchesStopped} stops it by its id. One called until the
 *   reset settled ends as `stopped` and never reaches native.
 * - **A lock.** The same goes for `lockWallet`, which the SDKs let end the
 *   wallet's searches they know of: {@link stopSearches} stops the others.
 */
import NativeDashSdkAddresses from '../NativeDashSdkAddresses';
import type { NativePostQuantumDiscovery } from '../NativeDashSdkAddresses';
import type {
  DiscoverPostQuantumAddressesOptions,
  PostQuantumDiscovery,
  PostQuantumDiscoveryEnd,
} from '../addresses';
import type { ManagerId, WalletId } from '../types';
import { call } from './call';

let lastId = 0;

/** The wallet of each search that has not returned and was not stopped, by search id. */
const running = new Map<string, { managerId: ManagerId; walletId: WalletId }>();

/** How many resets of each manager have not settled. */
const resets = new Map<ManagerId, number>();

/** The result of a search that was stopped before native was called. */
const NEVER_CALLED: PostQuantumDiscovery = {
  end: 'stopped',
  derived: '0',
  passes: 0,
  showsEveryCredit: false,
  isComplete: false,
};

/** Has native stop the search `id`, unless it returned or was stopped before. */
function stopNative(id: string): void {
  if (running.delete(id)) {
    NativeDashSdkAddresses.stopPostQuantumDiscovery(id);
  }
}

/** Stops the manager's searches that have not returned: all, or those of one wallet. */
export function stopSearches(managerId: ManagerId, walletId?: WalletId): void {
  running.forEach((search, id) => {
    if (
      search.managerId === managerId
      && (walletId === undefined || search.walletId.toLowerCase() === walletId.toLowerCase())
    ) {
      stopNative(id);
    }
  });
}

/** A search id no other search of this JavaScript instance has. */
function nextId(): string {
  lastId += 1;
  return `post-quantum-discovery-${lastId}`;
}

/**
 * Ends a search for a wallet's post-quantum addresses early. Make it before
 * the search and pass it as `stop` to `discoverPostQuantumAddresses`:
 * {@link PostQuantumDiscoveryStop.stop} then ends that search whenever it is
 * called after this, also before the search took its first step.
 *
 * Make a new one for each search: a search given one that was already used
 * ends as `stopped` and does nothing. There is nothing to free.
 *
 * iOS and Android: the SDKs' `P2pqkhDiscoveryStop`, which native makes for
 * the search and frees when it returns.
 */
export class PostQuantumDiscoveryStop {
  private stopped = false;

  /** The searches given this stop that have not returned, by id. */
  private readonly searches = new Set<string>();

  /**
   * Ends the search: it resolves with the end `stopped` before its next
   * step. A balance pass under way is finished first, so that can take as
   * long as one pass, and what was derived and found so far stays. Returns at
   * once. Calling it again, or after the search returned, does nothing.
   */
  stop(): void {
    if (this.stopped) {
      return;
    }
    this.stopped = true;
    this.searches.forEach(stopNative);
  }

  /**
   * Runs `search` with the id this stop ends it by; `null`, without running
   * it, when this stop was used before.
   * @internal
   */
  async run<T>(search: (searchId: string) => Promise<T>): Promise<T | null> {
    if (this.stopped) {
      return null;
    }
    const id = nextId();
    this.searches.add(id);
    try {
      return await search(id);
    } finally {
      this.searches.delete(id);
    }
  }
}

/** Every end this version knows. */
const ENDS: Readonly<Record<PostQuantumDiscoveryEnd, true>> = {
  notEnded: true,
  complete: true,
  networkWithoutAddressType: true,
  unresolved: true,
  passLimit: true,
  stopped: true,
  syncClosed: true,
};

function isKnownEnd(end: unknown): end is PostQuantumDiscoveryEnd {
  return typeof end === 'string' && Object.prototype.hasOwnProperty.call(ENDS, end);
}

/**
 * The public result of what native resolved. An end this version does not
 * know reads as `notEnded`, never as `complete`, and vouches for no balance;
 * `showsEveryCredit` is true only when native said `true`.
 */
export function postQuantumDiscovery(native: NativePostQuantumDiscovery): PostQuantumDiscovery {
  const end = isKnownEnd(native.end) ? native.end : 'notEnded';
  return {
    end,
    derived: native.derived,
    passes: native.passes,
    showsEveryCredit: native.showsEveryCredit === true && end !== 'notEnded',
    isComplete: end === 'complete',
  };
}

/** `discoverPostQuantumAddresses`: one native search, ended early by `options.stop`. */
export async function runPostQuantumDiscovery(
  managerId: ManagerId,
  walletId: WalletId,
  options: DiscoverPostQuantumAddressesOptions,
): Promise<PostQuantumDiscovery> {
  // The stop stays here: native is given the search's id in its place.
  const { stop = new PostQuantumDiscoveryStop(), ...sent } = options;
  if (resets.has(managerId)) {
    return { ...NEVER_CALLED };
  }
  const found = await stop.run(async (searchId) => {
    running.set(searchId, { managerId, walletId });
    try {
      return postQuantumDiscovery(await call(
        () => NativeDashSdkAddresses.discoverPostQuantumAddresses(managerId, walletId, sent, searchId),
      ));
    } finally {
      running.delete(searchId);
    }
  });
  return found ?? { ...NEVER_CALLED };
}

/**
 * Runs `reset`, the reset of the manager's Platform address sync state, with
 * every search of that manager stopped: those that have not returned, before
 * it, and each one called until it settles, which never reaches native. The
 * callers' stop objects are not used up by this.
 */
export async function withSearchesStopped<T>(managerId: ManagerId, reset: () => Promise<T>): Promise<T> {
  resets.set(managerId, (resets.get(managerId) ?? 0) + 1);
  try {
    stopSearches(managerId);
    return await reset();
  } finally {
    const left = (resets.get(managerId) ?? 1) - 1;
    if (left === 0) {
      resets.delete(managerId);
    } else {
      resets.set(managerId, left);
    }
  }
}
