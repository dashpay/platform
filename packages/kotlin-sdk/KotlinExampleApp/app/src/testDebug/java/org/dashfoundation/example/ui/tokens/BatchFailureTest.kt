package org.dashfoundation.example.ui.tokens

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.dashfoundation.dashsdk.batch.BatchError
import org.dashfoundation.dashsdk.batch.BatchIntent
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class BatchFailureTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun should_show_the_unknown_tag_native_message_and_payload() {
        val payload = buildJsonObject {
            put("type", "future_error")
            put("tag", 99)
            put("detail", "unavailable")
        }
        compose.setContent { BatchFailure(BatchError.Other(99, payload, null), "  Native timeout  ") }

        compose.onNodeWithText("Unknown batch error (tag 99)").assertIsDisplayed()
        compose.onNodeWithText("Native timeout").assertIsDisplayed()
        compose.onNodeWithText(payload.toString()).assertIsDisplayed()
    }

    @Test
    fun should_bound_an_unknown_payload_without_a_native_message() {
        val payload = buildJsonObject { put("detail", "x".repeat(500)) }
        compose.setContent { BatchFailure(BatchError.Other(255, payload, null), null) }

        compose.onNodeWithText("Unknown batch error (tag 255)").assertIsDisplayed()
        compose.onNodeWithText(payload.toString().take(256) + "…").assertIsDisplayed()
    }

    @Test
    fun should_not_split_a_surrogate_pair_at_the_native_message_limit() {
        val prefix = "x".repeat(255)
        val error = BatchError.Other(99, buildJsonObject {}, null)
        compose.setContent { BatchFailure(error, prefix + "\uD83D\uDE80") }

        compose.onNodeWithText(prefix + "…").assertIsDisplayed()
    }

    @Test
    fun should_use_a_fallback_when_both_details_are_empty() {
        val error = BatchError.Other(99, buildJsonObject {}, null)
        compose.setContent { BatchFailure(error, "   ") }

        compose.onNodeWithText("No further details.").assertIsDisplayed()
    }

    @Test
    fun should_say_that_a_batch_without_a_readable_outcome_was_sent_and_why_it_does_not_read() {
        compose.setContent { UnreadableOutcome("items is missing") }

        compose.onNodeWithTag("batch.result.unreadable").assertIsDisplayed()
        compose.onNodeWithText("Platform did not refuse it", substring = true).assertIsDisplayed()
        compose.onNodeWithText("items is missing").assertIsDisplayed()
    }

    @Test
    fun should_show_the_stored_record_and_resolve_only_on_tap() {
        val record = BatchIntent(
            "aa", listOf(BatchIntent.Attempt("bb", "legacy")), BatchIntent.State.Unresolved,
            firstContract = "contract", heldNonces = listOf(BatchIntent.NonceRange("contract", 1u, 2u)),
        )
        val requests = mutableListOf<String>()
        compose.setContent {
            Column {
                PendingBatchRow(record, true) { requests.add(it) }
            }
        }
        compose.onNodeWithText("First contract contract").assertIsDisplayed()
        compose.onNodeWithText("Held nonces 1–2 · contract").assertIsDisplayed()
        compose.onNodeWithText("legacy · bb").assertIsDisplayed()
        assertEquals(emptyList<String>(), requests)
        compose.onNodeWithText("Resolve").performClick()
        assertEquals(listOf("aa"), requests)
    }

    @Test
    fun should_offer_a_new_batch_only_once_the_last_one_can_no_longer_execute() {
        val open = BatchIntent("aa", emptyList(), BatchIntent.State.Unresolved)
        val refused = open.copy(
            state = BatchIntent.State.Included("aa", VerifiedTransactionReceipt(42uL, 40105u, 9)),
            mayStillExecute = false,
        )
        var last by mutableStateOf<BatchIntent?>(null)
        var presses = 0
        compose.setContent { NewBatchButton(last, true) { presses++ } }
        val blocked = listOf(null, open, open.copy(state = BatchIntent.State.Other(9, buildJsonObject {})))
        for (record in blocked) {
            compose.runOnIdle { last = record }
            compose.onNodeWithTag("batch.newBatch").assertDoesNotExist()
        }
        val settled = listOf(
            refused,
            open.copy(state = BatchIntent.State.FirstNonceConsumed, mayStillExecute = false),
            open.copy(mayStillExecute = false, neverSent = true),
        )
        for (record in settled) {
            compose.runOnIdle { last = record }
            compose.onNodeWithTag("batch.newBatch").performClick()
        }
        compose.runOnIdle { assertEquals(settled.size, presses) }
    }

    @Test
    fun should_disable_resolution_during_submission_or_recovery() {
        compose.setContent {
            Column {
                PendingBatchRow(BatchIntent("aa", emptyList(), BatchIntent.State.Unresolved), false) {}
            }
        }
        compose.onNodeWithText("First contract", substring = true).assertDoesNotExist()
        compose.onNodeWithText("Resolve").assertIsNotEnabled()
    }
}
