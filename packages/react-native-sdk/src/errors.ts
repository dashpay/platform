import type {
  BatchIntent,
  ConsensusErrorKind,
  DashSdkErrorDomain,
  DashSdkErrorInfo,
  DocumentActionNotPermitted,
  HeldAssetLock,
  PaymentDelivery,
  RefusalReceipt,
  RefusalStateAroundBlock,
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
 * The `wallet` codes ({@link DashSdkError.code}) that say why a key exchange,
 * or a contact request through one (protocol version 16), was not written, by
 * name. Each is refused before anything is paid or sent (`delivery`
 * `notSent`). `sendKeyExchangeContactRequest`,
 * `sendKeyExchangeContactRequestFromCode` and
 * `acceptContactRequestThroughKeyExchange` give them.
 *
 * - `noShieldedFunds`: the shielded account that would pay has no spendable
 *   notes. Wait for pending spends to settle, or shield funds into it.
 * - `shieldedBalanceNotKnown`: that account shows no notes and no shielded
 *   sync has completed since the app started. Run the sync, then call again.
 * - `signingKeyMissing`: the wallet's identity holds no key that signs a key
 *   exchange. Add it first (`prepareKeyExchangeKeys`, then `updateIdentity`).
 * - `recipientUnavailable`: the recipient holds no key an exchange can be
 *   written to, or does not exist. Nobody can write to it until it adds one.
 * - `pending`: an earlier exchange between the two is paid for and not
 *   confirmed. Show the pair as pending; the shielded sync settles it.
 * - `alreadyEstablished`: the wallet already keeps an exchange with that
 *   identity that takes new documents.
 * - `readNotSettled`: what the wallet read to decide was not settled, never a
 *   verdict on either identity. `retryable` says whether to call again.
 * - `signingTurnedOff`: the network turned ECDSA P-384 off, and no reader
 *   accepts an exchange written after that.
 * - `requestsUsedUp`: the identity sent this contact as many requests as can be
 *   numbered, so it can send no further one. The contact stays as it is.
 *
 * Swift: the `PlatformWalletError.keyExchange...` cases. Kotlin: the
 * `DashSdkError.PlatformWallet.KeyExchange...` classes.
 */
export const KEY_EXCHANGE_ERROR_CODES = {
  noShieldedFunds: 120,
  shieldedBalanceNotKnown: 121,
  signingKeyMissing: 122,
  recipientUnavailable: 123,
  pending: 124,
  alreadyEstablished: 125,
  readNotSettled: 126,
  signingTurnedOff: 127,
  requestsUsedUp: 128,
} as const;

/**
 * The wallet code of a payment refused because the account's free shielded notes do not cover it
 * while others are held by a payment that is not settled yet. The held amount is not gone: it is
 * `reservedCredits` of the shielded balance. Nothing was sent. Not retryable as it is: a shielded
 * sync settles the earlier payment. Never offer to pay that one again.
 */
export const SHIELDED_BALANCE_HELD_ERROR_CODE = 130;

/**
 * The wallet code of a new Core-funded registration or top-up refused because earlier asset locks
 * of the wallet for the same purpose are unfinished: any registration lock for a registration, the
 * locks that pay the same identity for a top-up. {@link DashSdkError.unfinishedAssetLocks} names
 * them all. Nothing was built or sent, and the same call is refused again. Resume one of the locks,
 * or warn the user that both may be paid, pass each one to `acknowledgeUnfinishedAssetLock` and
 * call again. A refused registration has given its slot back: provision a new one first.
 *
 * Recognise the refusal by this code, not by its `delivery`, which is `lockHeld` for a top-up whose
 * earlier lock can be resumed and `notSent` otherwise.
 */
export const UNFINISHED_ASSET_LOCKS_ERROR_CODE = 132;

/**
 * The wallet code of a shielded transfer, or a payment into the pool, refused because an earlier
 * shielded transfer from the wallet is not settled: it is being sent, or it may have been sent.
 * Nothing was sent by the refused call (`delivery` `notSent`), and the same call is refused again
 * until the earlier transfer is settled or released. `shieldedTransferHold` lists what holds the
 * wallet.
 */
export const SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE = 133;

/** One of {@link KEY_EXCHANGE_ERROR_CODES}. */
export type KeyExchangeErrorCode = (typeof KEY_EXCHANGE_ERROR_CODES)[keyof typeof KEY_EXCHANGE_ERROR_CODES];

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

  readonly unfinishedAssetLocks: HeldAssetLock[] | null;

  readonly retryable: boolean;

  readonly platformRefusal: boolean;

  readonly refusalReceipt: RefusalReceipt | null;

  readonly refusalStateAroundBlock: RefusalStateAroundBlock | null;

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
    this.unfinishedAssetLocks = info.unfinishedAssetLocks ?? null;
    this.retryable = info.retryable;
    this.platformRefusal = info.platformRefusal ?? false;
    this.refusalReceipt = info.refusalReceipt ?? null;
    this.refusalStateAroundBlock = info.refusalStateAroundBlock ?? null;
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
        unfinishedAssetLocks: info.unfinishedAssetLocks,
        retryable: info.retryable,
        platformRefusal: info.platformRefusal,
        refusalReceipt: info.refusalReceipt,
        refusalStateAroundBlock: info.refusalStateAroundBlock,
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
