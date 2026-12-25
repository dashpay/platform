/**
 * App-only state of the names screens, kept in memory for the app's
 * lifetime (nothing here is stored on the device, and no SDK call is made):
 *
 * - the main name picked per identity. The reference apps keep this choice
 *   in their own stores (SwiftData `PersistentIdentity.mainDpnsName`, Room
 *   `IdentityEntity.mainDpnsName`); neither SDK keeps it for a host.
 * - the marketplace trade hold: after a trade rejects with
 *   `delivery: 'maybeSent'` it may still execute, so the marketplace screens
 *   refuse every further trade until the user releases the hold, as the
 *   reference apps do. Like SwiftExampleApp's, the hold lives with the
 *   marketplace screens: closing the last of them drops it.
 */
import { useEffect, useSyncExternalStore } from 'react';
import { isDashSdkError } from '@dashevo/react-native-sdk';
import { platformRefusalNote } from '../../format';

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
 * DPNS's homograph-safe form of a label (`PersistentDPNSName.normalize` in
 * the Swift SDK): `o` is `0`, `i` and `l` are `1`, everything else
 * lowercase.
 */
export function normalizeLabel(label: string): string {
  return label
    .toLowerCase()
    .replace(/o/g, '0')
    .replace(/[il]/g, '1');
}

/**
 * The label of a name given as a label (`Alice`) or as a full name
 * (`Alice.dash`, any case): a `.dash` after the last dot is dropped.
 */
function labelOf(name: string): string {
  const dot = name.lastIndexOf('.');
  return dot >= 0 && name.slice(dot).toLowerCase() === '.dash' ? name.slice(0, dot) : name;
}

/**
 * Whether `givenUpName` is the main name `mainName`, to mark it in the name
 * lists. It compares as Rust's `give_up_clears_main_dpns_name` does: the
 * labels, each without a `.dash` suffix, in their homograph-safe form, so
 * `Alice` and `a11ce.dash` are one name and an empty label names nothing.
 * The give-up screen does not use it: it asks the SDK
 * (`dpnsGiveUpClearsMainName`) whether a give-up clears the pick.
 */
export function isMainName(givenUpName: string, mainName: string | undefined): boolean {
  const main = normalizeLabel(labelOf(mainName ?? ''));
  return main !== '' && main === normalizeLabel(labelOf(givenUpName));
}

// ---------------------------------------------------------------------------
// Trade hold
// ---------------------------------------------------------------------------

export interface TradeHold {
  /** The trade whose outcome is unknown, for example `purchaseDpnsName alice`. */
  trade: string;
  message: string;
  /**
   * `platformRefusalNote` of the rejection: set when the package marked it as
   * Platform's refusal, shown instead of "may still execute". The hold is
   * the same either way.
   */
  refusal: string | null;
}

const hold = store<TradeHold | undefined>(undefined);

/** How many marketplace screens are open; the hold lives while one is. */
let openMarketplaceScreens = 0;

/**
 * The trade hold, for a marketplace screen: the screen counts as open while
 * it is mounted, and when the last one closes the hold is dropped, as
 * SwiftExampleApp's hold is with its marketplace view.
 */
export function useTradeHold(): TradeHold | undefined {
  useEffect(() => {
    openMarketplaceScreens += 1;
    return () => {
      openMarketplaceScreens -= 1;
      if (openMarketplaceScreens === 0) {
        hold.set(undefined);
      }
    };
  }, []);
  return useSyncExternalStore(hold.subscribe, hold.get);
}

/**
 * Makes one trade, unless the hold is set: then it rejects without calling
 * the SDK, as the reference apps start no trade while a held one may still
 * execute. A rejection with `delivery: 'maybeSent'` sets the hold.
 */
export function trade<T>(
  current: TradeHold | undefined,
  label: string,
  run: () => Promise<T>,
): Promise<T> {
  if (current !== undefined) {
    return Promise.reject(
      new Error(`trades are on hold: ${current.trade} may still execute; release the hold first`),
    );
  }
  return run().catch((error: unknown) => {
    holdIfMaybeSent(label, error);
    throw error;
  });
}

/**
 * Holds trades when a trade rejected with `delivery: 'maybeSent'`: it may
 * still execute. Any other outcome leaves the hold as it is.
 */
function holdIfMaybeSent(label: string, error: unknown) {
  if (isDashSdkError(error) && error.delivery === 'maybeSent') {
    hold.set({ trade: label, message: error.message, refusal: platformRefusalNote(error) });
  }
}

export function releaseTradeHold() {
  hold.set(undefined);
}
