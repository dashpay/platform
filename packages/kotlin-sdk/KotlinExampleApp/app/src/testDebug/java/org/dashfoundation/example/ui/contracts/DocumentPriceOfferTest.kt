package org.dashfoundation.example.ui.contracts

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * What the price screen says and offers for no price, 0 and a positive price
 * (TEST_PLAN DOC-06, DOC-07). The SDK's `zeroPriceIsFree` is false on a network
 * at protocol version 15, true from 16 on, null before any verified answer.
 */
@RunWith(RobolectricTestRunner::class)
class DocumentPriceOfferTest {

    @get:Rule
    val compose = createComposeRule()

    private var offer by mutableStateOf<DocumentPriceOffer?>(null)
    private var noTrading by mutableStateOf(false)
    private var canSubmit by mutableStateOf(true)
    private val purchases = mutableListOf<Long>()

    private fun showPurchase() = compose.setContent {
        Column { PurchaseSection(offer, noTrading, canSubmit, isSubmitting = false) { purchases += it } }
    }

    private fun button() = compose.onNodeWithTag("documentWithPrice.purchase")
    private fun refusal() = compose.onNodeWithTag("documentWithPrice.refusal")

    @Test
    fun `should not offer a document without a price on any network`() {
        showPurchase()
        for (zeroPriceIsFree in listOf(false, true, null)) {
            offer = DocumentPriceOffer.of(null, zeroPriceIsFree)
            assertEquals("Not for sale", offer!!.priceText)
            button().assertIsNotEnabled().assertTextEquals("Purchase")
            refusal().assertTextEquals("This document is not currently for sale.")
        }
    }

    @Test
    fun `should offer a price of 0 as free from protocol version 16`() {
        showPurchase()
        offer = DocumentPriceOffer.of(0, zeroPriceIsFree = true)
        assertEquals("Free, only the fees are paid", offer!!.priceText)
        refusal().assertDoesNotExist()
        button().assertIsEnabled().assertTextEquals("Purchase for Free (only the fees)").performClick()
        assertEquals(listOf(0L), purchases)
    }

    @Test
    fun `should say why a price of 0 is not offered at protocol version 15 or an unknown one`() {
        showPurchase()
        for ((zeroPriceIsFree, reason) in listOf(false to "cannot carry out", null to "not known yet")) {
            offer = DocumentPriceOffer.of(0, zeroPriceIsFree)
            assertEquals("0 credits", offer!!.priceText)
            button().assertIsNotEnabled().assertTextEquals("Purchase")
            refusal().assertTextContains(reason, substring = true)
            assertFalse("0 is not the same as no price", offer!!.refusal!!.contains("for sale"))
        }
    }

    @Test
    fun `should offer a positive price on every network`() {
        showPurchase()
        for (zeroPriceIsFree in listOf(false, true, null)) {
            offer = DocumentPriceOffer.of(50_000_000_000, zeroPriceIsFree)
            assertEquals("0.5 DASH", offer!!.priceText)
            refusal().assertDoesNotExist()
            button().assertIsEnabled().assertTextEquals("Purchase for 0.5 DASH").performClick()
        }
        assertEquals(List(3) { 50_000_000_000 }, purchases)
    }

    @Test
    fun `should never show a small price as 0`() {
        showPurchase()
        for (credits in listOf(1L, 100L, 999_999L)) {
            offer = DocumentPriceOffer.of(credits, zeroPriceIsFree = true)
            assertEquals("$credits credits", offer!!.priceText)
            button().assertIsEnabled().assertTextEquals("Purchase for $credits credits")
        }
        assertEquals("0.00001 DASH", DocumentPriceOffer.of(1_000_000, zeroPriceIsFree = true).priceText)
    }

    @Test
    fun `should keep the button off without a document, a trade mode or what a submit needs`() {
        showPurchase()
        button().assertIsNotEnabled()
        refusal().assertDoesNotExist()

        offer = DocumentPriceOffer.of(0, zeroPriceIsFree = true)
        canSubmit = false
        button().assertIsNotEnabled()

        canSubmit = true
        noTrading = true
        button().assertIsNotEnabled()
        compose.onNodeWithTag("documentWithPrice.noTrading").assertExists()
    }

    @Test
    fun `should warn an owner who enters 0 before the tap`() {
        var text by mutableStateOf("")
        compose.setContent { Column { NewPriceField(text, enabled = true) { text = it } } }
        val field = compose.onNodeWithTag("documentWithPrice.newPrice")
        val warning = compose.onNodeWithTag("documentWithPrice.zeroPriceWarning")

        warning.assertDoesNotExist()
        field.performTextInput("0")
        warning.assertTextEquals(ZERO_PRICE_WARNING)
        assertTrue(ZERO_PRICE_WARNING.contains("free"))
        field.performTextReplacement("10")
        warning.assertDoesNotExist()
    }
}
