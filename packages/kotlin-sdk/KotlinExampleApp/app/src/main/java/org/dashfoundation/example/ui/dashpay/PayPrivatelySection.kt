package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.example.ui.components.FormSection

/** What a contact's page says and offers of paying it at the private address its latest request carries. */
internal sealed interface PayPrivatelyState {
    /** The wallet has the address. */
    data object Payable : PayPrivatelyState

    /** It has none, as far as the contact requests were read ([read]). */
    data class NoAddress(val read: ContactRequestReadState) : PayPrivatelyState

    companion object {
        /**
         * The state for [contact], the wallet's answer, which has the address
         * only once the requests were read since the app started. [read] says how
         * far they were.
         *
         * Null, where nothing is said, for a contact whose latest request came
         * publicly: it can carry an address too, which the Kotlin SDK does not
         * read (`dashpay.contact_request_shielded_address` in the parity
         * manifest), so that it gave none could be wrong.
         */
        fun of(contact: Dashpay.PrivateContactInfo?, read: ContactRequestReadState): PayPrivatelyState? = when {
            contact == null || !contact.receivedPrivately -> null
            contact.shieldedAddress != null -> Payable
            else -> NoAddress(read)
        }
    }
}

/** Whether the page offers the private payment, or can still find that there is one. */
internal val PayPrivatelyState?.mayBePayable: Boolean
    get() = when (this) {
        null -> false
        PayPrivatelyState.Payable -> true
        is PayPrivatelyState.NoAddress -> read != ContactRequestReadState.Complete
    }

/** Opens the payment ([onPay]) and pays nothing itself. [onRead] is the read of the lists of requests. */
@Composable
internal fun PayPrivatelySection(state: PayPrivatelyState?, onPay: () -> Unit, onRead: () -> Unit) {
    when (state) {
        null -> Unit
        PayPrivatelyState.Payable -> FormSection {
            ListItem(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable(onClick = onPay)
                    .testTag("dashpay.detail.payPrivately"),
                leadingContent = { Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null) },
                headlineContent = { Text("Pay privately") },
                supportingContent = {
                    Text("Paid from this wallet's shielded balance to the private address this contact gave you.")
                },
            )
        }
        is PayPrivatelyState.NoAddress -> FormSection {
            val (text, tag) = when (val read = state.read) {
                ContactRequestReadState.Complete ->
                    "This contact gave no private address, so it cannot be paid privately." to "none"
                ContactRequestReadState.NotRead ->
                    "Not read yet. This contact's private address is read with the contact requests, and that " +
                        "has not happened since the app was started." to "notRead"
                ContactRequestReadState.Reading -> read.text(isListEmpty = true).orEmpty() to "reading"
                is ContactRequestReadState.Incomplete ->
                    read.reason to if (read.hasFailed) "readFailed" else "readIncomplete"
            }
            Text(
                text,
                style = MaterialTheme.typography.bodySmall,
                color = if (state.read is ContactRequestReadState.Incomplete) {
                    MaterialTheme.colorScheme.error
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
                modifier = Modifier.testTag("dashpay.detail.payPrivately.$tag"),
            )
            state.read.control(isListEmpty = true)?.let { control ->
                TextButton(
                    onClick = onRead,
                    modifier = Modifier.testTag("dashpay.detail.payPrivately.read"),
                ) { Text(control) }
            }
        }
    }
}
