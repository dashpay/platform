package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for a wallet's unfinished identity asset locks: mirrors
 * `rs-unified-sdk-jni/src/unfinished_asset_locks.rs`, one export per C function
 * of `platform-wallet-ffi`'s `asset_lock/unfinished.rs`.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.wallet.unfinishedAssetLocks],
 * [org.dashfoundation.dashsdk.wallet.refreshUnfinishedAssetLocks] and
 * [org.dashfoundation.dashsdk.wallet.acknowledgeUnfinishedAssetLock]. Errors
 * throw [DashSDKException] with the platform-wallet code shifted by
 * `PLATFORM_WALLET_CODE_OFFSET`.
 */
internal object UnfinishedAssetLocksNative {

    /**
     * The unfinished locks in Rust's order, as the BLOB
     * `unfinished_asset_locks.rs` documents. Decoded by
     * [org.dashfoundation.dashsdk.wallet.decodeUnfinishedAssetLocks]. Reads
     * only what the wallet holds.
     */
    external fun unfinishedAssetLocks(walletHandle: Long): ByteArray

    /**
     * Ask Platform about each unfinished lock and store what it proves. Waits
     * for the network. Returns `[readFailed, notServed]`, the locks Platform
     * gave no answer for.
     */
    external fun refreshUnfinishedAssetLocks(walletHandle: Long): LongArray

    /**
     * Record that the user agreed to pay beside the lock at [outpointTxid]
     * (32 bytes, wire order) and [outpointVout]. Rust refuses it, recording
     * nothing, when there is nothing to agree to.
     */
    external fun acknowledgeUnfinishedAssetLock(walletHandle: Long, outpointTxid: ByteArray, outpointVout: Int)
}
