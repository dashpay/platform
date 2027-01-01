package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.nio.ByteBuffer

/**
 * The BLOB of `FundingNative.receivedShieldedPayments`, whose bytes
 * `should_lay_out_received_payments_as_the_jvm_reads_them` pins on the Rust side.
 */
class ReceivedShieldedPaymentsTest {
    private val commitment = ByteArray(32) { 0xC1.toByte() }
    private val contact = ByteArray(32) { 0x22 }

    private fun header(established: Int, proved: Int, fee: Long, count: Int, contactsKnown: Int = 1): ByteArray =
        ByteBuffer.allocate(31)
            .put(established.toByte()).put(proved.toByte()).put(contactsKnown.toByte())
            .putLong(fee).putLong(6).putLong(7).putInt(count)
            .array()

    private fun row(
        paidTo: Int,
        contactId: ByteArray = ByteArray(32),
        firstSeenMs: Long = 0,
        spent: Int = 0,
        needsOthers: Int = 0,
        credits: Long = 123_000_000,
    ): ByteArray = ByteBuffer.allocate(91)
        .put(commitment).put(paidTo.toByte()).put(contactId)
        .putLong(credits).putLong(77).putLong(firstSeenMs)
        .put(spent.toByte()).put(needsOthers.toByte())
        .array()

    private fun payment(
        paidTo: PaidShieldedAddress,
        firstSeenMs: Long? = null,
        spent: Boolean = false,
        needsOthers: Boolean = false,
    ) = ReceivedShieldedPayment(commitment, paidTo, 123_000_000, 77, firstSeenMs, spent, needsOthers)

    @Test
    fun shouldReadEachPaymentWithWhomItsAddressWasGivenTo() {
        val blob = header(established = 1, proved = 1, fee = 5, count = 3) +
            row(paidTo = 1, contactId = contact, firstSeenMs = 1_700, spent = 1, needsOthers = 1) +
            row(paidTo = 2) +
            row(paidTo = 0, needsOthers = 1)
        assertEquals(
            ReceivedShieldedPayments(
                isEstablished = true,
                isAccountProved = true,
                isEveryContactKnown = true,
                loneTransferFee = 5,
                movableCredits = 6,
                unspentFromContacts = 7,
                payments = listOf(
                    payment(PaidShieldedAddress.OfContact(contact), 1_700, spent = true, needsOthers = true),
                    payment(PaidShieldedAddress.OfUnknownContact),
                    payment(PaidShieldedAddress.Other, needsOthers = true),
                ),
            ),
            decodeReceivedShieldedPayments(blob),
        )
    }

    @Test
    fun shouldTellAnAccountThatWasNotReadFromAnEmptyOne() {
        assertEquals(
            ReceivedShieldedPayments(
                isEstablished = false, isAccountProved = false, isEveryContactKnown = false, 5, 6, 7,
                payments = emptyList(),
            ),
            decodeReceivedShieldedPayments(
                header(established = 0, proved = 0, fee = 5, count = 0, contactsKnown = 0),
            ),
        )
    }

    @Test
    fun shouldRefuseABlobItCannotReadExactly() {
        val one = header(established = 1, proved = 1, fee = 5, count = 1)
        val malformed = listOf(
            // A kind of address and flags this build does not know.
            one + row(paidTo = 3),
            one + row(paidTo = 0, spent = 2),
            header(established = 2, proved = 0, fee = 5, count = 0),
            header(established = 1, proved = 0, fee = 5, count = 0, contactsKnown = 2),
            // Credits past what a Long carries.
            one + row(paidTo = 0, credits = -1),
            one,
            one + row(paidTo = 0) + byteArrayOf(0),
            ByteArray(0),
        )
        for (blob in malformed) {
            assertThrows(DashSdkError.SerializationError::class.java) { decodeReceivedShieldedPayments(blob) }
        }
    }

    @Test
    fun shouldKeepTheBytesItWasBuiltWith() {
        val id = contact.copyOf()
        val address = PaidShieldedAddress.OfContact(id)
        id[0] = 9
        address.contactId[1] = 9
        assertEquals(PaidShieldedAddress.OfContact(contact), address)
        assertNotEquals(PaidShieldedAddress.OfContact(id), address)
        val noted = commitment.copyOf()
        val payment = ReceivedShieldedPayment(noted, address, 1, 2, null, false, false)
        noted[0] = 9
        payment.noteCommitment[1] = 9
        assertEquals(ReceivedShieldedPayment(commitment, address, 1, 2, null, false, false), payment)
    }
}
