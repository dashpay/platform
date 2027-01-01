package org.dashfoundation.dashsdk.errors

import org.dashfoundation.dashsdk.batch.RefusalStateAroundBlock
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

// Display text for the persister failures, whose native message is a nested
// Rust error chain (operation, backend classification, the store's own
// phrasing) that no user can act on. One string per outcome a person can
// distinguish; a failed read and a failed write must not describe each other.
// The busy text invites a retry only where the native wallet allowed one
// (`isRetryable`); see [busyUserMessage].
// How deep [DashSdkError]'s cause walk looks for the native exception: the
// mapping puts it first, a coroutine's recovered copy one level further, and
// the bound only guards against a cyclic chain.
private const val MAX_CAUSE_DEPTH = 8

private const val PERSISTER_BUSY_USER_MESSAGE = "The wallet database is busy."
private const val PERSISTER_BUSY_RETRY_USER_MESSAGE =
    "The wallet database is busy. Try again in a moment."
private const val PERSISTER_UNREADABLE_USER_MESSAGE =
    "The wallet data could not be read and may need to be restored."
private const val PERSISTER_UNSAVED_USER_MESSAGE =
    "The wallet data could not be saved and may need to be restored."

// Display text for a panicked SPV teardown; the native message is the panic text.
private const val SPV_PROCESS_RESTART_REQUIRED_USER_MESSAGE =
    "Sync could not be stopped cleanly. Restart the app to use it again."

/**
 * Public error hierarchy of the Kotlin SDK — the Android analog of the
 * Swift SDK's `UserFacingError`/`SDKError` split, keyed off the native
 * `DashSDKErrorCode` values (`rs-sdk-ffi/src/error.rs`).
 *
 * The JNI layer throws the internal [DashSDKException]; public API entry
 * points convert it via [fromNative] so callers only ever see this type.
 */
sealed class DashSdkError(
    message: String,
    cause: Throwable? = null,
) : Exception(message, cause) {

    /**
     * Whether retrying the same operation can plausibly succeed. For a
     * [PlatformWallet] error it is the native wallet's own answer (see
     * [PlatformWallet.isRetryable]).
     */
    open val isRetryable: Boolean get() = false

    /**
     * Text fit to show a person. Defaults to [message] — most native
     * messages read as a sentence — but types whose message is a nested
     * error chain override it, so a UI can display this unconditionally
     * while logs keep [message].
     */
    open val userMessage: String get() = message.orEmpty()

    /**
     * The consensus error Platform rejected the operation with, when the
     * native layer reported one; `null` for every other failure. Branch on
     * its code instead of matching [message].
     */
    val consensusError: PlatformConsensusError?
        get() = native?.consensusError

    /**
     * The native exception this error was mapped from, found anywhere in the
     * cause chain: kotlinx.coroutines' stack-trace recovery (on whenever
     * assertions are, as in tests and debug builds) rethrows a copy of this
     * error across a suspension with the original as its cause, so the
     * native exception is then the cause's cause. The walk allocates
     * nothing, so a failed payment's [delivery] and retry read under heap
     * pressure too.
     */
    internal val native: DashSDKException?
        get() {
            var link = cause
            var depth = 0
            while (link != null && depth < MAX_CAUSE_DEPTH) {
                if (link is DashSDKException) return link
                link = link.cause
                depth++
            }
            return null
        }

    /**
     * Whether the failed payment may have left the wallet, as the native
     * wallet classified it; `null` when the native layer reported no class
     * (an rs-sdk-ffi error, or a platform-wallet failure no wallet error
     * classified): unclassified, never proven safe to retry. Decide "retry" or "wait" from this rather than
     * from the error's type.
     */
    val delivery: PaymentDelivery?
        get() = native?.paymentDelivery

    /**
     * Whether a host shows this failure as Platform's refusal, as the native
     * wallet marked it (`platform_wallet::is_platform_refusal`): Platform's
     * consensus rules refused it ([consensusError] says which) and its
     * [delivery] is [PaymentDelivery.MAYBE_SENT]. The delivery and every hold
     * that goes with it stay: nothing proves the signed transition never
     * reached the network (a node's refusal as it was sent is that node's
     * word only; a refusal Platform made in a block was proved and paid its
     * fee). Show "Platform refused this" with the consensus code, and ask the
     * user to check before trying again. An outcome nothing settled (native
     * code 20) is never marked. The SDK's own checks of the same rules before
     * sending read as a refusal too, until the SDK tells them apart. Read,
     * never decided here: `false` for every failure that is not a
     * platform-wallet result, and for every one Rust did not mark.
     */
    val isPlatformRefusal: Boolean
        get() = native?.platformRefusal ?: false

    /**
     * The Rust result code this error was mapped from, as Rust numbers it,
     * with the Rust enum it belongs to; `null` when no native result is
     * behind the error (Kotlin raised it, for example on a native reply it
     * could not decode). For a host that passes the code on across a
     * boundary of its own, such as a React Native bridge, so the code
     * crosses without the offset the JNI bridge adds to a platform-wallet
     * code ([PLATFORM_WALLET_CODE_OFFSET]). Within Kotlin, branch on the
     * error's type, [delivery] and [isRetryable] instead.
     */
    val nativeResultCode: NativeResultCode?
        get() = native?.let(NativeResultCode::of)

    /**
     * The tracked asset lock the failed payment holds when [delivery] is
     * [PaymentDelivery.LOCK_HELD], `null` otherwise: resume it (for example
     * with `resumeFundFromAssetLockExternal`) instead of paying again. The
     * native wallet names it; it is never parsed from the message.
     */
    val heldAssetLock: AssetLockBuiltOutPoint?
        get() = native?.heldAssetLock

    /**
     * The verified receipt of the refusal this error reports, `null` when the
     * native layer verified none: a quorum-signed block at
     * [VerifiedTransactionReceipt.blockHeight] holds the exact transition the
     * SDK sent, refused with the nonzero [VerifiedTransactionReceipt.code],
     * and [VerifiedTransactionReceipt.gasUsed] is the fee in credits that
     * block's result records for it: what Platform charged for the refusal.
     * Read as rs-sdk-ffi wrote it (`DashSDKError.refusal_receipt`), never
     * decided here.
     *
     * It settles nothing on its own. On a [StateTransitionResultUnconfirmed]
     * the outcome is still unconfirmed, receipt or not: the kind's own flow
     * accounts for the refusal, so reconcile the original operation before
     * sending another. On any other error it comes with [consensusError],
     * Platform's settled refusal. `null` for every platform-wallet result.
     */
    val refusalReceipt: VerifiedTransactionReceipt?
        get() = native?.refusalReceipt

    /**
     * The verified state of the refused transition's keys around the block
     * that refused it, `null` when the native layer verified none: what those
     * keys held at the block before [refusalReceipt]'s block
     * ([RefusalStateAroundBlock.before]) and at that block
     * ([RefusalStateAroundBlock.after]). It comes only with [refusalReceipt].
     * Read as rs-sdk-ffi wrote it (`DashSDKError.refusal_state_around_block`),
     * never decided here.
     *
     * The pair shows what the block changed in those keys, the other
     * transitions of that block included; the cost of the refusal alone is
     * [VerifiedTransactionReceipt.gasUsed]. It settles nothing, as the receipt
     * does not: on a [StateTransitionResultUnconfirmed] the outcome is still
     * unconfirmed. `null` when the node sent no pair, which is an ordinary
     * answer, and for every platform-wallet result.
     */
    val refusalStateAroundBlock: RefusalStateAroundBlock?
        get() = native?.refusalStateAroundBlock

    class InvalidParameter(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    class InvalidState(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    /**
     * Retryable as a category, as on Swift (`SDKError.networkError`): right
     * for a read. A payment never decides from it: an rs-sdk-ffi error
     * carries no payment class ([delivery] is `null`), so a payment screen
     * treats it as unconfirmed and offers no retry.
     */
    class NetworkError(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause) {
        override val isRetryable: Boolean get() = true
    }

    class SerializationError(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    class ProtocolError(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    class CryptoError(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    class NotFound(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    /** Retryable as a category, for a read only, as [NetworkError] says. */
    class Timeout(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause) {
        override val isRetryable: Boolean get() = true
    }

    class NotImplemented(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    class DriveInternalError(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    /** The transition may have executed; reconcile it before submitting again. */
    class StateTransitionResultUnconfirmed(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause) {
        override val userMessage: String get() =
            "Submission result is unconfirmed. Check history and reconcile the original operation before submitting again."
    }

    class InternalError(message: String, cause: Throwable? = null) :
        DashSdkError(message, cause)

    /**
     * Errors raised by the `platform-wallet-ffi` layer (its own
     * `PlatformWalletFFIResultCode` enum), surfaced through the JNI bridge's
     * shared `take_pwffi_error` with the native code shifted by
     * [PLATFORM_WALLET_CODE_OFFSET] so it never collides with the
     * rs-sdk-ffi `DashSDKErrorCode` range decoded above.
     *
     * The Android analog of Swift's `PlatformWalletError` enum
     * (`PlatformWalletResult.swift`). Only the retry-semantics-bearing codes
     * get dedicated types; everything else falls through to the
     * [PlatformWallet] catch-all which still carries the native code + Rust
     * message.
     *
     * A native code gets its own type when a host needs one, so types are
     * added over time: keep an `else` branch in a `when` over them.
     */
    sealed class PlatformWallet(
        message: String,
        cause: Throwable? = null,
    ) : DashSdkError(message, cause) {

        /**
         * The native wallet's retry, read and never decided here: `true`
         * only where Rust allows running the operation again. It is never
         * `true` where the payment may have left the wallet, nor under
         * [PaymentDelivery.LOCK_HELD]: that payment goes on only by resuming
         * [heldAssetLock], and running the operation again would fund a
         * second payment. `false` when the native layer reported no retry.
         */
        final override val isRetryable: Boolean
            get() = native?.retryable ?: false

        /** `ErrorInvalidHandle` (native code 1). A stale/closed wallet handle. */
        class InvalidHandle(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorWalletOperation` (native code 6). A generic wallet-operation
         * failure — the platform-wallet catch-all mapping, distinct from the
         * rs-sdk-ffi `CryptoError` that shares raw code 6.
         */
        class WalletOperation(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /** Atomic Core selection found no or insufficient unreserved UTXOs. */
        class CoreInsufficientFunds(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedInsufficientBalance` (native code 41; historical FFI
         * spelling). A Platform Payment account's deterministic shield input
         * set cannot cover the requested amount plus input 0's retained fee
         * reserve. Nothing was built or broadcast. Refresh preflight and ask
         * the user to confirm a smaller amount rather than retrying unchanged.
         * This is distinct from insufficient private shielded-note balance.
         */
        class PlatformShieldCapacityExceeded(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        class AssetLockNotTracked(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * The one-shot output cannot be reused. This may be a retained local
         * tombstone or an unauthenticated Platform report; operation completion
         * must not be inferred from this signal.
         */
        class AssetLockAlreadyConsumed(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        class AssetLockFundingMismatch(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorAssetLockInputConflict` (native code 47). RESERVED — the
         * native side has no code path that produces it today, so this class
         * is never instantiated from a real result.
         *
         * It is the TERMINAL form of the double-spend verdict: the tracked
         * asset-lock transaction spends an outpoint a different,
         * already-confirmed transaction of the same wallet spent first, AND
         * that spender's block is proven to be on the finalized chain. The
         * proof is what is missing — chainlock contexts and the wallet's
         * applied chainlock height are height-based promotion artifacts, not
         * evidence of finalized ancestry — so every detection arrives as
         * [AssetLockInputContested] (48) instead, chainlocked-looking
         * spenders included.
         *
         * Kept (with its mapping arm) so the reserved code stays wired and
         * hosts branching on it keep compiling. If it ever ships it keeps its
         * meaning: NOT retryable, and the one code that lets a host discard
         * the asset lock and rebuild it from currently-unspent inputs. Read
         * nothing into its absence. The Android analog of Swift's
         * `PlatformWalletError.assetLockInputConflict`.
         */
        class AssetLockInputConflict(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorAssetLockInputContested` (native code 48). A confirmed
         * transaction of this wallet already spent one of the tracked lock's
         * inputs — typically a restored wallet whose rescan resurrected a
         * UTXO one of its own earlier asset locks had already consumed. Peers
         * drop such a double spend without replying, so the lock cannot
         * confirm while that spender stands and an unbounded proof wait would
         * hang. The resume still attempts recovery. With a ready transport,
         * the sighting bounds the proof wait and this is what that wait
         * expired with. In the `Broadcast` arm, after a readiness miss and
         * pre-dispatch rejection, a still-standing conflict returns
         * immediately after refreshing local finality, and the
         * readiness-deferred retry owns the next proof wait. A
         * `Broadcast`-status lock may also represent an earlier attempt that
         * sent the transaction.
         *
         * The ONLY double-spend verdict the native side emits, and it is
         * PROVISIONAL. NO discard licence: keep the tracked lock and resume
         * it later ([heldAssetLock]; next launch, or after the next
         * chainlock) — it is not a retry of the operation ([isRetryable] is
         * `false`). Note a chainlock does NOT upgrade this to code 47 today;
         * what a later resume can resolve is a reorg dropping the sibling. Repetition does not
         * license a discard either: a conflict that survives session after
         * session still proves nothing about finalized ancestry — the
         * sighting can be a block record restored from a previous session
         * whose block was reorganized out while the host was offline. Only
         * code 47, or an independent finalized-ancestry proof, authorizes
         * dropping the tracked state. Keeping the lock costs nothing: the
         * confirmed spender is this wallet's own transaction, so the value
         * lives on in it either way. Its absence is not proof of liveness —
         * the native scan cannot see conflicts whose spender was already
         * pruned. The Android analog of Swift's
         * `PlatformWalletError.assetLockInputContested`.
         */
        class AssetLockInputContested(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorAssetLockInsufficientFunds` (native code 29). Asset-lock coin
         * selection came up short over the build's *permitted funding set*.
         * What that set is depends on the funding form: an exact-amount build
         * POOLS the default source list (the BIP44 and BIP32 accounts plus
         * every DashPay contact-receiving account), so its shortfall
         * describes that whole union rather than any single account; only a
         * whole-account *drain* build — CoinJoin's only form, since mixed
         * coins are never pooled with transparent ones — names a single
         * account's shortfall.
         *
         * Distinct from [CoreInsufficientFunds] (22), which is the atomic
         * Core-send selector rather than the asset-lock builder. The shortfall
         * figures travel in [message] as `available {n} duffs, required {n}
         * duffs`: the native result has no fields for them, so there is
         * nothing structured to read.
         *
         * Raised by
         * [shieldedFundFromCoinJoinDrain][org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedFundFromCoinJoinDrain]
         * when the CoinJoin account has nothing to drain (single-account
         * drain), and by
         * [shieldedFundFromAssetLock][org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedFundFromAssetLock]
         * when the pooled funding sources cannot cover the requested lock.
         */
        class AssetLockInsufficientFunds(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 60: the asset lock exceeds the input cap, either a full drain or a fixed
         * amount held only in many small coins. A fresh build submitted nothing; a resumed
         * lock over the cap may have been sent by an earlier attempt, so read [delivery]
         * rather than this type.
         */
        class AssetLockTooManyInputs(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 61: a shielded fund-from-asset-lock resume named a different Orchard
         * recipient than the one the tracked lock recorded when it was built. This call
         * submitted nothing new, but the lock is held ([PaymentDelivery.LOCK_HELD],
         * [heldAssetLock]): resume it with the recorded recipient. Locks tracked
         * before the recipient was recorded carry none and accept the caller's.
         *
         * Also an unbound identity top-up lock resumed or assigned to a different
         * identity than the one its row recorded
         * (`PlatformWalletError::AssetLockIdentityRecipientMismatch`,
         * dashpay/platform#5924): this call submitted nothing new. Resume to the
         * recorded identity
         * ([org.dashfoundation.dashsdk.wallet.TrackedAssetLock.identityRecipient]).
         * The native result names the lock as held only while it is
         * resumable, on a resume and on an assignment that names another
         * identity alike: for a lock recovered from the chain it is maybe
         * sent, with no held lock, and needs reconciliation instead.
         *
         * Also a Platform-address lock that recorded the addresses it pays,
         * resumed to any others or as an owned funding
         * (`PlatformWalletError::AssetLockPlatformAddressRecipientMismatch`,
         * dashpay/platform#5824): this call submitted nothing. Resume it with
         * [org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.resumeFundFromAssetLockToRecordedRecipients].
         * Its refund
         * ([org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.refundUnpayableExternalFunding])
         * is refused with this too while the payment can still be made, or for
         * other recipients than the lock recorded.
         */
        class AssetLockRecipientMismatch(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 89 (`ErrorAssetLockRecipientUnknown`, dashpay/platform#5924): an
         * unbound identity top-up lock records no identity to pay — it was
         * rebuilt from the chain (for example after a restore from the seed)
         * or recovered from a host's record — so no resume pays it; it may
         * have been meant for someone else's identity. Nothing was submitted
         * or paid. Not retryable as is: tell the user Platform may already
         * have used the lock, assign it a recipient they choose with the
         * acknowledgement set
         * ([org.dashfoundation.dashsdk.credits.IdentityCredits.assignTopUpRecipient]),
         * then resume it.
         */
        class AssetLockRecipientUnknown(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 90 (`ErrorAssetLockConsumptionUnknown`, dashpay/platform#5924):
         * a recipient was assigned to an unbound identity top-up lock that
         * records none, whatever its status, without
         * `acknowledgeUnknownConsumption`. Such a lock was not built with a
         * recipient, so whether Platform already used it is unknown and no
         * query tells the wallet. Nothing was assigned or sent and the lock
         * stays tracked. Not retryable as is: the same call is refused again,
         * while the assignment made with the acknowledgement, once the user
         * has been told the lock may already be spent, proceeds. Platform uses an outpoint once,
         * so a spent lock is refused on the resume
         * ([AssetLockAlreadyConsumed], 24) and nothing is paid twice. Unlike
         * that code the use is unknown, not confirmed: the funds may still be
         * unspent on Platform.
         */
        class AssetLockConsumptionUnknown(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 93 (`ErrorAssetLockAbandonedBeforeSend`, dashpay/platform#5924):
         * an asset lock was built, but its row could not be made durable
         * before the broadcast, so the row was removed and its inputs
         * released. Nothing was sent and nothing can send it: a new call
         * builds another lock and cannot pay twice. The external top-up
         * reports its built outpoint as all zero for it. [isRetryable] is the
         * wallet's answer: `true` only when the store's failure was transient,
         * so the same call may get past it.
         */
        class AssetLockAbandonedBeforeSend(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 94 (`ErrorAssetLockFeeAboveCeiling`): the asset lock's inputs
         * would pay a Core miner fee of [feeDuffs], above the [maxFeeDuffs]
         * the caller passed as the fee the user approved. Refused before
         * anything was tracked or sent, with the inputs released: show the
         * fee and call again with it as the ceiling once the user accepts it.
         * ← Swift `PlatformWalletError.assetLockFeeAboveCeiling`.
         */
        class AssetLockFeeAboveCeiling(
            val feeDuffs: ULong,
            val maxFeeDuffs: ULong,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "The asset lock would pay a miner fee of $feeDuffs duffs, above the approved " +
                "$maxFeeDuffs duffs.",
            cause,
        )

        /**
         * Code 63: a key of the DashPay invitation claim is already
         * registered to another identity ([identityId], base58; `null` when
         * Platform refused the broadcast without naming it). Definitive for
         * these keys.
         */
        class InvitationKeysAlreadyRegistered(
            val identityId: String?,
            cause: Throwable? = null,
        ) : PlatformWallet(
            if (identityId == null) {
                "A key of this invitation claim is already registered to another identity."
            } else {
                "A key of this invitation claim is already registered to identity $identityId."
            },
            cause,
        )

        /**
         * Code 64: the invitation's identity ([identityId], base58) is this
         * wallet's: the wallet already records it in one of its registration
         * slots (no key the identity holds decides this). Nothing was recorded, and nothing
         * was broadcast unless a node that lagged behind let the claim
         * through; load the identity like any of the wallet's own. Rust's
         * class says which: [PaymentDelivery.NOT_SENT] (not retryable) when
         * the claim's preflight found it, [PaymentDelivery.MAYBE_SENT] when
         * Platform refused the claim.
         */
        class InvitationClaimedByThisWallet(
            val identityId: String,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "This invitation was already claimed by this wallet as identity $identityId.",
            cause,
        )

        /**
         * Code 109: Platform refused the invitation claim because the
         * voucher, holding [amountDuffs], does not pay for the identity it
         * would create, which needs [requiredDuffs] (both Platform's
         * figures). Platform charges nothing for this refusal and does not
         * consume the voucher. An earlier attempt may have reduced its balance.
         * The invitee needs a larger one. Rust classes the refusal as
         * [PaymentDelivery.MAYBE_SENT], as every refusal a node answers is.
         * Both figures come from the native message, the stable JSON
         * `{"amountDuffs":<u64>,"requiredDuffs":<u64>}`; a message that does
         * not decode maps to [Generic] with code 109.
         * ← Swift `PlatformWalletError.invitationVoucherTooSmall`.
         */
        class InvitationVoucherTooSmall(
            val amountDuffs: ULong,
            val requiredDuffs: ULong,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "The invitation holds $amountDuffs duffs, but the identity it would create needs " +
                "$requiredDuffs duffs. This attempt did not consume the invitation.",
            cause,
        )

        /**
         * Code 65: the invitation claim could not verify Platform's answers
         * yet. Nothing was broadcast; retry once synced (Rust classes it
         * [PaymentDelivery.NOT_SENT] and retryable).
         */
        class InvitationNotReady(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * Code 66: the asset lock is not usable yet (not propagated, or not
         * chain-locked for a ChainLock proof). Rust's class says when:
         * [PaymentDelivery.NOT_SENT] and retryable before the claim was built
         * (retry once the lock propagates or is chain-locked),
         * [PaymentDelivery.MAYBE_SENT] and not retryable when the claim
         * submitted with its islock proof was refused (stale islock, input
         * cap, or a size verdict that may be a node's): it may have been sent,
         * so check the invitation's identity before claiming again.
         */
        class AssetLockNotChainLocked(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedNoRecordedAnchor` (native code 19). A shielded spend
         * could not be built against a Platform-recorded anchor because the
         * local commitment tree is mid-block. Nothing was broadcast and the
         * notes were released, so this **is** retryable once the next
         * shielded sync advances the tree onto a recorded boundary. Distinct
         * from [TransactionBroadcastUnconfirmed], which must NOT be retried.
         */
        class ShieldedNoRecordedAnchor(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedMerkleWitnessUnavailable` (native code 88). A shielded
         * spend selected a note no checkpoint of the wallet's local commitment
         * tree covers yet, or a token pool transfer or unshield selected a note
         * past the leaves its pool's scan kept. Refused before any proof or
         * broadcast, with the notes released: Rust classes it
         * [PaymentDelivery.NOT_SENT] and retryable. For a credit pool note, the
         * next shielded sync checkpoints the tree. For a token pool note, a sync
         * gets past it only when its scan reads the missing positions; a gap
         * before the point the scan resumes from returns this after every sync
         * until a scan starts at or before it (a wallet resync restarts the
         * scan from position 0). The message is the wallet's diagnostic, which
         * says how to get past it, with no "try again shortly" prefix. Only
         * those cases: a store that cannot produce the path arrives as the
         * generic wallet failure, not as this.
         * ← Swift `PlatformWalletError.shieldedMerkleWitnessUnavailable`.
         */
        class ShieldedMerkleWitnessUnavailable(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedSpendUnconfirmed` (native code 18). A shielded spend
         * (transfer / unshield / withdraw / shield from Platform addresses)
         * may have reached a node and its result is not proved (a failed
         * result wait, a node's refusal or a consensus verdict, stale address
         * nonce included), so it may already be on chain. Do NOT retry: a
         * retry signs a second transition. Spends keep their notes reserved
         * for the wallet to resolve; a shield stays pending until the
         * shielded scan observes its note. The Android analog of
         * Swift's `PlatformWalletError.shieldedSpendUnconfirmed`, which the
         * iOS send flow surfaces as a non-retryable "may have gone through"
         * outcome rather than an error.
         *
         * [consensusError] is set when the only node the transition was sent
         * to refused it: the reason to show. It is that node's word and not a
         * proof, so everything above still holds.
         */
        class ShieldedSpendUnconfirmed(message: String, cause: Throwable? = null) :
            PlatformWallet(
                "$message (do NOT retry: it may already be on chain or may " +
                    "still execute, and a retry signs a second transition)",
                cause,
            )

        /**
         * `ErrorMasternodeWithdrawalUnconfirmed` (native code 42). A
         * masternode (evonode) identity credit withdrawal may have reached a
         * node and its remaining balance is not proved (a failed result wait,
         * a node's refusal or a consensus verdict included). It may have
         * executed; a retry signs a second withdrawal with the next identity
         * nonce. Do NOT retry; re-read the claimable balance first. Only a
         * failure before anything was sent keeps an ordinary code. The
         * Android analog of Swift's
         * `PlatformWalletError.masternodeWithdrawalUnconfirmed`.
         */
        class MasternodeWithdrawalUnconfirmed(message: String, cause: Throwable? = null) :
            PlatformWallet(
                "$message (do NOT retry: the withdrawal may already have executed; " +
                    "re-read the claimable balance first)",
                cause,
            )

        /**
         * `ErrorShieldedBroadcastFailed` (native code 16). A DEFINITIVE
         * non-execution outcome: the transition never left the wallet
         * (refused before anything was sent), so it can never execute, and
         * any note reservations were released. Retry only where [isRetryable]
         * (the native wallet's) allows it (the opposite
         * of the ambiguous [ShieldedSpendUnconfirmed]).
         */
        class ShieldedBroadcastFailed(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedBroadcastUnconfirmed` (native code 17) on the
         * shielded identity-create path. The broadcast outcome is AMBIGUOUS
         * — the identity may already be live on-chain — so [identityId]
         * (written by the C ABI even on this outcome) MUST be retained and
         * its derivation slot held (the coordinator's `Unconfirmed` phase).
         * Retrying would reuse keys for a possibly-live identity. Thrown by
         * `PlatformWalletManager.shieldedIdentityCreateFromPool` from the
         * tagged JNI payload (the id never rides in the message text).
         */
        class ShieldedCreateUnconfirmed(
            val identityId: ByteArray,
            message: String,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "$message (identity may already exist on-chain; hold the slot — do NOT retry)",
            cause,
        )

        /**
         * `ErrorTransactionBroadcastUnconfirmed` (native code 20). A Core
         * transaction or Platform state transition may already have executed,
         * but its result is unconfirmed. Reconcile the original operation
         * before submitting again. Do **NOT** auto-retry.
         */
        class TransactionBroadcastUnconfirmed(message: String, cause: Throwable? = null) :
            PlatformWallet(
                "$message (do NOT retry: the submission may already have executed; " +
                    "reconcile the original operation before submitting again)",
                cause,
            )

        /**
         * A state transition could not be signed because the signer has no
         * usable private key for the requested public key — the stored blob
         * is missing (never derived, wiped, or written under a different
         * Keystore alias/policy) rather than the operation itself failing.
         *
         * Primary path (dashpay/platform#4060 finding 7): `KeystoreSigner`
         * completes with the STRUCTURED
         * `SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE`, which travels
         * typed across the Rust boundary and returns as
         * `PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable` (31) —
         * mapped directly here, no message inspection involved. Hosts route
         * users to key repair (e.g.
         * `PlatformWalletManager.repairIdentityKey`) instead of treating it
         * as an opaque [Generic] failure. Not retryable as-is — the key must
         * be (re-)derived first.
         *
         * Also raised WITHOUT any signer round-trip by
         * [org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.signMessage],
         * for a message-signing address this wallet does not own — or owns only
         * watch-only, since a DashPay *external* account holds a contact's
         * addresses whose private keys we never had. Same conclusion, same host
         * response: correct the address or repair the keys, do not retry.
         */
        class SigningKeyUnavailable(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            companion object {
                /**
                 * Stable prefix of the `KeystoreSigner` "missing key"
                 * completion error message. `KeystoreSigner` builds its
                 * message from this constant, so the emitter and the matcher
                 * cannot drift.
                 *
                 * DEPRECATED as a discriminator: superseded by the typed
                 * code-31 mapping above. The marker match is retained for
                 * the #4191 merge-order transition — a consumer pinned at
                 * #4191's revision (marker classification, no native code
                 * 31) or any Rust conversion path that flattens the signer
                 * failure to text without the machine prefix still
                 * classifies via the marker. It is NOT a mixed-artifact
                 * escape hatch: an old native library paired with new
                 * Kotlin is unsupported outright (the sign-completion JNI
                 * arity changed from 3 to 4 args — every completion would
                 * be a type-confused native call). Remove the fallback (and
                 * this constant's matcher role) in the next minor release.
                 */
                const val MESSAGE_MARKER = "no private key stored for"
            }
        }

        /**
         * `PlatformWalletFFIResultCode::NotFound` (native code 98,
         * [PLATFORM_WALLET_NOT_FOUND_CODE]) — the code the FFI's blanket
         * `Option → result` conversion emits for every "requested <thing>
         * not found" miss (an unknown wallet id, an identity the wallet
         * does not manage, …). Typed inside the wallet-error family —
         * parity with Swift's `PlatformWalletError.notFound`, which also
         * keeps 98 in the wallet family — so callers can match a
         * wallet-level absence without sniffing [Generic] codes, while
         * staying distinct from the rs-sdk-ffi top-level
         * [DashSdkError.NotFound] that codes 7/8 map to.
         *
         * Also the lifecycle refusal of a new identity's keys
         * (`IdentityRegistration.newIdentityKeys`): the wallet was removed, or
         * re-created under its id, while its keys were derived or stored, so
         * no key is handed over and nothing is sent.
         *
         * Dashpay's managed-identity local reads never see this type:
         * `translateManagedIdentityNotFoundToZero` intercepts the RAW
         * code (offset + 98) on the [org.dashfoundation.dashsdk.ffi.DashSDKException]
         * before [fromNative] runs and turns the miss into an absence.
         */
        class NotFound(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorTransactionBroadcastRejected` (native code 26). Core
         * DEFINITIVELY rejected the core transaction: it is not on the network
         * and will not get there. The build's UTXO reservation was released and,
         * on the deferred (BIP70/BIP270) path, the token was consumed at the
         * same time — so the inputs are spendable again and the token is gone.
         *
         * The definitive counterpart to [TransactionBroadcastUnconfirmed] (20),
         * whose outcome is AMBIGUOUS and which therefore keeps its inputs
         * reserved. Because the reservation and token are already gone, this is
         * NOT retryable in place: address the rejection reason carried in the
         * message, then rebuild with
         * [buildSignedPayment][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.buildSignedPayment]
         * (deferred) or re-issue the send.
         */
        class TransactionBroadcastRejected(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorStaleReservationToken` (native code 34). A payment's funding
         * reservation has outlived its lifetime: key-wallet's TTL may already
         * have swept and re-selected the inputs, so sending it could spend
         * against a newer, unrelated reservation. The call did NOT touch the
         * network, and it released the still-owned reservation on the way out
         * (owner-guarded — a no-op if ownership had already transferred). NOT
         * retryable in place — rebuild the payment, which can reselect the
         * freed inputs immediately.
         *
         * The code is shared by BOTH deferred-payment surfaces (the messages
         * distinguish them): a deferred (BIP70/BIP270)
         * [broadcastSigned][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.broadcastSigned]
         * token, rebuilt with
         * [buildSignedPayment][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.buildSignedPayment];
         * and a finalized handle whose
         * [broadcastTransaction][org.dashfoundation.dashsdk.wallet.ManagedCoreWallet.broadcastTransaction]
         * aged past the same reservation bound (abandon still works at any age).
         *
         * Sibling of the other two deferred-token failures this code used to
         * conflate: [ReservationTokenConsumed] (unknown / already broadcast /
         * already released) and [ReservationWalletMismatch] (minted against a
         * different wallet generation).
         */
        class StaleReservationToken(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorReservationTokenConsumed` (native code 35). A deferred
         * (BIP70/BIP270) [broadcastSigned][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.broadcastSigned]
         * token is unknown, already broadcast, or already released — the guard
         * that turns a double-broadcast (or a broadcast after release) into a
         * typed error instead of a second send. The call did NOT touch the
         * network, but an earlier broadcast of the token may have sent the
         * payment, so it is [PaymentDelivery.MAYBE_SENT]: let sync settle it
         * before building the payment again with
         * [buildSignedPayment][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.buildSignedPayment].
         * NOT retryable. (Release is idempotent and never raises this.)
         */
        class ReservationTokenConsumed(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorReservationWalletMismatch` (native code 36). A deferred
         * (BIP70/BIP270) [broadcastSigned][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.broadcastSigned]
         * token was minted against a different wallet *generation* than the one
         * broadcasting it (e.g. a wallet re-created under the same id); its
         * reservation lives in that other generation's reservation set. The call
         * did NOT touch the network and did NOT consume the rightful owner's
         * token. NOT retryable through this handle: rebuild the payment with
         * [buildSignedPayment][org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.buildSignedPayment].
         */
        class ReservationWalletMismatch(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /** The DPNS name is not currently listed for sale. */
        class DocumentNotForSale(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /** The listing changed after the user confirmed [expectedCredits]. */
        class DocumentPriceChanged(
            val documentId: String,
            val expectedCredits: ULong,
            val actualCredits: ULong,
            cause: Throwable? = null,
        ) : PlatformWallet(
            // Whether anything was purchased is [delivery]'s to say: the
            // verdict may follow an earlier dispatch.
            "The DPNS price changed from $expectedCredits to $actualCredits credits.",
            cause,
        )

        /**
         * `ErrorInsufficientIdentityCredits` (native code 39). The identity
         * cannot cover the required credits: a DPNS purchase's price plus its
         * fee reserve, or an identity-funded shield's amount plus its
         * admission fee floor. For a shield, [requiredCredits] minus the
         * amount is that floor, not the fee that would be charged; the metered
         * fee can be lower. An identity-funded shield reports this before
         * signing or broadcasting; other operations can report it after
         * Platform rejects a submitted transition.
         */
        class InsufficientIdentityCredits(
            val identityId: String,
            val requiredCredits: ULong,
            val availableCredits: ULong,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "Identity $identityId has $availableCredits credits but $requiredCredits are required.",
            cause,
        )

        /** The name is still in an active contested-name vote. */
        class ContestedNameNotTradable(
            val label: String,
            val endsAtMs: Long,
            cause: Throwable? = null,
        ) : PlatformWallet(
            if (endsAtMs == 0L) {
                "\"$label\" cannot be traded until its contested-name vote resolves."
            } else {
                "\"$label\" cannot be traded until its contested-name vote ends at $endsAtMs ms."
            },
            cause,
        )

        /**
         * `ErrorPersisterLoadTransient` (native code 49). Reading persisted
         * wallet state failed on a store that reported the failure as
         * retryable (`SQLITE_BUSY` and friends). Nothing was mutated — a
         * load is a read — so this is retryable. The Android analog of
         * Swift's `PlatformWalletError.persisterLoadTransient`. [message] is
         * the diagnostic chain; display [userMessage].
         */
        class PersisterLoadTransient(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = busyUserMessage(isRetryable)
        }

        /**
         * `ErrorPersisterLoadFatal` (native code 50). Reading persisted
         * wallet state failed permanently — a corrupt or unreadable store,
         * or a decode that will fail identically next time. Do NOT retry;
         * the store needs repair or re-provisioning. Constraint-class read
         * failures fold in here: a read cannot violate one, and neither is
         * retryable. [message] is the diagnostic chain; display
         * [userMessage].
         */
        class PersisterLoadFatal(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = PERSISTER_UNREADABLE_USER_MESSAGE
        }

        /**
         * `ErrorPersisterStoreTransient` (native code 51). Writing wallet
         * state failed on a busy or momentarily unavailable store.
         *
         * **Nothing was committed.** The native side only emits this when
         * the persister guarantees the failed changeset round was rolled
         * back whole, so re-issuing the operation cannot double-apply part
         * of it — which is why this, uniquely among the store failures, is
         * retryable. A wallet registration against a locked database
         * produces it (dashpay/platform#4365); the retry decision is the
         * host's, not the wallet's. [message] is the diagnostic chain;
         * display [userMessage].
         */
        class PersisterStoreTransient(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = busyUserMessage(isRetryable)
        }

        /**
         * `ErrorPersisterStoreFatal` (native code 52). Writing wallet state
         * failed permanently — a full disk, a corrupt schema, an I/O error
         * outside the retryable class. Do NOT retry; the wallet rolled its
         * in-memory state back, so the operation may be re-attempted once
         * the underlying fault is fixed. [message] is the diagnostic chain;
         * display [userMessage].
         */
        class PersisterStoreFatal(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = PERSISTER_UNSAVED_USER_MESSAGE
        }

        /**
         * `ErrorPersisterStoreConstraint` (native code 53). A write violated
         * a constraint / foreign key / integrity rule. Deliberately distinct
         * from [PersisterStoreFatal]: this is "the data is wrong" (a caller
         * or schema-mapping bug) rather than "the storage engine is unhappy"
         * (an operator problem), and the two route to different people. Do
         * NOT retry unchanged. [message] is the diagnostic chain; display
         * [userMessage].
         */
        class PersisterStoreConstraint(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = PERSISTER_UNSAVED_USER_MESSAGE
        }

        /**
         * `ErrorPersisterRestore` (native code 54). Rehydrating persisted
         * platform-address state into a freshly registered wallet failed.
         * One code rather than three: it wraps a wallet error, not a store
         * error, so it carries no retry classification. The wrapped error's
         * rendering is in [message], which is diagnostic — display
         * [userMessage].
         */
        class PersisterRestore(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = PERSISTER_UNREADABLE_USER_MESSAGE
        }

        /**
         * `ErrorShieldedIdentityDebitPending` (native code 55). An earlier
         * debit of this identity is unresolved: a shield of credits that an
         * older build of the app sent (one this build sent is
         * [PendingOperationInProgress]), or a deposit into a token's shielded
         * pool. This request was not built or broadcast. Wait for shielded
         * sync to reconcile the earlier debit before starting another.
         * Mirrors Swift's `PlatformWalletError.shieldedIdentityDebitPending`
         * in `PlatformWalletResult.swift`.
         */
        class ShieldedIdentityDebitPending(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /** Native code 56: a durable recovery record is malformed or invalid. Retain it for diagnosis. */
        class ShieldedRecoveryCorrupted(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /** Native code 57: recovery needs its account and compatible keys; damaged ciphertext can look the same. */
        class ShieldedRecoveryKeysRequired(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorIdentityBalanceUnavailable` (native code 58). Platform
         * returned no balance for a managed identity (not yet visible, or a
         * lagging node), or the balance could not be read with a proof, so
         * the operation that needed it (a shield from the identity's
         * balance, Type 21, for one) was refused before anything was saved,
         * signed or broadcast. The read may be retried as it is. Mirrors
         * Swift's `PlatformWalletError.identityBalanceUnavailable` in
         * `PlatformWalletResult.swift`.
         */
        class IdentityBalanceUnavailable(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShutdownIncomplete` (native code 27). A sync pass or an SPV
         * teardown was still running; nothing was wiped. Retry the stop or
         * clear. An SPV start refused with this needs an SPV stop first.
         */
        class ShutdownIncomplete(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorSpvProcessRestartRequired` (native code 59). SPV startup or
         * teardown panicked. Not retryable: restart the app process.
         * [message] is the panic detail; display [userMessage].
         */
        class SpvProcessRestartRequired(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause) {
            override val userMessage: String get() = SPV_PROCESS_RESTART_REQUIRED_USER_MESSAGE
        }

        /**
         * `ErrorPrivateContactRequestNeedsPrivateReply` (native code 68). The
         * contact requests with that identity came or went privately
         * (protocol version 15), so a public request to it, in reply or as a
         * rotation, would publish the relationship. The public accept and
         * send refuse it and nothing was sent. Accept it with
         * `PlatformWalletManager.acceptContactRequestReplyingInKind` (which
         * picks the reply itself) or `acceptPrivateContactRequest`, or send
         * with `PlatformWalletManager.sendPrivateContactRequest`. Not
         * retryable as-is: the same public call is refused again.
         * ← Swift `PlatformWalletError.privateContactRequestNeedsPrivateReply`
         * (`PlatformWalletResult.swift`).
         */
        class PrivateContactRequestNeedsPrivateReply(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedBuildRequired` (native code 69). The operation needs
         * the shielded pool and the native library was built without the
         * `shielded` feature (`./build_android.sh --no-shielded`): today,
         * accepting a contact request that came privately with
         * `PlatformWalletManager.acceptContactRequestReplyingInKind`. Nothing
         * was sent; a public or adopted reply works on such a build. Not
         * retryable on the same build.
         * ← Swift `PlatformWalletError.shieldedBuildRequired`.
         */
        class ShieldedBuildRequired(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorProtocolVersionNotActive` (native code 70). The SDK did not
         * send the request: the network is proven at a protocol version below
         * the one that serves it, for example DashPay's private contact
         * request store before protocol version 15. Expected on such a
         * network, so a host may stay quiet about it; it lifts when the
         * network upgrades. A refusal that may lift sooner (the version could
         * not be confirmed) arrives as [Generic] instead, and an SDK pinned
         * below the version as [SdkPinnedBelowProtocolVersion].
         * ← Swift `PlatformWalletError.protocolVersionNotActive`.
         */
        class ProtocolVersionNotActive(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPrivateContactRequestPending` (native code 71). A private
         * contact request to that identity is pending: in flight (another
         * private send or reply reserved it), paid for and not yet read back
         * from the store, or a private payment the shielded store's journal
         * keeps unresolved holds the pair. Nothing new was paid. Pending, not
         * failed: do not submit it again. A `Dashpay.syncPrivateContactRequests`
         * that reads the entry back frees it, as does the payment proven never
         * to execute; an endpoint's refusal of the payment does not.
         * `Dashpay.privateRepliesPending` reads whether the pair is still held.
         * An unfinished private store read is [PrivateContactStoreNotRead].
         * ← Swift `PlatformWalletError.privateContactRequestPending`.
         */
        class PrivateContactRequestPending(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPrivateContactPaymentsNotRestored` (native code 72). The
         * wallet, not one contact, is held: its private payments are not
         * restored from the shielded store's journal, so no contact request,
         * public or private, is sent or accepted, nothing signed or
         * broadcast. The wallet was published with no shielded store
         * configured (configure it when the manager is activated, before
         * loading or creating wallets, and again after a failure), it bound a
         * shielded account in an earlier process, its last restoration failed
         * or waits for a busy store, or the identity was loaded marking a
         * private payment that may be unresolved.
         * `PlatformWalletManager.configureShielded` or binding the wallet's
         * shielded account restores them; a private sync does not.
         * `Dashpay.privateContactReadiness` reads whether they are and
         * whether the last restoration failed, and
         * `Dashpay.privatePaymentsRestoreFailure` why.
         * ← Swift `PlatformWalletError.privateContactPaymentsNotRestored`.
         */
        class PrivateContactPaymentsNotRestored(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPrivateContactRecoveryUnsupported` (native code 73). The
         * wallet's storage cannot keep a private payment's recovery state
         * across a restart (it does not declare the private contact request
         * scan state together with atomic changesets), so a private send or
         * reply is refused before anything is sealed or paid. A
         * configuration error of the store, not something a retry fixes.
         * ← Swift `PlatformWalletError.privateContactRecoveryUnsupported`.
         */
        class PrivateContactRecoveryUnsupported(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPrivateContactStoreNotRead` (native code 74). DashPay's
         * private contact request store could not be read to its end for the
         * identity before a contact request or acceptance, public or private,
         * was decided: a node behind the store already seen, or keys that
         * kept changing, stop the read. Nothing was reserved, sent or paid;
         * calling again continues the read. Not a pending request.
         * ← Swift `PlatformWalletError.privateContactStoreNotRead`.
         */
        class PrivateContactStoreNotRead(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorSdkPinnedBelowProtocolVersion` (native code 75). The SDK is
         * pinned below the protocol version the request needs, so it did not
         * send it, whatever the network runs. Also the refusal of a new
         * identity's keys (`IdentityRegistration.newIdentityKeys`,
         * `newIdentityFundingMinimumCredits`, the asset-lock registration's funding
         * check) when the network admits keys the SDK's pinned protocol
         * version cannot build. A network upgrade does not lift it; only
         * raising or removing the SDK's protocol version pin does: a
         * developer's setting.
         * ← Swift `PlatformWalletError.sdkPinnedBelowProtocolVersion`.
         */
        class SdkPinnedBelowProtocolVersion(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPublicContactRequestUnconfirmed` (native code 76). A public
         * contact request to that identity was broadcast and may have been
         * delivered, and no proof settled its outcome yet, so the wallet
         * holds the pair and signed nothing new to it, public or private.
         * The send or accept that broadcast it threw
         * [TransactionBroadcastUnconfirmed] (20). Not retryable as it is: a
         * DashPay sync settles it (the request found: recorded as sent; its
         * nonce proved used: the pair freed), and
         * `Dashpay.publicContactRequestsUnconfirmed` reads whether it still
         * stands. Also thrown by a public send or accept made while another
         * public request to that identity is being sent: one is sent at a
         * time, and nothing is signed for the second. Not a private request
         * pending ([PrivateContactRequestPending]).
         * ← Swift `PlatformWalletError.publicContactRequestUnconfirmed`.
         */
        class PublicContactRequestUnconfirmed(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedPlanChanged` (native code 77). A shielded spend run
         * against a plan (`platform_wallet_manager_shielded_plan_spend`, then
         * a `_with_plan` spend) selected different notes or a different fee
         * than the plan, as the wallet's notes changed since, or is priced at
         * another protocol version than the plan. Nothing is built or
         * broadcast and no note stays reserved: plan again and confirm the
         * new fee.
         * ← Swift `PlatformWalletError.shieldedPlanChanged`.
         */
        class ShieldedPlanChanged(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedSpendTooManyNotes` (native code 78). The wallet's
         * notes cover a shielded spend, or its plan, only with more notes
         * than one shielded transition spends
         * (`max_shielded_actions_per_transition`). Nothing was reserved, built or
         * broadcast: a smaller amount fits, or the notes can be merged first.
         * ← Swift `PlatformWalletError.shieldedSpendTooManyNotes`.
         */
        class ShieldedSpendTooManyNotes(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedWithdrawalAmountOutOfRange` (native code 79). A
         * shielded withdrawal, or its plan, reserves an amount for Core below
         * the protocol minimum for its Core fee rate or above the maximum.
         * Nothing was reserved, built or broadcast: another amount fits.
         * ← Swift `PlatformWalletError.shieldedWithdrawalAmountOutOfRange`.
         */
        class ShieldedWithdrawalAmountOutOfRange(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorWithdrawalAmountOutOfRange` (native code 92). A withdrawal of
         * a requested amount from Platform addresses asks for less than the
         * protocol minimum at its Core fee rate, or for more than the
         * account's addresses can withdraw in one transition. Raised while
         * the withdrawal is planned, before anything is signed or broadcast:
         * another amount fits, and the amount preflight reports the range.
         * ← Swift `PlatformWalletError.withdrawalAmountOutOfRange`.
         */
        class WithdrawalAmountOutOfRange(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorAddressFeeAboveLimit` (native code 116). A spend from
         * Platform addresses given a fee limit would keep [feeCredits] for its
         * fee, more than the [maxFeeCredits] the user approved: the inputs Rust
         * chose, or the network's protocol version, changed since the fee was
         * shown. Nothing was signed or sent. Show [feeCredits] and, once the
         * user accepts it, send again with it as the limit. The message is the
         * stable JSON `{"feeCredits":<u64>,"maxFeeCredits":<u64>}`; one that
         * does not decode maps to [Generic] with code 116.
         * ← Swift `PlatformWalletError.addressFeeAboveLimit`.
         */
        class AddressFeeAboveLimit(
            val feeCredits: ULong,
            val maxFeeCredits: ULong,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "The Platform fee would be up to $feeCredits credits, above the limit of $maxFeeCredits credits.",
            cause,
        )

        /**
         * `ErrorNetworkProtocolVersionUnsupported` (native code 81). The
         * network runs a protocol version this SDK has no tables for, so a
         * shielded transfer, unshield, withdrawal or identity top-up from the
         * pool, or its plan, cannot be priced. Nothing is built or broadcast
         * and no note stays reserved. A retry does not help: ask the user to
         * update the app.
         * ← Swift `PlatformWalletError.networkProtocolVersionUnsupported`.
         */
        class NetworkProtocolVersionUnsupported(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorIdentityLookupFailed` (native code 80). Platform could not be
         * asked for an identity the operation names (the lookup failed, which
         * is not Platform's answer that it does not exist, code 7). On a
         * resume the funding lock may already have been broadcast. Use
         * [delivery], [heldAssetLock] and [isRetryable] to decide how to
         * proceed.
         * ← Swift `PlatformWalletError.identityLookupFailed`.
         */
        class IdentityLookupFailed(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorBalanceHistoryInconsistentHeights` (native code 83). The
         * Platform address balance history kept getting one page of
         * Platform's address balance changes proved below a height it had
         * already read, within Rust's per-page retry bound, so it returned
         * no history rather than a partial one. Every attempt got a
         * successfully fetched, proof-verified reply below that height;
         * errors from the SDK itself (its own stale-node rejection,
         * transport or proof failures) keep their own mapping. Nothing
         * changed: load the history again.
         * ← Swift `PlatformWalletError.balanceHistoryInconsistentHeights`.
         */
        class BalanceHistoryInconsistentHeights(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedTipPending` (native code 85). A shielded tip was
         * refused before anything was built or sent: another tip from this
         * wallet is being sent, or an earlier shielded payment to the same
         * recipient may still execute. This call sent nothing. Not
         * retryable: the earlier payment may be the same tip and may pay
         * the recipient. A shielded sync resolves it as executed or as
         * unable to execute, and the refusal ends either way, so send again
         * only once that payment is known to have failed. Distinct from
         * [ShieldedSpendUnconfirmed] (18), which says this payment itself
         * may have left the wallet.
         * ← Swift `PlatformWalletError.shieldedTipPending`.
         */
        class ShieldedTipPending(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedTransferUnresolved` (native code 133). A shielded
         * transfer, or a payment into the pool for the recipient of one, was
         * refused before anything was selected, built or sent: an earlier
         * shielded transfer from this wallet is not settled. It is being
         * sent, or it may have been sent and its outcome is not known, or a
         * saved shielded spend of the wallet does not read. This call sent
         * nothing. The hold is the wallet's own, read from the records it
         * saved before sending, so a host keeps no record of its own. It
         * ends when a shielded sync sees the earlier transfer executed or
         * proves that it can never execute. Distinct from
         * [ShieldedSpendUnconfirmed] (18), which the earlier transfer
         * returned.
         * ← Swift `PlatformWalletError.shieldedTransferUnresolved`.
         */
        class ShieldedTransferUnresolved(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedTipRecipientMismatch` (native code 86). A shielded
         * tip was started from a saved contact, and the contact's username
         * now belongs to another identity. Nothing was sent. Not retryable:
         * the user picks the recipient again, and a tip to the name's new
         * owner is started from the name, not from the contact.
         * The same for a contact request from a scanned contact code whose
         * username now belongs to another identity
         * ([org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequestFromCode]).
         * ← Swift `PlatformWalletError.shieldedTipRecipientMismatch`.
         */
        class ShieldedTipRecipientMismatch(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedTipNameNotFound` (native code 95). A shielded tip was
         * reviewed or sent for a username that has no DPNS name. Nothing was
         * sent. Not retryable.
         * ← Swift `PlatformWalletError.shieldedTipNameNotFound`.
         */
        class ShieldedTipNameNotFound(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedTipNoShieldedAddress` (native code 96). The identity
         * a tip's username resolves to has no DashPay profile, or its profile
         * publishes no valid shielded address, as the profile read proved.
         * Nothing was sent. Not retryable. Never the error of a read that
         * failed.
         * ← Swift `PlatformWalletError.shieldedTipNoShieldedAddress`.
         */
        class ShieldedTipNoShieldedAddress(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedTipRecipientChanged` (native code 97). A tip was
         * sent against a reviewed recipient, and the username now resolves to
         * another one: another identity, another shielded address, or both.
         * Nothing was sent. Not retryable: the user reviews and confirms the
         * payment again. When the tip started from a saved contact, a name
         * that moved to another identity is [ShieldedTipRecipientMismatch]
         * instead.
         * ← Swift `PlatformWalletError.shieldedTipRecipientChanged`.
         */
        class ShieldedTipRecipientChanged(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedBalanceBusy` (native code 87). A local shielded
         * balance read did not finish within its wait budget (the wallet's
         * state or its shielded store was held, by a scan for instance).
         * Nothing failed and nothing changed: keep the last state shown and
         * read again later. The only error of `shieldedIdentityBalance` that means retry.
         * ← Swift `PlatformWalletError.shieldedBalanceBusy`.
         */
        class ShieldedBalanceBusy(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedIdentityCreateInputsConsumed` (native code 91). An
         * identity create from the shielded pool did not create its identity
         * and can never execute, as proven reads show: every nullifier it
         * publishes is spent and the identity is absent. The wallet keeps the notes reserved until a
         * scan sees them spent. Not retryable: the notes are gone. The reads do not say what spent them:
         * Platform's paid failure path for this transition (which credits the
         * denomination minus a penalty to its fallback address) is one
         * possible cause; for a create of two or more notes, the same notes
         * spent by another transition (another device with this wallet's keys)
         * is another. A single-note create also carries a padding nullifier no
         * other transition spends, so such a spend leaves it unconfirmed (17).
         * ← Swift `PlatformWalletError.shieldedIdentityCreateInputsConsumed`.
         */
        class ShieldedIdentityCreateInputsConsumed(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorIdentityFundingBelowMinimum` (native code 100). An
         * asset-lock-funded identity registration would lock [fundingDuffs],
         * less than [minimumDuffs], Rust's estimate of what the identity
         * create registering its keys takes from the lock at the network's
         * protocol version. From `IdentityRegistration.registerWithWalletFunding`,
         * refused before any asset lock was built or funded; Rust classes it
         * not sent and not retryable as it is: register again with at least
         * [minimumDuffs], which
         * `IdentityRegistration.newIdentityFundingMinimumCredits` gives ahead of
         * time. From `IdentityRegistration.resumeWithExistingAssetLock`, for a
         * lock the call would relay with no finality proof: the call withheld
         * that relay, Rust names the lock as held ([heldAssetLock]), and an
         * earlier send of it may still confirm. Both figures come
         * from the native message, the stable JSON
         * `{"fundingDuffs":<u64>,"minimumDuffs":<u64>}`; a message that does
         * not decode maps to [Generic] with code 100.
         * ← Swift `PlatformWalletError.identityFundingBelowMinimum`.
         */
        class IdentityFundingBelowMinimum(
            val fundingDuffs: ULong,
            val minimumDuffs: ULong,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "The funding of $fundingDuffs duffs is below the $minimumDuffs duffs the new " +
                "identity's keys need.",
            cause,
        )

        /**
         * `ErrorPendingOperationInProgress` (native code 101). An earlier
         * operation of the wallet was sent and its outcome is not known yet,
         * and this request is the same operation or spends from what the
         * earlier one holds. Nothing was signed or sent for this request;
         * Rust classes it not sent and not retryable until the earlier one
         * settles, which a host learns from
         * `PlatformWalletManager.lastResolvedPendingOperation` or by reading
         * `PlatformWalletManager.pendingOperations` again.
         *
         * [operationId] is the earlier operation's id as 32 lowercase hex
         * digits, the text `PendingOperation.idHex` gives. It comes from the
         * native message, the stable JSON `{"operationId":"<hex>"}`; a
         * message that does not decode maps to [Generic] with code 101.
         * ← Swift `PlatformWalletError.pendingOperationInProgress`.
         */
        class PendingOperationInProgress(
            val operationId: String,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "An earlier operation ($operationId) is still in progress and its outcome is not " +
                "known yet. Nothing was sent for this request. Check the earlier operation's " +
                "outcome before asking again.",
            cause,
        )

        /**
         * `ErrorEarlierOperationExecuted` (native code 102). The wallet found
         * that an earlier request for this same operation executed, so it
         * sent nothing new. [operationId] is that earlier operation's id, as
         * [PendingOperationInProgress.operationId]; a message that does not
         * decode maps to [Generic] with code 102.
         * ← Swift `PlatformWalletError.earlierOperationExecuted`.
         */
        class EarlierOperationExecuted(
            val operationId: String,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "An earlier request for this operation ($operationId) was found to have executed. " +
                "Nothing new was sent; check the result before asking again.",
            cause,
        )

        /**
         * `ErrorPendingOperationStore` (native code 103). The store of
         * pending operations could not be read or written. A new request
         * refused with it was not sent, and can be asked again once the store
         * works. Listing or giving up on an operation sent earlier can fail
         * with it too: that says nothing of whether the earlier operation
         * executed.
         * ← Swift `PlatformWalletError.pendingOperationStore`.
         */
        class PendingOperationStore(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPendingOperationNotAbandoned` (native code 104). A pending
         * operation was not given up on: the wallet holds no such open
         * operation, it is not one that can be given up on, or the possible
         * execution was not acknowledged. Nothing was changed.
         * ← Swift `PlatformWalletError.pendingOperationNotAbandoned`.
         */
        class PendingOperationNotAbandoned(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorNewIdentityClassicalDashPayKeys` (native code 105). A new
         * identity's registration carried the classical DashPay pair
         * (secp256k1 ENCRYPTION or DECRYPTION keys bound to DashPay's
         * `contactRequest`, at [keyIds]) on a network with the key exchange
         * contract (protocol version [networkVersion], 16 on), where a new
         * identity registers the two keys for key exchanges instead. Refused
         * by every identity create and by an invitation claim. Whether
         * anything was paid is Rust's class, not this type: a fresh create is
         * refused before anything is funded ([PaymentDelivery.NOT_SENT]),
         * while the resume of an already funded asset lock keeps the lock
         * ([PaymentDelivery.LOCK_HELD], with [heldAssetLock]). Not retryable
         * as it is: register without the pair, as
         * `NewIdentityKeySet.takesClassicalDashPayKeys` and
         * `IdentityRegistration.newIdentityTakesClassicalDashPayKeys` say.
         * Both values come from the native message, the stable JSON
         * `{"keyIds":[<u32>,...],"networkVersion":<u32>}`; a message that
         * does not decode maps to [Generic] with code 105.
         */
        class NewIdentityClassicalDashPayKeys(
            val keyIds: List<Long>,
            val networkVersion: Long,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "A new identity no longer registers the classical DashPay keys $keyIds on a " +
                "network with key exchanges (protocol version $networkVersion).",
            cause,
        )

        /**
         * `ErrorKeyExchangeNoShieldedFunds` (native code 120). The shielded
         * account that would pay for a key exchange has no spendable notes, as
         * of a note scan completed in this process. Refused before anything was
         * signed or sent. Not retryable as it is: wait for pending spends to
         * settle, or shield funds into the account.
         * ← Swift `PlatformWalletError.keyExchangeNoShieldedFunds`.
         */
        class KeyExchangeNoShieldedFunds(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeShieldedBalanceNotKnown` (native code 121). The
         * account that would pay for a key exchange shows no notes, and no
         * shielded scan has completed since launch, so Rust cannot say it is
         * empty. Refused before anything was signed or sent. Run the shielded
         * sync, then call again.
         * ← Swift `PlatformWalletError.keyExchangeShieldedBalanceNotKnown`.
         */
        class KeyExchangeShieldedBalanceNotKnown(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeSigningKeyMissing` (native code 122). The identity
         * that would write a key exchange holds no key that signs one. Refused
         * before anything was signed or sent. Add the keys with an identity
         * update first (`IdentityRegistration.keyExchangeKeys`).
         * ← Swift `PlatformWalletError.keyExchangeSigningKeyMissing`.
         */
        class KeyExchangeSigningKeyMissing(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeRecipientUnavailable` (native code 123). The
         * recipient of a key exchange is proved to hold no key one can be
         * written to, or proved not to exist. Refused before anything was signed
         * or sent. Not retryable: nobody can write to it until it adds a key.
         * ← Swift `PlatformWalletError.keyExchangeRecipientUnavailable`.
         */
        class KeyExchangeRecipientUnavailable(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangePending` (native code 124). An earlier key exchange
         * between the two identities is paid for and unconfirmed. Nothing was
         * signed or sent by this call. Show the pair as pending: the shielded
         * sync settles the payment, and a key exchange read then finds the
         * exchange if it was appended.
         * ← Swift `PlatformWalletError.keyExchangePending`.
         */
        class KeyExchangePending(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeAlreadyEstablished` (native code 125). The wallet
         * already keeps a key exchange with the counterparty that still takes
         * new documents. Refused before anything was signed or sent.
         * ← Swift `PlatformWalletError.keyExchangeAlreadyEstablished`.
         */
        class KeyExchangeAlreadyEstablished(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeReadNotSettled` (native code 126). A key exchange was
         * not written because what Rust read to decide it was not settled: the
         * buckets are not read to their end, a proof was too old, or the
         * recipient's keys could not be settled. Never a verdict on either
         * identity. Refused before anything was paid or sent. [isRetryable] says
         * whether to call again.
         * ← Swift `PlatformWalletError.keyExchangeReadNotSettled`.
         */
        class KeyExchangeReadNotSettled(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeSigningTurnedOff` (native code 127). The network
         * turned ECDSA P-384 off, and no reader accepts a key exchange appended
         * after that. Refused before anything was signed or sent. Not
         * retryable.
         * ← Swift `PlatformWalletError.keyExchangeSigningTurnedOff`.
         */
        class KeyExchangeSigningTurnedOff(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorKeyExchangeRequestsUsedUp` (native code 128). The identity has
         * sent this contact as many contact requests through a key exchange as
         * can be numbered, so no further one can be sent. Refused before
         * anything was signed, paid or sent. Not retryable. The requests sent
         * before stay as they are, and the contact with them.
         * ← Swift `PlatformWalletError.keyExchangeRequestsUsedUp`.
         */
        class KeyExchangeRequestsUsedUp(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorContactInfoNotFullyReadable` (native code 129). Saving a
         * contact's nickname, note or hidden flag left the contact's details
         * on Platform as they were: they hold data this wallet cannot read in
         * full (a newer format, or data it does not understand), and saving
         * over them would lose it. Nothing was sent and the local copy was not
         * changed; it is not retryable as it is. The message names the contact
         * and the reason.
         * ← Swift `PlatformWalletError.contactInfoNotFullyReadable`.
         */
        class ContactInfoNotFullyReadable(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorShieldedBalanceHeld` (native code 130). The account's free
         * shielded notes do not cover the payment, and others are held by a
         * payment that is not settled yet. The held amount is not gone
         * (`ShieldedLocalAccountBalance.reservedCredits`). Nothing was sent;
         * it is not retryable as it is: a shielded sync settles the earlier
         * payment. Never offer to pay that one again.
         * ← Swift `PlatformWalletError.shieldedBalanceHeld`.
         */
        class ShieldedBalanceHeld(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorPublicContactRequestAlreadyDelivered` (native code 131). A
         * private contact request was asked for while a public one to the
         * same identity had no proved outcome, and the wallet's read proved
         * the public one on Platform. It is recorded as sent, and nothing was
         * signed or paid: the two identities are linked on chain already,
         * which a private request cannot undo. Not retryable as it is. Say
         * that the public request was delivered and let the user choose
         * whether to send a private one too, with `ContactRequestIntent.AGAIN`.
         * ← Swift `PlatformWalletError.publicContactRequestAlreadyDelivered`.
         */
        class PublicContactRequestAlreadyDelivered(message: String, cause: Throwable? = null) :
            PlatformWallet(message, cause)

        /**
         * `ErrorIdentityUpdateKeysAlreadyHeld` (native code 106). An identity
         * update would add keys that conflict with keys the identity
         * [identityId] (base58) already holds: by key id, or as the same key
         * (its type and data, or its hash) under another id. [keyIds] are the
         * ids of the update's proposed keys that conflict, not necessarily
         * ids the identity holds. Refused before
         * anything was signed; Rust classes it not sent and not retryable as
         * it is: plan the addition again from the identity as the network
         * holds it now (for the key exchange keys, ask Rust for them again).
         * Both values come from the native message, the stable JSON
         * `{"identityId":"<base58>","keyIds":[<u32>,...]}`; a message that
         * does not decode maps to [Generic] with code 106.
         */
        class IdentityUpdateKeysAlreadyHeld(
            val identityId: String,
            val keyIds: List<Long>,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "The proposed keys $keyIds conflict with keys the identity $identityId already holds; " +
                "nothing was sent.",
            cause,
        )

        /**
         * `ErrorPendingBatchStoreUnavailable` (native code 110).
         * The wallet has no durable batch store. Submission stops before signing.
         * On resolution the original submission may still execute.
         * Every wallet of a manager has the store once
         * `PlatformWalletManager.configureShielded` has run on that manager in
         * this process, with no `bindShielded`.
         */
        class PendingBatchStoreUnavailable(message: String, cause: Throwable?) : PlatformWallet(message, cause)

        /**
         * `ErrorPendingBatchNotFound` (native code 111).
         * No pending record matches the intent. The batch may already have executed.
         */
        class PendingBatchNotFound(message: String, cause: Throwable?) : PlatformWallet(message, cause)

        /**
         * `ErrorPendingBatchLookup` (native code 112).
         * The wallet could not read the pending records for this identity.
         */
        class PendingBatchLookup(message: String, cause: Throwable?) : PlatformWallet(message, cause)

        /**
         * `ErrorPendingBatchResolution` (native code 113).
         * Reconciliation failed. The signed batch may still execute. Do not sign again.
         */
        class PendingBatchResolution(message: String, cause: Throwable?) : PlatformWallet(message, cause)

        /**
         * `ErrorAssetLockRegistrationSlotMismatch` (native code 114). An
         * identity registration resumed from the tracked asset lock at
         * [outPoint] (`"<txid>:<vout>"`, the txid in display order) named the
         * identity slot [requestedIdentityIndex], but the lock was built for
         * the registration of slot [recordedIdentityIndex], its registration
         * index. A lock pays the registration of the slot it was built for.
         * From `IdentityRegistration.resumeWithExistingAssetLock`, refused by
         * Rust before the lock was relayed or anything was signed: not sent,
         * not retryable as it is, and the lock stays tracked. Resume it with
         * [recordedIdentityIndex] and the keys the wallet derives there. An
         * invitation lock reclaimed with `reclaimInvitationAsNewIdentity`
         * registers at any slot and never reports it. All three values come
         * from the native message, the stable JSON
         * `{"outPoint":"<txid>:<vout>","recordedIdentityIndex":<u32>,"requestedIdentityIndex":<u32>}`;
         * a message that does not decode maps to [Generic] with code 114.
         * ← Swift `PlatformWalletError.assetLockRegistrationSlotMismatch`.
         */
        class AssetLockRegistrationSlotMismatch(
            val outPoint: String,
            val recordedIdentityIndex: Long,
            val requestedIdentityIndex: Long,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "Asset lock $outPoint funds the registration of identity slot " +
                "$recordedIdentityIndex, not $requestedIdentityIndex; nothing was sent.",
            cause,
        )

        /**
         * `ErrorIdentityKeysNotDerivedAtSlot` (native code 115). The keys at
         * [keyIds] of an identity registration resumed from the tracked asset
         * lock at [outPoint] (`"<txid>:<vout>"`, the txid in display order)
         * are not the keys this wallet derives from its seed at
         * [identityIndex], the lock's slot, for their key ids and types (derived
         * at another slot or key id, of a type the wallet does not derive, or
         * not from this wallet's seed). From
         * `IdentityRegistration.resumeWithExistingAssetLock`: Rust reads the
         * seed through the core signer's resolver and refuses before the lock
         * was relayed or anything was signed, so a funded lock never
         * registers the keys of another slot. Not retryable as it is; Rust
         * names the lock as held ([PaymentDelivery.LOCK_HELD], with
         * [heldAssetLock]) while a resume can still take it on: derive the
         * keys at [identityIndex] again and resume the lock with them, never
         * fund a new one. All three values come from the native message, the
         * stable JSON `{"outPoint":"<txid>:<vout>","identityIndex":<u32>,"keyIds":[<u32>,...]}`;
         * a message that does not decode maps to [Generic] with code 115.
         * ← Swift `PlatformWalletError.identityKeysNotDerivedAtSlot`.
         */
        class IdentityKeysNotDerivedAtSlot(
            val outPoint: String,
            val identityIndex: Long,
            val keyIds: List<Long>,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "The keys $keyIds are not the keys this wallet derives at identity slot " +
                "$identityIndex, the slot asset lock $outPoint registers.",
            cause,
        )

        /**
         * `ErrorUnfinishedAssetLocks` (native code 132). A new identity
         * registration or top-up was refused because earlier asset locks of
         * the wallet, [outPoints] (every one, in the order of the list), were
         * funded for the same purpose and are unfinished: paying with a new
         * lock beside one that may still execute can pay twice. Nothing was
         * built, signed or sent; not retryable as it is. From
         * `IdentityRegistration.registerWithWalletFunding`,
         * `IdentityCredits.topUpFromCore` and
         * `IdentityCredits.topUpExternalIdentityFromCore`; a resume never
         * reports it.
         *
         * Read what takes each lock further from
         * [unfinishedAssetLocks][org.dashfoundation.dashsdk.wallet.unfinishedAssetLocks]:
         * resume one, or warn the user that both may be paid, acknowledge
         * every one of them
         * ([acknowledgeUnfinishedAssetLock][org.dashfoundation.dashsdk.wallet.acknowledgeUnfinishedAssetLock],
         * which also says when not to pay) and call again. That call is a new
         * payment, refused again for a lock that became unfinished meanwhile.
         *
         * A registration is [PaymentDelivery.NOT_SENT] and its slot is free
         * again: provision one before the new attempt. A top-up is
         * [PaymentDelivery.LOCK_HELD] with the lock to resume in
         * [heldAssetLock], or NOT_SENT when none is known to be resumable. So
         * recognise the refusal by this type, not by its class.
         *
         * The outpoints come from the native message, the stable JSON
         * `{"outPoints":["<txid>:<vout>",...]}`; a message that does not decode
         * maps to [Generic] with code 132.
         * ← Swift `PlatformWalletError.unfinishedAssetLocks`.
         */
        class UnfinishedAssetLocks(
            val outPoints: List<AssetLockBuiltOutPoint>,
            cause: Throwable? = null,
        ) : PlatformWallet(
            "An earlier payment of the same kind is unfinished: asset lock " +
                outPoints.joinToString(", ") { it.outPointHex } +
                ". A new payment could pay twice. Nothing was sent.",
            cause,
        )

        /**
         * Any other `PlatformWalletFFIResultCode` without a dedicated type.
         * Carries the platform-wallet [nativeCode] (already de-offset) and
         * the Rust-supplied message.
         */
        class Generic(
            val nativeCode: Int,
            message: String,
            cause: Throwable? = null,
        ) : PlatformWallet(message, cause)
    }

    companion object {
        /**
         * Offset the JNI bridge adds to a `PlatformWalletFFIResultCode`
         * before throwing it as a `DashSDKException`, keeping it clear of the
         * rs-sdk-ffi `DashSDKErrorCode` range (1–11, 99). Must stay in lockstep
         * with `support::PWFFI_CODE_OFFSET` in `rs-unified-sdk-jni`.
         */
        const val PLATFORM_WALLET_CODE_OFFSET = 1000

        /**
         * `PlatformWalletFFIResultCode::NotFound` (98) — the code the FFI's
         * blanket `Option → result` conversion emits for every "requested
         * <thing> not found" miss (e.g. an identity id that is not managed
         * by the wallet). Mapped to the typed [PlatformWallet.NotFound].
         */
        const val PLATFORM_WALLET_NOT_FOUND_CODE = 98

        /**
         * Map a native error code + message into the public hierarchy.
         *
         * When the heap cannot hold the new error, the failure falls back to
         * the error Rust prepared for its payment class
         * ([preparedFallback]), mapped at load: a possibly sent payment keeps
         * its no-retry class and an unclassified failure stays unclassified.
         * A LOCK_HELD failure falls back to the handback failure, MAYBE_SENT
         * without its [heldAssetLock] (Rust's `fallback_for`): no second
         * payment is offered, and the lock is found again by its recovery.
         * A class Rust gives no prepared fallback has no payment to protect,
         * so the [OutOfMemoryError] propagates.
         */
        fun fromNative(e: DashSDKException): DashSdkError = classedOrPrepared(e) { mapNative(it) }

        /**
         * [fromNative] over [build]; tests replace it to raise the OOM.
         * Inline, so nothing is allocated before the `try`.
         */
        internal inline fun classedOrPrepared(
            e: DashSDKException,
            build: (DashSDKException) -> DashSdkError,
        ): DashSdkError =
            try {
                build(e)
            } catch (oom: OutOfMemoryError) {
                preparedFallback(e) ?: throw oom
            }

        /**
         * Rust's prepared fallback for each payment class, indexed by the
         * native class discriminant (`support::prepared_fallbacks` in
         * `rs-unified-sdk-jni`), each mapped once by [prepareFallbacks].
         */
        @Volatile
        private var preparedFallbacks: Array<DashSdkError?> = arrayOfNulls(0)

        /**
         * Rust's prepared handback failure (`support::HANDBACK_PREPARED`),
         * mapped once by [prepareFallbacks]: the error for a paid output
         * Kotlin cannot read when the heap cannot hold a fresh one. `null`
         * until the native library is loaded.
         */
        @Volatile
        internal var preparedHandbackFailure: DashSdkError? = null
            private set

        /**
         * Map Rust's prepared exceptions once, while the native library loads
         * and before any paid call can dispatch, so falling back to them
         * later allocates nothing and loads no class. [fallbacks] is Rust's
         * table, indexed by the native class discriminant (`null` where Rust
         * falls back to a plain exception); an exception that appears more
         * than once maps to one error.
         */
        internal fun prepareFallbacks(handback: DashSDKException, fallbacks: Array<DashSDKException?>) {
            val handbackError = mapNative(handback)
            val mapped = arrayOfNulls<DashSdkError>(fallbacks.size)
            for (index in fallbacks.indices) {
                val native = fallbacks[index] ?: continue
                mapped[index] = if (native === handback) {
                    handbackError
                } else {
                    (0 until index).firstNotNullOfOrNull { earlier ->
                        mapped[earlier].takeIf { fallbacks[earlier] === native }
                    } ?: mapNative(native)
                }
            }
            preparedFallbacks = mapped
            preparedHandbackFailure = handbackError
        }

        /** How many classes Rust's fallback table holds a slot for. */
        internal val preparedFallbackSlots: Int get() = preparedFallbacks.size

        /**
         * The prepared error Rust falls back to for the class of [e], `null`
         * when it has none, and for a class with no slot in the table.
         * Allocates nothing.
         */
        internal fun preparedFallback(e: DashSDKException): DashSdkError? {
            val table = preparedFallbacks
            val slot = e.nativeDelivery
            return if (slot >= 0 && slot < table.size) table[slot] else null
        }

        /**
         * Whether [error] is one of the prepared errors, which are shared by
         * every failure that falls back to them and so are never changed.
         */
        internal fun isPrepared(error: DashSdkError): Boolean =
            error === preparedHandbackFailure || preparedFallbacks.any { it === error }

        private fun mapNative(e: DashSDKException): DashSdkError {
            val message = e.message ?: "Unknown SDK error"
            if (e.code >= PLATFORM_WALLET_CODE_OFFSET) {
                return fromPlatformWalletNative(e.code - PLATFORM_WALLET_CODE_OFFSET, message, e)
            }
            return when (e.code) {
                1 -> InvalidParameter(message, e)
                2 -> InvalidState(message, e)
                3 -> NetworkError(message, e)
                4 -> SerializationError(message, e)
                5 -> ProtocolError(message, e)
                6 -> CryptoError(message, e)
                7 -> NotFound(message, e)
                8 -> Timeout(message, e)
                9 -> NotImplemented(message, e)
                10 -> DriveInternalError(message, e)
                11 -> StateTransitionResultUnconfirmed(message, e)
                else -> InternalError(message, e)
            }
        }

        /**
         * Map a de-offset `PlatformWalletFFIResultCode` value into the
         * [PlatformWallet] subtree — mirror of Swift's
         * `PlatformWalletError(result:)` construction. Retry-semantics-bearing
         * codes get dedicated types; the rest fall through to
         * [PlatformWallet.Generic]. The `KeystoreSigner` "missing key"
         * completion arrives TYPED as code 31
         * (`ErrorSigningKeyUnavailable`, dashpay/platform#4060 finding 7);
         * the legacy message-marker sniff on the catch-all codes is a
         * deprecated fallback for the #4191 merge-order transition (never
         * applied to the dedicated retry-semantics types, so those are
         * never overridden; mixed old-native/new-Kotlin artifacts are
         * unsupported — see [PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER]).
         *
         * The enum's doc comment in `packages/rs-platform-wallet-ffi/src/error.rs`
         * has the rules for adding a code.
         */
        private fun fromPlatformWalletNative(
            code: Int,
            message: String,
            cause: Throwable?,
        ): DashSdkError = when (code) {
            // PlatformWalletFFIResultCode variants (platform-wallet-ffi/src/error.rs)
            1 -> PlatformWallet.InvalidHandle(message, cause) // ErrorInvalidHandle
            6 -> // ErrorWalletOperation
                // @Deprecated fallback: the marker sniff survives for the
                // #4191 merge-order transition (and any conversion path
                // that lost the machine prefix); the typed code 31 below is
                // the real discriminator (#4060 finding 7). NOT for mixed
                // old-native/new-Kotlin builds — those are unsupported (the
                // completion JNI arity changed). Remove with
                // MESSAGE_MARKER's matcher role next minor release.
                if (isSigningKeyUnavailable(message)) {
                    PlatformWallet.SigningKeyUnavailable(message, cause)
                } else {
                    PlatformWallet.WalletOperation(message, cause)
                }
            // Top-level NotFound, outside the PlatformWallet family: its
            // isRetryable is always false and does not read the native
            // retry. Correct while Rust never marks these lookups
            // retryable; move them into PlatformWallet if it starts to.
            7, // ErrorIdentityNotFound
            8, // ErrorContactNotFound
            -> NotFound(message, cause)
            // 98 (PlatformWalletFFIResultCode::NotFound, the blanket Option →
            // result miss) stays inside the wallet-error family as the typed
            // PlatformWallet.NotFound — exact Swift parity
            // (PlatformWalletError.notFound) — rather than collapsing into the
            // top-level NotFound that rs-sdk-ffi codes 7/8 map to. Dashpay's
            // managed-identity local reads are unaffected: they intercept the
            // RAW code via translateManagedIdentityNotFoundToZero (#4051)
            // before this mapping ever runs. BREAKING for Kotlin hosts that
            // caught DashSdkError.NotFound from platform-wallet operations.
            //
            // 98 is also what the wallet-was-REMOVED case returns on BOTH
            // deferred-send paths:
            //  * deferred (BIP70/BIP270) TOKEN path — a signed-payment broadcast
            //    whose wallet is no longer registered in the manager, or a
            //    signed-payment finalize whose wallet was removed while it was
            //    being signed;
            //  * finalized-transaction HANDLE path — a tx-builder finalize
            //    whose wallet was removed or re-created during signing (no handle
            //    is published), or a finalized-handle broadcast whose generation is gone.
            // Every one reconciles the build's UTXO reservation before returning.
            // Nothing was broadcast, and unlike ReservationWalletMismatch (36)
            // no other live generation holds the payment either — so it is not
            // retryable. See dashpay/platform#4185.
            //
            // The new identity keys export returns it too, as not sent, for a
            // wallet removed or re-created while its keys were derived or stored.
            PLATFORM_WALLET_NOT_FOUND_CODE ->
                PlatformWallet.NotFound(message, cause)
            16 -> PlatformWallet.ShieldedBroadcastFailed(message, cause) // ErrorShieldedBroadcastFailed
            18 -> PlatformWallet.ShieldedSpendUnconfirmed(message, cause) // ErrorShieldedSpendUnconfirmed
            19 -> PlatformWallet.ShieldedNoRecordedAnchor(message, cause) // ErrorShieldedNoRecordedAnchor
            88 -> PlatformWallet.ShieldedMerkleWitnessUnavailable(message, cause) // ErrorShieldedMerkleWitnessUnavailable
            20 -> PlatformWallet.TransactionBroadcastUnconfirmed(message, cause) // ErrorTransactionBroadcastUnconfirmed
            42 -> PlatformWallet.MasternodeWithdrawalUnconfirmed(message, cause) // ErrorMasternodeWithdrawalUnconfirmed
            22 -> PlatformWallet.CoreInsufficientFunds(message, cause) // ErrorCoreInsufficientFunds
            23 -> PlatformWallet.AssetLockNotTracked(message, cause) // ErrorAssetLockNotTracked
            24 -> PlatformWallet.AssetLockAlreadyConsumed(message, cause) // ErrorAssetLockAlreadyConsumed
            25 -> PlatformWallet.AssetLockFundingMismatch(message, cause) // ErrorAssetLockFundingMismatch
            26 -> PlatformWallet.TransactionBroadcastRejected(message, cause) // ErrorTransactionBroadcastRejected
            27 -> PlatformWallet.ShutdownIncomplete(message, cause) // ErrorShutdownIncomplete
            29 -> PlatformWallet.AssetLockInsufficientFunds(message, cause) // ErrorAssetLockInsufficientFunds
            60 -> PlatformWallet.AssetLockTooManyInputs(message, cause) // ErrorAssetLockTooManyInputs
            61 -> PlatformWallet.AssetLockRecipientMismatch(message, cause) // ErrorAssetLockRecipientMismatch
            89 -> PlatformWallet.AssetLockRecipientUnknown(message, cause) // ErrorAssetLockRecipientUnknown
            90 -> PlatformWallet.AssetLockConsumptionUnknown(message, cause) // ErrorAssetLockConsumptionUnknown
            92 -> PlatformWallet.WithdrawalAmountOutOfRange(message, cause) // ErrorWithdrawalAmountOutOfRange
            93 -> PlatformWallet.AssetLockAbandonedBeforeSend(message, cause) // ErrorAssetLockAbandonedBeforeSend
            94 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.AssetLockFeeAboveCeiling(
                        feeDuffs = detail.requiredULong("feeDuffs"),
                        maxFeeDuffs = detail.requiredULong("maxFeeDuffs"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            63 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.InvitationKeysAlreadyRegistered(
                        identityId = detail.optionalString("identityId"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            64 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.InvitationClaimedByThisWallet(
                        identityId = requireNotNull(detail.optionalString("identityId")),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            65 -> PlatformWallet.InvitationNotReady(message, cause) // ErrorInvitationNotReady
            66 -> PlatformWallet.AssetLockNotChainLocked(message, cause) // ErrorAssetLockNotChainLocked
            34 -> PlatformWallet.StaleReservationToken(message, cause) // ErrorStaleReservationToken
            35 -> PlatformWallet.ReservationTokenConsumed(message, cause) // ErrorReservationTokenConsumed
            36 -> PlatformWallet.ReservationWalletMismatch(message, cause) // ErrorReservationWalletMismatch
            37 -> PlatformWallet.DocumentNotForSale(message, cause)
            38 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.DocumentPriceChanged(
                        documentId = detail.requiredString("documentId"),
                        expectedCredits = detail.requiredULong("expected"),
                        actualCredits = detail.requiredULong("actual"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            39 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.InsufficientIdentityCredits(
                        identityId = detail.requiredString("identityId"),
                        requiredCredits = detail.requiredULong("required"),
                        availableCredits = detail.requiredULong("available"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            40 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.ContestedNameNotTradable(
                        label = detail.requiredString("label"),
                        endsAtMs = detail.requiredLong("endsAtMs"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            41 -> PlatformWallet.PlatformShieldCapacityExceeded(message, cause)
            // ErrorAssetLockInputConflict — RESERVED, no native emitter yet;
            // the arm stays so the code would not fall through to Generic if
            // a finalized-ancestry proof ever starts raising it.
            47 -> PlatformWallet.AssetLockInputConflict(message, cause)
            // ErrorAssetLockInputContested — the double-spend verdict the
            // native side actually emits.
            48 -> PlatformWallet.AssetLockInputContested(message, cause)
            // ErrorSigningKeyUnavailable — the STRUCTURED signer
            // discriminator (dashpay/platform#4060 finding 7): the typed
            // completion code rides the whole Rust round-trip, no message
            // sniffing involved.
            31 -> PlatformWallet.SigningKeyUnavailable(message, cause)
            // Persister failures, operation x retry classification. These are
            // exactly the "retry-semantics-bearing" codes this mapping exists
            // for: only the two transients are retryable, and a constraint is
            // kept apart from a fatal so hosts can route "your data is wrong"
            // differently from "the storage engine is unhappy".
            49 -> PlatformWallet.PersisterLoadTransient(message, cause)
            50 -> PlatformWallet.PersisterLoadFatal(message, cause)
            51 -> PlatformWallet.PersisterStoreTransient(message, cause)
            52 -> PlatformWallet.PersisterStoreFatal(message, cause)
            53 -> PlatformWallet.PersisterStoreConstraint(message, cause)
            54 -> PlatformWallet.PersisterRestore(message, cause)
            55 -> PlatformWallet.ShieldedIdentityDebitPending(message, cause)
            56 -> PlatformWallet.ShieldedRecoveryCorrupted(message, cause)
            57 -> PlatformWallet.ShieldedRecoveryKeysRequired(message, cause)
            58 -> PlatformWallet.IdentityBalanceUnavailable(message, cause) // ErrorIdentityBalanceUnavailable
            59 -> PlatformWallet.SpvProcessRestartRequired(message, cause) // ErrorSpvProcessRestartRequired
            // ErrorPrivateContactRequestNeedsPrivateReply: the explicitly
            // public accept or send refused a contact that went private.
            68 -> PlatformWallet.PrivateContactRequestNeedsPrivateReply(message, cause)
            69 -> PlatformWallet.ShieldedBuildRequired(message, cause) // ErrorShieldedBuildRequired
            70 -> PlatformWallet.ProtocolVersionNotActive(message, cause) // ErrorProtocolVersionNotActive
            71 -> PlatformWallet.PrivateContactRequestPending(message, cause) // ErrorPrivateContactRequestPending
            72 -> PlatformWallet.PrivateContactPaymentsNotRestored(message, cause) // ErrorPrivateContactPaymentsNotRestored
            73 -> PlatformWallet.PrivateContactRecoveryUnsupported(message, cause) // ErrorPrivateContactRecoveryUnsupported
            74 -> PlatformWallet.PrivateContactStoreNotRead(message, cause) // ErrorPrivateContactStoreNotRead
            75 -> PlatformWallet.SdkPinnedBelowProtocolVersion(message, cause) // ErrorSdkPinnedBelowProtocolVersion
            76 -> PlatformWallet.PublicContactRequestUnconfirmed(message, cause) // ErrorPublicContactRequestUnconfirmed
            77 -> PlatformWallet.ShieldedPlanChanged(message, cause) // ErrorShieldedPlanChanged
            78 -> PlatformWallet.ShieldedSpendTooManyNotes(message, cause) // ErrorShieldedSpendTooManyNotes
            79 -> PlatformWallet.ShieldedWithdrawalAmountOutOfRange(message, cause) // ErrorShieldedWithdrawalAmountOutOfRange
            80 -> PlatformWallet.IdentityLookupFailed(message, cause) // ErrorIdentityLookupFailed
            81 -> PlatformWallet.NetworkProtocolVersionUnsupported(message, cause) // ErrorNetworkProtocolVersionUnsupported
            83 -> PlatformWallet.BalanceHistoryInconsistentHeights(message, cause) // ErrorBalanceHistoryInconsistentHeights
            85 -> PlatformWallet.ShieldedTipPending(message, cause) // ErrorShieldedTipPending
            86 -> PlatformWallet.ShieldedTipRecipientMismatch(message, cause) // ErrorShieldedTipRecipientMismatch
            87 -> PlatformWallet.ShieldedBalanceBusy(message, cause) // ErrorShieldedBalanceBusy
            91 -> PlatformWallet.ShieldedIdentityCreateInputsConsumed(message, cause) // ErrorShieldedIdentityCreateInputsConsumed
            95 -> PlatformWallet.ShieldedTipNameNotFound(message, cause) // ErrorShieldedTipNameNotFound
            96 -> PlatformWallet.ShieldedTipNoShieldedAddress(message, cause) // ErrorShieldedTipNoShieldedAddress
            97 -> PlatformWallet.ShieldedTipRecipientChanged(message, cause) // ErrorShieldedTipRecipientChanged
            // ErrorIdentityFundingBelowMinimum.
            100 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.IdentityFundingBelowMinimum(
                        fundingDuffs = detail.requiredULong("fundingDuffs"),
                        minimumDuffs = detail.requiredULong("minimumDuffs"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            // ErrorPendingOperationInProgress.
            101 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.PendingOperationInProgress(
                        operationId = detail.requiredOperationId(),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            // ErrorEarlierOperationExecuted.
            102 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.EarlierOperationExecuted(
                        operationId = detail.requiredOperationId(),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            103 -> PlatformWallet.PendingOperationStore(message, cause) // ErrorPendingOperationStore
            104 -> PlatformWallet.PendingOperationNotAbandoned(message, cause) // ErrorPendingOperationNotAbandoned
            // ErrorNewIdentityClassicalDashPayKeys.
            105 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.NewIdentityClassicalDashPayKeys(
                        keyIds = detail.requiredU32List("keyIds"),
                        networkVersion = detail.requiredU32("networkVersion"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            // ErrorIdentityUpdateKeysAlreadyHeld.
            106 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.IdentityUpdateKeysAlreadyHeld(
                        identityId = detail.requiredString("identityId"),
                        keyIds = detail.requiredU32List("keyIds"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            // ErrorInvitationVoucherTooSmall.
            109 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.InvitationVoucherTooSmall(
                        amountDuffs = detail.requiredULong("amountDuffs"),
                        requiredDuffs = detail.requiredULong("requiredDuffs"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            110 -> PlatformWallet.PendingBatchStoreUnavailable(message, cause)
            111 -> PlatformWallet.PendingBatchNotFound(message, cause)
            112 -> PlatformWallet.PendingBatchLookup(message, cause)
            113 -> PlatformWallet.PendingBatchResolution(message, cause)
            // ErrorAssetLockRegistrationSlotMismatch.
            114 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.AssetLockRegistrationSlotMismatch(
                        outPoint = detail.requiredString("outPoint"),
                        recordedIdentityIndex = detail.requiredU32("recordedIdentityIndex"),
                        requestedIdentityIndex = detail.requiredU32("requestedIdentityIndex"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            // ErrorIdentityKeysNotDerivedAtSlot.
            115 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.IdentityKeysNotDerivedAtSlot(
                        outPoint = detail.requiredString("outPoint"),
                        identityIndex = detail.requiredU32("identityIndex"),
                        keyIds = detail.requiredU32List("keyIds"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            // ErrorAddressFeeAboveLimit.
            116 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.AddressFeeAboveLimit(
                        feeCredits = detail.requiredULong("feeCredits"),
                        maxFeeCredits = detail.requiredULong("maxFeeCredits"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            120 -> PlatformWallet.KeyExchangeNoShieldedFunds(message, cause)
            121 -> PlatformWallet.KeyExchangeShieldedBalanceNotKnown(message, cause)
            122 -> PlatformWallet.KeyExchangeSigningKeyMissing(message, cause)
            123 -> PlatformWallet.KeyExchangeRecipientUnavailable(message, cause)
            124 -> PlatformWallet.KeyExchangePending(message, cause)
            125 -> PlatformWallet.KeyExchangeAlreadyEstablished(message, cause)
            126 -> PlatformWallet.KeyExchangeReadNotSettled(message, cause)
            127 -> PlatformWallet.KeyExchangeSigningTurnedOff(message, cause)
            128 -> PlatformWallet.KeyExchangeRequestsUsedUp(message, cause)
            129 -> PlatformWallet.ContactInfoNotFullyReadable(message, cause)
            130 -> PlatformWallet.ShieldedBalanceHeld(message, cause)
            131 -> PlatformWallet.PublicContactRequestAlreadyDelivered(message, cause)
            // ErrorUnfinishedAssetLocks.
            132 -> parseErrorDetail(message)?.let { detail ->
                runCatching {
                    PlatformWallet.UnfinishedAssetLocks(
                        outPoints = detail.requiredOutPoints("outPoints"),
                        cause = cause,
                    )
                }.getOrNull()
            } ?: PlatformWallet.Generic(code, message, cause)
            133 -> PlatformWallet.ShieldedTransferUnresolved(message, cause) // ErrorShieldedTransferUnresolved
            else ->
                // @Deprecated fallback — see the code-6 arm; code 31 is the
                // real discriminator.
                if (isSigningKeyUnavailable(message)) {
                    PlatformWallet.SigningKeyUnavailable(message, cause)
                } else {
                    PlatformWallet.Generic(code, message, cause)
                }
        }

        private fun busyUserMessage(retryable: Boolean): String =
            if (retryable) PERSISTER_BUSY_RETRY_USER_MESSAGE else PERSISTER_BUSY_USER_MESSAGE

        private fun isSigningKeyUnavailable(message: String): Boolean =
            message.contains(PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER)

        // kotlinx.serialization keeps each number's source text, so a `u64`
        // above Long.MAX_VALUE still decodes exactly. Android's org.json
        // turned such a token into a Double, whose text ("9.2E18") no longer
        // parsed as ULong, and the typed error degraded to Generic.
        private fun parseErrorDetail(message: String): JsonObject? =
            runCatching { Json.parseToJsonElement(message).jsonObject }.getOrNull()

        private fun JsonObject.requiredString(name: String): String {
            val value = getValue(name).jsonPrimitive
            require(value.isString) { "$name is not a string" }
            return value.content
        }

        /** A pending operation's id: `operationId` as exactly 32 lowercase hex digits. */
        private fun JsonObject.requiredOperationId(): String {
            val value = requiredString("operationId")
            require(value.length == 32 && value.all { it in '0'..'9' || it in 'a'..'f' }) {
                "operationId is not 32 lowercase hex digits"
            }
            return value
        }

        private fun JsonObject.requiredULong(name: String): ULong =
            getValue(name).jsonPrimitive.content.toULong()

        private fun JsonObject.requiredLong(name: String): Long =
            getValue(name).jsonPrimitive.content.toLong()

        /** A `u32`: a JSON number from 0 to 4,294,967,295. */
        private fun JsonObject.requiredU32(name: String): Long =
            u32Of(getValue(name).jsonPrimitive, name)

        /** A JSON array of `u32` values. */
        private fun JsonObject.requiredU32List(name: String): List<Long> =
            getValue(name).jsonArray.map { u32Of(it.jsonPrimitive, name) }

        /** A JSON array of `<txid>:<vout>` texts, the txid in display order. */
        private fun JsonObject.requiredOutPoints(name: String): List<AssetLockBuiltOutPoint> =
            getValue(name).jsonArray.map {
                val text = it.jsonPrimitive
                require(text.isString) { "$name holds a value that is not a string" }
                requireNotNull(AssetLockBuiltOutPoint.fromOutPointHex(text.content)) {
                    "$name holds a text that is not an outpoint"
                }
            }

        private fun u32Of(value: JsonPrimitive, name: String): Long {
            require(!value.isString) { "$name is a string, not a number" }
            return value.content.toUInt().toLong()
        }

        /** A string, or `null` when the key is JSON `null` or absent. */
        private fun JsonObject.optionalString(name: String): String? {
            val value = get(name)
            if (value == null || value is JsonNull) return null
            require(value is JsonPrimitive && value.isString) { "$name is not a string" }
            return value.content
        }
    }
}

/**
 * Run [block], converting any [DashSDKException] escaping the native layer
 * into the public [DashSdkError] hierarchy. Every public SDK entry point
 * that calls an `external fun` goes through this.
 */
inline fun <T> mapNativeErrors(block: () -> T): T =
    try {
        block()
    } catch (e: DashSDKException) {
        throw DashSdkError.fromNative(e)
    }
