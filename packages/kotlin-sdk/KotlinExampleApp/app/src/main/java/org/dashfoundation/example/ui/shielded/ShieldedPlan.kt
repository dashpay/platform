package org.dashfoundation.example.ui.shielded

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedSpendAmount
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedSpendPlan
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.hexToBytes

/** The shielded spend a form describes: what Rust is asked to plan. */
internal data class ShieldedPlanRequest(
    val walletIdHex: String,
    val kind: ShieldedSpendKind,
    /** The amount to send; null for the most the notes can send after their fee. */
    val credits: Long?,
    val account: Int,
    /** Where a withdrawal pays: its plan is priced for that address. Null for the other kinds. */
    val toCoreAddress: String? = null,
)

/**
 * Rust's plan for the spend a form describes, and why there is none. A plan
 * is offered only for the very request it was made for ([planFor]): an edit
 * takes it away until the new spend is planned.
 */
@Stable
internal class ShieldedPlanState {
    private var planned by mutableStateOf<Pair<ShieldedPlanRequest, ShieldedSpendPlan>?>(null)
    private var failed by mutableStateOf<Pair<ShieldedPlanRequest, String>?>(null)
    var isPlanning by mutableStateOf(false)
        private set

    /** Counts the times the plan was asked for again. */
    var refreshes by mutableIntStateOf(0)
        private set

    fun planFor(request: ShieldedPlanRequest?): ShieldedSpendPlan? =
        planned?.takeIf { it.first == request }?.second

    fun errorFor(request: ShieldedPlanRequest?): String? = failed?.takeIf { it.first == request }?.second

    /** Plan again, for the user's tap and after a spend ended: the notes may have moved. */
    fun refresh() {
        planned = null
        refreshes++
    }

    /** Ask [plan] for [request]; null asks nothing. A cancelled question leaves no answer. */
    suspend fun read(request: ShieldedPlanRequest?, plan: suspend (ShieldedPlanRequest) -> ShieldedSpendPlan) {
        planned = null
        failed = null
        if (request == null) return
        isPlanning = true
        try {
            planned = request to plan(request)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            failed = request to (errorMessageWithCode(e) ?: e.javaClass.simpleName)
        } finally {
            isPlanning = false
        }
    }
}

/**
 * The plan of [request], asked for again when it changes, when [changes] does
 * (a balance, the end of a spend) and on [ShieldedPlanState.refresh].
 */
@Composable
internal fun rememberShieldedPlan(
    request: ShieldedPlanRequest?,
    manager: PlatformWalletManager?,
    vararg changes: Any?,
): ShieldedPlanState {
    val state = remember { ShieldedPlanState() }
    LaunchedEffect(request, manager, state.refreshes, *changes) {
        // Typing changes the amount once per key.
        if (request != null) delay(PLAN_AFTER_TYPING_MILLIS)
        state.read(request.takeIf { manager != null }) { asked -> checkNotNull(manager).plan(asked) }
    }
    return state
}

private const val PLAN_AFTER_TYPING_MILLIS = 300L

private suspend fun PlatformWalletManager.plan(request: ShieldedPlanRequest): ShieldedSpendPlan {
    val walletId = request.walletIdHex.hexToBytes()
    val amount = request.credits?.let { ShieldedSpendAmount.Exact(it) } ?: ShieldedSpendAmount.SweepAll
    return if (request.toCoreAddress != null) {
        shieldedPlanWithdrawal(
            walletId, request.toCoreAddress, amount, WithdrawalFees.defaultCoreFeePerByte, request.account,
        )
    } else {
        shieldedPlanSpend(walletId, request.kind, amount, request.account)
    }
}

/**
 * The exact fee, what leaves the shielded balance and the notes of
 * [request]'s plan, or why there is none. With [onMax] the form also offers to
 * send the most the notes allow (← Swift `ShieldedSpendPlanRows`).
 */
@Composable
internal fun ShieldedPlanRows(
    state: ShieldedPlanState,
    request: ShieldedPlanRequest?,
    onMax: (() -> Unit)? = null,
) {
    val plan = state.planFor(request)
    Column {
        if (plan != null) {
            LabeledContent(
                "Exact fee",
                formatCreditsExact(plan.fee),
                modifier = Modifier.testTag("shieldedPlan.fee"),
            )
            LabeledContent(
                "Leaves the shielded balance",
                formatCreditsExact(plan.totalDebited),
                modifier = Modifier.testTag("shieldedPlan.total"),
            )
            LabeledContent(
                "Notes spent",
                plan.noteCount.toString(),
                modifier = Modifier.testTag("shieldedPlan.notes"),
            )
        } else if (request != null && state.errorFor(request) == null) {
            Text(
                "Planning the spend…",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("shieldedPlan.planning"),
            )
        }
        state.errorFor(request)?.let {
            Text(
                "The spend could not be planned, so it cannot be sent. $it",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("shieldedPlan.error"),
            )
        }
        if (onMax != null) {
            OutlinedButton(
                onClick = onMax,
                enabled = !state.isPlanning,
                modifier = Modifier.testTag("shieldedPlan.max"),
            ) { Text("Send the Most the Notes Allow") }
        }
        OutlinedButton(
            onClick = state::refresh,
            enabled = request != null && !state.isPlanning,
            modifier = Modifier.testTag("shieldedPlan.refresh"),
        ) { Text("Plan Again") }
        Text(
            "The spend runs exactly this plan. If the wallet's notes changed since, nothing is sent and it is " +
                "planned again.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
