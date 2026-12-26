package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Whether a contact's page offers to pay it at the private address its request carries (TEST_PLAN DP-66). */
@RunWith(RobolectricTestRunner::class)
class PayPrivatelySectionTest {

    @get:Rule
    val compose = createComposeRule()

    private var state by mutableStateOf<PayPrivatelyState?>(null)
    private var payments = 0
    private var reads = 0

    private val withAddress = contact(ByteArray(43) { 1 })
    private val withoutAddress = contact(null)

    private fun contact(address: ByteArray?, receivedPrivately: Boolean = true) =
        Dashpay.PrivateContactInfo(receivedPrivately, sentPrivately = true, shieldedAddress = address)

    private val readStates = listOf(
        ContactRequestReadState.NotRead,
        ContactRequestReadState.Reading,
        ContactRequestReadState.Incomplete("no node answered", hasFailed = true),
        ContactRequestReadState.Complete,
    )

    private fun show(contact: Dashpay.PrivateContactInfo?, read: ContactRequestReadState) {
        state = PayPrivatelyState.of(contact, read)
        compose.waitForIdle()
    }

    private fun setContent() = compose.setContent {
        PayPrivatelySection(state, onPay = { payments++ }, onRead = { reads++ })
    }

    private fun node(tag: String = "") = compose.onNodeWithTag("dashpay.detail.payPrivately$tag")

    /** The wallet holds an address only once it was read since the start, so it is known whatever a later read does. */
    @Test
    fun `should offer to pay a contact whose address is known`() {
        setContent()
        for (read in readStates) {
            show(withAddress, read)
            node().assertIsDisplayed()
            compose.onNodeWithText(
                "Paid from this wallet's shielded balance to the private address this contact gave you.",
            ).assertIsDisplayed()
            for (other in listOf(".none", ".notRead", ".read")) node(other).assertDoesNotExist()
        }
        assertEquals("the page pays nothing by itself", 0, payments)
        node().performClick()
        assertEquals(1, payments)
    }

    @Test
    fun `should say only after a complete read that a contact gave no address`() {
        setContent()
        show(withoutAddress, ContactRequestReadState.Complete)
        node(".none").assertTextEquals("This contact gave no private address, so it cannot be paid privately.")
        for (other in listOf("", ".notRead", ".read")) node(other).assertDoesNotExist()

        for (read in readStates - ContactRequestReadState.Complete) {
            show(withoutAddress, read)
            node(".none").assertDoesNotExist()
            node().assertDoesNotExist()
        }
    }

    @Test
    fun `should offer the read while nothing was read since the start`() {
        setContent()
        show(withoutAddress, ContactRequestReadState.NotRead)
        node(".notRead").assertTextEquals(
            "Not read yet. This contact's private address is read with the contact requests, and that has not " +
                "happened since the app was started.",
        )
        node(".read").assertTextEquals("Read now").performClick()
        assertEquals(1, reads)

        show(withoutAddress, ContactRequestReadState.Reading)
        node(".reading").assertIsDisplayed()
        node(".read").assertDoesNotExist()
    }

    @Test
    fun `should say why a read failed, with another one beside it`() {
        setContent()
        val failure = "Contact requests could not be read, so this list may be incomplete. no node answered"
        show(withoutAddress, ContactRequestReadState.Incomplete(failure, hasFailed = true))
        node(".readFailed").assertTextContains(failure)
        node(".read").assertTextEquals("Read again").performClick()
        assertEquals(1, reads)
    }

    /**
     * An older public request can carry an address too, which this app cannot read
     * (dashpay.contact_request_shielded_address in the parity manifest). So nothing is
     * said of such a contact: "gave no address" could be wrong.
     */
    @Test
    fun `should say nothing of a contact whose request came publicly`() {
        for (read in readStates) {
            assertNull(PayPrivatelyState.of(contact(null, receivedPrivately = false), read))
            assertNull("the wallet knows of no private request", PayPrivatelyState.of(null, read))
        }
    }
}
