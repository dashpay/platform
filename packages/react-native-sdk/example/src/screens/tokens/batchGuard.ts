/**
 * What the batch transactions screen decides from what the batch calls
 * returned, kept out of the screen so tests pin it. This is the reference
 * apps' guard (SwiftExampleApp `BatchTransactionsUI`, KotlinExampleApp
 * `BatchTransactionsViewModel`), in TypeScript:
 *
 * - Once a batch was signed, or may have been, its items are not offered
 *   for signing again.
 * - While the last batch may still execute, nothing new is offered either,
 *   until a proof settles it: `resolvePendingBatch` of its intent returns a
 *   record that can no longer execute. An end that names no intent (the
 *   batch went through and its outcome could not be read, or the error names
 *   none or is not a batch error) is lifted only by reading the wallet's pending batches after it, which list
 *   whatever the wallet holds.
 *
 * The SDK's own verdict decides: `DashSdkError.batchMayStillExecute` for a
 * failure, the result's `intent.mayStillExecute` for a success. Anything
 * else is read as may still execute, never as not sent.
 */
import { isDashSdkError } from '@dashevo/react-native-sdk';
import type { BatchIntent, BatchOutcome } from '@dashevo/react-native-sdk';

/** What one `executeBatch` press ended with. */
export interface BatchAttempt {
  /** The signed batch the result or the error names, when there is one. */
  intent: BatchIntent | null;
  /** Whether the batch may still execute: the SDK's verdict, `true` when it gave none. */
  mayStillExecute: boolean;
  /** Whether the SDK gave the verdict (`false`: the error was not a batch error). */
  verdictGiven: boolean;
  /** The items went out, or may have: they are not offered for signing again. */
  itemsSent: boolean;
  /** The number of pending-list reads made before this attempt ended. */
  pendingReadsBefore: number;
}

/** The attempt a successful `executeBatch` ended, its outcome readable or not. */
export function executedAttempt(outcome: BatchOutcome, pendingReads: number): BatchAttempt {
  const intent = outcome.kind === 'available' ? (outcome.result.intent ?? null) : null;
  return {
    intent,
    // An outcome without the wallet's record is read as one that may still execute.
    mayStillExecute: intent === null || intent.mayStillExecute,
    verdictGiven: intent !== null,
    itemsSent: true,
    pendingReadsBefore: pendingReads,
  };
}

/** The attempt a failed `executeBatch` ended, from what it rejected with. */
export function failedAttempt(error: unknown, pendingReads: number): BatchAttempt {
  // A rejection without the fields (`undefined`) gives no verdict either.
  const verdict = isDashSdkError(error) ? (error.batchMayStillExecute ?? null) : null;
  const intent = isDashSdkError(error) ? (error.batchIntent ?? null) : null;
  const mayStillExecute = verdict !== false;
  // A batch signed but never sent may be signed again only when the SDK
  // says so (`retryable`, iOS `BatchError.signedNotSent`).
  const signedAndKept = intent !== null && !(isDashSdkError(error) && error.retryable);
  return {
    intent,
    mayStillExecute,
    verdictGiven: verdict !== null,
    itemsSent: mayStillExecute || signedAndKept,
    pendingReadsBefore: pendingReads,
  };
}

/**
 * Whether `attempt` still holds everything back: it may still execute, and
 * no later resolution settled its intent (or, without an intent, no read of
 * the pending list followed it).
 */
export function holds(
  attempt: BatchAttempt | null,
  settled: readonly BatchIntent[],
  pendingReads: number,
): boolean {
  if (attempt === null || !attempt.mayStillExecute) {
    return false;
  }
  if (attempt.intent === null) {
    return pendingReads <= attempt.pendingReadsBefore;
  }
  const intentId = attempt.intent.intentId;
  return !settled.some(record => record.intentId === intentId && !record.mayStillExecute);
}

/**
 * What to show for "may the last batch still execute?". Lifting the hold is
 * only the permission to start another batch, not a verdict: a batch no record
 * names stays `unknown`, since a pending list, of whichever identity, does not
 * say which of its records it is, or that it settled.
 */
export function verdictText(
  attempt: BatchAttempt | null,
  settled: readonly BatchIntent[],
  pendingReads: number,
): string {
  if (attempt === null) {
    return 'no batch sent yet';
  }
  if (holds(attempt, settled, pendingReads)) {
    return 'YES';
  }
  return attempt.intent === null && attempt.mayStillExecute ? 'unknown' : 'no';
}

/**
 * Why a press of `executeBatch` makes no call while an earlier press is
 * still being sent: until that one settles, nothing says whether its items
 * were signed.
 */
export const SENDING_REFUSAL =
  'refused by the example app: the batch of an earlier press is still being sent. Wait for its result; it decides whether these items may be signed again.';

/** Why `executeBatch` is refused now, or `null` when it may be pressed. */
export function refusal(
  attempt: BatchAttempt | null,
  settled: readonly BatchIntent[],
  pendingReads: number,
): string | null {
  if (holds(attempt, settled, pendingReads)) {
    return 'refused by the example app: the last batch may still execute. Do not sign its items again, together or one by one; resolve it with resolvePendingBatch first.';
  }
  if (attempt !== null && attempt.itemsSent) {
    return 'refused by the example app: these items were already signed. Start a new batch to sign other items.';
  }
  return null;
}

/** The first characters of an id, which tell rows apart. */
export function shortId(hex: string): string {
  return hex.length > 16 ? `${hex.slice(0, 16)}...` : hex;
}

/** One line for a record's state. */
export function stateText(intent: BatchIntent): string {
  const state = intent.state;
  switch (state.type) {
    case 'unresolved':
      return 'unresolved';
    case 'included':
      return `included in block ${state.receipt.blockHeight}, code ${state.receipt.code}`;
    case 'firstNonceConsumed':
      return 'first nonce consumed; past execution unknown';
    default:
      return `other (tag ${state.tag})`;
  }
}
