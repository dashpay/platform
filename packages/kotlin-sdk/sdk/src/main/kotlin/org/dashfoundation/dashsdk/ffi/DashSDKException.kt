package org.dashfoundation.dashsdk.ffi

import org.dashfoundation.dashsdk.batch.BatchJson
import org.dashfoundation.dashsdk.batch.RefusalStateAroundBlock
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.errors.PlatformConsensusError
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint

/**
 * Exception thrown by the native layer (`rs-unified-sdk-jni`) when an FFI call
 * returns an error. Constructed from Rust via JNI: the `(Int, String)`,
 * `(Int, String, Int, Int, String?, String?, String?)` and
 * `(Int, String, Int, Int, Int, Boolean, ByteArray?, Boolean, String?)`
 * constructor signatures must stay in sync with
 * `rs-unified-sdk-jni/src/support.rs::throw_sdk_exception`,
 * `throw_sdk_consensus_exception` and `throw_pwffi_result`.
 *
 * [code] values mirror `DashSDKErrorCode` in `rs-sdk-ffi/src/error.rs`:
 * 0=Success, 1=InvalidParameter, 2=InvalidState, 3=NetworkError,
 * 4=SerializationError, 5=ProtocolError, 6=CryptoError, 7=NotFound,
 * 8=Timeout, 9=NotImplemented, 10=DriveInternalError,
 * 11=StateTransitionResultUnconfirmed, 99=InternalError.
 *
 * [consensusError] is the consensus rejection behind the failure when the
 * native result or `DashSDKError` carried one, `null` otherwise.
 * [paymentDelivery] is whether a failed payment may have left the wallet, as
 * a platform-wallet result classified it; `null` for an rs-sdk-ffi error.
 * [heldAssetLock] is the tracked asset lock the payment holds when
 * [paymentDelivery] is [PaymentDelivery.LOCK_HELD], `null` otherwise.
 * [retryable] is whether the native wallet allows running the failed
 * operation again; `false` for an rs-sdk-ffi error.
 * [platformRefusal] is whether hosts show the failure as Platform's refusal,
 * as the platform-wallet result marked it (`platform_refusal`); `false` for
 * an rs-sdk-ffi error and for every failure Rust did not mark.
 * [refusalReceipt] is the verified receipt of the refusal an rs-sdk-ffi error
 * reports (`DashSDKError.refusal_receipt`), `null` when it carries none: see
 * [DashSdkError.refusalReceipt]. [refusalStateAroundBlock] is the state around
 * that receipt's block (`DashSDKError.refusal_state_around_block`), `null`
 * when it carries none: see [DashSdkError.refusalStateAroundBlock].
 *
 * Internal: the public API maps this into the
 * [org.dashfoundation.dashsdk.errors.DashSdkError] hierarchy.
 */
class DashSDKException(
    val code: Int,
    message: String,
    val consensusError: PlatformConsensusError?,
    val paymentDelivery: PaymentDelivery? = null,
    val heldAssetLock: AssetLockBuiltOutPoint? = null,
    val retryable: Boolean = false,
    val platformRefusal: Boolean = false,
    val refusalReceipt: VerifiedTransactionReceipt? = null,
    val refusalStateAroundBlock: RefusalStateAroundBlock? = null,
) : Exception(message) {
    constructor(code: Int, message: String) : this(code, message, null)

    /**
     * The raw `PlatformWalletFFIPaymentDelivery` discriminant JNI passed, `0`
     * (`None`) when it passed none: the index of Rust's fallback for this
     * class (`NativeLoader.preparedFallbacks`).
     */
    internal var nativeDelivery: Int = 0
        private set

    /**
     * JNI entry for an rs-sdk-ffi error that is a consensus rejection, or that
     * carries the verified receipt of a refusal ([consensusCode] `0` when it
     * carries only the receipt, as an unconfirmed refusal does).
     * [consensusKind] is the discriminant of the native kind:
     * `PlatformWalletFFIConsensusErrorKind` for a platform-wallet result,
     * `DashSDKConsensusErrorKind` for an rs-sdk-ffi error. The two share their
     * values. [refusalReceipt] is the receipt's JSON as rs-sdk-ffi wrote it
     * (`{"block_height", "code", "gas_used"}`) and [refusalStateAroundBlock]
     * the JSON of the state around its block (`{"before", "after"}`); one that
     * does not decode is dropped, never the error. JNI calls it through the
     * descriptor
     * `(ILjava/lang/String;IILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V`
     * (`support::CONSENSUS_EXCEPTION_SIGNATURE`).
     */
    constructor(
        code: Int,
        message: String,
        consensusCode: Int,
        consensusKind: Int,
        consensusDetail: String? = null,
        refusalReceipt: String? = null,
        refusalStateAroundBlock: String? = null,
    ) : this(
        code,
        message,
        PlatformConsensusError.fromNative(consensusCode, consensusKind, consensusDetail),
        refusalReceipt = BatchJson.receiptOrNull(refusalReceipt),
        refusalStateAroundBlock = BatchJson.refusalStateAroundBlockOrNull(refusalStateAroundBlock),
    )

    /**
     * JNI entry for a platform-wallet result: its consensus rejection
     * ([consensusCode] `0` when it carries none), [paymentDelivery], the
     * `PlatformWalletFFIPaymentDelivery` discriminant, [retryable], the
     * wallet's retry, [heldAssetLock], the held lock's 36-byte raw
     * outpoint (`txid_le[32] || vout_le[4]`) under `LockHeld`, `null`
     * otherwise, and [platformRefusal], the result's `platform_refusal`.
     * Nothing here is decided: the values are Rust's. JNI calls it through
     * the descriptor `(ILjava/lang/String;IIIZ[BZLjava/lang/String;)V`
     * (`support::build_classified_exception`).
     */
    constructor(
        code: Int,
        message: String,
        consensusCode: Int,
        consensusKind: Int,
        paymentDelivery: Int,
        retryable: Boolean = false,
        heldAssetLock: ByteArray? = null,
        platformRefusal: Boolean = false,
        consensusDetail: String? = null,
    ) : this(
        code,
        message,
        PlatformConsensusError.fromNative(consensusCode, consensusKind, consensusDetail),
        PaymentDelivery.fromNative(paymentDelivery),
        heldAssetLock?.takeIf { it.size == 36 }?.let(AssetLockBuiltOutPoint::fromRawBytes),
        retryable,
        platformRefusal,
    ) {
        nativeDelivery = paymentDelivery
    }

    companion object {
        /**
         * `DashSDKErrorCode::CryptoError` in `rs-sdk-ffi/src/error.rs`: a
         * cryptographic operation failed, for example a signature
         * `dash_sdk_sign_with_identity_private_key` could not make with a
         * private key that is the key's.
         */
        internal const val CODE_CRYPTO_ERROR = 6

        /**
         * `DashSDKErrorCode::NotFound` in `rs-sdk-ffi/src/error.rs`: what was
         * asked for does not exist, for example a stored private key that is
         * not the key's or not of the size its type takes
         * (`dash_sdk_sign_with_identity_private_key`), so no private key of
         * that key was given.
         */
        internal const val CODE_NOT_FOUND = 7

        /**
         * `PlatformWalletFFIResultCode::NotFound` (98) as the JNI bridge
         * throws it, shifted by `support::PWFFI_CODE_OFFSET` (1000, 1098 in all) into the
         * platform-wallet range. From the resolver-keyed identity key derive
         * and sign ([IdentityNative.deriveIdentityKeyOfTypeWithResolver],
         * [IdentityNative.signWithIdentityKeyAtPathWithResolver]) it is Rust's
         * verdict that the key the wallet derives is not the identity key, so
         * no private key of that key was given. Distinct from [CODE_NOT_FOUND],
         * the rs-sdk-ffi code.
         */
        internal const val CODE_PLATFORM_WALLET_NOT_FOUND =
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + DashSdkError.PLATFORM_WALLET_NOT_FOUND_CODE
    }
}
