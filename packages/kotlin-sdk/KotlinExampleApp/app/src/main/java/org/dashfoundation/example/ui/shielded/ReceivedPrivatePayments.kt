package org.dashfoundation.example.ui.shielded

import android.util.Log
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.produceState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PaidShieldedAddress
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayment
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.example.di.AppContainer
import org.dashfoundation.example.ui.dashpay.STORE_BUSY_TEXT
import org.dashfoundation.example.ui.dashpay.dashPayContactNameInText
import org.dashfoundation.example.ui.dashpay.parseDashPayProfile
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/** The pause before a read that found the wallet busy is made again. */
internal const val BUSY_READ_RETRY_MS = 2_000L

/**
 * What the wallet last said of the private payments an identity received
 * ([PlatformWalletManager.receivedShieldedPayments]). A busy wallet
 * ([DashSdkError.PlatformWallet.ShieldedBalanceBusy]) keeps the last answer, to
 * read again, but no failure before it; any other failure takes the place of the
 * answer.
 */
internal data class ReceivedPaymentsRead(
    val received: ReceivedShieldedPayments? = null,
    val failure: String? = null,
    val isBusy: Boolean = false,
) {
    fun applySuccess(received: ReceivedShieldedPayments) = ReceivedPaymentsRead(received)

    fun applyFailure(error: Throwable): ReceivedPaymentsRead =
        if (error is DashSdkError.PlatformWallet.ShieldedBalanceBusy) {
            ReceivedPaymentsRead(received, isBusy = true)
        } else {
            ReceivedPaymentsRead(failure = error.message ?: "unknown error")
        }

    /** Said while the wallet is busy: there is no answer yet, or the last one can be out of date. */
    val busyText: String? get() = STORE_BUSY_TEXT.takeIf { isBusy }

    /**
     * Whether a payment can be missing from the page of a contact because the
     * wallet cannot name whose address it was paid to. The contact requests tell.
     */
    val missesAContact: Boolean
        get() = received?.isEstablished == true && !received.isEveryContactKnown

    /**
     * Whether the page of a contact has every private payment, so that it can say that there is none.
     * An answer that a busy wallet left standing does not speak for what arrived since.
     */
    val hasEveryPayment: Boolean
        get() = !isBusy && received?.isEstablished == true && received.isEveryContactKnown

    /** What the page of a contact can miss of the private payments, null when nothing is. */
    val note: String?
        get() = when {
            failure != null -> "Private payments could not be read: $failure"
            received?.isEstablished == false -> "Private payments are not known yet. A shielded sync reads them."
            missesAContact -> UNKNOWN_CONTACT_NOTE
            else -> null
        }
}

/**
 * The private payments the wallet's identity [identityIdHex] received, read when
 * the screen opens and again when one of [reloads] changes, such as the count of
 * shielded syncs. A busy wallet is asked again after [BUSY_READ_RETRY_MS].
 */
@Composable
internal fun rememberReceivedPayments(
    manager: PlatformWalletManager?,
    walletId: ByteArray?,
    identityIdHex: String,
    vararg reloads: Any?,
): ReceivedPaymentsRead = key(manager, identityIdHex) {
    // Under its own key, so one identity's payments never stand for another's.
    // A byte array is a new key each time, so the wallet is keyed by its text.
    val read by produceState(ReceivedPaymentsRead(), walletId?.toHex(), *reloads) {
        if (manager == null || walletId == null) return@produceState
        do {
            value = try {
                value.applySuccess(manager.receivedShieldedPayments(walletId, identityIdHex.hexToBytes()))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                value.applyFailure(e)
            }
            if (value.isBusy) delay(BUSY_READ_RETRY_MS)
        } while (value.isBusy)
    }
    read
}

/** One payment on a contact's page: on the Core chain, or a private one the identity received. */
internal sealed interface ContactPayment {
    /** Milliseconds since the Unix epoch, null when it is not known. */
    val at: Long?

    data class Core(val payment: DashpayPaymentEntity) : ContactPayment {
        override val at: Long get() = payment.createdAt.time
    }

    data class Private(val payment: ReceivedShieldedPayment) : ContactPayment {
        override val at: Long? get() = payment.firstSeenMs
    }
}

/**
 * The payments with [contactId], newest first: those on the Core chain, and the
 * private ones paid to the address this contact was given. One whose time is not
 * known, as on a restored wallet, comes last.
 */
internal fun contactPayments(
    core: List<DashpayPaymentEntity>,
    received: ReceivedShieldedPayments?,
    contactId: ByteArray,
): List<ContactPayment> {
    val address = PaidShieldedAddress.OfContact(contactId)
    val private = received?.payments.orEmpty().filter { it.paidTo == address }.map(ContactPayment::Private)
    return (core.map(ContactPayment::Core) + private).sortedByDescending { it.at ?: Long.MIN_VALUE }
}

/** Shown where a private payment can be missing because the wallet cannot name its contact. */
internal const val UNKNOWN_CONTACT_NOTE =
    "Private payments may be missing here: at least one arrived at an address this identity gave a contact, and " +
        "the contact requests read so far do not say which."

/**
 * Whether the wallet left a payment out, of the list and of the sum of what
 * contacts paid: it cannot name its contact, and without the proof of the account
 * nothing else says that it is the identity's.
 */
internal val ReceivedShieldedPayments.leavesPaymentsOut: Boolean
    get() = isEstablished && !isAccountProved && !isEveryContactKnown

/** What contacts paid privately and is not spent. Never less than it is without saying so. */
internal fun fromContactsText(received: ReceivedShieldedPayments): String {
    val credits = received.unspentFromContacts
    return when {
        !received.isEstablished || (received.leavesPaymentsOut && credits == 0L) -> "Not known yet"
        received.leavesPaymentsOut -> "At least ${formatCreditsExact(credits)}"
        else -> formatCreditsExact(credits)
    }
}

/** Shown with a private payment that its receiver cannot use alone. */
internal const val NEEDS_OTHERS_NOTE =
    "This is not more than the fee of a private payment, so it cannot be spent on its own."

/** Shown on a contact's page, whose list has only the private payments that were received. */
internal const val SENT_PRIVATELY_NOTE = "Private payments you sent are listed in Shielded Activity only."

/** Where a received private payment arrived, for a row of Shielded Activity. */
internal data class PrivatePaymentOrigin(
    val paidTo: PaidShieldedAddress,
    /** The identity that received it. */
    val identityName: String,
    /** The contact, where [paidTo] names one. */
    val contactName: String?,
) {
    /** It says whose address was paid. That is not who paid: anyone who knows the address can. */
    val text: String
        get() = when (paidTo) {
            is PaidShieldedAddress.OfContact -> "At the private address $identityName gave $contactName"
            PaidShieldedAddress.OfUnknownContact ->
                "At a private address $identityName gave a contact. The contact requests read so far do not say which."
            PaidShieldedAddress.Other -> "At the private address of $identityName"
        }
}

/**
 * The origin of each private payment that [identities] (lowercase hex id to name)
 * received, by its note commitment in lowercase hex. An identity that cannot be
 * read is left out. A busy wallet fails the whole read, to be made again.
 */
internal suspend fun privatePaymentOrigins(
    identities: Map<String, String>,
    read: suspend (identityId: ByteArray) -> ReceivedShieldedPayments,
    contactName: suspend (identityId: ByteArray, contactId: ByteArray) -> String,
): Map<String, PrivatePaymentOrigin> = buildMap {
    for ((identityIdHex, identityName) in identities) {
        val identityId = identityIdHex.hexToBytes()
        val received = try {
            read(identityId)
        } catch (e: CancellationException) {
            throw e
        } catch (e: DashSdkError.PlatformWallet.ShieldedBalanceBusy) {
            throw e
        } catch (e: Exception) {
            Log.w("Shielded", "Could not read the private payments of an identity", e)
            continue
        }
        val names = mutableMapOf<PaidShieldedAddress, String>()
        for (payment in received.payments) {
            val paidTo = payment.paidTo
            val name = (paidTo as? PaidShieldedAddress.OfContact)?.let {
                names.getOrPut(it) { contactName(identityId, it.contactId) }
            }
            put(payment.noteCommitment.toHex(), PrivatePaymentOrigin(paidTo, identityName, name))
        }
    }
}

/**
 * The origin of the payment [row] stands for, null for any other row. A row that
 * an older version made of several payments has one only where that of each is
 * known and they are all the same.
 */
internal fun Map<String, PrivatePaymentOrigin>.of(row: ShieldedActivityEntity): PrivatePaymentOrigin? {
    if (row.kindTag != KIND_RECEIVED) return null
    return row.noteCmxs.asList().chunked(NOTE_COMMITMENT_BYTES)
        .map { this[it.toByteArray().toHex()] }
        .distinct().singleOrNull()
}

/** The alias of [contactId] in [rows], the contact requests of one identity on every network. */
internal fun contactAlias(rows: List<DashpayContactRequestEntity>, network: Network, contactId: ByteArray): String? =
    rows.filter { it.networkRaw == network.ffiValue && it.contactIdentityId.contentEquals(contactId) }
        .firstNotNullOfOrNull { it.contactAlias }

/** `ShieldedActivityKind::Received`. */
internal const val KIND_RECEIVED = 2

private const val NOTE_COMMITMENT_BYTES = 32

/**
 * What the app calls the contact [contactId] of the identity [identityId] of
 * [wallet] in a sentence.
 *
 * The wallet, which belongs to one [network], says the name in the profile. The
 * alias comes from the stored rows of that network, as the SDK has no read for it:
 * the same two identities can be contacts on another network too.
 */
internal suspend fun AppContainer.contactNameInText(
    network: Network,
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    contactId: ByteArray,
): String {
    val rows = database.dashpayDao().observeContactRequests(identityId).first()
    val profile = try {
        wallet.dashpay.getContactProfile(identityId, contactId)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Log.w("Shielded", "Could not read the profile of a contact", e)
        null
    }
    return dashPayContactNameInText(
        contactId = contactId,
        alias = contactAlias(rows, network, contactId),
        profileDisplayName = parseDashPayProfile(profile)?.displayName,
        dpnsLabel = dashPayContactMetaStore.dpnsHint(network, identityId, contactId),
    )
}
