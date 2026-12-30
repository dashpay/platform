package org.dashfoundation.dashsdk.ffi

/**
 * The wallet rules a store asks for about its own rows
 * (`rs-unified-sdk-jni/src/chain_fork.rs`). Pure functions that take no
 * wallet lock, so a persistence callback can call them.
 */
internal object StoreRulesNative {

    init { NativeLoader.ensureLoaded() }

    /**
     * `platform_wallet_shared_transaction_context`, packed as
     * [org.dashfoundation.dashsdk.persistence.SharedTransactionContext.unpack]
     * reads it.
     */
    external fun sharedTransactionContext(
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): Int

    /** `platform_wallet_shared_transaction_keeps_block`. */
    external fun sharedTransactionKeepsBlock(
        storedContext: Int,
        blockHeight: Int,
        forkHeight: Int,
        othersSyncedHeight: Int,
    ): Boolean

    /** `platform_wallet_sweep_winner_settles`. */
    @Suppress("LongParameterList")
    external fun sweepWinnerSettles(
        ownSweep: Boolean,
        winnerIsMined: Boolean,
        tookCoin: Boolean,
        hasRow: Boolean,
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): Boolean

    /** `platform_wallet_shared_transaction_claim_counts`. */
    external fun claimCounts(
        ownClaim: Boolean,
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): Boolean

    /** `platform_wallet_dashpay_payment_status_after_fork`. */
    external fun dashpayPaymentStatusAfterFork(direction: Int, status: Int): Int
}
