package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.KeyExchangeRotationState.Kind
import org.dashfoundation.example.ui.theme.ExampleTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * What a text about a contact request looks like. The app's green is read as
 * done, so it is for none of them: what was refused, may have been paid for or
 * could not be read has the error colour, and the rest is neutral.
 */
@RunWith(RobolectricTestRunner::class)
class ContactRequestTextColorsTest {

    @get:Rule
    val compose = createComposeRule()

    private lateinit var colors: ColorScheme
    private var shown by mutableStateOf<@Composable () -> Unit>({})

    private fun show(content: @Composable () -> Unit) {
        if (!::colors.isInitialized) {
            compose.setContent {
                ExampleTheme {
                    colors = MaterialTheme.colorScheme
                    key(shown) { shown() }
                }
            }
        }
        shown = content
        compose.waitForIdle()
    }

    private fun colorOf(tag: String): Color {
        val layouts = mutableListOf<TextLayoutResult>()
        compose.onNodeWithTag(tag, useUnmergedTree = true)
            .performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
        return layouts.single().layoutInput.style.color
    }

    private fun assertError(tag: String) = assertEquals(tag, colors.error, colorOf(tag))

    private fun assertNeutral(tag: String) =
        assertFalse("$tag is ${colorOf(tag)}", colorOf(tag) in listOf(colors.error, colors.tertiary, colors.primary))

    private fun showRotation(kind: Kind, text: String, isError: Boolean = false) = show {
        KeyExchangeRotationContent(
            contactName = "bob",
            hasPrivateAddress = true,
            lastSentAt = 1_766_730_000_000,
            state = KeyExchangeRotationState(offersRotation = true, kind, text, isError),
            isSyncing = false,
            onSync = {},
            isConfirming = false,
            onAsk = {},
            onRotate = {},
        )
    }

    @Test
    fun `should show a refused or uncertain rotation as an error, and the other answers as neutral`() {
        for (text in listOf(
            "Nothing was sent. no node answered",
            ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
            ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
        )) {
            showRotation(Kind.MESSAGE, text, isError = true)
            assertError("dashpay.detail.rotate.message")
            assertNeutral("dashpay.detail.rotate.lastSent")
        }
        showRotation(Kind.SENT, ROTATION_SENT_MESSAGE)
        assertNeutral("dashpay.detail.rotate.sent")
        showRotation(Kind.RUNNING, "Sending your private request to bob.")
        assertNeutral("dashpay.detail.rotate.running")
        showRotation(Kind.ALREADY_SENT, ROTATION_ALREADY_SENT_MESSAGE)
        assertNeutral("dashpay.detail.rotate.alreadySent")
    }

    @Test
    fun `should show what is missing in a list as an error, and one not read yet as neutral`() {
        fun showRead(state: ContactRequestReadState) = show {
            LazyColumn { contactRequestReadItems(state, isListEmpty = true, onRead = {}) {} }
        }
        showRead(ContactRequestReadState.NotRead)
        assertNeutral("dashpay.requests.notRead")
        showRead(ContactRequestReadState.Reading)
        assertNeutral("dashpay.requests.reading")
        showRead(ContactRequestReadState.Incomplete("no node answered", hasFailed = true))
        assertError("dashpay.requests.readFailed")
        showRead(ContactRequestReadState.Incomplete("some may be missing"))
        assertError("dashpay.requests.privateRefreshNotice")
    }

    /** What a request waits for, or that nothing was sent, is an error. That one runs is not. */
    @Test
    fun `should show on a Requests row what the wallet answered as an error`() {
        show {
            IncomingRequestRow(
                item = RequestRowItem(ByteArray(32), "bob", avatarUrl = null, createdAtMillis = 0),
                isFromCode = false,
                state = IncomingRequestState(
                    offersAnswer = false,
                    isBusy = false,
                    running = "Sending your private reply to bob.",
                    message = ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                    isError = true,
                    sync = ContactRequestSync.SYNC_PRIVATE,
                ),
                isSyncing = false,
                noShieldedAddress = false,
                onNoShieldedAddressChange = {},
                onSync = {},
                onAccept = {},
                onIgnore = {},
            )
        }
        assertError("dashpay.request.message")
        assertNeutral("dashpay.request.running")
        compose.onNodeWithTag("dashpay.request.syncPrivate").assertExists()
        compose.onNodeWithTag("dashpay.request.accept").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.request.busy").assertDoesNotExist()
    }

    /** The same line is red on a Requests row and on the contact's page. */
    @Test
    fun `should show in Add Contact that a request is still settling as an error`() {
        show {
            RecipientNotes(
                AddContactNotes(
                    wait = ContactRequestWait(
                        ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                        ContactRequestSync.SYNC_PRIVATE,
                    ),
                    answer = AddContactNotes.hasOurRequest,
                    error = "Nothing was sent.",
                ),
                isSyncing = false,
                onSync = {},
                route = null,
                onRetryRoute = {},
            )
        }
        assertNeutral("dashpay.addContact.arrived")
        assertError("dashpay.addContact.error")
        assertError("dashpay.addContact.pending")
    }

    @Test
    fun `should show a line about a request as an error only where it was not sent for certain`() {
        fun showLine(isRunning: Boolean, isDelivered: Boolean) = show {
            ContactRequestNotices(
                listOf(ContactRequestNotice(Key("aa", "01"), "text", isRunning, isDelivered)),
                onDismiss = {},
            )
        }
        showLine(isRunning = true, isDelivered = false)
        assertNeutral("dashpay.privateRequest.notice")
        showLine(isRunning = false, isDelivered = true)
        assertNeutral("dashpay.privateRequest.notice")
        showLine(isRunning = false, isDelivered = false)
        assertError("dashpay.privateRequest.notice")

        // What became of one that may have been sent is no failure of a tap.
        val ended = ContactRequestCoordinator.Ended(
            ContactRequestCoordinator.Request(ContactRequestCoordinator.Kind.FIRST, "bob"),
            ContactRequestEnd.Settled("It did not arrive."),
            number = 1,
        )
        val state = ContactRequestCoordinator.State(ended = mapOf(Key("aa", "01") to ended))
        show { ContactRequestNotices(state.notices(setOf("aa")), onDismiss = {}) }
        assertNeutral("dashpay.privateRequest.notice")
    }
}
