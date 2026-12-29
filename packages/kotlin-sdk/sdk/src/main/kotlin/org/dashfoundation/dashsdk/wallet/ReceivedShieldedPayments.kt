package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.BlobReader
import org.dashfoundation.dashsdk.persistence.toHex

/**
 * Whom the identity gave the address a payment was paid to. It names who was
 * given the address, not who paid: anyone who has learned an address can pay it.
 */
sealed interface PaidShieldedAddress {
    /**
     * An address no contact request carried, as the one the identity's profile
     * publishes: a tip.
     */
    data object Other : PaidShieldedAddress

    /** The address the identity gave the contact [contactId]. */
    class OfContact(contactId: ByteArray) : PaidShieldedAddress {
        private val id = contactId.copyOf()

        /** The contact's 32-byte identity id. */
        val contactId: ByteArray get() = id.copyOf()

        override fun equals(other: Any?): Boolean = other is OfContact && id.contentEquals(other.id)

        override fun hashCode(): Int = id.contentHashCode()

        override fun toString(): String = "OfContact(contactId=${id.toHex()})"
    }

    /**
     * An address the identity gave a contact, which the wallet cannot name: the
     * requests the identity sent were not all read since the app started, or a
     * newer request took the place of the one that carried it.
     */
    data object OfUnknownContact : PaidShieldedAddress
}

/** One payment an identity received in its own shielded account. */
class ReceivedShieldedPayment(
    noteCommitment: ByteArray,
    /** Whom the address it was paid to was given to. */
    val paidTo: PaidShieldedAddress,
    /** What was paid, in credits. */
    val credits: Long,
    /**
     * The height the scan had reached when it found the payment. The payment is
     * in that block or an earlier one: not the height it was made at.
     */
    val seenAtHeight: Long,
    /**
     * When the wallet first saw the payment, in milliseconds since the Unix
     * epoch; null when it does not know, as for what a restored wallet's first
     * scan finds.
     */
    val firstSeenMs: Long?,
    /** Whether the scan saw it spent. */
    val isSpent: Boolean,
    /**
     * Whether it cannot be spent on its own: a shielded transfer of it alone
     * would cost at least what it holds.
     */
    val needsOthersToSpend: Boolean,
) {
    private val commitment = noteCommitment.copyOf()

    /**
     * The 32-byte commitment of the note that holds the payment: one of the
     * `noteCmxs` of its shielded activity row.
     */
    val noteCommitment: ByteArray get() = commitment.copyOf()

    override fun equals(other: Any?): Boolean =
        other is ReceivedShieldedPayment && commitment.contentEquals(other.commitment) &&
            fields() == other.fields()

    override fun hashCode(): Int = 31 * commitment.contentHashCode() + fields().hashCode()

    override fun toString(): String =
        "ReceivedShieldedPayment(noteCommitment=${commitment.toHex()}, paidTo=$paidTo, " +
            "credits=$credits, seenAtHeight=$seenAtHeight, firstSeenMs=$firstSeenMs, " +
            "isSpent=$isSpent, needsOthersToSpend=$needsOthersToSpend)"

    private fun fields() =
        listOf(paidTo, credits, seenAtHeight, firstSeenMs, isSpent, needsOthersToSpend)
}

/**
 * The shielded payments an identity received
 * ([PlatformWalletManager.receivedShieldedPayments]).
 */
data class ReceivedShieldedPayments(
    /**
     * Whether the account was scanned or restored. Until it was, an empty list
     * does not mean that nothing was received.
     */
    val isEstablished: Boolean,
    /**
     * Whether the seed proved in this session that the account is the identity's
     * ([PlatformWalletManager.prepareShieldedIdentityAddress]). Until it did, only
     * the payments to a known contact's address are listed.
     */
    val isAccountProved: Boolean,
    /**
     * Whether the wallet can name the contact of every payment it found to an
     * address given to one. While it cannot, a contact may have paid more than the
     * payments listed as theirs: the others are listed as
     * [PaidShieldedAddress.OfUnknownContact], and left out while the account is not
     * proved. So do not say then that a contact paid nothing.
     */
    val isEveryContactKnown: Boolean,
    /**
     * The fee, in credits, of a shielded transfer that spends one payment: what
     * [ReceivedShieldedPayment.needsOthersToSpend] compares with.
     */
    val loneTransferFee: Long,
    /**
     * What a shielded transfer of all the account can send now would deliver, in
     * credits, its fee taken: 0 when the fee takes all of it, when pending spends
     * hold the notes, and while the account is not proved. Plan the transfer
     * ([PlatformWalletManager.shieldedPlanSpend]) for the exact amount and fee to
     * confirm.
     *
     * Priced, as [loneTransferFee] is, at the protocol version the SDK builds at.
     * While the network is verified to run another one (a pinned SDK, or a network
     * newer than this SDK), a plan or a spend of it is refused with nothing sent.
     */
    val movableCredits: Long,
    /**
     * The credits of the listed payments to an address given to a contact that
     * are not spent.
     */
    val unspentFromContacts: Long,
    /** The payments, the one found last in the note tree first. */
    val payments: List<ReceivedShieldedPayment>,
)

private const val BYTES_32 = 32

/**
 * Decode the BLOB `FundingNative.receivedShieldedPayments` returns (layout in
 * `rs-unified-sdk-jni/src/funding.rs`). A kind of address or a flag this build
 * does not know fails the read instead of reading as another one.
 */
internal fun decodeReceivedShieldedPayments(blob: ByteArray): ReceivedShieldedPayments {
    val reader = BlobReader(blob, "received shielded payments")
    val isEstablished = reader.flag()
    val isAccountProved = reader.flag()
    val isEveryContactKnown = reader.flag()
    val loneTransferFee = reader.u64()
    val movableCredits = reader.u64()
    val unspentFromContacts = reader.u64()
    val payments = List(reader.count()) { reader.receivedShieldedPayment() }
    reader.finish()
    return ReceivedShieldedPayments(
        isEstablished,
        isAccountProved,
        isEveryContactKnown,
        loneTransferFee,
        movableCredits,
        unspentFromContacts,
        payments,
    )
}

private fun BlobReader.receivedShieldedPayment(): ReceivedShieldedPayment {
    val noteCommitment = fixed(BYTES_32)
    val paidTo = u8()
    val contactId = fixed(BYTES_32)
    return ReceivedShieldedPayment(
        noteCommitment = noteCommitment,
        paidTo = when (paidTo) {
            0 -> PaidShieldedAddress.Other
            1 -> PaidShieldedAddress.OfContact(contactId)
            2 -> PaidShieldedAddress.OfUnknownContact
            else -> throw DashSdkError.SerializationError("Unknown paid shielded address $paidTo")
        },
        credits = u64(),
        seenAtHeight = u64(),
        firstSeenMs = u64().takeIf { it > 0 },
        isSpent = flag(),
        needsOthersToSpend = flag(),
    )
}

private fun BlobReader.flag(): Boolean = when (val flag = u8()) {
    0 -> false
    1 -> true
    else -> throw DashSdkError.SerializationError("Unknown received shielded payment flag $flag")
}
