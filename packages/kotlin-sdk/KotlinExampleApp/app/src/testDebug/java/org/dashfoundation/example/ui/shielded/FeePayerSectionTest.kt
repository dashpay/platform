package org.dashfoundation.example.ui.shielded

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performSemanticsAction
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Who pays the fee of a spend from a token's shielded pool. */
@RunWith(RobolectricTestRunner::class)
class FeePayerSectionTest {

    @get:Rule
    val compose = createComposeRule()

    private val viewModel = ShieldedTokenSpendViewModel()

    private fun show() = compose.setContent {
        FeePayerSection(
            viewModel, identities = emptyList(), payer = null, enabled = true, idPrefix = "send",
            identityPickerTag = "send.identityPicker", identityNote = "note",
        )
    }

    @Test
    fun `should offer no choice to a wallet without an identity`() {
        show()
        compose.onNodeWithTag("send.feePayer").assertDoesNotExist()
    }

    @Test
    fun `should let the user go back to shielded credits after the last identity was removed`() {
        viewModel.chooseFeePayer(ShieldedTokenFeePayer.Identity)
        show()
        compose.onNodeWithTag("send.feePayer.Identity").assertIsSelected()
        compose.onNodeWithTag("send.feePayer.Shielded credits").performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        assertEquals(ShieldedTokenFeePayer.CreditPool, viewModel.feePayer)
    }
}
