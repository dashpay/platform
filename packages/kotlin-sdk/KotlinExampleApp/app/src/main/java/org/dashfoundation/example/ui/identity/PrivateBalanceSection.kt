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
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedSpendAmount
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedSpendPlan
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.dashpay.ShieldedIdentityBalanceRead
import org.dashfoundation.example.ui.shielded.BUSY_READ_RETRY_MS
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
import org.dashfoundation.example.ui.shielded.rememberReceivedPayments
import org.dashfoundation.example.ui.wallet.SHIELDED_TRANSFER_NOT_STARTED
import org.dashfoundation.example.ui.wallet.ShieldedTransferHold
import org.dashfoundation.example.ui.wallet.ShieldedTransferOutcome
import org.dashfoundation.example.ui.wallet.ShieldedTransfersNotRead
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.ui.wallet.shieldedTransferPermitted
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/** The wallet's ordinary shielded account, which the Send form spends from. */
private const val ORDINARY_SHIELDED_ACCOUNT = 0

/** What moves the private balance is called where a shielded transfer names its recipient. */
internal const val OWN_SHIELDED_BALANCE = "this wallet's own shielded balance"

/** A shielded transfer of all an identity's [account] can send to [ownAddress], as the user confirms it. */
internal class PrivateBalanceMove(
    val account: Int,
    val ownAddress: ByteArray,
    /** [ownAddress] as text, which a hold of this transfer names. */
    val ownAddressText: String,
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
    val transfer = transfers?.get(walletKeyHex)
    var reads by remember { mutableIntStateOf(0) }
    var isPreparing by remember { mutableStateOf(false) }
    var error by remember(identityIdHex) { mutableStateOf<String?>(null) }
    var move by remember(identityIdHex) { mutableStateOf<PrivateBalanceMove?>(null) }
    var isPlanning by remember { mutableStateOf(false) }

    val received = rememberReceivedPayments(manager, walletId, identityIdHex, syncPasses, reads, transfer)
    val balance by produceState(
        ShieldedIdentityBalanceRead(), manager, walletKeyHex, identityIdHex, syncPasses, reads, transfer,
    ) {
        while (true) {
            try {
                value = value.applySuccess(manager.shieldedIdentityBalance(walletId, identityId))
                break
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                value = value.applyFailure(e)
                if (e !is DashSdkError.PlatformWallet.ShieldedBalanceBusy) break
                delay(BUSY_READ_RETRY_MS)
            }
        }
    }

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
        move = move,
        onClose = { move = null },
        onNotStarted = { error = SHIELDED_TRANSFER_NOT_STARTED },
        pay = { confirmed ->
            manager.shieldedTransfer(
                walletId = walletId,
                recipientRaw43 = confirmed.ownAddress,
                amount = confirmed.plan.amount,
                account = confirmed.account,
                plan = confirmed.plan,
            )
        },
    ) { isMoving, isPermitted ->
        PrivateBalanceSection(
            balance = balance,
            held = held,
            received = received,
            isMoving = isMoving,
            canMove = isPermitted && !isPlanning,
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
                        val ownText = own?.let { DashAddress.encodeOrchard(it, manager.network) }
                        if (own == null || ownText == null) {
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
                        move = PrivateBalanceMove(available.account, own, ownText, plan, available.credits)
                    }
                }
            },
        )
    }
}

/**
 * The shielded transfer of the wallet [walletIdHex], whichever form started it,
 * around [section], which learns whether one runs and whether another is
 * permitted. A planned [move] is confirmed here and then sent with [pay]. The call
 * and its outcome belong to [coordinator], as those of the Send form do: one that
 * may have been sent holds the wallet until the user releases it.
 */
@Composable
internal fun PrivateBalanceTransfer(
    coordinator: ShieldedTransferCoordinator,
    walletIdHex: String,
    move: PrivateBalanceMove?,
    onClose: () -> Unit,
    onNotStarted: () -> Unit,
    pay: suspend (PrivateBalanceMove) -> Unit,
    section: @Composable (isMoving: Boolean, isPermitted: Boolean) -> Unit,
) {
    val transfers by coordinator.states.collectAsStateWithLifecycle()
    val readFailure by coordinator.readFailure.collectAsStateWithLifecycle()
    val transfer = transfers?.get(walletIdHex)
    ShieldedTransferHold(transfer, onRelease = { coordinator.release(walletIdHex) })
    ShieldedTransfersNotRead(readFailure, onRead = { coordinator.read() })
    section(
        transfer is ShieldedTransferCoordinator.State.InFlight,
        shieldedTransferPermitted(transfers, walletIdHex),
    )
    move?.let { confirmed ->
        MovePrivateBalanceDialog(
            confirmed,
            onDismiss = onClose,
            onConfirm = {
                onClose()
                val started = coordinator.start(
                    walletIdHex,
                    ShieldedTransferCoordinator.Transfer(
                        name = OWN_SHIELDED_BALANCE,
                        address = confirmed.ownAddressText,
                        amount = confirmed.plan.amount,
                        startedAtMillis = System.currentTimeMillis(),
                    ),
                ) { pay(confirmed) }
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
                enabled = canMove && !received.isBusy,
                modifier = Modifier.fillMaxWidth().testTag("identity.privateBalance.move"),
            ) { Text("Move to the wallet's shielded balance") }
            // Nor does an older answer that a busy wallet left standing speak for what arrived since
            received.isBusy -> Unit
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
