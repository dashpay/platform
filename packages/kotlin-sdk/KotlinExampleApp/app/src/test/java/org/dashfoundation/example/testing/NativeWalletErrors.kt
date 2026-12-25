package org.dashfoundation.example.testing

import org.dashfoundation.dashsdk.errors.ConsensusErrorKind
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.errors.PlatformConsensusError
import org.dashfoundation.dashsdk.ffi.DashSDKException

/**
 * A platform-wallet error as the native layer reports it: Rust's [code] with
 * its payment class. The app reads "may have gone through", retry and a held
 * lock from that class, never from the error's type, so a fixture built
 * without it reads as unclassified.
 */
internal fun nativeWalletError(
    code: Int,
    message: String,
    delivery: PaymentDelivery?,
    retryable: Boolean = false,
    consensusError: PlatformConsensusError? = null,
    platformRefusal: Boolean = false,
): DashSdkError = DashSdkError.fromNative(
    DashSDKException(
        code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code,
        message = message,
        consensusError = consensusError,
        paymentDelivery = delivery,
        retryable = retryable,
        platformRefusal = platformRefusal,
    ),
)

/**
 * A refusal that carries Platform's consensus [code], under the class Rust gave it, and Rust's
 * Platform refusal marker when [platformRefusal] (Rust sets it only beside MAYBE_SENT).
 */
internal fun consensusRefusal(
    message: String,
    code: Int,
    delivery: PaymentDelivery?,
    platformRefusal: Boolean = false,
): DashSdkError =
    nativeWalletError(
        99,
        message,
        delivery,
        consensusError = PlatformConsensusError(code, ConsensusErrorKind.BASIC),
        platformRefusal = platformRefusal,
    )

/** `ErrorShieldedSpendUnconfirmed` (18): a shielded spend that may have left. */
internal fun spendUnconfirmed(message: String): DashSdkError =
    nativeWalletError(18, message, PaymentDelivery.MAYBE_SENT)

/** `ErrorTransactionBroadcastUnconfirmed` (20): a transition that may have left. */
internal fun broadcastUnconfirmed(message: String): DashSdkError =
    nativeWalletError(20, message, PaymentDelivery.MAYBE_SENT)
