package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over the `platform_wallet_manager_identity_sync_*` entry
 * points beyond start, stop, running, sync now and register (those are on
 * [WalletManagerNative]), implemented in
 * `rs-unified-sdk-jni/src/identity_token_sync.rs`. The method descriptors
 * there are checked only at runtime: change both sides together and keep
 * `FfiSmokeTest.shouldBindTheIdentityTokenSyncSymbolsAndRejectInvalidInput` passing.
 *
 * `u64` values cross as the raw bits of a `Long`. The row snapshots cross as
 * byte blobs (see `IdentityTokenSyncRows.decode`).
 */
internal object IdentityTokenSyncNative {
    init { NativeLoader.ensureLoaded() }

    external fun isSyncing(managerHandle: Long): Boolean

    external fun setInterval(managerHandle: Long, seconds: Long)

    external fun lastSyncUnixSeconds(managerHandle: Long, identityId: ByteArray): Long

    external fun unregisterIdentity(managerHandle: Long, identityId: ByteArray)

    /** [tokenIds] is the token ids back to back, `32 * N` bytes. */
    external fun updateWatchedTokens(managerHandle: Long, identityId: ByteArray, tokenIds: ByteArray)

    /** `u64 lastSyncUnixSeconds` then the row list; `null` when Rust has no state for the identity. */
    external fun stateForIdentity(managerHandle: Long, identityId: ByteArray): ByteArray?

    /** The row list of every cached identity. */
    external fun allRows(managerHandle: Long): ByteArray
}
