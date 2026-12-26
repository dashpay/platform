package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.example.util.DashAddress
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The recipient and the source of a payment that was opened from a contact's page (TEST_PLAN DP-66). */
@RunWith(RobolectricTestRunner::class)
class ContactPaymentSectionTest {

    @get:Rule
    val compose = createComposeRule()

    private val bob = PaidContact("aa", "01", "bob")
    private val address = DashAddress.encodeOrchard(ByteArray(43) { it.toByte() }, Network.TESTNET)!!

    /** Nothing there takes text or a scanned code. */
    @Test
    fun `should show the contact and its address, and let nobody change them`() {
        compose.setContent {
            Column {
                ContactRecipientSection(bob, address, isRead = true)
                ContactSourceSection()
            }
        }
        compose.onNodeWithTag("send.contact.name").assertTextContains("bob")
        compose.onNodeWithTag("send.contact.address").assertTextEquals(address)
        compose.onNodeWithTag("send.contact.source").assertTextContains("Shielded")
        compose.onNodeWithTag("send.recipientField").assertDoesNotExist()
        compose.onNodeWithTag("send.scanQrButton").assertDoesNotExist()
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.SetText)).assertCountEquals(0)
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.OnClick)).assertCountEquals(0)
    }

    @Test
    fun `should say when the address is not known`() {
        compose.setContent { ContactRecipientSection(bob, address = null, isRead = true) }
        compose.onNodeWithTag("send.contact.notKnown")
            .assertTextEquals(ContactPaymentRefusal.ADDRESS_NOT_KNOWN.message)
        compose.onNodeWithTag("send.contact.address").assertDoesNotExist()
    }

    @Test
    fun `should tell a newer address by its own tag, and close with it`() {
        var closed = 0
        compose.setContent { ContactPaymentRefusalDialog(ContactPaymentRefusal.ADDRESS_CHANGED) { closed++ } }
        compose.onNodeWithTag("dashpay.detail.payPrivately.addressChanged").assertIsDisplayed()
        compose.onNodeWithText("OK").performClick()
        assertEquals(1, closed)
    }
}
