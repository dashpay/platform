/**
 * App-only state of the names screens, kept in memory for the app's
 * lifetime (nothing here is stored on the device, and no SDK call is made):
 *
 * - the main name picked per identity. The reference apps keep this choice
 *   in their own stores (SwiftData `PersistentIdentity.mainDpnsName`, Room
 *   `IdentityEntity.mainDpnsName`); neither SDK keeps it for a host.
 * - the marketplace trade hold: after a trade rejects with
 *   `delivery: 'maybeSent'` it may still execute, so the screens show a hold
 *   until the user releases it, as the reference apps hold further trades.
 */
import { useSyncExternalStore } from 'react';
import { isDashSdkError } from '@dashevo/react-native-sdk';

type Listener = () => void;

function store<T>(initial: T) {
  let value = initial;
  const listeners = new Set<Listener>();
  return {
    get: () => value,
    set(next: T) {
      value = next;
      listeners.forEach(listener => listener());
    },
    subscribe(listener: Listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

// ---------------------------------------------------------------------------
// Main name
// ---------------------------------------------------------------------------

const mainNames = store<Readonly<Record<string, string>>>({});

/** The main name picked for `identityId`, or `undefined`. */
export function useMainName(identityId: string): string | undefined {
  const all = useSyncExternalStore(mainNames.subscribe, mainNames.get);
  return all[identityId.toLowerCase()];
}

/** Picks `name` as the main name of `identityId`, or clears it (`undefined`). */
export function setMainName(identityId: string, name: string | undefined) {
  const next = { ...mainNames.get() };
  const key = identityId.toLowerCase();
  if (name === undefined) {
    delete next[key];
  } else {
    next[key] = name;
  }
  mainNames.set(next);
}

/**
 * DPNS's homograph-safe form of a label, as SwiftExampleApp compares a main
 * name with a name given up (`PersistentDPNSName.normalize`): `o` is `0`,
 * `i` and `l` are `1`, everything else lowercase.
 */
export function normalizeLabel(label: string): string {
  return label
    .toLowerCase()
    .replace(/o/g, '0')
    .replace(/[il]/g, '1');
}

/**
 * Whether giving up `givenUpName` clears the main name `mainName`, by
 * SwiftExampleApp's rule (`GiveUpNameUI.isMainName`). On Android the
 * screens ask the Kotlin SDK instead (`dpnsGiveUpClearsMainName`).
 */
export function isMainName(givenUpName: string, mainName: string | undefined): boolean {
  if (mainName === undefined || mainName === '') {
    return false;
  }
  return normalizeLabel(mainName) === normalizeLabel(givenUpName);
}

// ---------------------------------------------------------------------------
// Trade hold
// ---------------------------------------------------------------------------

export interface TradeHold {
  /** The trade whose outcome is unknown, for example `purchaseDpnsName alice`. */
  trade: string;
  message: string;
}

const hold = store<TradeHold | undefined>(undefined);

export function useTradeHold(): TradeHold | undefined {
  return useSyncExternalStore(hold.subscribe, hold.get);
}

/**
 * Holds trades when a trade rejected with `delivery: 'maybeSent'`: it may
 * still execute. Any other outcome leaves the hold as it is.
 */
export function holdIfMaybeSent(trade: string, error: unknown) {
  if (isDashSdkError(error) && error.delivery === 'maybeSent') {
    hold.set({ trade, message: error.message });
  }
}

export function releaseTradeHold() {
  hold.set(undefined);
}
