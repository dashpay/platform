package org.dashfoundation.dashsdk.ffi

/**
 * Test-only binding to `rs-unified-sdk-jni/src/chain_fork_test_hook.rs`, which
 * is in the native library only with the `test-hooks` cargo feature
 * (`./build_android.sh --test-hooks`). Without it a call throws
 * [UnsatisfiedLinkError].
 */
internal object ChainForkTestHook {

    init { NativeLoader.ensureLoaded() }

    /**
     * Have [bridge] follow a chain fork as a wallet manager would, with the
     * plan Rust makes. The lists are packed as in
     * [NativePersistenceBridge.onFollowChainFork]. Returns the txids that went,
     * or null for a bridge that does not follow forks. A round that failed
     * throws [DashSDKException] with its code.
     */
    external fun nativeFollowChainFork(
        bridge: NativePersistenceBridge,
        walletId: ByteArray,
        height: Int,
        removed: ByteArray,
        unconfirmed: ByteArray,
        restoredOutpoints: ByteArray,
    ): ByteArray?

    /** Call the slot of a round's InstantSend locks inside the round the caller opened. */
    external fun nativeSendInstantLocks(
        bridge: NativePersistenceBridge,
        walletId: ByteArray,
        txids: ByteArray,
    ): Int

    /** Call the slot of DashPay payments with one payment inside the round the caller opened. */
    @Suppress("LongParameterList")
    external fun nativeSendDashPayPayment(
        bridge: NativePersistenceBridge,
        walletId: ByteArray,
        ownerId: ByteArray,
        counterpartyId: ByteArray,
        amountDuffs: Long,
        direction: Int,
        status: Int,
        txid: String,
        memo: String?,
    ): Int
}
