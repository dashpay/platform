package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.WalletManagerNative

/** Core fee rates for credit withdrawals to Core (identity, Platform address and shielded). */
object WithdrawalFees {
    /**
     * The Core fee rate, in duffs/byte, a credit withdrawal pays when its
     * caller does not choose one. Identity withdrawals and masternode reward
     * claims always pay it; pass it to Platform address and shielded
     * withdrawals, and to their preflights, unless the user picks another
     * rate. The Core fee is the asset unlock transaction's size times this
     * rate; from protocol version 14 it is taken out of the withdrawn amount,
     * before that the payout keeps the whole amount.
     *
     * Platform accepts only a non-zero Fibonacci rate, so this is not
     * [CoreTransactionBuilder.defaultFeeRateSatPerKb], the rate of the
     * wallet's own Core transactions.
     */
    val defaultCoreFeePerByte: Int
        get() {
            NativeLoader.ensureLoaded()
            return WalletManagerNative.defaultWithdrawalCoreFeePerByte()
        }
}
