/**
 * What holds each wallet's shielded transfers, as the wallet last said
 * (`shieldedTransferHold`), for the screens that show it or send one.
 *
 * The hold is the wallet's: it keeps it, refuses by it (wallet code 133) and ends
 * it. Nothing here decides when a wallet is held. An answer that is out of date
 * costs a press at most. ← SwiftExampleApp's `ShieldedTransferHolds`.
 */
import { useEffect, useSyncExternalStore } from 'react';
import { addListener, shieldedTransferHold } from '@dashevo/react-native-sdk';
import type { ShieldedTransferHold } from '@dashevo/react-native-sdk';
import { useScreenShown } from '../../navigation/ScreenView';

/** The wallet's last answer. */
export interface WalletHold {
  /** `null` before the first one. */
  hold: ShieldedTransferHold | null;
  /** Why the last read failed, `null` after one that answered. The answer before it stays. */
  readFailure: string | null;
}

const NOT_READ: WalletHold = { hold: null, readFailure: null };

let holds: ReadonlyMap<string, WalletHold> = new Map();
/** The last read started for each wallet: an older one that ends later does not count. */
const lastReads = new Map<string, symbol>();
const listeners = new Set<() => void>();

/** Either letter case names the same wallet. */
const keyOf = (managerId: string, walletId: string) =>
  `${managerId}\n${walletId.toLowerCase()}`;

/** The wallet id is typed by hand, so only a whole one is asked about. */
const isAskedAbout = (managerId: string, walletId: string) =>
  managerId !== '' && /^[0-9a-f]{64}$/i.test(walletId);

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Asks the wallet what holds it now. Never rejects: a failure is shown with the hold. */
export async function readHold(
  managerId: string,
  walletId: string,
): Promise<void> {
  if (!isAskedAbout(managerId, walletId)) {
    return;
  }
  const key = keyOf(managerId, walletId);
  const read = Symbol(key);
  lastReads.set(key, read);
  const next: WalletHold = await shieldedTransferHold(managerId, walletId).then(
    hold => ({ hold, readFailure: null }),
    error => ({
      hold: holds.get(key)?.hold ?? null,
      readFailure: error instanceof Error ? error.message : String(error),
    }),
  );
  if (lastReads.get(key) === read) {
    holds = new Map(holds).set(key, next);
    listeners.forEach(listener => listener());
  }
}

/**
 * Makes `call`, which can change what holds the wallet, and asks the wallet
 * again once it ended, however it ended. What it came to does not wait for that.
 */
export async function thenReadHold<T>(
  managerId: string,
  walletId: string,
  call: () => Promise<T>,
): Promise<T> {
  try {
    return await call();
  } finally {
    readHold(managerId, walletId);
  }
}

/**
 * What holds the wallet, read when the screen this is called from is shown and,
 * while it is, after every shielded sync.
 */
export function useWalletHold(managerId: string, walletId: string): WalletHold {
  const isRead = useScreenShown() && isAskedAbout(managerId, walletId);
  useEffect(() => {
    if (!isRead) {
      return undefined;
    }
    readHold(managerId, walletId);
    const subscription = addListener(event => {
      if (
        event.type === 'shieldedSyncCompleted' &&
        event.managerId === managerId
      ) {
        readHold(managerId, walletId);
      }
    });
    return () => subscription.remove();
  }, [isRead, managerId, walletId]);
  return useSyncExternalStore(
    subscribe,
    () => holds.get(keyOf(managerId, walletId)) ?? NOT_READ,
  );
}

/** Whether the wallet said that it sends no other shielded transfer now. */
export function isHeld({ hold }: WalletHold): boolean {
  return hold?.unreadable === true || (hold?.transfers.length ?? 0) > 0;
}

/** Forgets every answer, as a new start of the app does. For tests. */
export function resetHolds(): void {
  holds = new Map();
  lastReads.clear();
}
