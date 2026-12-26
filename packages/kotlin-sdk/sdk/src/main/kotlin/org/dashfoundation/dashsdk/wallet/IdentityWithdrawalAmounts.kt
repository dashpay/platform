package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.MasternodesNative
import org.json.JSONObject

/**
 * What a credit withdrawal of an identity may be, in credits
 * ([identityWithdrawalAmounts]). Port of Swift's `IdentityWithdrawalAmounts`.
 */
data class IdentityWithdrawalAmounts(
    /**
     * The smallest withdrawal Platform accepts, whatever the balance. It
     * includes the Core fee, which is taken out of the amount.
     */
    val minimum: Long,
    /**
     * The largest withdrawal the balance allows, a whole number of duffs.
     * Null while the balance does not cover [minimum] and [feeReserve]: no
     * withdrawal is possible.
     */
    val maximum: Long?,
    /** What the identity has to hold beside the amount, for the withdrawal's own fee. */
    val feeReserve: Long,
) {
    internal companion object {
        /** Decode the JSON of `MasternodesNative.withdrawalAmounts`. */
        fun decode(json: String): IdentityWithdrawalAmounts {
            val row = JSONObject(json)
            return IdentityWithdrawalAmounts(
                minimum = row.getLong("minimum"),
                maximum = if (row.isNull("maximum")) null else row.getLong("maximum"),
                feeReserve = row.getLong("feeReserve"),
            )
        }
    }
}

/**
 * What a withdrawal from an identity that holds [balanceCredits] may be, at
 * the Core fee rate identity withdrawals and masternode claims pay
 * ([WithdrawalFees.defaultCoreFeePerByte]). Local: read the balance first. The
 * identity need not belong to a wallet; a masternode's owner identity follows
 * the same rules. Port of Swift's `identityWithdrawalAmounts(ofBalance:)`.
 *
 * It advises a form. The withdrawal calls do not refuse an amount outside it,
 * and the node does so only after the withdrawal was signed and sent.
 */
suspend fun PlatformWalletManager.identityWithdrawalAmounts(balanceCredits: Long): IdentityWithdrawalAmounts =
    teardownGate.op {
        IdentityWithdrawalAmounts.decode(
            mapNativeErrors { MasternodesNative.withdrawalAmounts(managerHandle, balanceCredits) },
        )
    }
