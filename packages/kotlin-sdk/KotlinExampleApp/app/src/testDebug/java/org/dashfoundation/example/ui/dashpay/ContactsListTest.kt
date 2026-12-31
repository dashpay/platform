package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.neverEqualPolicy
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The open Contacts list while the stored profile, DPNS name or channel state of a contact changes. */
@RunWith(RobolectricTestRunner::class)
class ContactsListTest {

    @get:Rule
    val compose = createComposeRule()

    private val contact = EstablishedContact(
        contactId = ByteArray(32) { (it + 1).toByte() },
        displayName = "Robert",
        avatarUrl = null,
        dpnsName = "bob.dash",
        paymentChannelBroken = false,
    )

    /** The screen builds a new list on every change of what is stored, so each one reaches the composition. */
    private var established by mutableStateOf(listOf(contact), neverEqualPolicy())
    private var searchText by mutableStateOf("")

    private fun showList() = compose.setContent {
        val contacts = rememberSearchedContacts(established, searchText)
        LazyColumn { contactItems(contacts) {} }
    }

    private fun store(changed: EstablishedContact) = compose.runOnIdle { established = listOf(changed) }

    @Test
    fun should_differ_when_anything_the_row_shows_changed() {
        assertEquals(contact, contact.copy())
        assertNotEquals(contact, contact.copy(displayName = "Bobby"))
        assertNotEquals(contact, contact.copy(avatarUrl = "https://example.org/bob.png"))
        assertNotEquals(contact, contact.copy(dpnsName = "bobby.dash"))
        assertNotEquals(contact, contact.copy(paymentChannelBroken = true))
    }

    @Test
    fun should_show_a_changed_name_dpns_name_and_channel_mark_in_the_open_list() {
        showList()
        compose.onNodeWithText("Robert").assertIsDisplayed()

        store(contact.copy(displayName = "Bobby"))
        compose.onNodeWithText("Bobby").assertIsDisplayed()
        compose.onNodeWithText("Robert").assertDoesNotExist()

        store(contact.copy(dpnsName = "bobby.dash"))
        compose.onNodeWithText("bobby.dash").assertIsDisplayed()

        compose.onNodeWithContentDescription("Payment channel broken").assertDoesNotExist()
        store(contact.copy(paymentChannelBroken = true))
        compose.onNodeWithContentDescription("Payment channel broken").assertIsDisplayed()
    }

    @Test
    fun should_follow_a_changed_name_in_a_searched_list() {
        searchText = "bob"
        val named = contact.copy(displayName = "Bob", dpnsName = null)
        established = listOf(named)
        showList()
        compose.onNodeWithText("Bob").assertIsDisplayed()

        store(named.copy(displayName = "Bobby"))
        compose.onNodeWithText("Bobby").assertIsDisplayed()

        // It no longer matches, and does again
        store(named.copy(displayName = "Alice"))
        compose.onNodeWithText("Alice").assertDoesNotExist()
        compose.onNodeWithText("Bobby").assertDoesNotExist()
        store(named.copy(displayName = "Bob the second"))
        compose.onNodeWithText("Bob the second").assertIsDisplayed()
    }
}
