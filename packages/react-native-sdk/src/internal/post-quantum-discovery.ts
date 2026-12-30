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
 *   call finds the search. A stop used before the call is sent right after it.
 * - **Its end.** Native owns the SDK's stop object and frees it when the
 *   search returns. A stop sent after that names no search and is ignored.
 *   A JavaScript reload stops every search of the torn-down module itself.
 * - **A reset.** The SDKs end every search they were called for before a
 *   reset of the Platform address sync state returns. A search called here
 *   whose native task has not reached its SDK yet is not among those, and
 *   could write balances back after the reset, so
 *   {@link withSearchesStopped} stops it by its id.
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

/** The manager of each search that has not returned, by search id. */
const managerOf = new Map<string, ManagerId>();

/** How many resets of each manager have not settled. */
const resets = new Map<ManagerId, number>();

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
 * is stopped as soon as it starts. There is nothing to free.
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
    this.searches.forEach((id) => NativeDashSdkAddresses.stopPostQuantumDiscovery(id));
  }

  /**
   * Runs `search` with the id this stop ends it by.
   * @internal
   */
  async run<T>(search: (searchId: string) => Promise<T>): Promise<T> {
    const id = nextId();
    this.searches.add(id);
    try {
      const running = search(id);
      if (this.stopped) {
        NativeDashSdkAddresses.stopPostQuantumDiscovery(id);
      }
      return await running;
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
  return stop.run(async (searchId) => {
    managerOf.set(searchId, managerId);
    try {
      const search = call(
        () => NativeDashSdkAddresses.discoverPostQuantumAddresses(managerId, walletId, sent, searchId),
      );
      if (resets.has(managerId)) {
        NativeDashSdkAddresses.stopPostQuantumDiscovery(searchId);
      }
      return postQuantumDiscovery(await search);
    } finally {
      managerOf.delete(searchId);
    }
  });
}

/**
 * Runs `reset`, the reset of the manager's Platform address sync state, with
 * every search of that manager stopped: those that have not returned, before
 * it, and each one called until it settles. The callers' stop objects are not
 * used up by this.
 */
export async function withSearchesStopped<T>(managerId: ManagerId, reset: () => Promise<T>): Promise<T> {
  resets.set(managerId, (resets.get(managerId) ?? 0) + 1);
  try {
    managerOf.forEach((manager, searchId) => {
      if (manager === managerId) {
        NativeDashSdkAddresses.stopPostQuantumDiscovery(searchId);
      }
    });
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
