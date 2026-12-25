package org.dashfoundation.example.ui.components

import android.view.WindowManager
import androidx.activity.ComponentDialog
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.shadows.ShadowDialog

/** A busy sheet stays on screen, whatever tries to close it (TEST_PLAN DP-12). */
@RunWith(RobolectricTestRunner::class)
class GatedBottomSheetTest {

    @get:Rule
    val compose = createComposeRule()

    private var busy by mutableStateOf(true)
    private var open by mutableStateOf(true)
    private var dismissals = 0

    private fun show(secure: Boolean = false) {
        compose.setContent {
            if (open) {
                GatedBottomSheet(
                    busy = { busy },
                    onDismiss = {
                        dismissals++
                        open = false
                    },
                    secure = secure,
                ) {
                    Text("link", Modifier.fillMaxWidth().height(200.dp).testTag("content"))
                }
            }
        }
        compose.onNodeWithTag("content").assertIsDisplayed()
    }

    private val dialog get() = ShadowDialog.getLatestDialog() as ComponentDialog

    private fun swipe() {
        compose.onNodeWithTag("content").performTouchInput { swipeDown(endY = bottom * 4) }
        compose.waitForIdle()
    }

    private fun back() {
        compose.runOnIdle { dialog.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    @Test
    fun `should stay shown after a swipe down while busy`() {
        show()
        swipe()
        compose.onNodeWithTag("content").assertIsDisplayed()
        assertEquals(0, dismissals)

        busy = false
        swipe()
        assertEquals("closes once it is no longer busy", 1, dismissals)
        compose.onNodeWithTag("content").assertDoesNotExist()
    }

    @Test
    fun `should stay shown after Back while busy`() {
        show()
        back()
        compose.onNodeWithTag("content").assertIsDisplayed()
        back()
        compose.onNodeWithTag("content").assertIsDisplayed()
        assertEquals(0, dismissals)

        busy = false
        back()
        assertEquals(1, dismissals)
        compose.onNodeWithTag("content").assertDoesNotExist()
    }

    @Test
    fun `should secure its own window`() {
        show(secure = true)
        val flags = dialog.window!!.attributes.flags
        assertTrue(flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
    }
}
