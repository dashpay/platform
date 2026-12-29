package org.dashfoundation.example.ui.shielded

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity
import org.dashfoundation.dashsdk.wallet.PaidShieldedAddress
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayment
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.toHex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.util.Date

/** What the app makes of the private payments an identity received (TEST_PLAN DP-69). */
@RunWith(RobolectricTestRunner::class)
class ReceivedPrivatePaymentsTest {

    private val alice = id(1)
    private val bob = id(2)
    private val carol = id(3)

    private fun id(byte: Int) = ByteArray(32) { byte.toByte() }

    private fun payment(note: Int, paidTo: PaidShieldedAddress, seenAt: Long? = null) =
        ReceivedShieldedPayment(id(note), paidTo, credits = note.toLong(), 77, seenAt, false, false)

    private fun received(
        vararg payments: ReceivedShieldedPayment,
        isEstablished: Boolean = true,
        isAccountProved: Boolean = true,
        isEveryContactKnown: Boolean = true,
        unspentFromContacts: Long = 0,
    ) = ReceivedShieldedPayments(
        isEstablished, isAccountProved, isEveryContactKnown, 5, 0, unspentFromContacts, payments.toList(),
    )

    private fun core(txid: String, at: Long) = DashpayPaymentEntity(
        ownerIdentityId = alice,
        counterpartyIdentityId = bob,
        txid = txid,
        amountDuffs = 1,
        directionRaw = 1,
        statusRaw = 1,
        networkRaw = 1,
        createdAt = Date(at),
    )

    private fun row(kind: Int, vararg notes: Int, account: Int = 0) = ShieldedActivityEntity(
        walletId = id(9),
        accountIndex = account,
        entryId = id(8),
        kindTag = kind,
        direction = 0,
        status = 1,
        amount = 1,
        fee = 0,
        hasFee = false,
        blockHeight = 0,
        hasBlockHeight = false,
        createdAtMs = 0,
        noteCmxs = notes.map(::id).fold(ByteArray(0), ByteArray::plus),
    )

    @Test
    fun `should list the private payments of the contact alone among its Core payments, newest first`() {
        val toBob = PaidShieldedAddress.OfContact(bob)
        val newest = payment(11, toBob, seenAt = 30)
        val undated = payment(12, toBob)
        val payments = contactPayments(
            core = listOf(core("old", 10), core("new", 20)),
            received = received(
                undated,
                payment(13, PaidShieldedAddress.OfContact(carol), seenAt = 40),
                payment(14, PaidShieldedAddress.OfUnknownContact, seenAt = 40),
                payment(15, PaidShieldedAddress.Other, seenAt = 40),
                newest,
            ),
            contactId = bob,
        )
        assertEquals(
            listOf("private 11", "core new", "core old", "private 12"),
            payments.map {
                when (it) {
                    is ContactPayment.Core -> "core ${it.payment.txid}"
                    is ContactPayment.Private -> "private ${it.payment.credits}"
                }
            },
        )
    }

    @Test
    fun `should keep the last answer while the wallet is busy and drop it for a failure`() {
        val known = received(payment(11, PaidShieldedAddress.Other))
        val read = ReceivedPaymentsRead().applySuccess(known)
        assertNull(read.note)
        val busy = read.applyFailure(DashSdkError.PlatformWallet.ShieldedBalanceBusy("busy"))
        assertEquals(ReceivedPaymentsRead(known, isBusy = true), busy)
        assertEquals(read, busy.applySuccess(known))
        val failed = busy.applyFailure(DashSdkError.PlatformWallet.WalletOperation("no store"))
        assertEquals("Private payments could not be read: no store", failed.note)
        assertNull(failed.received)
        val again = failed.applyFailure(DashSdkError.PlatformWallet.ShieldedBalanceBusy("busy"))
        assertNull("it is read again, so the failure before says nothing any more", again.note)
        assertTrue(again.isBusy)
        assertEquals(
            "Private payments are not known yet. A shielded sync reads them.",
            ReceivedPaymentsRead(received(isEstablished = false)).note,
        )
    }

    /**
     * After a restart the wallet does not know the addresses of earlier requests until they are read.
     * Without the seed's proof it leaves a payment to one of them out altogether.
     */
    @Test
    fun `should not have every payment of a contact while the contact of one is not known`() {
        val note = "Private payments may be missing here: at least one arrived at an address this identity gave a " +
            "contact, and the contact requests read so far do not say which."
        for (unnamed in listOf(
            received(payment(13, PaidShieldedAddress.OfUnknownContact), isEveryContactKnown = false),
            received(isAccountProved = false, isEveryContactKnown = false),
        )) {
            val read = ReceivedPaymentsRead(unnamed)
            assertEquals(note, read.note)
            assertTrue(read.missesAContact)
            assertFalse(read.hasEveryPayment)
        }
        val all = ReceivedPaymentsRead(received(isAccountProved = false))
        assertNull(all.note)
        assertTrue(all.hasEveryPayment)
        val busy = all.applyFailure(DashSdkError.PlatformWallet.ShieldedBalanceBusy("busy"))
        assertFalse("what it left standing does not speak for what arrived since", busy.hasEveryPayment)
        for (unknown in listOf(ReceivedPaymentsRead(), ReceivedPaymentsRead(received(isEstablished = false)))) {
            assertFalse(unknown.hasEveryPayment)
            assertFalse("no read of the requests helps", unknown.missesAContact)
        }
    }

    @Test
    fun `should not give a sum from contacts as all of it while a payment is left out`() {
        fun text(credits: Long, proved: Boolean, known: Boolean, established: Boolean = true) = fromContactsText(
            received(
                isEstablished = established,
                isAccountProved = proved,
                isEveryContactKnown = known,
                unspentFromContacts = credits,
            ),
        )
        val sum = formatCreditsExact(123_000_000)
        assertEquals("At least $sum", text(123_000_000, proved = false, known = false))
        assertEquals("Not known yet", text(0, proved = false, known = false))
        assertEquals("a listed one is counted, known or not", sum, text(123_000_000, proved = true, known = false))
        assertEquals(formatCreditsExact(0), text(0, proved = false, known = true))
        assertEquals("Not known yet", text(0, proved = true, known = true, established = false))
    }

    @Test
    fun `should name whose address a received row was paid to, and nothing for another row`() = runBlocking {
        val asked = mutableListOf<String>()
        val origins = privatePaymentOrigins(
            identities = mapOf(alice.toHex() to "alice", carol.toHex() to "carol"),
            read = { identity ->
                if (identity.contentEquals(alice)) {
                    received(
                        payment(11, PaidShieldedAddress.OfContact(bob)),
                        payment(12, PaidShieldedAddress.OfContact(bob)),
                        payment(13, PaidShieldedAddress.OfUnknownContact),
                        payment(14, PaidShieldedAddress.Other),
                    )
                } else {
                    throw DashSdkError.NotFound("not held")
                }
            },
            contactName = { owner, contact ->
                asked += "${owner.toHex().take(2)} ${contact.toHex().take(2)}"
                "Bob"
            },
        )
        assertEquals(listOf("01 02"), asked)
        assertEquals("At the private address alice gave Bob", origins.of(row(KIND_RECEIVED, 11))?.text)
        // A row an older version made of several receipts
        assertEquals("At the private address alice gave Bob", origins.of(row(KIND_RECEIVED, 11, 12))?.text)
        assertNull("one of them can have arrived anywhere", origins.of(row(KIND_RECEIVED, 99, 12)))
        assertEquals(
            "At a private address alice gave a contact. The contact requests read so far do not say which.",
            origins.of(row(KIND_RECEIVED, 13))?.text,
        )
        assertEquals("At the private address of alice", origins.of(row(KIND_RECEIVED, 14))?.text)
        assertNull("a row of several has none where they differ", origins.of(row(KIND_RECEIVED, 11, 14)))
        assertNull(origins.of(row(KIND_RECEIVED, 99)))
        assertNull("a send's change", origins.of(row(kind = 3, 11)))
    }

    /** The same two identities can be contacts on two networks, with one alias on each. */
    @Test
    fun `should take the alias of a contact from the rows of the network alone`() {
        fun row(network: Network, contact: ByteArray, alias: String?) = DashpayContactRequestEntity(
            networkRaw = network.ffiValue,
            ownerIdentityId = alice,
            contactIdentityId = contact,
            isOutgoing = false,
            senderKeyIndex = 0,
            recipientKeyIndex = 0,
            accountReference = 0,
            encryptedPublicKey = ByteArray(0),
            coreHeightCreatedAt = 0,
            createdAtMillis = 0,
            contactAlias = alias,
        )
        val rows = listOf(
            row(Network.DEVNET, bob, "devnet Bob"),
            row(Network.TESTNET, carol, "Carol"),
            row(Network.TESTNET, bob, null),
            row(Network.TESTNET, bob, "Bob"),
        )
        assertEquals("Bob", contactAlias(rows, Network.TESTNET, bob))
        assertEquals("devnet Bob", contactAlias(rows, Network.DEVNET, bob))
        assertNull(contactAlias(rows, Network.MAINNET, bob))
    }

    @Test
    fun `should make the whole read again when the wallet is busy`() {
        assertThrows(DashSdkError.PlatformWallet.ShieldedBalanceBusy::class.java) {
            runBlocking {
                privatePaymentOrigins(
                    identities = mapOf(alice.toHex() to "alice"),
                    read = { throw DashSdkError.PlatformWallet.ShieldedBalanceBusy("busy") },
                    contactName = { _, _ -> "Bob" },
                )
            }
        }
    }

    /** Moving a private balance is a row of each account, and a list with one key twice crashes. */
    @Test
    fun `should give the two rows of a transfer within the wallet keys of their own`() {
        val identityAccount = 0x4000_0002
        assertNotEquals(
            activityRowKey(row(kind = 3, 11, account = identityAccount), "h"),
            activityRowKey(row(KIND_RECEIVED, 11), "h"),
        )
    }
}
