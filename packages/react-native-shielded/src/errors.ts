/**
 * What the wallet knows about a failed call. For a call that spends
 * (`createTransfer`, `unshield`, `shieldedWithdraw`) it says whether the
 * payment can still happen, which a host must never guess:
 *
 * - `NOT_SENT`: nothing was sent. The same spend may be tried again.
 * - `MAYBE_SENT`: the spend may have been sent and may still execute. Wait
 *   for it to appear in the history, and do not send it a second time.
 * - `SHIELDED_ERROR`: any other failure, and every failure of a call that
 *   moves no value.
 */
export type DashShieldedErrorCode = 'NOT_SENT' | 'MAYBE_SENT' | 'SHIELDED_ERROR';

const CODES: readonly string[] = ['NOT_SENT', 'MAYBE_SENT', 'SHIELDED_ERROR'];

export class DashShieldedError extends Error {
  readonly code: DashShieldedErrorCode;

  /** What the native call rejected with. */
  readonly cause?: unknown;

  constructor(code: DashShieldedErrorCode, message: string, cause?: unknown) {
    super(message);
    this.name = 'DashShieldedError';
    this.code = code;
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
  const known = typeof code === 'string' && CODES.includes(code);
  return new DashShieldedError(
    known ? (code as DashShieldedErrorCode) : 'SHIELDED_ERROR',
    typeof message === 'string' ? message : String(error),
    error,
  );
}
