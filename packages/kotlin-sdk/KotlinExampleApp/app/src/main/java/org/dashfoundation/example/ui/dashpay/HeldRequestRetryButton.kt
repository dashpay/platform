package org.dashfoundation.example.ui.dashpay

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag

internal const val HELD_REQUEST_RETRY_EXPLANATION =
    "The wallet checks the earlier request again. If it arrived, nothing is sent. While its payment " +
        "may still go through, the wallet sends nothing either. Only if it cannot go through any " +
        "more does the wallet send the request and pay for it now. It never pays twice for one request."

/**
 * Lets the user have the wallet look again at a first request, or a reply, that
 * a contact is held for because it may have been sent through a key exchange
 * ([PrivateRepliesPendingSnapshot.offersKeyExchangeRetry]). [onConfirm] runs the
 * same first send, or the same accept, and Rust decides: it refuses while the
 * earlier payment may still land, finds the request if it did, and pays only
 * once it cannot land any more. The app ends no hold and judges nothing here.
 * Never for a rotation, which pays again when it is repeated.
 * ← Swift `HeldRequestRetryButton`.
 */
@Composable
internal fun HeldRequestRetryButton(testTag: String, enabled: Boolean = true, onConfirm: () -> Unit) {
    var confirming by rememberSaveable { mutableStateOf(false) }
    TextButton(
        onClick = { confirming = true },
        enabled = enabled,
        modifier = Modifier.testTag(testTag),
    ) { Text("Ask the wallet again") }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            text = { Text(HELD_REQUEST_RETRY_EXPLANATION) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = false
                        onConfirm()
                    },
                    modifier = Modifier.testTag("$testTag.confirm"),
                ) { Text("Check, and send if needed") }
            },
            dismissButton = {
                TextButton(
                    onClick = { confirming = false },
                    modifier = Modifier.testTag("$testTag.cancel"),
                ) { Text("Cancel") }
            },
        )
    }
}
