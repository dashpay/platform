package org.dashfoundation.example.ui.components

import android.view.WindowManager.LayoutParams.FLAG_SECURE
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import org.dashfoundation.example.services.transitions.StateTransitionDefinitions
import org.dashfoundation.example.services.transitions.TransitionInput
import org.dashfoundation.example.ui.diagnostics.StoredPhraseDialog
import org.dashfoundation.example.ui.identity.RevealedPrivateKey
import org.dashfoundation.example.ui.transitions.TransitionInputField
import org.dashfoundation.example.ui.wallet.RestorePhraseField
import org.dashfoundation.example.ui.wallet.UnrecoverablePhraseDialog
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.shadows.ShadowDialog

/** Whatever shows or takes a secret blocks screenshots for as long as it is there (TEST_PLAN CORE-02, ID-03, SYS-05). */
@RunWith(RobolectricTestRunner::class)
class SecretsBlockScreenshotsTest {

    @get:Rule
    val compose = createComposeRule()

    private val appWindow = mutableListOf<Boolean>()
    private var open by mutableStateOf(true)

    private fun assertSecure(isDialog: Boolean = false, secret: @Composable () -> Unit) {
        compose.setContent {
            CompositionLocalProvider(LocalSecureWindowHolds provides SecureWindowHolds { appWindow += it }) {
                if (open) secret()
            }
        }
        compose.waitForIdle()
        assertEquals(listOf(true), appWindow)
        if (isDialog) {
            // Its own flag: nothing here sets one on the window it could take over.
            assertTrue(ShadowDialog.getLatestDialog().window!!.attributes.flags and FLAG_SECURE != 0)
        }

        compose.runOnIdle { open = false }
        compose.waitForIdle()
        assertEquals(listOf(true, false), appWindow)
    }

    @Test
    fun `should secure the phrase that could not be stored`() =
        assertSecure(isDialog = true) { UnrecoverablePhraseDialog("one two three", onAcknowledge = {}) }

    @Test
    fun `should secure the phrase of the keystore explorer`() =
        assertSecure(isDialog = true) { StoredPhraseDialog("ab".repeat(32), "one two three", onDismiss = {}) }

    @Test
    fun `should secure the window while the phrase to restore is typed`() =
        assertSecure { RestorePhraseField("one two", onChange = {}) }

    @Test
    fun `should secure the window while a private key is revealed`() =
        assertSecure { RevealedPrivateKey("ab".repeat(32)) }

    @Test
    fun `should secure the window while a form has a private key field`() {
        val form = StateTransitionDefinitions.catalog(includeDebugOnly = true).single { it.key == "masternodeVote" }
        assertSecure { form.inputs.forEach { Field(it) } }
    }

    @Test
    fun `should leave other forms open to screenshots`() {
        val form = StateTransitionDefinitions.byKey("documentCreate")!!
        compose.setContent {
            CompositionLocalProvider(LocalSecureWindowHolds provides SecureWindowHolds { appWindow += it }) {
                form.inputs.forEach { Field(it) }
            }
        }
        compose.waitForIdle()
        assertEquals(emptyList<Boolean>(), appWindow)
    }

    @Composable
    private fun Field(input: TransitionInput) = TransitionInputField(
        input = input,
        textValue = "",
        boolValue = false,
        identities = emptyList(),
        tokens = emptyList(),
        contracts = emptyList(),
        selectedContractIdHex = "",
        onTextChange = {},
        onBoolChange = {},
    )
}
