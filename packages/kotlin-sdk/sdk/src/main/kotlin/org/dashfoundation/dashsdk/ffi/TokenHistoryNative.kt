package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s token history reads
 * (`platform_wallet_token_history_by_date`, `_by_identity`,
 * `platform_wallet_token_emergency_action_history`,
 * `platform_wallet_token_config_update_history`) and the two index questions
 * (`platform_wallet_token_history_kind_is_indexed_by_date`, `_by_identity`),
 * implemented in `rs-unified-sdk-jni/src/token_history.rs`. The method
 * descriptors there are checked only at runtime: change both sides together
 * and keep `FfiSmokeTest.shouldBindTheTokenHistorySymbolsAndRejectInvalidInput`
 * passing.
 *
 * Each read returns the page JSON Rust wrote. `kind`, `role`, `action` and
 * `changeItemType` cross as `Int` and are refused by the JNI layer outside
 * `0..255`; `limit` is refused when negative.
 */
internal object TokenHistoryNative {
    init { NativeLoader.ensureLoaded() }

    external fun byDate(
        walletHandle: Long,
        tokenId: ByteArray,
        kind: Int,
        startAfter: ByteArray?,
        limit: Int,
    ): String

    @Suppress("LongParameterList")
    external fun byIdentity(
        walletHandle: Long,
        tokenId: ByteArray,
        kind: Int,
        role: Int,
        identityId: ByteArray,
        startAfter: ByteArray?,
        limit: Int,
    ): String

    external fun emergencyActions(
        walletHandle: Long,
        tokenId: ByteArray,
        action: Int,
        startAfter: ByteArray?,
        limit: Int,
    ): String

    external fun configUpdates(
        walletHandle: Long,
        tokenId: ByteArray,
        changeItemType: Int,
        startAfter: ByteArray?,
        limit: Int,
    ): String

    external fun kindIsIndexedByDate(kind: Int): Boolean

    external fun kindIsIndexedByIdentity(kind: Int, role: Int): Boolean
}
