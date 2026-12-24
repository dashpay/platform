import type {
  BatchIntent,
  ConsensusErrorKind,
  DashSdkErrorDomain,
  DashSdkErrorInfo,
  DocumentActionNotPermitted,
  HeldAssetLock,
  PaymentDelivery,
} from './types';

/**
 * The `code` every promise of the native module rejects with. React Native
 * puts it on the JavaScript error as `error.code`, and the second half of the
 * contract, the {@link DashSdkErrorInfo} fields, as `error.userInfo`:
 *
 * - iOS: `reject(NATIVE_ERROR_CODE, message, NSError)` with the fields in the
 *   `NSError`'s `userInfo`.
 * - Android: `promise.reject(NATIVE_ERROR_CODE, message, userInfo)` with the
 *   fields in the `WritableMap`.
 */
export const NATIVE_ERROR_CODE = 'DASH_SDK_ERROR';

/**
 * An error the native SDK reported, with the fields native sent unchanged.
 * Every function of this package rejects with one for a native rejection that
 * carries {@link NATIVE_ERROR_CODE}; any other error is rethrown as it came.
 *
 * A batch whose `batchMayStillExecute` is `true` must never be signed again.
 *
 * Branch on `domain` and `code`, never on `message`. `delivery` and
 * `retryable` are Rust's classification: a `maybeSent` payment must not be
 * sent again, and a `lockHeld` one names its lock in `heldAssetLock`.
 * `platformRefusal` is Rust's too: show such a `maybeSent` rejection as
 * Platform's refusal, with its `consensusCode`, and keep its hold.
 */
export class DashSdkError extends Error implements DashSdkErrorInfo {
  readonly domain: DashSdkErrorDomain;

  readonly code: number | null;

  readonly consensusCode: number | null;

  readonly consensusKind: ConsensusErrorKind | null;

  readonly documentActionNotPermitted: DocumentActionNotPermitted | null;

  readonly delivery: PaymentDelivery | null;

  readonly heldAssetLock: HeldAssetLock | null;

  readonly retryable: boolean;

  readonly platformRefusal: boolean;

  readonly batchIntent: BatchIntent | null;

  readonly batchMayStillExecute: boolean | null;

  /** The rejection this error was read from. */
  readonly cause: unknown;

  constructor(info: DashSdkErrorInfo, cause?: unknown) {
    super(info.message);
    this.name = 'DashSdkError';
    this.domain = info.domain;
    this.code = info.code;
    this.consensusCode = info.consensusCode;
    this.consensusKind = info.consensusKind;
    this.documentActionNotPermitted = info.documentActionNotPermitted ?? null;
    this.delivery = info.delivery;
    this.heldAssetLock = info.heldAssetLock ?? null;
    this.retryable = info.retryable;
    this.platformRefusal = info.platformRefusal ?? false;
    this.batchIntent = info.batchIntent ?? null;
    this.batchMayStillExecute = info.batchMayStillExecute ?? null;
    this.cause = cause;
  }

  /**
   * Reads the fields off a native rejection. Returns `null` when the value is
   * not a rejection of this module (its `code` is not
   * {@link NATIVE_ERROR_CODE} or it has no `userInfo`). The fields are copied
   * as native sent them; nothing is mapped or defaulted.
   */
  static fromNative(error: unknown): DashSdkError | null {
    if (typeof error !== 'object' || error === null) {
      return null;
    }
    const { code, userInfo } = error as { code?: unknown; userInfo?: unknown };
    if (code !== NATIVE_ERROR_CODE || typeof userInfo !== 'object' || userInfo === null) {
      return null;
    }
    const info = userInfo as DashSdkErrorInfo;
    return new DashSdkError(
      {
        domain: info.domain,
        code: info.code,
        consensusCode: info.consensusCode,
        consensusKind: info.consensusKind,
        documentActionNotPermitted: info.documentActionNotPermitted,
        delivery: info.delivery,
        heldAssetLock: info.heldAssetLock,
        retryable: info.retryable,
        platformRefusal: info.platformRefusal,
        batchIntent: info.batchIntent,
        batchMayStillExecute: info.batchMayStillExecute,
        message: info.message,
      },
      error,
    );
  }
}

/** Whether `error` is a {@link DashSdkError}. */
export function isDashSdkError(error: unknown): error is DashSdkError {
  return error instanceof DashSdkError;
}
