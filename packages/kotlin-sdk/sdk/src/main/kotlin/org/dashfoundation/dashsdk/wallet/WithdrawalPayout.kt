package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.WalletManagerNative

/**
 * What a credit withdrawal pays out on Core, in credits ([withdrawalPayout]).
 * Port of Swift's `WithdrawalPayout`.
 */
data class WithdrawalPayout(
    /**
     * The Core fee taken out of the amount. 0 before protocol version 14,
     * where the payout keeps the whole amount.
     */
    val coreFee: Long,
    /**
     * What arrives at the Core address, a whole number of duffs. 0 when the
     * amount does not cover [coreFee].
     */
    val payout: Long,
    /**
     * The smallest withdrawal Platform accepts at this rate, the Core fee
     * included where it comes out of the amount. A smaller amount is refused
     * even where [payout] is not 0.
     */
    val minimum: Long,
)

/**
 * What a withdrawal of [amountCredits] at [coreFeePerByte] pays out on Core:
 * the same for an identity's credits, a masternode's, a Platform address's and
 * the private balance's. Identity withdrawals and masternode claims always pay
 * the default rate, which a rate of 0 means here, as it does in a Platform
 * address withdrawal. Local. Port of Swift's
 * `withdrawalPayout(ofAmount:coreFeePerByte:)`.
 *
 * It names the smallest withdrawal but checks neither the balance, the largest
 * withdrawal nor the rate: [identityWithdrawalAmounts] and the preflights of
 * the other withdrawals do. Platform's own fee is not part of it.
 */
suspend fun PlatformWalletManager.withdrawalPayout(
    amountCredits: Long,
    coreFeePerByte: Int = WithdrawalFees.defaultCoreFeePerByte,
): WithdrawalPayout = teardownGate.op {
    val (coreFee, payout, minimum) = mapNativeErrors {
        WalletManagerNative.withdrawalPayout(managerHandle, amountCredits, coreFeePerByte)
    }
    WithdrawalPayout(coreFee, payout, minimum)
}
