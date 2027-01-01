package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import org.dashfoundation.example.util.PaymentFailure

/**
 * The confirmed release of a failed payment's slot hold — port of the
 * "Payment checked in history — release" button + confirmation dialog in
 * the Swift progress views. Shown only for a hold without a lock to resume
 * ([PaymentFailure.releasableAfterReconciliation]); a held lock stays on the
 * resume path. [onRelease] runs only after the user confirmed in the dialog.
 *
 * [label], [dialogTitle] and [dialogText] are the wording, for a hold that
 * is not checked in the transaction history (a masternode's withdrawal).
 */
@Composable
fun ReleasePaymentHoldButton(
    failure: PaymentFailure,
    testTagPrefix: String,
    label: String = "Payment checked in history — release",
    dialogTitle: String = "Release this payment?",
    dialogText: String = "Release only after the transaction history shows this payment as " +
        "completed or failed. A new payment for this slot may otherwise pay twice.",
    onRelease: () -> Unit,
) {
    if (!failure.releasableAfterReconciliation) return
    ConfirmedReleaseButton("$testTagPrefix.release", label, dialogTitle, dialogText, onRelease = onRelease)
}

/**
 * A release that runs only after the user confirmed [dialogText]: the button
 * ([testTag]) opens the dialog, and its Release (`<testTag>.confirm`) runs
 * [onRelease]. For a hold that no [PaymentFailure] of this app stands for,
 * as the wallet's own after a shielded transfer.
 */
@Composable
fun ConfirmedReleaseButton(
    testTag: String,
    label: String,
    dialogTitle: String,
    dialogText: String,
    enabled: Boolean = true,
    onRelease: () -> Unit,
) {
    var confirmingRelease by remember { mutableStateOf(false) }
    OutlinedButton(
        onClick = { confirmingRelease = true },
        enabled = enabled,
        modifier = Modifier.fillMaxWidth().testTag(testTag),
    ) { Text(label) }

    if (confirmingRelease) {
        AlertDialog(
            onDismissRequest = { confirmingRelease = false },
            title = { Text(dialogTitle) },
            text = { Text(dialogText, modifier = Modifier.testTag("$testTag.warning")) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirmingRelease = false
                        onRelease()
                    },
                    modifier = Modifier.testTag("$testTag.confirm"),
                ) { Text("Release", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = {
                TextButton(onClick = { confirmingRelease = false }) { Text("Cancel") }
            },
        )
    }
}
