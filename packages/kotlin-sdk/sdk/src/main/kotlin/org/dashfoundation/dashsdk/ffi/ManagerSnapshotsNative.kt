package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over the wallet manager's in-memory diagnostic snapshots
 * (`platform-wallet-ffi`'s `manager_diagnostics`), implemented in
 * `rs-unified-sdk-jni/src/manager_snapshots.rs`. Numbers come back as
 * `long[]` (a `u64` keeps its bits), id lists as concatenated 32-byte ids. A
 * per-wallet state Rust reports as not found returns null without an
 * exception. The descriptors there are checked only at runtime: change both
 * sides together and keep `FfiSmokeTest.shouldBindTheManagerSnapshotSymbols` passing.
 */
internal object ManagerSnapshotsNative {
    init { NativeLoader.ensureLoaded() }

    /** Every wallet id registered on the manager, concatenated. */
    external fun listWalletIds(managerHandle: Long): ByteArray

    /** `[intervalSeconds, watchListSize, lastEventUnixSeconds]`. */
    external fun platformAddressSyncConfig(managerHandle: Long): LongArray

    /** `[intervalSeconds, queueDepth]`. */
    external fun identitySyncConfig(managerHandle: Long): LongArray

    /** `[syncedHeight, lastProcessedHeight]`, or null for no such wallet. */
    external fun coreWalletState(managerHandle: Long, walletId: ByteArray): LongArray?

    /** `[lastScannedIndex, scanPending (1 or 0)]`, or null for no such wallet. */
    external fun identityWalletState(managerHandle: Long, walletId: ByteArray): LongArray?

    /**
     * `[initialized (1 or 0), accountsWatched, foundCount, knownBalancesCount,
     * watermarkHeight]`, or null for no such wallet.
     */
    external fun platformAddressProviderState(managerHandle: Long, walletId: ByteArray): LongArray?

    /** The txids of the wallet's InstantSend locks, concatenated. */
    external fun instantSendLockTxids(managerHandle: Long, walletId: ByteArray): ByteArray

    /** The identity ids the wallet's identity manager tracks outside the wallet, concatenated. */
    external fun identityManagerOutOfWalletIds(managerHandle: Long, walletId: ByteArray): ByteArray

    /**
     * The wallet's identities as concatenated 36-byte rows: the registration
     * index (4 bytes, little-endian), then the 32-byte identity id.
     */
    external fun identityManagerWalletIdentities(managerHandle: Long, walletId: ByteArray): ByteArray
}
