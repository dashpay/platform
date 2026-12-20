package org.dashfoundation.dashsdk.reactnative

import java.security.GeneralSecurityException
import org.dashfoundation.dashsdk.errors.ConsensusErrorKind
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.NativeResultCode
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.KeySecurityPolicyUnavailableException
import org.dashfoundation.dashsdk.security.KeystoreDeviceLockedException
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
) {
    /** The fields as the map the promise rejects with. */
    fun toMap(): Map<String, Any?> = mapOf(
        "domain" to domain,
        "code" to code,
        "consensusCode" to consensusCode,
        "consensusKind" to consensusKind,
        "delivery" to delivery,
        "heldAssetLock" to heldAssetLock,
        "retryable" to retryable,
        "message" to message,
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
         *   [DashSdkError.isRetryable], and its
         *   [DashSdkError.userMessage], the SDK's text for people;
         * - a [DashSDKException] that escaped the SDK's mapping: the same,
         *   after the SDK's own [DashSdkError.fromNative];
         * - a failure of the platform's secret store: any
         *   `GeneralSecurityException` (the Keystore's own, and the SDK's
         *   [KeystoreDeviceLockedException]) and
         *   [KeySecurityPolicyUnavailableException]: `keystore`, not
         *   retryable;
         * - a [WalletCreateRollbackException] (`createWallet` failed and so
         *   did its rollback): the fields of the failure it wraps, with its
         *   own message, which says what was left behind;
         * - anything else, an SDK precondition (`IllegalArgumentException`,
         *   `IllegalStateException`) or a [BridgeException] of this module:
         *   `bridge`, not retryable.
         *
         * Only the message of an exception crosses, never its fields: a
         * [WalletCreateRollbackException] can carry the mnemonic in a field,
         * and its message does not.
         */
        fun of(error: Throwable): ErrorInfo = when (error) {
            is DashSdkError -> ofSdkError(error)
            is DashSDKException -> ofSdkError(DashSdkError.fromNative(error))
            is GeneralSecurityException,
            is KeySecurityPolicyUnavailableException,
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
            )
        }

        /** `HeldAssetLock`: the txid in wire order, the output index and the stored outpoint text. */
        private fun heldAssetLock(outPoint: AssetLockBuiltOutPoint): Map<String, Any?> = mapOf(
            "txid" to Marshal.hex(outPoint.txid),
            "vout" to Integer.toUnsignedLong(outPoint.vout).toDouble(),
            "outPointHex" to outPoint.outPointHex,
        )

        private fun plain(domain: String, error: Throwable) =
            ErrorInfo(domain, null, null, null, null, false, messageOf(error))

        private fun messageOf(error: Throwable): String =
            error.message?.takeIf { it.isNotEmpty() } ?: error.javaClass.name
    }
}
