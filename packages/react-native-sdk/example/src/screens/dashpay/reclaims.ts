/**
 * The reclaims this app submitted, kept in memory while the app runs.
 *
 * The SDK stores each invitation as created and the package's reclaim calls
 * write no row, so `invitations()` keeps reporting a reclaimed voucher as
 * created. The reference apps mark their own stored row "reclaim in flight"
 * before the reclaim and "reclaimed" after it; this app leaves the SDK's
 * rows alone and keeps the same two marks here instead, keyed by the
 * invitation's `rawOutPoint` hex. A mark is lost when the app restarts.
 */
import { isDashSdkError } from '@dashevo/react-native-sdk';

/** `inFlight`: submitted, outcome unknown (it may have consumed the voucher). */
export type ReclaimMark = 'inFlight' | 'reclaimed';

const marks = new Map<string, ReclaimMark>();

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

/** This app's mark for the invitation of `rawOutPoint`, if it reclaimed it. */
export function reclaimMark(rawOutPoint: string): ReclaimMark | undefined {
  return marks.get(rawOutPoint.toLowerCase());
}

/**
 * Runs a reclaim of the invitation at the outpoint and marks it: in flight
 * before the call, reclaimed once it resolves. A rejection that says nothing
 * was sent (`delivery: 'notSent'`) clears the mark; any other rejection keeps
 * it in flight, as the voucher may have been consumed. Returns or rethrows
 * what the call did.
 */
export async function trackReclaim<T>(
  outPointTxid: string,
  outPointVout: number,
  reclaim: () => Promise<T>,
): Promise<T> {
  const key = joinOutPoint(outPointTxid, outPointVout);
  marks.set(key, 'inFlight');
  try {
    const value = await reclaim();
    marks.set(key, 'reclaimed');
    return value;
  } catch (error) {
    if (isDashSdkError(error) && error.delivery === 'notSent') {
      marks.delete(key);
    }
    throw error;
  }
}

/** Forgets every mark. For tests. */
export function clearReclaimMarks(): void {
  marks.clear();
}
