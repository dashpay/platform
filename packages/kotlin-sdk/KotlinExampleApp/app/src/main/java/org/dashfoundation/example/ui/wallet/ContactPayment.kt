package org.dashfoundation.example.ui.wallet

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import kotlinx.coroutines.CancellationException
import org.dashfoundation.example.navigation.SendTransaction
import org.dashfoundation.example.ui.components.FormSection

/**
 * The contact the Send form pays when it is opened from the contact's page:
 * [contactIdHex] of this wallet's identity [identityIdHex], called [name]. It is
 * paid at the private address its latest request carries, from the shielded
 * balance, and the form lets nobody change either.
 */
data class PaidContact(val identityIdHex: String, val contactIdHex: String, val name: String) {
    companion object {
        /** The contact [route] names, null for the wallet's own Send form. */
        fun of(route: SendTransaction): PaidContact? {
            val identity = route.identityIdHex ?: return null
            val contact = route.contactIdHex ?: return null
            return PaidContact(identity, contact, route.contactName ?: contact)
        }
    }
}

/** Why a contact is not paid at the address the form was opened with. Nothing was sent. */
internal enum class ContactPaymentRefusal(val message: String, val testTag: String) {
    ADDRESS_CHANGED(
        "This contact has given a newer private address since this screen was opened, so nothing was sent. " +
            "Open it again to pay the new one.",
        "dashpay.detail.payPrivately.addressChanged",
    ),

    /** No read of the contact requests since the app started confirms it, or the last one failed. */
    ADDRESS_NOT_KNOWN(
        "This contact's private address is not known right now, so nothing was sent. Open the contact and " +
            "read it again.",
        "dashpay.detail.payPrivately.addressNotKnown",
    ),
}

/**
 * Asked at the tap on Send: why [openedWith] must not be paid, null when it is
 * still the address the wallet has from the contact's latest request
 * ([readLatest]).
 */
internal suspend fun contactPaymentRefusal(
    openedWith: ByteArray,
    readLatest: suspend () -> ByteArray?,
): ContactPaymentRefusal? {
    val latest = try {
        readLatest()
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }
    return when {
        latest == null -> ContactPaymentRefusal.ADDRESS_NOT_KNOWN
        !latest.contentEquals(openedWith) -> ContactPaymentRefusal.ADDRESS_CHANGED
        else -> null
    }
}

/** The contact in place of the recipient field. [isRead]: the wallet was asked for its [address]. */
@Composable
internal fun ContactRecipientSection(contact: PaidContact, address: String?, isRead: Boolean) {
    FormSection(title = "Recipient") {
        Text(
            contact.name,
            style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.testTag("send.contact.name"),
        )
        if (address != null) {
            Text(
                address,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("send.contact.address"),
            )
        } else if (isRead) {
            Text(
                ContactPaymentRefusal.ADDRESS_NOT_KNOWN.message,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("send.contact.notKnown"),
            )
        }
    }
}

/**
 * Under the amount of a payment to a contact. What arrives is a note of its own,
 * and moving it on costs the receiver the fee of a private payment too. [fee] is
 * the one the form shows for this payment. Only a hint: such an amount can be sent.
 */
@Composable
internal fun BelowFeeHint(amount: Long?, fee: Long?) {
    if (amount == null || fee == null || amount >= fee) return
    Text(
        "This is less than the fee of a private payment, so the contact cannot spend it on its own.",
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.testTag("dashpay.detail.payPrivately.belowFee"),
    )
}

/** Where the payment to a contact comes from. The other sources only pay into this wallet's own shielded balance. */
@Composable
internal fun ContactSourceSection() {
    FormSection(title = "Send From") {
        Text(
            "Shielded",
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.testTag("send.contact.source"),
        )
    }
}

@Composable
internal fun ContactPaymentRefusalDialog(refusal: ContactPaymentRefusal, onClose: () -> Unit) {
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text("Not sent") },
        text = {
            Text(
                refusal.message,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag(refusal.testTag),
            )
        },
        confirmButton = { TextButton(onClick = onClose) { Text("OK") } },
    )
}
