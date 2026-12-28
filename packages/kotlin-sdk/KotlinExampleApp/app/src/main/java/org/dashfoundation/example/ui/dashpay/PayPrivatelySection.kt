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
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/** What a contact's page says and offers of paying it at the private address its latest request carries. */
internal sealed interface PayPrivatelyState {
    /** At this address (lowercase hex), which a complete read since the app started confirmed. */
    data class Payable(val addressHex: String) : PayPrivatelyState

    /** The latest request carries none. */
    data object NoAddress : PayPrivatelyState

    /**
     * The contact requests were not read to the end since the app started ([read]).
     * The wallet stores the address, so it may have one of an earlier run. The
     * contact may have replaced that since, so it is neither offered nor paid.
     */
    data class NotRead(val read: ContactRequestReadState) : PayPrivatelyState

    companion object {
        /**
         * The state for [contact], the wallet's answer. [read] is what the wallet
         * reported of the last read, and [latest] its answer now: some of the two's
         * requests can be open again since, as after a read of another screen. Take
         * [contact] last, so that it is no older than the read that confirms it.
         *
         * Null, where nothing is said, for a contact whose latest request came
         * publicly: it can carry an address too, which the Kotlin SDK does not
         * read (`dashpay.contact_request_shielded_address` in the parity
         * manifest), so that it gave none could be wrong.
         */
        fun of(
            read: ContactRequestReadState,
            latest: LatestContactRequests?,
            contact: Dashpay.PrivateContactInfo?,
        ): PayPrivatelyState? = when {
            contact == null || !contact.receivedPrivately -> null
            read != ContactRequestReadState.Complete -> NotRead(read)
            latest == null || latest.rotation == KeyExchangeRotation.NOT_READ_YET ->
                NotRead(ContactRequestReadState.Incomplete(KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE))
            else -> contact.shieldedAddress?.let { Payable(it.toHex()) } ?: NoAddress
        }
    }
}

/**
 * For a payment, right before it: the address the contact is paid at, null unless
 * it is confirmed ([PayPrivatelyState.Payable]).
 */
internal suspend fun confirmedPrivateAddress(
    read: ContactRequestReadState,
    readLatest: suspend () -> LatestContactRequests?,
    readContact: suspend () -> Dashpay.PrivateContactInfo?,
): ByteArray? = (PayPrivatelyState.of(read, readLatest(), readContact()) as? PayPrivatelyState.Payable)
    ?.addressHex?.hexToBytes()

/** Opens the payment ([onPay]) and pays nothing itself. [onRead] is the read of the lists of requests. */
@Composable
internal fun PayPrivatelySection(state: PayPrivatelyState?, onPay: () -> Unit, onRead: () -> Unit) {
    when (state) {
        null -> Unit
        is PayPrivatelyState.Payable -> FormSection {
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
        PayPrivatelyState.NoAddress -> FormSection {
            Text(
                "This contact gave no private address, so it cannot be paid privately.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("dashpay.detail.payPrivately.none"),
            )
        }
        is PayPrivatelyState.NotRead -> FormSection {
            val (text, tag) = when (val read = state.read) {
                ContactRequestReadState.NotRead ->
                    "Not read yet. This contact's private address is read with the contact requests, and that " +
                        "has not happened since the app was started." to "notRead"
                ContactRequestReadState.Reading, ContactRequestReadState.Complete ->
                    read.text(isListEmpty = true).orEmpty() to "reading"
                is ContactRequestReadState.Incomplete ->
                    read.textOnAForm.orEmpty() to if (read.hasFailed) "readFailed" else "readIncomplete"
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
