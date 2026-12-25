package org.dashfoundation.example.ui.sync

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import org.dashfoundation.dashsdk.services.ShieldedService.ShieldedSyncState
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The tree progress bar of the Sync tab while a shielded scan resets its counts. */
@RunWith(RobolectricTestRunner::class)
class ShieldedTreeProgressTest {

    @get:Rule
    val compose = createComposeRule()

    private var state by mutableStateOf(ShieldedSyncState(treeLeavesCommitted = 5, treeTotalTarget = 10))

    @Test
    fun should_drop_the_bar_when_the_counts_are_reset_while_it_is_shown() {
        compose.setContent {
            ShieldedTreeProgress(state.treeLeavesCommitted, state.treeTotalTarget)
        }
        compose.onNodeWithText("5 / 10 leaves").assertIsDisplayed()

        // The bar's semantics are read again as this is written, before it is recomposed away
        compose.runOnIdle { state = ShieldedSyncState() }

        compose.onAllNodesWithText("leaves", substring = true).assertCountEquals(0)
    }
}
