package org.dashfoundation.example.ui.wallet

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.LatestContactRequest.KEY_EXCHANGE
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.navigation.SendTransaction
import org.dashfoundation.example.ui.dashpay.ContactRequestReadState
import org.dashfoundation.example.ui.dashpay.confirmedPrivateAddress
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The contact a shielded transfer pays (TEST_PLAN DP-66), and that an old address of it is never paid. */
class ContactPaymentTest {

    private val address = ByteArray(43) { it.toByte() }
    private val newer = ByteArray(43) { (it + 1).toByte() }

    @Test
    fun `should pay the contact its page names, and nobody from the wallet's own page`() {
        assertEquals(PaidContact("aa", "01", "bob"), PaidContact.of(SendTransaction("ff", "aa", "01", "bob")))
        assertNull(PaidContact.of(SendTransaction("ff")))
        assertNull(PaidContact.of(SendTransaction("ff", identityIdHex = "aa")))
        assertEquals("a name is never missing", PaidContact("aa", "01", "01"), PaidContact.of(SendTransaction("ff", "aa", "01")))
    }

    @Test
    fun `should pay while the contact's address is the one the screen opened with`() = runTest {
        assertNull(contactPaymentRefusal(address) { address.copyOf() })
    }

    @Test
    fun `should pay nothing once the contact gave a newer address`() = runTest {
        val refusal = contactPaymentRefusal(address) { newer }
        assertEquals(ContactPaymentRefusal.ADDRESS_CHANGED, refusal)
        assertEquals(
            "This contact has given a newer private address since this screen was opened, so nothing was sent. " +
                "Open it again to pay the new one.",
            refusal?.message,
        )
        assertEquals("dashpay.detail.payPrivately.addressChanged", refusal?.testTag)
    }

    /**
     * As after the system ended the app and the form came back with its address: the wallet has the
     * same one stored, but nothing was read since.
     */
    @Test
    fun `should not pay a stored address that no read since the start confirmed`() = runTest {
        val latest = LatestContactRequests(KEY_EXCHANGE, KEY_EXCHANGE, KeyExchangeRotation.POSSIBLE)
        val stored = Dashpay.PrivateContactInfo(receivedPrivately = true, sentPrivately = true, shieldedAddress = address)
        suspend fun refusal(read: ContactRequestReadState, latest: LatestContactRequests?) =
            contactPaymentRefusal(address) { confirmedPrivateAddress(read, { latest }, { stored }) }

        assertNull(refusal(ContactRequestReadState.Complete, latest))
        for (read in listOf(
            ContactRequestReadState.NotRead,
            ContactRequestReadState.Reading,
            ContactRequestReadState.Incomplete("no node answered", hasFailed = true),
        )) {
            assertEquals("$read", ContactPaymentRefusal.ADDRESS_NOT_KNOWN, refusal(read, latest))
        }
        for (answer in listOf(null, latest.copy(rotation = KeyExchangeRotation.NOT_READ_YET))) {
            assertEquals(
                "$answer",
                ContactPaymentRefusal.ADDRESS_NOT_KNOWN,
                refusal(ContactRequestReadState.Complete, answer),
            )
        }
    }

    /** The address must be no older than the answer that confirms it. */
    @Test
    fun `should take the address after the wallet said that all is read`() = runTest {
        val order = mutableListOf<String>()
        confirmedPrivateAddress(
            ContactRequestReadState.Complete,
            readLatest = { order += "latest"; null },
            readContact = { order += "address"; null },
        )
        assertEquals(listOf("latest", "address"), order)
    }

    @Test
    fun `should pay nothing when the contact's address cannot be read again`() = runTest {
        assertEquals(ContactPaymentRefusal.ADDRESS_NOT_KNOWN, contactPaymentRefusal(address) { null })
        assertEquals(
            ContactPaymentRefusal.ADDRESS_NOT_KNOWN,
            contactPaymentRefusal(address) { throw DashSdkError.PlatformWallet.WalletOperation("read failed") },
        )
    }
}
