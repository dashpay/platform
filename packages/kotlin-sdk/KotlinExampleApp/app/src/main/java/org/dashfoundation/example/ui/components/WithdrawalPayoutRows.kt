package org.dashfoundation.example.ui.components

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.dashsdk.wallet.withdrawalPayout
import org.dashfoundation.example.util.KeyLimitsFormatting

/**
 * The words every withdrawal to Core uses for the Core fee and for what
 * arrives (← `WithdrawalPayoutText.swift`). The amounts are the SDK's
 * ([WithdrawalPayout]).
 */
internal object WithdrawalPayoutText {
    const val CORE_FEE_LABEL = "Core fee"
    const val PAYOUT_LABEL = "Arrives at the address"

    fun coreFeeNote(coreFeePerByte: Int): String =
        "From protocol version 14 the Core fee at $coreFeePerByte duffs/byte comes out of the amount."

    /**
     * Why [amount] cannot be paid out, or null when it can. [minimum] is the
     * smallest withdrawal Platform accepts, where the form knows it.
     */
    fun problem(amount: Long, payout: WithdrawalPayout, minimum: Long?): String? {
        val coreFee = dash(payout.coreFee)
        return when {
            minimum != null && amount < minimum ->
                "The smallest withdrawal is ${dash(minimum)}. It includes the Core fee of $coreFee."
            payout.payout == 0L -> "The amount does not cover the Core fee of $coreFee."
            else -> null
        }
    }

    /** What a submitted withdrawal of [amount] comes to. */
    fun submitted(amount: Long, payout: WithdrawalPayout?): String {
        val withdrawn = "Withdrawal submitted. Withdrawn: ${dash(amount)}."
        if (payout == null) return withdrawn
        return "$withdrawn $CORE_FEE_LABEL: ${dash(payout.coreFee)}. $PAYOUT_LABEL: ${dash(payout.payout)}."
    }

    /** [submitted] with the payout [manager] names; without it when it cannot. */
    suspend fun submitted(amount: Long, manager: PlatformWalletManager): String {
        val payout = try {
            manager.withdrawalPayout(amount)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
        return submitted(amount, payout)
    }

    fun dash(credits: Long): String = KeyLimitsFormatting.dash(credits.toULong())
}

/**
 * What [read] answers for [amount]; null without an amount, until it answered
 * and when it failed. Never the answer for another amount or [source].
 */
@Composable
internal fun rememberWithdrawalPayout(
    amount: Long?,
    source: Any?,
    read: suspend (Long) -> WithdrawalPayout?,
): WithdrawalPayout? {
    var payout by remember(amount, source) { mutableStateOf<WithdrawalPayout?>(null) }
    LaunchedEffect(amount, source) {
        if (amount == null || amount <= 0) return@LaunchedEffect
        payout = try {
            read(amount)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }
    return payout
}

/** [rememberWithdrawalPayout] of [manager], at [coreFeePerByte]. */
@Composable
internal fun rememberWithdrawalPayout(
    amount: Long?,
    manager: PlatformWalletManager?,
    coreFeePerByte: Int = WithdrawalFees.defaultCoreFeePerByte,
): WithdrawalPayout? = rememberWithdrawalPayout(amount, source = manager to coreFeePerByte) {
    manager?.withdrawalPayout(it, coreFeePerByte)
}

/**
 * The Core fee and what arrives at the address for [amount], or why that
 * amount pays nothing out (← `WithdrawalPayoutRows.swift`). Empty while
 * [payout] is null.
 */
@Composable
internal fun WithdrawalPayoutRows(
    amount: Long?,
    payout: WithdrawalPayout?,
    testTagPrefix: String,
    minimum: Long? = null,
) {
    if (amount == null || payout == null) return
    val problem = WithdrawalPayoutText.problem(amount, payout, minimum)
    if (problem != null) {
        Text(
            problem,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("$testTagPrefix.payoutProblem"),
        )
        return
    }
    LabeledContent(
        WithdrawalPayoutText.CORE_FEE_LABEL,
        WithdrawalPayoutText.dash(payout.coreFee),
        modifier = Modifier.testTag("$testTagPrefix.coreFee"),
    )
    LabeledContent(
        WithdrawalPayoutText.PAYOUT_LABEL,
        WithdrawalPayoutText.dash(payout.payout),
        modifier = Modifier.testTag("$testTagPrefix.payout"),
    )
}

/** That the Core fee comes out of the amount, and at which rate. */
@Composable
internal fun WithdrawalCoreFeeNote(coreFeePerByte: Int = WithdrawalFees.defaultCoreFeePerByte) {
    Text(
        WithdrawalPayoutText.coreFeeNote(coreFeePerByte),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
