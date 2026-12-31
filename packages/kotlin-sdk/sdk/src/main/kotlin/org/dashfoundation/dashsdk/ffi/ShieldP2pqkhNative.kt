package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s shield of Platform credits
 * from the wallet's own post-quantum (P2PQKH) addresses as well as its P2PKH
 * ones (`platform_wallet_manager_shielded_shield_preflight_with_p2pqkh`,
 * `platform_wallet_manager_shielded_shield_with_mnemonic_resolver` and its
 * `_within_fee_limit` form), implemented in
 * `rs-unified-sdk-jni/src/shield_p2pqkh.rs`; only in a shielded build. The
 * method descriptors there are checked only at runtime: change both sides
 * together and keep `SyncAndAddressSymbolsSmokeTest` passing.
 */
internal object ShieldP2pqkhNative {
    /**
     * `{"canShield","accountBalanceCredits","usableBalanceCredits",
     * "feeReserveCredits","maxShieldableCredits","reason"}`.
     */
    external fun preflight(managerHandle: Long, walletId: ByteArray, paymentAccount: Int): String

    /**
     * [maxFeeCredits] speaks only when [hasMaxFeeCredits] is set. With a fee limit the
     * export calls `platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result`
     * and returns the write's evidence text when [wantWaitResult] is set and the wallet wrote it,
     * null otherwise. Without one it calls
     * `platform_wallet_manager_shielded_shield_with_mnemonic_resolver`, whose evidence form waits
     * on the bridging rule, and refuses [wantWaitResult] (code 1) before anything is signed.
     */
    external fun shield(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        paymentAccount: Int,
        amount: Long,
        hasMaxFeeCredits: Boolean,
        maxFeeCredits: Long,
        signerHandle: Long,
        resolverHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}
