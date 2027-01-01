package org.dashfoundation.dashsdk.reactnative

import java.security.GeneralSecurityException
import org.dashfoundation.dashsdk.batch.BatchError
import org.dashfoundation.dashsdk.batch.BatchException
import org.dashfoundation.dashsdk.batch.RefusalStateAroundBlock
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.errors.ConsensusErrorKind
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.DocumentActionNotPermitted
import org.dashfoundation.dashsdk.errors.NativeResultCode
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.KeySecurityPolicyUnavailableException
import org.dashfoundation.dashsdk.security.KeystoreDeviceLockedException
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyRefusedException
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.WalletCreateRollbackException

/**
 * The `userInfo` of a rejection: `DashSdkErrorInfo` of `src/types.ts`. Every
 * field is read from the error the Kotlin SDK threw; nothing is decided here.
 */
internal data class ErrorInfo(
    val domain: String,
    val code: Int?,
    val consensusCode: Int?,
    val consensusKind: String?,
    val delivery: String?,
    val retryable: Boolean,
    val message: String,
    /** `HeldAssetLock`: the outpoint a `lockHeld` delivery carries, `null` otherwise. */
    val heldAssetLock: Map<String, Any?>? = null,
    /**
     * `HeldAssetLock[]`: the locks a [DashSdkError.PlatformWallet.UnfinishedAssetLocks]
     * names, `null` for every other error.
     */
    val unfinishedAssetLocks: List<Map<String, Any?>>? = null,
    /** `BatchIntent`: the signed batch a batch error names, `null` otherwise. */
    val batchIntent: Map<String, Any?>? = null,
    /** A batch error's `mayStillExecute`, `null` for any other error. */
    val batchMayStillExecute: Boolean? = null,
    /**
     * Whether to show the rejection as Platform's refusal:
     * [DashSdkError.isPlatformRefusal], Rust's marker. `false` for every
     * error that is not a [DashSdkError].
     */
    val platformRefusal: Boolean = false,
    val documentActionNotPermitted: Map<String, Any?>? = null,
    /**
     * `RefusalReceipt`: the verified receipt of the refusal
     * ([DashSdkError.refusalReceipt]), `null` when the error carries none.
     */
    val refusalReceipt: Map<String, Any?>? = null,
    /**
     * `RefusalStateAroundBlock`: the verified state around the refusal's
     * block ([DashSdkError.refusalStateAroundBlock]), `null` when the error
     * carries none.
     */
    val refusalStateAroundBlock: Map<String, Any?>? = null,
) {
    /** The fields as the map the promise rejects with. */
    fun toMap(): Map<String, Any?> = mapOf(
        "domain" to domain,
        "code" to code,
        "consensusCode" to consensusCode,
        "consensusKind" to consensusKind,
        "documentActionNotPermitted" to documentActionNotPermitted,
        "delivery" to delivery,
        "heldAssetLock" to heldAssetLock,
        "unfinishedAssetLocks" to unfinishedAssetLocks,
        "retryable" to retryable,
        "platformRefusal" to platformRefusal,
        "refusalReceipt" to refusalReceipt,
        "refusalStateAroundBlock" to refusalStateAroundBlock,
        "message" to message,
        "batchIntent" to batchIntent,
        "batchMayStillExecute" to batchMayStillExecute,
    )

    companion object {
        /** The code every promise of the module rejects with (`NATIVE_ERROR_CODE` in `src/errors.ts`). */
        const val NATIVE_ERROR_CODE = "DASH_SDK_ERROR"

        /**
         * The fields of [error]:
         *
         * - a [DashSdkError]: `wallet` or `sdk` and the Rust code
         *   ([DashSdkError.nativeResultCode]); for one the Kotlin SDK raised
         *   itself, without a Rust result, `wallet` for a
         *   [DashSdkError.PlatformWallet] and `sdk` for any other, with no
         *   code. Its consensus rejection ([DashSdkError.consensusError]),
         *   [DashSdkError.delivery] with [DashSdkError.heldAssetLock],
         *   [DashSdkError.isRetryable], [DashSdkError.isPlatformRefusal], and
         *   its [DashSdkError.userMessage], the SDK's text for people;
         * - a [DashSDKException] that escaped the SDK's mapping: the same,
         *   after the SDK's own [DashSdkError.fromNative];
         * - a failure of the platform's secret store: any
         *   `GeneralSecurityException` (the Keystore's own, and the SDK's
         *   [KeystoreDeviceLockedException]) and
         *   [KeySecurityPolicyUnavailableException]: `keystore`, not
         *   retryable;
         * - a [MasternodeVotingKeyRefusedException] before signing a stored-key
         *   vote also maps to `keystore` with retry disabled.
         * - a [WalletCreateRollbackException] (`createWallet` failed and so
         *   did its rollback): the fields of the failure it wraps, with its
         *   own message, which says what was left behind;
         * - a [PayingCallException]: the fields of the failure it wraps, with
         *   the delivery that follows from whether the payment had started;
         * - a [BatchException] (a failed batch call): the fields of the SDK
         *   error it wraps, with the batch's own ([ofBatch]);
         * - anything else, an SDK precondition (`IllegalArgumentException`,
         *   `IllegalStateException`) or a [BridgeException] of this module:
         *   `bridge`, not retryable.
         *
         * Only the message of an exception crosses, never its fields: a
         * [WalletCreateRollbackException] can carry the mnemonic in a field,
         * and its message does not.
         */
        fun of(error: Throwable): ErrorInfo = when (error) {
            is PayingCallException -> of(error.failure).let {
                if (error.hasStartedPaying) {
                    it.copy(delivery = it.delivery ?: "maybeSent")
                } else {
                    it.copy(delivery = "notSent", platformRefusal = false)
                }
            }
            is BatchException -> ofBatch(error.error, error.underlying, error.mayStillExecute)
            is DashSdkError -> ofSdkError(error)
            is DashSDKException -> ofSdkError(DashSdkError.fromNative(error))
            is GeneralSecurityException,
            is KeySecurityPolicyUnavailableException,
            is MasternodeVotingKeyRefusedException,
            -> plain("keystore", error)
            is WalletCreateRollbackException -> {
                val failure = error.cause
                val wrapped = if (failure == null || failure is WalletCreateRollbackException) {
                    plain("bridge", error)
                } else {
                    of(failure)
                }
                wrapped.copy(message = messageOf(error))
            }
            else -> plain("bridge", error)
        }

        /**
         * A failed batch call ([BatchException]): the fields of the SDK error
         * it wraps ([BatchException.underlying]), the signed batch its
         * [BatchError] names and [BatchException.mayStillExecute], the SDK's
         * verdict: a batch refused in a block is `maybeSent` and can no longer
         * execute, so it is never read from `delivery`. A record whose ids are
         * not base58 text (Rust writes only base58) crosses as `null` rather
         * than failing the rejection: `batchMayStillExecute` always crosses. The receipt a [BatchError.Refused] or
         * [BatchError.MissingDetail] carries crosses as `refusalReceipt`, and
         * the state around its block as `refusalStateAroundBlock`; every other
         * batch error, and one of those without them, crosses none.
         */
        fun ofBatch(error: BatchError, underlying: DashSdkError, mayStillExecute: Boolean): ErrorInfo {
            val intent = try {
                error.intent?.let(BatchMarshal::intent)
            } catch (_: BridgeException) {
                null
            }
            val (receipt, stateAroundBlock) = when (error) {
                is BatchError.Refused -> error.refusal.receipt to error.refusal.stateAroundBlock
                is BatchError.MissingDetail -> error.receipt to error.stateAroundBlock
                else -> null to null
            }
            return ofSdkError(underlying).copy(
                batchIntent = intent,
                batchMayStillExecute = mayStillExecute,
                refusalReceipt = receipt?.let(::refusalReceipt),
                refusalStateAroundBlock = stateAroundBlock?.let(::refusalStateAroundBlock),
            )
        }

        private fun documentActionNotPermitted(refusal: DocumentActionNotPermitted): Map<String, Any?>? {
            fun id(text: String) = TokensBase58.decode(text)?.takeIf { it.size == ByteLength.IDENTITY_ID }
            val document = id(refusal.documentId) ?: return null
            val actor = id(refusal.actorId) ?: return null
            return mapOf(
                "documentId" to Marshal.hex(document),
                "documentTypeName" to refusal.documentTypeName,
                "action" to refusal.action,
                "actorId" to Marshal.hex(actor),
                "reason" to when (refusal.reason) {
                    DocumentActionNotPermitted.Reason.FIELDS_NOT_GRANTED -> "FieldsNotGranted"
                    DocumentActionNotPermitted.Reason.NOT_PERMITTED -> "NotPermitted"
                },
            )
        }

        private fun ofSdkError(error: DashSdkError): ErrorInfo {
            val result = error.nativeResultCode
            val consensus = error.consensusError
            return ErrorInfo(
                domain = when (result?.family) {
                    NativeResultCode.Family.PLATFORM_WALLET -> "wallet"
                    NativeResultCode.Family.SDK -> "sdk"
                    null -> if (error is DashSdkError.PlatformWallet) "wallet" else "sdk"
                },
                code = result?.value,
                consensusCode = consensus?.code,
                documentActionNotPermitted = consensus?.documentActionNotPermitted?.let(::documentActionNotPermitted),
                consensusKind = when (consensus?.kind) {
                    ConsensusErrorKind.BASIC -> "basic"
                    ConsensusErrorKind.SIGNATURE -> "signature"
                    ConsensusErrorKind.FEE -> "fee"
                    ConsensusErrorKind.STATE -> "state"
                    ConsensusErrorKind.UNKNOWN -> "unknown"
                    null -> null
                },
                delivery = when (error.delivery) {
                    PaymentDelivery.NOT_SENT -> "notSent"
                    PaymentDelivery.MAYBE_SENT -> "maybeSent"
                    PaymentDelivery.LOCK_HELD -> "lockHeld"
                    null -> null
                },
                retryable = error.isRetryable,
                message = error.userMessage.ifEmpty { messageOf(error) },
                heldAssetLock = error.heldAssetLock?.let(::heldAssetLock),
                unfinishedAssetLocks = (error as? DashSdkError.PlatformWallet.UnfinishedAssetLocks)
                    ?.outPoints?.map(::heldAssetLock),
                platformRefusal = error.isPlatformRefusal,
                refusalReceipt = error.refusalReceipt?.let(::refusalReceipt),
                refusalStateAroundBlock = error.refusalStateAroundBlock?.let(::refusalStateAroundBlock),
            )
        }

        /**
         * `RefusalStateAroundBlock`: each side as the state before a block
         * crosses. An identifier that does not convert drops the pair, never
         * the error.
         */
        private fun refusalStateAroundBlock(state: RefusalStateAroundBlock): Map<String, Any?>? =
            runCatching { BatchMarshal.refusalStateAroundBlock(state) }.getOrNull()

        /**
         * `RefusalReceipt`: the block height and the fee as decimal strings,
         * as every 64-bit number crosses, and the code as a number.
         */
        private fun refusalReceipt(receipt: VerifiedTransactionReceipt): Map<String, Any?> = mapOf(
            "blockHeight" to receipt.blockHeight.toString(),
            "code" to receipt.code.toDouble(),
            "gasUsed" to receipt.gasUsed.toString(),
        )

        /** `HeldAssetLock`: the txid in display order, the output index and the stored outpoint text. */
        private fun heldAssetLock(outPoint: AssetLockBuiltOutPoint): Map<String, Any?> = mapOf(
            "txid" to Marshal.displayHex(outPoint.txid),
            "vout" to Integer.toUnsignedLong(outPoint.vout).toDouble(),
            "outPointHex" to outPoint.outPointHex,
        )

        private fun plain(domain: String, error: Throwable) =
            ErrorInfo(domain, null, null, null, null, false, messageOf(error))

        private fun messageOf(error: Throwable): String =
            error.message?.takeIf { it.isNotEmpty() } ?: error.javaClass.name
    }
}
