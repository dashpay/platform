package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for raising one identity key's limits from a reviewed preview: mirrors
 * `rs-unified-sdk-jni/src/identity_key_limits.rs`, one export per `platform-wallet-ffi`
 * function (the calls Swift's `ManagedPlatformWallet` makes for `UpdateKeyLimitsView`).
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.identity.IdentityUpdates]
 * (`previewKeyLimitsUpdate`, `updateKeyLimitsAsReviewed`, `refreshIdentity`). Key ids,
 * credits and milliseconds cross as their unsigned bit patterns. Errors throw
 * [DashSDKException] with the platform-wallet code shifted by `PLATFORM_WALLET_CODE_OFFSET`;
 * a value the C types cannot carry throws code 1 before any C call. Every call blocks for
 * Rust's work; call it off the main thread.
 *
 * [updateKeyLimitsAsReviewed] takes the evidence of its wait as `CreditsNative`
 * does (`rs-unified-sdk-jni/src/wait_result.rs`): it takes `wantWaitResult`
 * and returns the text, or null when none was asked for or none was written.
 */
internal object IdentityKeyLimitsNative {

    /**
     * `platform_wallet_preview_identity_key_limits_update`: what raising key [keyId] of
     * [identityId] would do, signing nothing. [addBudget] counts only when [hasAddBudget],
     * [expiresAt] only when [hasExpiresAt]. Returns six slots, decoded by
     * [org.dashfoundation.dashsdk.identity.IdentityKeyLimitsUpdatePreview.fromSlots]:
     * `[signingKeyId, flags, currentTotalBudget, currentExpiresAt, newTotalBudget,
     * newExpiresAt]`.
     */
    external fun previewKeyLimitsUpdate(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        hasAddBudget: Boolean,
        addBudget: Long,
        hasExpiresAt: Boolean,
        expiresAt: Long,
        signerHandle: Long,
    ): LongArray

    /**
     * `platform_wallet_update_identity_key_limits_as_reviewed_with_signer_with_wait_result`: sign
     * exactly the limits [reviewed] (the slots [previewKeyLimitsUpdate] returned for key [keyId]
     * of [identityId]) shows, or nothing.
     */
    external fun updateKeyLimitsAsReviewed(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        reviewed: LongArray,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * `platform_wallet_refresh_identity`: fold a proved fetch of [identityId] into the wallet.
     * [mnemonicResolverHandle] lets Rust read the wallet's seed, when the identity holds a key
     * not checked yet, to store a key it derives with the coordinates of its slot; 0 for none.
     */
    external fun refreshIdentity(walletHandle: Long, identityId: ByteArray, mnemonicResolverHandle: Long)

    /**
     * `platform_wallet_latest_key_expiry`: the latest expiry a key limits update may give key
     * [keyId] of [identityId] now, as one value, or an empty array when the network does not
     * bound it.
     */
    external fun latestKeyExpiry(walletHandle: Long, identityId: ByteArray, keyId: Int): LongArray
}
