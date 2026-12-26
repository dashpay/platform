package org.dashfoundation.example.ui.wallet

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.example.navigation.SendTransaction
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

    /** As after the app was ended by the system and the form came back: the wallet has not read it again. */
    @Test
    fun `should pay nothing when the contact's address cannot be read again`() = runTest {
        assertEquals(ContactPaymentRefusal.ADDRESS_NOT_KNOWN, contactPaymentRefusal(address) { null })
        assertEquals(
            ContactPaymentRefusal.ADDRESS_NOT_KNOWN,
            contactPaymentRefusal(address) { throw DashSdkError.PlatformWallet.WalletOperation("read failed") },
        )
    }
}
