package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag

/** In place of **Send Dash**, for a contact the wallet refuses to pay on the Core chain. */
internal const val NO_CORE_PAYMENT_MESSAGE =
    "This contact cannot be paid on the Core chain yet: their request came through a key exchange and gives no " +
        "Core address."

/**
 * The Core payment on a contact's page. [receivedThroughKeyExchange] is the
 * wallet's answer (`PlatformWalletManager.latestContactRequests`) about the contact's
 * latest request, which is what it refuses a Core payment by: then the page says
 * so here, before an amount is typed, and names **Pay privately** only while the
 * page offers it ([payPrivately]). Null while the wallet cannot tell: the control
 * stays, and the wallet still refuses at Send.
 */
@Composable
internal fun SendDashEntry(
    receivedThroughKeyExchange: Boolean?,
    payPrivately: PayPrivatelyState?,
    isEnabled: Boolean,
    onSend: () -> Unit,
) {
    if (receivedThroughKeyExchange == true) {
        val instead = if (payPrivately is PayPrivatelyState.Payable) " Pay privately instead." else ""
        Text(
            NO_CORE_PAYMENT_MESSAGE + instead,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("dashpay.detail.sendDash.unavailable"),
        )
        return
    }
    ListItem(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(enabled = isEnabled, onClick = onSend)
            .testTag("dashpay.detail.sendDash"),
        leadingContent = { Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null) },
        headlineContent = {
            Text(
                "Send Dash",
                color = if (isEnabled) {
                    MaterialTheme.colorScheme.onSurface
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
            )
        },
    )
}
