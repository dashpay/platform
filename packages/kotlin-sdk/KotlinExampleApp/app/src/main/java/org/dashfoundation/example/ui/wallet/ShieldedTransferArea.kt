package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.State
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.ReleasePaymentHoldButton
import org.dashfoundation.example.util.formatCredits

/** Whether the Send form may start a shielded transfer after [state], the wallet's last one. */
internal fun shieldedTransferPermitted(state: State?): Boolean = state == null

/** For a tap that came while another form's transfer had just started. */
internal const val SHIELDED_TRANSFER_NOT_STARTED =
    "Another shielded transfer from this wallet is running or on hold, so nothing was sent."

/**
 * A shielded transfer of the wallet that may have been sent: which one, and its
 * confirmed release. It stands on every Send form of the wallet, whoever opened
 * it, until the user releases it.
 */
@Composable
internal fun ShieldedTransferHold(state: State?, onRelease: () -> Unit) {
    val held = (state as? State.Failed)?.takeIf { it.failure.holdsSlot } ?: return
    FormSection(title = "Shielded transfer on hold") {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(held.failure.title, style = MaterialTheme.typography.titleSmall)
            Text(
                "${formatCredits(held.transfer.amount)} to ${held.transfer.recipient}. ${held.failure.message}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("send.shieldedTransfer.hold"),
            )
            ReleasePaymentHoldButton(held.failure, "send.shieldedTransfer", onRelease = onRelease)
        }
    }
}

/**
 * How the wallet's last shielded transfer ended, until the user has seen it
 * ([onTold]). The form closes with it ([onLeave]) unless nothing was sent.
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
    } else if (state is State.Failed && !state.isTold) {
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
