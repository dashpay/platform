package org.dashfoundation.example.ui.tokens

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class BatchBackButtonTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun should_require_acknowledgement_for_toolbar_and_system_back_while_the_outcome_is_unknown() {
        var exits = 0
        compose.setContent {
            BatchBackButton(busy = false, warning = "The signed batch may still execute.") { exits++ }
        }
        compose.onNodeWithContentDescription("Back").performClick()
        compose.runOnIdle { assertEquals(0, exits) }
        compose.onNodeWithTag("batch.stay").performClick()
        compose.runOnIdle { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.runOnIdle { assertEquals(0, exits) }
        compose.onNodeWithTag("batch.acknowledge").performClick()
        compose.runOnIdle { assertEquals(1, exits) }
    }

    @Test
    fun should_block_back_during_submission() {
        compose.setContent {
            BatchBackButton(busy = true, warning = null) { error("Submission in progress") }
        }
        compose.onNodeWithContentDescription("Back").assertIsNotEnabled()
        compose.runOnIdle { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.onNodeWithContentDescription("Back").assertIsNotEnabled()
    }
}
