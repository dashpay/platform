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

    private fun showRotation(end: ContactRequestEnd?, notice: RotationNotice) = show {
        KeyExchangeRotationContent(
            contactName = "bob",
            hasPrivateAddress = true,
            lastSentAt = 1_766_730_000_000,
            canSend = true,
            isRotating = false,
            running = null,
            end = end,
            notice = notice,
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
            showRotation(end = null, notice = RotationNotice(text, offersSync = true))
            assertError("dashpay.detail.rotate.message")
            assertNeutral("dashpay.detail.rotate.lastSent")
        }
        showRotation(ContactRequestEnd.Sent, RotationNotice(null, offersSync = false))
        assertNeutral("dashpay.detail.rotate.sent")
        showRotation(ContactRequestEnd.AlreadySent, RotationNotice(null, offersSync = true))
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

    /** What the wallet answers there is always that nothing was sent, or that it may have been. */
    @Test
    fun `should show on a Requests row what the wallet answered as an error`() {
        show {
            IncomingRequestRow(
                item = RequestRowItem(ByteArray(32), "bob", avatarUrl = null, createdAtMillis = 0),
                isFromCode = false,
                isInFlight = true,
                runningMessage = "Sending your private reply to bob.",
                errorMessage = ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                noShieldedAddress = false,
                onNoShieldedAddressChange = {},
                onAccept = {},
                onIgnore = {},
                retryAnswer = ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
                onRetryHeld = {},
            )
        }
        assertError("dashpay.request.retryAnswer")
        assertError("dashpay.request.message")
        assertNeutral("dashpay.request.running")
    }

    /** The same line is red on a Requests row and on the contact's page. */
    @Test
    fun `should show in Add Contact that a request is still settling as an error`() {
        show {
            RecipientNotes(
                landed = null,
                onDismiss = {},
                hold = RecipientHold(
                    ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                    isForARequest = true,
                    control = null,
                ),
                isSettling = false,
                onSettle = {},
                readError = null,
                route = null,
                onRetryRoute = {},
            )
        }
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
    }
}
