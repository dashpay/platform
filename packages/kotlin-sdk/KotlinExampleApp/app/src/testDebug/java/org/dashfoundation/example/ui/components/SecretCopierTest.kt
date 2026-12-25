package org.dashfoundation.example.ui.components

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.WindowInfo
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import org.dashfoundation.example.ui.wallet.SeedPhraseRevealSheet
import org.dashfoundation.example.util.SensitiveClipboard
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowClipboardManager
import org.robolectric.shadows.ShadowSystemClock
import java.time.Duration

/** A copied secret leaves the clipboard, also when the app was left meanwhile (TEST_PLAN DP-12). */
@RunWith(RobolectricTestRunner::class)
@Config(shadows = [SecretCopierTest.FocusedOnlyClipboard::class])
class SecretCopierTest {

    /** From Android 10 only an app with focus can read the clipboard. */
    @Implements(ClipboardManager::class)
    class FocusedOnlyClipboard : ShadowClipboardManager() {
        @Implementation
        public override fun getPrimaryClipDescription(): ClipDescription? =
            if (appHasFocus) super.getPrimaryClipDescription() else null
    }

    @get:Rule
    val compose = createComposeRule()

    private val context: Context get() = RuntimeEnvironment.getApplication()
    private val clipboard get() = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    private val clip: String? get() = clipboard.primaryClip?.getItemAt(0)?.text?.toString()
    private val scope = TestScope()

    private var windowFocused by mutableStateOf(true)

    private fun pass(seconds: Long) {
        ShadowSystemClock.advanceBy(Duration.ofSeconds(seconds))
        scope.advanceTimeBy(seconds * 1_000)
        scope.runCurrent()
    }

    private fun show() {
        appHasFocus = true
        val window = object : WindowInfo {
            override val isWindowFocused get() = windowFocused
        }
        compose.setContent {
            CompositionLocalProvider(LocalWindowInfo provides window) {
                val copier = rememberSecretCopier(scope)
                Button(onClick = { copier.copy("secret") }) {
                    Text(if (copier.justCopied) "Copied" else "Copy")
                }
            }
        }
    }

    @Test
    fun `should clear the copy when its sheet has the focus again after the time was up`() {
        show()
        compose.onNodeWithText("Copy").performClick()
        compose.runOnIdle { windowFocused = false }
        appHasFocus = false
        pass(65)
        assertEquals("nothing could be read, so nothing was cleared", "secret", clip)

        appHasFocus = true
        compose.runOnIdle { windowFocused = true }
        compose.waitForIdle()
        assertNull(clip)
    }

    @Test
    fun `should say Copied for a moment and mark the copy sensitive without naming it`() {
        show()
        compose.mainClock.autoAdvance = false
        compose.onNodeWithText("Copy").performClick()
        compose.mainClock.advanceTimeBy(COPIED_NOTE_MILLIS / 2)
        compose.onNodeWithText("Copied").assertIsDisplayed()
        compose.mainClock.advanceTimeBy(COPIED_NOTE_MILLIS)
        compose.onNodeWithText("Copy").assertIsDisplayed()

        val description = clipboard.primaryClipDescription!!
        assertTrue(description.extras.getBoolean("android.content.extra.IS_SENSITIVE"))
        assertTrue("${description.label}", description.label.startsWith("sensitive-"))
    }

    @Test
    fun `should copy the recovery phrase of the reveal sheet that way`() {
        appHasFocus = true
        compose.setContent { SeedPhraseRevealSheet("one two three", clipboardScope = scope, onDismiss = {}) }
        // Below the fold of the half open sheet on the test screen, so not a tap.
        compose.onNodeWithTag("seedReveal.copyButton").performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        assertEquals("one two three", clip)
        assertTrue(clipboard.primaryClipDescription!!.label.startsWith("sensitive-"))

        pass(61)
        assertNull(clip)
    }

    @Test
    fun `should clear only the newest of two copies and nobody else's`() {
        appHasFocus = true
        SensitiveClipboard.copy(context, scope, "first")
        pass(30)
        SensitiveClipboard.copy(context, scope, "second".toCharArray())
        pass(31)
        assertEquals("the first copy's time is up, the second's is not", "second", clip)
        pass(30)
        assertNull(clip)

        SensitiveClipboard.copy(context, scope, "third")
        clipboard.setPrimaryClip(ClipData.newPlainText("other", "a newer copy"))
        pass(61)
        assertEquals("a newer copy", clip)
    }

    private companion object {
        @Volatile
        var appHasFocus = true
    }
}
