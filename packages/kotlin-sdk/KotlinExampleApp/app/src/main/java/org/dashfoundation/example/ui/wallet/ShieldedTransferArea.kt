package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.State
import org.dashfoundation.example.ui.components.ConfirmedReleaseButton
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.toHex

/**
 * Whether a form may offer a shielded transfer of the wallet: not while the
 * wallet says that it holds itself ([hold]), not while the record of an
 * earlier version of the app does ([earlier], migration), and not while a
 * transfer of this session runs or was not told yet ([transfer]). The wallet
 * refuses a held one whatever this says.
 */
internal fun shieldedTransferOffered(
    transfer: State?,
    hold: ShieldedTransferHoldModel?,
    earlier: LegacyShieldedTransferHolds.Hold,
): Boolean = transfer == null && hold?.hold?.isOn != true && !earlier.isOn

/**
 * What holds the shielded transfers of the wallet, as the wallet says it
 * ([hold]): each transfer whose outcome is not known, a saved spend that
 * cannot be read, and their confirmed release. Nothing where nothing holds.
 * It stands on every form of the wallet that sends a shielded transfer, also
 * after the app was started again or the wallet was added again, until a
 * shielded sync settles the transfer or the user releases it.
 * ← Swift `ShieldedTransferHoldRows`.
 *
 * With [forPoolPayment], on a form that only pays into the pool: the wallet
 * refuses such a payment for the recipient of a listed transfer alone, and
 * never one to this wallet itself, so this is a notice there, without the
 * release.
 *
 * Why the hold could not be read is said only where it matters now
 * ([tellsReadFailure]): the wallet refuses a held payment all the same, and
 * a form that sends none has nothing to say about it.
 *
 * [isRunning] is a transfer this session is sending. The wallet lists it too
 * once its record is saved, and refuses a release while a shielded transfer
 * or a tip from the wallet is being sent, so only that it runs is shown. A
 * release the wallet refused for a tip says why and holds on.
 */
@Composable
internal fun ShieldedTransferHoldSection(
    hold: ShieldedTransferHoldModel?,
    network: Network,
    isRunning: Boolean = false,
    earlier: LegacyShieldedTransferHolds.Hold = LegacyShieldedTransferHolds.Hold.None,
    forPoolPayment: Boolean = false,
    tellsReadFailure: Boolean = !forPoolPayment,
) {
    val scope = rememberCoroutineScope()
    val readFailure = hold?.readFailure.takeIf { tellsReadFailure }
    val answer = hold?.hold
    val transfers = answer?.transfers.orEmpty()
    val unreadable = answer?.unreadable == true
    val isOn = transfers.isNotEmpty() || unreadable
    // The record of an earlier version held shielded transfers only (migration).
    val earlierShown = earlier.takeIf {
        !forPoolPayment &&
            (it is LegacyShieldedTransferHolds.Hold.Record || it is LegacyShieldedTransferHolds.Hold.NotRead)
    }
    // Send is off while the records of an earlier version are being read, so that is said too.
    val earlierReading = !forPoolPayment && earlier is LegacyShieldedTransferHolds.Hold.Reading
    if (!isRunning && !isOn && earlierShown == null && !earlierReading && readFailure == null &&
        hold?.actionFailure == null
    ) {
        return
    }

    FormSection(title = ShieldedTransferHoldText.TITLE) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (isRunning) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                    Text(
                        ShieldedTransferHoldText.RUNNING,
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.testTag("send.shieldedTransfer.running"),
                    )
                }
            } else {
                transfers.forEach { transfer ->
                    // By the transfer and not by its place in the list: when a read takes one
                    // away, an open release dialog goes with it and never moves to another.
                    key(transfer.accountIndex, transfer.activityId.toHex()) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                            // One element, as on iOS (`.accessibilityElement(children: .combine)`).
                            modifier = Modifier.semantics(mergeDescendants = true) {}.testTag("send.shieldedTransfer.held"),
                        ) {
                            Text(
                                ShieldedTransferHoldText.title(transfer, network),
                                style = MaterialTheme.typography.titleSmall,
                            )
                            ShieldedTransferHoldText.details(transfer).takeIf { it.isNotEmpty() }?.let {
                                Text(
                                    it,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            Text(
                                if (forPoolPayment) ShieldedTransferHoldText.POOL_NOTICE else ShieldedTransferHoldText.HELD_NOTE,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                                modifier = Modifier.testTag("send.shieldedTransfer.held.note"),
                            )
                        }
                        if (!forPoolPayment) {
                            ConfirmedReleaseButton(
                                testTag = "paymentHold.release",
                                label = ShieldedTransferHoldText.RELEASE_LABEL,
                                dialogTitle = ShieldedTransferHoldText.RELEASE_DIALOG_TITLE,
                                dialogText = ShieldedTransferHoldText.RELEASE_DIALOG_TEXT,
                                enabled = hold?.isBusy == false,
                            ) { scope.launch { hold?.release(transfer) } }
                        }
                    }
                }
                if (unreadable) {
                    Text(
                        ShieldedTransferHoldText.UNREADABLE,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.testTag("send.shieldedTransfer.unreadable"),
                    )
                    if (!forPoolPayment) {
                        ConfirmedReleaseButton(
                            testTag = "paymentHold.releaseUnreadable",
                            label = ShieldedTransferHoldText.RELEASE_UNREADABLE_LABEL,
                            dialogTitle = ShieldedTransferHoldText.RELEASE_UNREADABLE_DIALOG_TITLE,
                            dialogText = ShieldedTransferHoldText.RELEASE_UNREADABLE_DIALOG_TEXT,
                            enabled = hold?.isBusy == false,
                        ) { scope.launch { hold?.releaseUnreadable() } }
                    }
                }
                if (isOn) {
                    TextButton(
                        onClick = { scope.launch { hold?.sync() } },
                        enabled = hold?.isBusy == false,
                        modifier = Modifier.testTag("send.shieldedTransfer.sync"),
                    ) { Text(ShieldedTransferHoldText.SYNC_LABEL) }
                }
            }
            hold?.actionFailure?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("send.shieldedTransfer.actionFailure"),
                )
            }
            readFailure?.let {
                Text(
                    ShieldedTransferHoldText.notRead(it),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("send.shieldedTransfer.notRead"),
                )
            }
            if (earlierShown != null) {
                Text(
                    if (earlierShown is LegacyShieldedTransferHolds.Hold.NotRead) {
                        ShieldedTransferHoldText.earlierVersionNotRead(earlierShown.failure)
                    } else {
                        ShieldedTransferHoldText.EARLIER_VERSION_RECORD
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("send.shieldedTransfer.earlierVersion"),
                )
            }
            if (earlierReading) {
                Text(
                    ShieldedTransferHoldText.EARLIER_VERSION_READING,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("send.shieldedTransfer.earlierVersion.reading"),
                )
            }
            if (hold != null && (earlierShown != null || readFailure != null)) {
                TextButton(
                    onClick = { scope.launch { hold.refresh() } },
                    modifier = Modifier.testTag("send.shieldedTransfer.read"),
                ) { Text("Read again") }
            }
        }
    }
}

/**
 * How the wallet's last shielded transfer of this session ended, until the
 * user has seen it ([onTold]). The form closes with it ([onLeave]) unless
 * nothing was sent. What holds the wallet afterwards is the wallet's to say
 * ([ShieldedTransferHoldSection]).
 */
@Composable
internal fun ShieldedTransferOutcome(state: State?, onTold: () -> Unit, onLeave: () -> Unit) {
    if (state is State.Completed) {
        val close = {
            onTold()
            onLeave()
        }
        AlertDialog(
            onDismissRequest = close,
            title = { Text("Success") },
            text = { Text("Shielded transfer complete", modifier = Modifier.testTag("send.successMessage")) },
            confirmButton = { TextButton(onClick = close) { Text("Done") } },
        )
    } else if (state is State.Failed) {
        val close = {
            onTold()
            if (state.failure.holdsSlot) onLeave()
        }
        AlertDialog(
            onDismissRequest = close,
            title = { Text(state.failure.title) },
            text = {
                Text(
                    state.failure.message,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("send.paymentFailure"),
                )
            },
            confirmButton = { TextButton(onClick = close) { Text("OK") } },
        )
    }
}
