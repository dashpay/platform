/**
 * What the wallet knows about a failed call. For a call that spends
 * (`createTransfer`, `unshield`, `shieldedWithdraw`) it says whether the
 * payment can still happen, which a host must never guess:
 *
 * - `NOT_SENT`: nothing was sent, so trying again cannot pay twice.
 * - `MAYBE_SENT`: the spend may have been sent and may still execute. Wait
 *   for it to appear in the history, and do not send it a second time.
 * - `SHIELDED_ERROR`: a failure of a call that moves no value, or of a call
 *   that never reached the native module.
 */
export type DashShieldedErrorCode = 'NOT_SENT' | 'MAYBE_SENT' | 'SHIELDED_ERROR';

const CODES: readonly DashShieldedErrorCode[] = ['NOT_SENT', 'MAYBE_SENT', 'SHIELDED_ERROR'];

export class DashShieldedError extends Error {
  readonly code: DashShieldedErrorCode;

  /**
   * Whether the same call can still go through, as the wallet judges it. Only ever true with
   * `NOT_SENT`. A `createTransfer` that is not retryable needs a new proposal.
   */
  readonly retryable: boolean;

  /** What the native call rejected with. */
  readonly cause?: unknown;

  constructor(code: DashShieldedErrorCode, message: string, retryable = false, cause?: unknown) {
    super(message);
    this.name = 'DashShieldedError';
    this.code = code;
    this.retryable = retryable;
    this.cause = cause;
  }

  /** Whether the spend that failed may still execute. Never true for a call that spends nothing. */
  get maybeSent(): boolean {
    return this.code === 'MAYBE_SENT';
  }
}

/**
 * The error a native call rejected with, as a {@link DashShieldedError}. A
 * rejection that carries none of the codes above (a module that is not
 * linked, an argument React Native refused) is a `SHIELDED_ERROR`.
 */
export function toDashShieldedError(error: unknown): DashShieldedError {
  if (error instanceof DashShieldedError) {
    return error;
  }
  const { code, message } = (error ?? {}) as { code?: unknown; message?: unknown };
  // A rejection carries one code, so native folds the wallet's retry answer into it.
  const retryable = code === 'NOT_SENT_RETRYABLE';
  const known = retryable ? 'NOT_SENT' : CODES.find((name) => name === code);
  return new DashShieldedError(
    known ?? 'SHIELDED_ERROR',
    typeof message === 'string' ? message : String(error),
    retryable,
    error,
  );
}
