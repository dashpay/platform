package org.dashfoundation.example.ui.identity

import org.dashfoundation.example.util.Base58
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/** What the marketplace's trade dialog sends, and what it still holds afterwards. */
class MarketplaceTradeFormTest {

    private val list = MarketplaceAction.SetPrice("alice")
    private val transfer = MarketplaceAction.Transfer("alice")
    private val recipientId = ByteArray(32) { 7 }
    private val form = MarketplaceTradeForm()

    /** The trade is sent after the dialog closed, so it must hold the inputs itself. */
    @Test
    fun shouldKeepTheInputsInTheTradeWhenTheFormIsClosedOrCleared() {
        form.open(list)
        form.price = "5000000000"
        val listing = form.trade(list) as MarketplaceTrade.SetPrice
        form.dismiss()
        form.finished(list)
        assertEquals("", form.price)
        assertEquals("alice", listing.name)
        assertEquals(5_000_000_000uL, listing.priceCredits)

        form.open(transfer)
        form.recipient = " ${Base58.encode(recipientId)} "
        val handover = form.trade(transfer) as MarketplaceTrade.Transfer
        form.dismiss()
        form.finished(transfer)
        assertArrayEquals(recipientId, handover.recipientId)
    }

    @Test
    fun shouldStillHoldWhatWasTypedWhenTheTradeFailed() {
        form.open(list)
        form.price = "42"
        form.trade(list)
        form.dismiss()
        assertNull(form.action)

        form.open(list)
        assertEquals("42", form.price)
    }

    @Test
    fun shouldNotCarryInputsOverToAnotherNameOrAction() {
        form.open(transfer)
        form.recipient = Base58.encode(recipientId)
        form.dismiss()

        form.open(MarketplaceAction.Transfer("bob"))
        assertEquals("", form.recipient)
    }

    /** A trade that ends late must not wipe the next one's inputs. */
    @Test
    fun shouldLeaveAnActionOpenedMeanwhileAlone() {
        form.open(list)
        form.price = "42"
        form.dismiss()
        val next = MarketplaceAction.SetPrice("bob")
        form.open(next)
        form.price = "7"
        form.finished(list)
        assertEquals("7", form.price)
        assertEquals(next, form.action)
    }

    @Test
    fun shouldRefuseAMissingOrMalformedInputAndKeepTheDialogOpen() {
        form.open(list)
        assertEquals(
            "Enter a price in credits",
            assertThrows(IllegalArgumentException::class.java) { form.trade(list) }.message,
        )
        assertEquals(list, form.action)

        form.open(transfer)
        form.recipient = "not an id"
        assertEquals(
            "Enter a valid recipient identity",
            assertThrows(IllegalArgumentException::class.java) { form.trade(transfer) }.message,
        )
        assertEquals("not an id", form.recipient)
    }
}
