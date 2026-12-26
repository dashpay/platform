package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The question before a rotation (TEST_PLAN DP-63): each "Send and pay" is paid for. */
@RunWith(RobolectricTestRunner::class)
class KeyExchangeRotationContentTest {

    @get:Rule
    val compose = createComposeRule()

    private var canSend by mutableStateOf(true)
    private var isConfirming by mutableStateOf(false)
    private var end by mutableStateOf<KeyExchangeRequestEnd?>(null)
    private var notice by mutableStateOf(RotationNotice(null, offersSync = false))
    private var rotations = 0

    private fun show() = compose.setContent {
        KeyExchangeRotationContent(
            contactName = "bob",
            lastSentAt = null,
            canSend = canSend,
            isRotating = false,
            end = end,
            notice = notice,
            isSyncing = false,
            onSync = {},
            isConfirming = isConfirming,
            onAsk = { isConfirming = it },
            onRotate = { rotations++ },
        )
    }

    @Test
    fun `should pay only after the question`() {
        show()
        compose.onNodeWithTag("dashpay.detail.rotate").performClick()
        assertEquals(0, rotations)
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").performClick()
        assertEquals(1, rotations)
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertDoesNotExist()
    }

    /**
     * The page can be open twice, as a link from another app can start a second
     * activity. What was asked before the other one paid is asked again.
     */
    @Test
    fun `should not pay on a question asked before the contact was busy`() {
        show()
        compose.onNodeWithTag("dashpay.detail.rotate").performClick()
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertIsDisplayed()

        canSend = false
        compose.waitForIdle()
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate").assertIsNotEnabled()

        canSend = true
        compose.waitForIdle()
        assertFalse("it is not asked by itself", isConfirming)
        compose.onNodeWithTag("dashpay.detail.rotate.confirm").assertDoesNotExist()
        assertEquals(0, rotations)
    }

    @Test
    fun `should show the sync beside a text that asks for it`() {
        notice = RotationNotice(ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE, offersSync = true)
        show()
        compose.onNodeWithTag("dashpay.detail.rotate.message").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.detail.rotate.sync").assertIsDisplayed()
    }

    /** The contact had a newer address already: not the text of one that was sent, and the sync beside it. */
    @Test
    fun `should say that nothing was sent or paid where the contact has a newer address`() {
        end = KeyExchangeRequestEnd.AlreadySent
        notice = RotationNotice(null, offersSync = true)
        show()
        compose.onNodeWithTag("dashpay.detail.rotate.alreadySent").assertTextEquals(
            "This contact already has a newer private address from this identity. Nothing new was sent, and " +
                "nothing was paid. Once requests are synced, asking again sends another one, which is paid for.",
        )
        compose.onNodeWithTag("dashpay.detail.rotate.sent").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate.sync").assertIsEnabled()

        // After the sync.
        end = null
        notice = RotationNotice(null, offersSync = false)
        compose.waitForIdle()
        compose.onNodeWithTag("dashpay.detail.rotate.alreadySent").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.detail.rotate").assertIsEnabled()

        end = KeyExchangeRequestEnd.Sent
        compose.waitForIdle()
        compose.onNodeWithTag("dashpay.detail.rotate.sent").assertTextEquals(ROTATION_SENT_MESSAGE)
        compose.onNodeWithTag("dashpay.detail.rotate.alreadySent").assertDoesNotExist()
    }
}
