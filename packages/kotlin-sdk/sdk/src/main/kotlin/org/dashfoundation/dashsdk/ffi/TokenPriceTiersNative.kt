package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s
 * `platform_wallet_token_set_price_tiers_with_wait_result`, implemented in
 * `rs-unified-sdk-jni/src/token_price_tiers.rs`. The method descriptor there
 * is checked only at runtime: change both sides together and keep
 * `FfiSmokeTest.shouldBindTheTokenPriceTiersSymbolAndRejectInvalidInput` passing.
 *
 * Tier `i` is `minimumAmounts[i]` and `pricesPerToken[i]`, each the raw bits
 * of a `u64`. Positions and the group tuple cross as `Int` and are refused
 * by the JNI layer when they do not fit the FFI's width.
 */
internal object TokenPriceTiersNative {
    init { NativeLoader.ensureLoaded() }

    @Suppress("LongParameterList")
    external fun setPriceTiers(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        minimumAmounts: LongArray,
        pricesPerToken: LongArray,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}
