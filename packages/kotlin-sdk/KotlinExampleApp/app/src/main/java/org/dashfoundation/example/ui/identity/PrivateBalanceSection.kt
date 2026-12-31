package org.dashfoundation.example.ui.identity

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedSpendAmount
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedSpendPlan
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.dashpay.ShieldedIdentityBalanceRead
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
import org.dashfoundation.example.ui.shielded.rememberIdentityBalance
import org.dashfoundation.example.ui.shielded.rememberReceivedPayments
import org.dashfoundation.example.ui.wallet.ShieldedTransferHoldModel
import org.dashfoundation.example.ui.wallet.ShieldedTransferHoldSection
import org.dashfoundation.example.ui.wallet.ShieldedTransferHoldText
import org.dashfoundation.example.ui.wallet.ShieldedTransferOutcome
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.ui.wallet.rememberEarlierVersionHold
import org.dashfoundation.example.ui.wallet.rememberShieldedTransferHold
import org.dashfoundation.example.ui.wallet.shieldedTransferOffered
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/** The wallet's ordinary shielded account, which the Send form spends from. */
private const val ORDINARY_SHIELDED_ACCOUNT = 0

/** A shielded transfer of all an identity's [account] can send to [ownAddress], as the user confirms it. */
internal class PrivateBalanceMove(
    val account: Int,
    val ownAddress: ByteArray,
    val plan: ShieldedSpendPlan,
    balance: Long,
) {
    /** What stays: payments that would cost more to move than they hold, or more than one transfer takes. */
    val left: Long = (balance - plan.totalInput).coerceAtLeast(0)
}

/**
 * What the wallet identity [identityIdHex] was paid privately, as a tip or by a
 * contact, and the way to make it part of the wallet's shielded balance: a
 * shielded transfer to the wallet's own address, so that neither the amount nor
 * the destination becomes public. ← Swift `PrivateBalanceSection.swift`.
 */
@Composable
internal fun IdentityPrivateBalance(identityIdHex: String, walletId: ByteArray, manager: PlatformWalletManager) {
    val container = LocalAppContainer.current
    val scope = rememberCoroutineScope()
    val identityId = remember(identityIdHex) { identityIdHex.hexToBytes() }
    val walletKeyHex = walletId.toHex()
    val syncPasses by remember {
        container.shieldedService.state.map { it.syncCountSinceLaunch }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = 0)
    val coordinator = container.shieldedTransferCoordinator
    val transfers by coordinator.states.collectAsStateWithLifecycle()
    // What the account can send changes with it
    val transfer = transfers[walletKeyHex]
    // What holds the wallet after a transfer that may have been sent is the wallet's answer
    val transferHold = rememberShieldedTransferHold(manager, walletId, transfer)
    val earlierVersionHold = rememberEarlierVersionHold(walletId)
    var reads by remember { mutableIntStateOf(0) }
    var isPreparing by remember { mutableStateOf(false) }
    var error by remember(identityIdHex) { mutableStateOf<String?>(null) }
    var move by remember(identityIdHex) { mutableStateOf<PrivateBalanceMove?>(null) }
    var isPlanning by remember { mutableStateOf(false) }

    val received = rememberReceivedPayments(manager, walletId, identityIdHex, syncPasses, reads, transfer)
    val balance = rememberIdentityBalance(manager, walletId, identityIdHex, syncPasses, reads, transfer)

    // The balance leaves out what an unsettled payment holds, as a move that may have been sent does
    val account = when (val known = balance.balance) {
        is ShieldedIdentityBalance.Available -> known.account
        is ShieldedIdentityBalance.Unavailable -> known.account
        ShieldedIdentityBalance.Unverified, null -> null
    }
    val held by remember(walletKeyHex, account) {
        account?.let { container.shieldedService.accountReservedCredits(walletId, it) } ?: flowOf(0L)
    }.collectAsStateWithLifecycle(initialValue = 0L)

    /** Runs [action] and shows why it failed. */
    fun attempt(setRunning: (Boolean) -> Unit, action: suspend () -> Unit) {
        setRunning(true)
        error = null
        scope.launch {
            try {
                action()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.message ?: "unknown error"
            } finally {
                setRunning(false)
            }
        }
    }

    PrivateBalanceTransfer(
        coordinator = coordinator,
        walletIdHex = walletKeyHex,
        hold = transferHold,
        network = manager.network,
        earlier = earlierVersionHold,
        move = move,
        onClose = { move = null },
        onNotStarted = { error = ShieldedTransferHoldText.NOT_STARTED },
        pay = { confirmed ->
            manager.shieldedTransfer(
                walletId = walletId,
                recipientRaw43 = confirmed.ownAddress,
                amount = confirmed.plan.amount,
                account = confirmed.account,
                plan = confirmed.plan,
            )
        },
    ) { isMoving, isOffered ->
        PrivateBalanceSection(
            balance = balance,
            held = held,
            received = received,
            isMoving = isMoving,
            canMove = isOffered && !isPlanning,
            isPreparing = isPreparing,
            error = error,
            onPrepare = {
                attempt({ isPreparing = it }) {
                    manager.prepareShieldedIdentityAddress(walletId, identityId)
                    reads++
                }
            },
            onMove = {
                val available = balance.balance as? ShieldedIdentityBalance.Available
                if (available != null) {
                    attempt({ isPlanning = it }) {
                        val own = manager.shieldedDefaultAddress(walletId, ORDINARY_SHIELDED_ACCOUNT)
                        if (own == null) {
                            error = "The wallet's shielded balance is not set up yet."
                            return@attempt
                        }
                        val plan = manager.shieldedPlanSpend(
                            walletId, ShieldedSpendKind.Transfer, ShieldedSpendAmount.SweepAll, available.account,
                        )
                        // Only of one moment do the balance and the plan say what stays
                        if (manager.shieldedIdentityBalance(walletId, identityId) != available) {
                            reads++
                            error = "The balance changed while the move was planned. Try again."
                            return@attempt
                        }
                        move = PrivateBalanceMove(available.account, own, plan, available.credits)
                    }
                }
            },
        )
    }
}

/**
 * The shielded transfer of the wallet [walletIdHex], whichever form started it,
 * around [section], which learns whether one runs and whether another is
 * offered. A planned [move] is confirmed here and then sent with [pay]. The call
 * and its outcome belong to [coordinator], as those of the Send form do. One
 * that may have been sent holds the wallet, which is the wallet's own answer
 * ([hold], with [earlier] for the record of an earlier version of the app):
 * it is shown here with its confirmed release.
 */
@Composable
internal fun PrivateBalanceTransfer(
    coordinator: ShieldedTransferCoordinator,
    walletIdHex: String,
    hold: ShieldedTransferHoldModel?,
    network: Network,
    earlier: LegacyShieldedTransferHolds.Hold,
    move: PrivateBalanceMove?,
    onClose: () -> Unit,
    onNotStarted: () -> Unit,
    pay: suspend (PrivateBalanceMove) -> Unit,
    section: @Composable (isMoving: Boolean, isOffered: Boolean) -> Unit,
) {
    val transfers by coordinator.states.collectAsStateWithLifecycle()
    val transfer = transfers[walletIdHex]
    // That one runs is said by the section itself. Why the hold could not be read is not said on
    // an identity's page, which mostly has nothing to move: the wallet refuses a held move.
    ShieldedTransferHoldSection(hold, network, earlier = earlier, tellsReadFailure = false)
    section(
        transfer is ShieldedTransferCoordinator.State.InFlight,
        shieldedTransferOffered(transfer, hold, earlier),
    )
    move?.let { confirmed ->
        MovePrivateBalanceDialog(
            confirmed,
            onDismiss = onClose,
            onConfirm = {
                onClose()
                val started = coordinator.start(walletIdHex) { pay(confirmed) }
                if (!started) onNotStarted()
            },
        )
    }
    ShieldedTransferOutcome(transfer, onTold = { coordinator.told(walletIdHex) }, onLeave = {})
}

/** The section without the wallet: what it shows for each answer. */
@Composable
internal fun PrivateBalanceSection(
    balance: ShieldedIdentityBalanceRead,
    held: Long,
    received: ReceivedPaymentsRead,
    isMoving: Boolean,
    canMove: Boolean,
    isPreparing: Boolean,
    error: String?,
    onPrepare: () -> Unit,
    onMove: () -> Unit,
) {
    FormSection(title = "Private balance") {
        LabeledContent("Private balance", balance.text, modifier = Modifier.testTag("identity.privateBalance"))
        balance.busyText?.let { Note(it, "identity.privateBalance.busy") }
        if (held > 0) {
            LabeledContent(
                "Private, held by an unsettled payment",
                formatCreditsExact(held),
                modifier = Modifier.testTag("identity.privateBalance.held"),
            )
        }
        Note(
            "What this identity was paid privately, as a tip or by a contact. It is not part of the wallet's " +
                "shielded balance.",
            "identity.privateBalance.about",
        )
        if (balance.balance == ShieldedIdentityBalance.Unverified) {
            TextButton(
                onClick = onPrepare,
                enabled = !isPreparing,
                modifier = Modifier.testTag("identity.privateBalance.prepare"),
            ) { Text("Prepare this identity's shielded account") }
        }
        val credits = (balance.balance as? ShieldedIdentityBalance.Available)?.credits ?: 0
        val payments = received.received
        when {
            isMoving -> {
                CircularProgressIndicator()
                Note("A shielded transfer of this wallet is being sent.", "identity.privateBalance.moving")
            }
            credits == 0L -> Unit
            received.failure != null -> Text(
                "Whether this can be moved could not be read: ${received.failure}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("identity.privateBalance.notRead"),
            )
            // An answer from before the account was proved has nothing to move, whatever arrived
            payments == null || !payments.isAccountProved -> Unit
            payments.movableCredits > 0 -> OutlinedButton(
                onClick = onMove,
                // What a busy wallet left standing can be spent by now
                enabled = canMove && !received.isBusy && !balance.isBusy,
                modifier = Modifier.fillMaxWidth().testTag("identity.privateBalance.move"),
            ) { Text("Move to the wallet's shielded balance") }
            // Nor does an older answer that a busy wallet left standing speak for what arrived since
            received.isBusy || balance.isBusy -> Unit
            else -> Note(
                "This cannot be moved now: the fee would take all of it. A private payment costs at least " +
                    "${formatCreditsExact(payments.loneTransferFee)}, and more when it is made of many small ones.",
                "identity.privateBalance.belowFee",
            )
        }
        error?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("identity.privateBalance.error"),
            )
        }
    }
}

@Composable
private fun Note(text: String, tag: String) = Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.testTag(tag),
)

/** The exact amount and fee of [move], which nothing is sent without. */
@Composable
internal fun MovePrivateBalanceDialog(move: PrivateBalanceMove, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Move private balance") },
        text = {
            Column {
                LabeledContent(
                    "Arrives",
                    formatCreditsExact(move.plan.amount),
                    modifier = Modifier.testTag("privateBalance.move.amount"),
                )
                LabeledContent(
                    "Fee",
                    formatCreditsExact(move.plan.fee),
                    modifier = Modifier.testTag("privateBalance.move.fee"),
                )
                if (move.left > 0) {
                    LabeledContent(
                        "Stays here",
                        formatCreditsExact(move.left),
                        modifier = Modifier.testTag("privateBalance.move.left"),
                    )
                }
                Note(
                    "This is a private payment to this wallet's own shielded balance. Neither the amount nor the " +
                        "destination becomes public.",
                    "privateBalance.move.about",
                )
            }
        },
        confirmButton = {
            TextButton(onClick = onConfirm, modifier = Modifier.testTag("privateBalance.move.confirm")) { Text("Move") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, modifier = Modifier.testTag("privateBalance.move.cancel")) { Text("Cancel") }
        },
    )
}
