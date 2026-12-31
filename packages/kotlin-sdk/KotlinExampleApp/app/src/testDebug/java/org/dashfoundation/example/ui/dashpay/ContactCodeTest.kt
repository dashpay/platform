package org.dashfoundation.example.ui.dashpay

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import java.util.Locale
import java.util.TimeZone
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.tokens.ContactCodeKind
import org.dashfoundation.dashsdk.tokens.ShownContactCode
import org.dashfoundation.example.util.toHex
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The contact code an identity shows, and the requests that came from it. */
@RunWith(RobolectricTestRunner::class)
class ContactCodeTest {

    @get:Rule
    val compose = createComposeRule()

    private val zone = TimeZone.getDefault()
    private val locale = Locale.getDefault()

    @Before
    fun setTheClock() {
        TimeZone.setDefault(TimeZone.getTimeZone("UTC"))
        Locale.setDefault(Locale.UK)
    }

    @After
    fun resetTheClock() {
        TimeZone.setDefault(zone)
        Locale.setDefault(locale)
    }

    /** Valid until 2026-12-26, 00:00 UTC. */
    private fun show(kind: ContactCodeKind, recorded: Boolean) = compose.setContent {
        ShownContactCodeContent(ShownContactCode("dash:?du=bob&dapk=x", kind, 1_798_243_200, recorded), qr = null)
    }

    private fun assertNoRecordLine() = compose.onNodeWithTag("dashpay.profile.qrNotRecorded").assertDoesNotExist()

    @Test
    fun `should show a code for requests through a key exchange with what a scan of it does`() {
        show(ContactCodeKind.KEY_EXCHANGE_REQUEST, recorded = true)
        compose.onNodeWithTag("dashpay.profile.qrKind").assertTextEquals(
            "Scan to send me a private contact request. Requests that came from your code are shown first, and nothing " +
                "is paid without a tap.",
        )
        compose.onNodeWithTag("dashpay.profile.qrValidUntil").assertTextEquals("Valid until 00:00.")
        compose.onNodeWithTag("dashpay.profile.qrURI").assertTextEquals("dash:?du=bob&dapk=x")
        assertNoRecordLine()
    }

    /** The code works all the same, so it is shown. */
    @Test
    fun `should say of a code without a record that its requests arrive as ordinary ones here`() {
        show(ContactCodeKind.KEY_EXCHANGE_REQUEST, recorded = false)
        compose.onNodeWithTag("dashpay.profile.qrURI").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.profile.qrKind")
            .assertTextEquals("Scan to send me a private contact request. Nothing is paid without a tap.")
        compose.onNodeWithTag("dashpay.profile.qrNotRecorded")
            .assertTextContains("requests from it will arrive as ordinary ones", substring = true)
    }

    /** It never has a record, so none is missing. */
    @Test
    fun `should show a code for the older requests with the text it had`() {
        show(ContactCodeKind.OLDER_REQUEST, recorded = false)
        compose.onNodeWithTag("dashpay.profile.qrKind")
            .assertTextEquals("Scan to send me a contact request — auto-accepted for 1 hour.")
        assertNoRecordLine()
    }

    /** A username can move, and the code is scanned again then: the same name, and somebody else to pay for. */
    @Test
    fun `should tell two owners of the same username apart in the question before a request is paid for`() {
        fun question(id: Int) =
            questionAbout(ScannedOwner("carol", ByteArray(32) { id.toByte() }.toHex(), "dash:?du=carol&dapk=x"))
        assertEquals(
            "This request is private and paid from this wallet's shielded balance. Nothing on chain names either of " +
                "you. carol (identity 4vJ9JU1bJJE9…) has to accept it.",
            question(1),
        )
        assertNotEquals(question(1), question(2))
    }

    /** It has a key in it, and a text of these can end up in a log. */
    @Test
    fun `should leave the code out of what holds it`() {
        val code = "dash:?du=carol&dapk=x"
        val request = ContactRequestCoordinator.Request(ContactRequestCoordinator.Kind.FIRST, "carol", code = code)
        for (holder in listOf(ScannedOwner("carol", "0a", code), request)) {
            assertFalse("$holder", holder.toString().contains("dapk"))
            assertTrue("$holder", holder.toString().contains("carol"))
        }
    }

    private fun row(id: Int, name: String) =
        RequestRowItem(ByteArray(32) { id.toByte() }, name, avatarUrl = null, createdAtMillis = 0)

    private fun showRow(isFromCode: Boolean) = compose.setContent {
        IncomingRequestRow(
            item = row(1, "bob"),
            isFromCode = isFromCode,
            state = IncomingRequestState(
                offersAnswer = true,
                isBusy = false,
                running = null,
                message = null,
                isError = false,
                sync = null,
            ),
            isSyncing = false,
            noShieldedAddress = false,
            onNoShieldedAddressChange = {},
            onAccept = {},
            onIgnore = {},
            onSync = {},
        )
    }

    /** It waits for the same tap as any other. */
    @Test
    fun `should mark a request that came from the code, and wait for a tap on it`() {
        showRow(isFromCode = true)
        compose.onNodeWithTag("dashpay.request.fromCode").assertTextEquals("From your code")
        compose.onNodeWithTag("dashpay.request.accept").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.request.ignore").assertIsDisplayed()
    }

    @Test
    fun `should not mark any other request`() {
        showRow(isFromCode = false)
        compose.onNodeWithTag("dashpay.request.fromCode").assertDoesNotExist()
    }

    /** The list is newest first already, and the wallet's order says nothing of time. */
    @Test
    fun `should show the requests from the code first, each group in the order it had`() {
        val rows = listOf(row(4, "newest"), row(3, "from code"), row(2, "older"), row(1, "oldest from code"))
        val fromCode = listOf(rows[3], rows[1]).mapTo(mutableSetOf()) { it.contactId.toHex() }
        assertEquals(
            listOf("from code", "oldest from code", "newest", "older"),
            rows.fromCodeFirst(fromCode).map { it.displayName },
        )
        assertEquals(rows, rows.fromCodeFirst(setOf("ff".repeat(32))))
    }

    /** Then every request is an ordinary one. It is no error, and nothing to warn about. */
    @Test
    fun `should mark none where the wallet cannot say`() = runTest {
        assertEquals(setOf("01".repeat(32)), requestsFromCode { listOf(ByteArray(32) { 1 }) })
        assertEquals(emptySet<String>(), requestsFromCode { throw IllegalStateException("the store is closed") })
        assertEquals(emptySet<String>(), requestsFromCode(wallet = null, identityId = ByteArray(32)))
        assertThrows(CancellationException::class.java) {
            kotlinx.coroutines.runBlocking { requestsFromCode { throw CancellationException("the screen was left") } }
        }
    }
}
