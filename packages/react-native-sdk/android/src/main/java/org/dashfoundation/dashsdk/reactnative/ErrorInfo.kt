package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.NativeResultCode
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.KeySecurityPolicyUnavailableException
import org.dashfoundation.dashsdk.security.KeystoreDeviceLockedException

/**
 * The `userInfo` of a rejection: `DashSdkErrorInfo` of `src/types.ts`. Every
 * field is read from the error the Kotlin SDK threw; nothing is decided here.
 */
internal data class ErrorInfo(
    val domain: String,
    val code: Int?,
    val delivery: String?,
    val retryable: Boolean,
    val message: String,
) {
    /** The fields as the map the promise rejects with. */
    fun toMap(): Map<String, Any?> = mapOf(
        "domain" to domain,
        "code" to code,
        "delivery" to delivery,
        "retryable" to retryable,
        "message" to message,
    )

    companion object {
        /** The code every promise of the module rejects with (`NATIVE_ERROR_CODE` in `src/errors.ts`). */
        const val NATIVE_ERROR_CODE = "DASH_SDK_ERROR"

        /**
         * The fields of [error]:
         *
         * - a [DashSdkError] with a Rust result behind it: `wallet` or `sdk`
         *   and the Rust code ([DashSdkError.nativeResultCode]), its
         *   [DashSdkError.delivery] and [DashSdkError.isRetryable], and its
         *   [DashSdkError.userMessage], the SDK's text for people;
         * - a [DashSDKException] that escaped the SDK's mapping: the same,
         *   after the SDK's own [DashSdkError.fromNative];
         * - [KeystoreDeviceLockedException] or
         *   [KeySecurityPolicyUnavailableException]: `keystore`. The Kotlin
         *   SDK states no retry flag for them, so `retryable` is false;
         * - anything else, a [DashSdkError] Kotlin raised without a Rust
         *   result, an SDK precondition (`IllegalArgumentException`) or a
         *   [BridgeException] of this module included: `bridge`.
         *
         * Only the message of an exception crosses, never its fields: a
         * `WalletCreateRollbackException` can carry the mnemonic in a field,
         * and its message does not.
         */
        fun of(error: Throwable): ErrorInfo = when (error) {
            is DashSdkError -> ofSdkError(error)
            is DashSDKException -> ofSdkError(DashSdkError.fromNative(error))
            is KeystoreDeviceLockedException,
            is KeySecurityPolicyUnavailableException,
            -> ErrorInfo("keystore", null, null, false, messageOf(error))
            else -> ErrorInfo("bridge", null, null, false, messageOf(error))
        }

        private fun ofSdkError(error: DashSdkError): ErrorInfo {
            val result = error.nativeResultCode
            return ErrorInfo(
                domain = when (result?.family) {
                    NativeResultCode.Family.PLATFORM_WALLET -> "wallet"
                    NativeResultCode.Family.SDK -> "sdk"
                    null -> "bridge"
                },
                code = result?.value,
                delivery = when (error.delivery) {
                    PaymentDelivery.NOT_SENT -> "notSent"
                    PaymentDelivery.MAYBE_SENT -> "maybeSent"
                    PaymentDelivery.LOCK_HELD -> "lockHeld"
                    null -> null
                },
                retryable = error.isRetryable,
                message = error.userMessage.ifEmpty { messageOf(error) },
            )
        }

        private fun messageOf(error: Throwable): String =
            error.message?.takeIf { it.isNotEmpty() } ?: error.javaClass.name
    }
}
