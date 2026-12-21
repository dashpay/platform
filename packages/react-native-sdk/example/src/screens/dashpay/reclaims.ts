/**
 * The reclaims this app submitted, kept in memory while the app runs.
 *
 * The SDK stores each invitation as created and the package's reclaim calls
 * write no row, so `invitations()` keeps reporting a reclaimed voucher as
 * created. The reference apps mark their own stored row "reclaim in flight"
 * before the reclaim and "reclaimed" after it; this app leaves the SDK's
 * rows alone and keeps the same two marks here instead, keyed by the
 * invitation's `rawOutPoint` hex. A mark is lost when the app restarts.
 *
 * A screen that shows the marks subscribes with {@link useReclaimMarks}, so
 * it renders again when a reclaim started elsewhere (the invitation's own
 * screen) changes one.
 */
import { useSyncExternalStore } from 'react';
import { isDashSdkError } from '@dashevo/react-native-sdk';

/** `inFlight`: submitted, outcome unknown (it may have consumed the voucher). */
export type ReclaimMark = 'inFlight' | 'reclaimed';

/**
 * What this app knows of the reclaims of one invitation. Presses are not
 * serialized, so several reclaims of one voucher can overlap: the mark comes
 * from all of them, and a later attempt never clears what an earlier one
 * learned.
 */
interface Attempts {
  /** Reclaims submitted and not settled yet. */
  pending: number;
  /** One settled with a rejection that does not say nothing was sent. */
  maybeSent: boolean;
  /** One resolved: the voucher is consumed. */
  reclaimed: boolean;
}

const attempts = new Map<string, Attempts>();
const listeners = new Set<() => void>();
let version = 0;

function changed(): void {
  version += 1;
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Renders the calling component again whenever a mark changes. Returns a
 * number that changes with them, for components that memoize on it.
 */
export function useReclaimMarks(): number {
  return useSyncExternalStore(subscribe, () => version);
}

/**
 * A stored invitation's `rawOutPoint` hex from a reclaim's two arguments:
 * the txid in wire order, then the vout as 4 little-endian bytes. The
 * inverse of `splitOutPoint`.
 */
export function joinOutPoint(outPointTxid: string, outPointVout: number): string {
  let vout = '';
  let value = outPointVout;
  for (let index = 0; index < 4; index += 1) {
    vout += (value % 256).toString(16).padStart(2, '0');
    value = Math.floor(value / 256);
  }
  return `${outPointTxid.toLowerCase()}${vout}`;
}

/**
 * This app's mark for the invitation of `rawOutPoint`: `reclaimed` once any
 * reclaim of it resolved, `inFlight` while one is pending or after one that
 * may have been sent, and none when every reclaim of it was refused with
 * nothing sent (or there was none).
 */
export function reclaimMark(rawOutPoint: string): ReclaimMark | undefined {
  const state = attempts.get(rawOutPoint.toLowerCase());
  if (state === undefined) {
    return undefined;
  }
  if (state.reclaimed) {
    return 'reclaimed';
  }
  return state.pending > 0 || state.maybeSent ? 'inFlight' : undefined;
}

/**
 * Runs a reclaim of the invitation at the outpoint and records it (see
 * {@link reclaimMark}): pending before the call, reclaimed once it resolves.
 * A rejection that says nothing was sent (`delivery: 'notSent'`) adds
 * nothing; any other rejection keeps the voucher marked in flight, as it may
 * have been consumed. Returns or rethrows what the call did.
 */
export async function trackReclaim<T>(
  outPointTxid: string,
  outPointVout: number,
  reclaim: () => Promise<T>,
): Promise<T> {
  const key = joinOutPoint(outPointTxid, outPointVout);
  const state = attempts.get(key) ?? { pending: 0, maybeSent: false, reclaimed: false };
  attempts.set(key, state);
  state.pending += 1;
  changed();
  try {
    const value = await reclaim();
    state.reclaimed = true;
    return value;
  } catch (error) {
    if (!(isDashSdkError(error) && error.delivery === 'notSent')) {
      state.maybeSent = true;
    }
    throw error;
  } finally {
    state.pending -= 1;
    if (reclaimMark(key) === undefined) {
      attempts.delete(key);
    }
    changed();
  }
}

/** Forgets every mark. For tests. */
export function clearReclaimMarks(): void {
  attempts.clear();
  changed();
}
