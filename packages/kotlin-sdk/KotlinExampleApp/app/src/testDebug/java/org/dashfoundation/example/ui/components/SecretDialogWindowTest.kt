package org.dashfoundation.example.ui.components

import android.view.WindowManager.LayoutParams.FLAG_SECURE
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import org.dashfoundation.example.ui.diagnostics.StoredPhraseDialog
import org.dashfoundation.example.ui.wallet.UnrecoverablePhraseDialog
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.shadows.ShadowDialog

/** A dialog that shows a recovery phrase blocks screenshots of itself and of the app behind it. */
@RunWith(RobolectricTestRunner::class)
class SecretDialogWindowTest {

    @get:Rule
    val compose = createComposeRule()

    private val appWindow = mutableListOf<Boolean>()
    private var open by mutableStateOf(true)

    private fun assertSecure(dialog: @Composable () -> Unit) {
        compose.setContent {
            CompositionLocalProvider(LocalSecureWindowHolds provides SecureWindowHolds { appWindow += it }) {
                if (open) dialog()
            }
        }
        compose.waitForIdle()
        assertEquals(listOf(true), appWindow)
        // Its own flag: nothing here sets one on the window it could take over.
        assertTrue(ShadowDialog.getLatestDialog().window!!.attributes.flags and FLAG_SECURE != 0)

        compose.runOnIdle { open = false }
        compose.waitForIdle()
        assertEquals(listOf(true, false), appWindow)
    }

    @Test
    fun `should secure the phrase that could not be stored`() =
        assertSecure { UnrecoverablePhraseDialog("one two three", onAcknowledge = {}) }

    @Test
    fun `should secure the phrase of the keystore explorer`() =
        assertSecure { StoredPhraseDialog("ab".repeat(32), "one two three", onDismiss = {}) }
}
