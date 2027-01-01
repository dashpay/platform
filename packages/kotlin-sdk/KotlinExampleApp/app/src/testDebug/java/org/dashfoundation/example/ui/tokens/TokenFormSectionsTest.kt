package org.dashfoundation.example.ui.tokens

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import org.dashfoundation.dashsdk.tokens.TokenPriceTier
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The price tier list and the mint destination choice, driven by the test tags the plan names. */
@RunWith(RobolectricTestRunner::class)
class TokenFormSectionsTest {

    @get:Rule
    val compose = createComposeRule()

    @Test
    fun `should edit, add and remove price tiers by their position`() {
        var rows by mutableStateOf(listOf(TokenPriceTierInput()))
        compose.setContent { PriceTiersSection(rows) { rows = it } }
        fun type(tag: String, text: String) = compose.onNodeWithTag("tokenSetPrice.tier.$tag").performTextInput(text)

        // The only row cannot be removed.
        compose.onNodeWithTag("tokenSetPrice.tier.0.removeButton").assertDoesNotExist()
        type("0.amountField", "1")
        type("0.priceField", "9")
        compose.onNodeWithTag("tokenSetPrice.addTierButton").performClick()
        type("1.amountField", "100")
        type("1.priceField", "8")
        compose.waitForIdle()
        assertEquals(listOf(TokenPriceTier(1uL, 9uL), TokenPriceTier(100uL, 8uL)), priceTiers(rows))

        compose.onNodeWithTag("tokenSetPrice.tier.0.removeButton").performClick()
        compose.waitForIdle()
        assertEquals(listOf(TokenPriceTier(100uL, 8uL)), priceTiers(rows))
    }

    @Test
    fun `should explain a mint into the pool once it is chosen`() {
        var destination by mutableStateOf(MintDestination.IdentityBalance)
        compose.setContent {
            MintDestinationSection(
                unavailable = null, selected = destination, enabled = true, namesGroup = true,
                onSelect = { destination = it }, onRetry = {},
            )
        }
        compose.onNodeWithTag("tokenMint.toPoolNote").assertDoesNotExist()
        // By its click action: a touch does not reach the last button in Robolectric's narrow window.
        compose.onNodeWithTag("tokenMint.destination.Shielded pool").performSemanticsAction(SemanticsActions.OnClick)
        compose.onNodeWithTag("tokenMint.destination.Shielded pool").assertIsSelected()
        compose.onNodeWithTag("tokenMint.toPoolNote").assertExists()
        compose.onNodeWithTag("tokenMint.toPoolGroupNote").assertExists()
    }

    @Test
    fun `should keep a chosen pool on screen while Rust is asked again`() {
        compose.setContent {
            MintDestinationSection(
                unavailable = mintPoolUnavailableNote(ShieldedPurchaseAvailabilityState.Loading, true),
                selected = MintDestination.ShieldedPool, enabled = true, namesGroup = false,
                onSelect = {}, onRetry = {},
            )
        }
        compose.onNodeWithTag("tokenMint.destination.Shielded pool").assertIsSelected()
        compose.onNodeWithTag("tokenMint.poolUnavailable").assertExists()
    }

    @Test
    fun `should say why the pool is not offered and ask again on Retry`() {
        var asked = 0
        compose.setContent {
            MintDestinationSection(
                unavailable = mintPoolUnavailableNote(ShieldedPurchaseAvailabilityState.Failed, true),
                selected = MintDestination.IdentityBalance, enabled = true, namesGroup = false,
                onSelect = {}, onRetry = { asked++ },
            )
        }
        compose.onNodeWithTag("tokenMint.destination").assertDoesNotExist()
        compose.onNodeWithTag("tokenMint.poolUnavailable").assertExists()
        compose.onNodeWithTag("tokenMint.poolUnavailable.retry").performClick()
        assertEquals(1, asked)
    }
}
