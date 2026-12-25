package org.dashfoundation.example.ui.components

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The app window stays secure while any screen on display asks for it (TEST_PLAN DOC-17). */
@RunWith(RobolectricTestRunner::class)
class SecureWindowHoldsTest {

    @get:Rule
    val compose = createComposeRule()

    private val applied = mutableListOf<Boolean>()
    private val holds = SecureWindowHolds { applied += it }

    @Test
    fun `should stay secure from one protected screen to the next`() {
        var old by mutableStateOf(true)
        var new by mutableStateOf(false)
        compose.setContent {
            CompositionLocalProvider(LocalSecureWindowHolds provides holds) {
                if (old) HoldSecureWindow()
                if (new) HoldSecureWindow()
            }
        }
        compose.waitForIdle()
        assertEquals(listOf(true), applied)

        // Both are composed while the transition runs; the old one goes last.
        compose.runOnIdle { new = true }
        compose.waitForIdle()
        compose.runOnIdle { old = false }
        compose.waitForIdle()
        assertEquals("the new screen keeps the window secure", listOf(true), applied)

        compose.runOnIdle { new = false }
        compose.waitForIdle()
        assertEquals(listOf(true, false), applied)
    }

    @Test
    fun `should count a release once`() {
        val first = holds.hold()
        val second = holds.hold()

        first()
        first()
        assertEquals("the second hold is still taken", listOf(true), applied)

        second()
        assertEquals(listOf(true, false), applied)

        holds.hold()
        assertEquals("a later hold secures the window again", listOf(true, false, true), applied)
    }
}
