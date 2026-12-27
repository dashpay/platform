package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for signing and broadcasting a state transition an app built: mirrors
 * `rs-unified-sdk-jni/src/app_transition.rs`, one export per `platform-wallet-ffi` function.
 * Each call returns the BLOB documented there, decoded by
 * [org.dashfoundation.dashsdk.identity.AppTransitionCodec].
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.identity.AppTransitions]. Every call
 * blocks for the network; call it off the main thread.
 */
internal object AppTransitionNative {

    /** `platform_wallet_review_app_transition`. */
    external fun review(walletHandle: Long, transition: ByteArray, signerHandle: Long): ByteArray

    /** `platform_wallet_sign_app_transition`. [reviewedKeyId] is the `u32` bit pattern. */
    external fun sign(
        walletHandle: Long,
        transition: ByteArray,
        reviewedKeyId: Int,
        reviewedHash: ByteArray,
        signerHandle: Long,
    ): ByteArray

    /** `platform_wallet_submit_app_transition`. */
    external fun submit(
        walletHandle: Long,
        signedBytes: ByteArray,
        mayHaveBeenSent: Boolean,
    ): ByteArray
}
