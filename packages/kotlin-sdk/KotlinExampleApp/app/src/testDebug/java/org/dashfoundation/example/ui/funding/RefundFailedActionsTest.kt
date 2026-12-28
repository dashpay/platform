package org.dashfoundation.example.ui.funding

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The end of the progress screen of a failed refund (TEST_PLAN ADDR-21). */
@RunWith(RobolectricTestRunner::class)
class RefundFailedActionsTest {

    @get:Rule
    val compose = createComposeRule()

    @Test
    fun shouldAlwaysOfferTryAgainAndDismissOnlyWhenTheEntryMayBeCleared() {
        var isDismissible by mutableStateOf(false)
        var retries = 0
        var dismissals = 0
        compose.setContent {
            Column { RefundFailedActions(isDismissible, { retries++ }, { dismissals++ }) }
        }

        compose.onNodeWithTag("addressFundProgress.refund.retry").assertIsEnabled().performClick()
        compose.onNodeWithTag("addressFundProgress.refund.dismiss").assertDoesNotExist()

        isDismissible = true
        compose.waitForIdle()
        compose.onNodeWithTag("addressFundProgress.refund.retry").performClick()
        compose.onNodeWithTag("addressFundProgress.refund.dismiss").performClick()
        assertEquals(2 to 1, retries to dismissals)
    }
}
