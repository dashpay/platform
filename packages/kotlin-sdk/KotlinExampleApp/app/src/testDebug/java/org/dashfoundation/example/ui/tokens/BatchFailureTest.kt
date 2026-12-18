package org.dashfoundation.example.ui.tokens

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.dashfoundation.dashsdk.batch.BatchError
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
}
