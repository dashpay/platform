package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for a wallet's pending operations: mirrors
 * `rs-unified-sdk-jni/src/pending_operations.rs`, one export per C function of
 * `platform-wallet-ffi`'s `pending_operations.rs`.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.wallet.pendingOperations],
 * [org.dashfoundation.dashsdk.wallet.abandonPendingOperation] and
 * [org.dashfoundation.dashsdk.wallet.pendingOperationStoreStatus]. Errors throw
 * [DashSDKException] with the platform-wallet code shifted by
 * `PLATFORM_WALLET_CODE_OFFSET`.
 */
internal object PendingOperationsNative {

    /**
     * Every pending operation of the wallet [walletId] (32 bytes) the store holds, oldest
     * first, as the BLOB `pending_operations.rs` documents. Decoded by
     * [org.dashfoundation.dashsdk.wallet.decodePendingOperations]. Reads the store; call it
     * off the main thread.
     */
    external fun pendingOperations(managerHandle: Long, walletId: ByteArray): ByteArray

    /**
     * Give up on the pending operation [operationId] (16 bytes) of the wallet [walletId]
     * (32 bytes). Rust refuses it, changing nothing, unless [acknowledgePossibleExecution]
     * is set and the operation can be given up on.
     */
    external fun abandonPendingOperation(
        managerHandle: Long,
        walletId: ByteArray,
        operationId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    )

    /** Where the manager keeps its pending operations: 0 in memory, 1 a file, 2 the host's storage. */
    external fun pendingOperationStoreStatus(managerHandle: Long): Int
}
