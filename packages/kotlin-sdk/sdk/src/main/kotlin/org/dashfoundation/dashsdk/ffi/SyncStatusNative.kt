package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over the sync status reads the manager's own surface
 * ([WalletManagerNative]) does not carry, implemented in
 * `rs-unified-sdk-jni/src/sync_status.rs`. The method descriptors there are
 * checked only at runtime: change both sides together.
 */
internal object SyncStatusNative {
    init { NativeLoader.ensureLoaded() }

    /**
     * Unix seconds of the last completed shielded sync pass, `0` when none
     * has completed on this manager. Bridges
     * `platform_wallet_manager_shielded_sync_last_sync_unix_seconds`; only in
     * a shielded build.
     */
    external fun lastShieldedSyncUnixSeconds(managerHandle: Long): Long
}
