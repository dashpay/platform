package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.dashfoundation.example.ui.masternodes.MasternodeCredits
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.PaymentRecovery
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The confirmed release of a held payment: nothing is released before the
 * dialog's confirm, and a screen whose hold is not checked in the
 * transaction history gives the button its own wording (the tracked
 * masternode withdrawal, TEST_PLAN CORE-47).
 */
@RunWith(RobolectricTestRunner::class)
class ReleasePaymentHoldButtonTest {

    @get:Rule
    val compose = createComposeRule()

    private val unconfirmed = PaymentFailure(PaymentRecovery.Unconfirmed, "no answer")
    private var released = 0

    @Test
    fun `should release a held withdrawal only after the confirmation, in its own words`() {
        compose.setContent {
            Column {
                ReleasePaymentHoldButton(
                    failure = unconfirmed,
                    testTagPrefix = "trackedMasternode.withdraw",
                    label = MasternodeCredits.RELEASE_LABEL,
                    dialogTitle = MasternodeCredits.RELEASE_DIALOG_TITLE,
                    dialogText = MasternodeCredits.RELEASE_DIALOG_TEXT,
                    onRelease = { released++ },
                )
            }
        }

        compose.onNodeWithTag("trackedMasternode.withdraw.release")
            .assertIsDisplayed()
            .assertTextEquals("Withdrawal checked: release")
            .performClick()
        assertEquals("the button alone releases nothing", 0, released)
        compose.onNodeWithText("Release this withdrawal?").assertIsDisplayed()
        compose.onNodeWithText(
            "Release only after you have checked whether the withdrawal went through, for example " +
                "that the payout arrived on Core or that the balance went down by its amount. " +
                "A new withdrawal may otherwise pay twice.",
        ).assertIsDisplayed()

        // Cancel releases nothing.
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(0, released)
        compose.onNodeWithText("Release this withdrawal?").assertDoesNotExist()

        compose.onNodeWithTag("trackedMasternode.withdraw.release").performClick()
        compose.onNodeWithTag("trackedMasternode.withdraw.release.confirm")
            .assertTextEquals("Release")
            .performClick()
        assertEquals(1, released)
        compose.onNodeWithText("Release this withdrawal?").assertDoesNotExist()
    }

    /** A screen that passes no wording keeps the payment wording. */
    @Test
    fun `should keep the payment wording by default`() {
        compose.setContent {
            Column {
                ReleasePaymentHoldButton(unconfirmed, testTagPrefix = "form") { released++ }
            }
        }

        compose.onNodeWithTag("form.release").performClick()
        compose.onNodeWithText("Release this payment?").assertIsDisplayed()
        compose.onNodeWithText(
            "Release only after the transaction history shows this payment as " +
                "completed or failed. A new payment for this slot may otherwise pay twice.",
        ).assertIsDisplayed()
        compose.onNodeWithTag("form.release.confirm").performClick()
        assertEquals(1, released)
    }

    /** A failure that holds a lock is resumed, never released: no button. */
    @Test
    fun `should offer no release for a failure that does not hold its slot`() {
        compose.setContent {
            Column {
                ReleasePaymentHoldButton(
                    failure = PaymentFailure(PaymentRecovery.Wait, "refused"),
                    testTagPrefix = "trackedMasternode.withdraw",
                    label = MasternodeCredits.RELEASE_LABEL,
                    onRelease = { released++ },
                )
            }
        }

        compose.onNodeWithTag("trackedMasternode.withdraw.release").assertDoesNotExist()
    }
}
