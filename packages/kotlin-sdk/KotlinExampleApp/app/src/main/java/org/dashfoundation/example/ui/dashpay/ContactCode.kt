package org.dashfoundation.example.ui.dashpay

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.tokens.ContactCodeKind
import org.dashfoundation.dashsdk.tokens.ShownContactCode
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * The contact code an identity shows, with its [qr] once that is drawn: what a scan of it
 * sends, until when it is valid, and that this device has no record of it, where that is so.
 * All of it is the wallet's to say ([ShownContactCode]).
 */
@Composable
internal fun ShownContactCodeContent(shown: ShownContactCode, qr: Bitmap?) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (qr != null) {
            Image(
                bitmap = qr.asImageBitmap(),
                contentDescription = "Contact code",
                modifier = Modifier
                    .size(200.dp)
                    .background(Color.White, RoundedCornerShape(12.dp))
                    .padding(8.dp),
            )
        }
        CodeLine(shown.scanText, "dashpay.profile.qrKind")
        CodeLine("Valid until ${validUntilText(shown)}.", "dashpay.profile.qrValidUntil")
        if (shown.lacksRecord) CodeLine(CODE_NOT_RECORDED_MESSAGE, "dashpay.profile.qrNotRecorded")
        Text(
            shown.code,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 2,
            modifier = Modifier.testTag("dashpay.profile.qrURI"),
        )
    }
}

@Composable
private fun CodeLine(text: String, tag: String) = Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    textAlign = TextAlign.Center,
    modifier = Modifier.testTag(tag),
)

private val ShownContactCode.scanText: String
    get() = when (kind) {
        ContactCodeKind.OLDER_REQUEST -> "Scan to send me a contact request — auto-accepted for 1 hour."
        ContactCodeKind.KEY_EXCHANGE_REQUEST ->
            "Scan to send me a private contact request. " + if (recorded) {
                "Requests that came from your code are shown first, and nothing is paid without a tap."
            } else {
                "Nothing is paid without a tap."
            }
    }

internal fun validUntilText(shown: ShownContactCode): String =
    DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(shown.validUntil * 1000))

/** A code of the older kind has no record on any device, so there is nothing to say of one. */
private val ShownContactCode.lacksRecord: Boolean
    get() = kind == ContactCodeKind.KEY_EXCHANGE_REQUEST && !recorded

internal const val CODE_NOT_RECORDED_MESSAGE =
    "This device could not keep a record of this code. It works, but requests from it will arrive as ordinary ones " +
        "here. Close this page and open it again to try once more."

/**
 * Asked before a request through a key exchange goes out to the [owner] of a scanned code. With
 * the start of the identity's id, as a username can move to another one.
 */
internal fun questionAbout(owner: ScannedOwner): String {
    val id = Base58.encode(owner.identityIdHex.hexToBytes()).take(12)
    return "$PRIVATE_AND_PAID_NOTE ${owner.username} (identity $id…) has to accept it."
}

/** The mark of a request that came from a code this identity showed. */
internal const val FROM_YOUR_CODE = "From your code"

/**
 * The senders (lowercase hex ids) of the pending requests to [identityId] that came from its
 * contact code, as the wallet says now. None where it cannot say: such a request is an ordinary
 * one then. Read it again after each sync and whenever the list is shown, and keep no copy.
 */
internal suspend fun requestsFromCode(wallet: ManagedPlatformWallet?, identityId: ByteArray): Set<String> =
    requestsFromCode { wallet?.dashpay?.contactRequestsFromCode(identityId).orEmpty() }

/** [requestsFromCode] of what [read] gives. */
internal suspend fun requestsFromCode(read: suspend () -> List<ByteArray>): Set<String> = try {
    read().mapTo(mutableSetOf()) { it.toHex() }
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    emptySet()
}

/** These with the ones of [fromCode] first. Among those, and among the others, the order stays. */
internal fun List<RequestRowItem>.fromCodeFirst(fromCode: Set<String>): List<RequestRowItem> {
    val (first, others) = partition { it.contactId.toHex() in fromCode }
    return first + others
}
