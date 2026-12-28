package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** [rememberAnswerInView], for the refusals under **Send Request** in Add Contact. */
@RunWith(RobolectricTestRunner::class)
class AnswerInViewTest {

    @get:Rule
    val compose = createComposeRule()

    private val scroll = ScrollState(0)
    private var text by mutableStateOf<String?>(null)
    private var answer by mutableStateOf<String?>(null)

    private fun showBelow(above: Dp) = compose.setContent {
        Column(Modifier.height(300.dp).verticalScroll(scroll)) {
            Spacer(Modifier.height(above))
            text?.let { Text(it, modifier = rememberAnswerInView(answer).testTag("answer")) }
        }
    }

    private fun say(said: String?, isAnswer: Boolean = true) {
        text = said
        answer = said.takeIf { isAnswer }
        compose.waitForIdle()
    }

    private fun assertSeen() {
        val node = compose.onNodeWithTag("answer")
        assertEquals(node.getUnclippedBoundsInRoot(), node.getBoundsInRoot())
    }

    @Test
    fun `should scroll to an answer below what is seen, and to the next one`() {
        showBelow(500.dp)
        for (said in listOf("no node answered", "no shielded funds")) {
            say(said)
            assertSeen()
            assertTrue(scroll.value > 0)
            compose.runOnIdle { scroll.dispatchRawDelta(-10_000f) }
        }
        say(null)
        say("no shielded funds")
        assertSeen()
    }

    @Test
    fun `should not move for an answer in view, nor for a text that is none`() {
        showBelow(100.dp)
        say("no node answered")
        assertEquals(0, scroll.value)

        say("a request to them is still settling. ".repeat(40), isAnswer = false)
        assertEquals(0, scroll.value)
    }
}
