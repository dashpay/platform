package org.dashfoundation.dashsdk.persistence

import org.dashfoundation.dashsdk.ffi.StoreRulesNative

/** What a stored transaction says to one of the wallets that share its row. */
class SharedTransactionContext(
    /** 0=mempool, 1=InstantSend, 2=in a block, 3=in a chain-locked block. */
    val context: Int,
    /** The stored block is one the wallet can believe. */
    val inBlock: Boolean,
    /** What the transaction spends is gone for good. */
    val settled: Boolean,
) {
    internal companion object {
        /** The `Int` of `StoreRulesNative.sharedTransactionContext`. */
        fun unpack(packed: Int) = SharedTransactionContext(
            context = packed and 0xFF,
            inBlock = packed and 0x100 != 0,
            settled = packed and 0x200 != 0,
        )
    }
}

/**
 * The wallet rules [PlatformWalletPersistenceHandler] asks about its rows.
 * They are Rust's ([NativeStoreRules]). The seam is there for JVM tests, which
 * cannot load the native library.
 */
interface StoreRules {
    /**
     * The context a stored transaction has for one wallet: a chain fork can
     * have taken its block from this wallet while the row keeps it for another.
     */
    fun sharedTransactionContext(
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): SharedTransactionContext

    /**
     * Whether a shared row keeps its block after a fork at [forkHeight] took
     * one wallet's part out of it. [othersSyncedHeight] is the highest sync
     * height stored for one of the others, 0 for none.
     */
    fun sharedTransactionKeepsBlock(
        storedContext: Int,
        blockHeight: Int,
        forkHeight: Int,
        othersSyncedHeight: Int,
    ): Boolean

    /** The status of a DashPay payment whose transaction a fork removed. */
    fun dashpayPaymentStatusAfterFork(direction: Int, status: Int): Int
}

/** Production [StoreRules]. */
object NativeStoreRules : StoreRules {
    override fun sharedTransactionContext(
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): SharedTransactionContext = SharedTransactionContext.unpack(
        StoreRulesNative.sharedTransactionContext(
            storedContext, walletHasPart, hasInstantLock, fundsLockedAssetLock,
        ),
    )

    override fun sharedTransactionKeepsBlock(
        storedContext: Int,
        blockHeight: Int,
        forkHeight: Int,
        othersSyncedHeight: Int,
    ): Boolean = StoreRulesNative.sharedTransactionKeepsBlock(
        storedContext, blockHeight, forkHeight, othersSyncedHeight,
    )

    override fun dashpayPaymentStatusAfterFork(direction: Int, status: Int): Int =
        StoreRulesNative.dashpayPaymentStatusAfterFork(direction, status)
}
