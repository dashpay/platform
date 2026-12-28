package org.dashfoundation.example.ui.identity

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.dashfoundation.example.util.Base58

/** A trade the user picked for a name, before its inputs are filled in. */
internal sealed interface MarketplaceAction {
    val name: String

    data class SetPrice(override val name: String) : MarketplaceAction
    data class Delist(override val name: String) : MarketplaceAction
    data class Transfer(override val name: String) : MarketplaceAction
    data class Purchase(
        override val name: String,
        val expectedPriceCredits: ULong,
    ) : MarketplaceAction
}

/** A trade ready to send: everything the wallet call needs, read from the form. */
internal sealed interface MarketplaceTrade {
    val name: String

    class SetPrice(override val name: String, val priceCredits: ULong) : MarketplaceTrade
    class Delist(override val name: String) : MarketplaceTrade
    class Transfer(override val name: String, val recipientId: ByteArray) : MarketplaceTrade
    class Purchase(override val name: String, val expectedPriceCredits: ULong) : MarketplaceTrade
}

/**
 * The trade dialog of [DpnsMarketplaceScreen]. What was typed stays until its trade succeeds,
 * so after a failure or a cancel the same action opens with it filled in. It never carries
 * over to another name or action: a recipient typed for one name must not be one tap away
 * from receiving another.
 */
internal class MarketplaceTradeForm {

    /** The action whose dialog is open, or null. */
    var action by mutableStateOf<MarketplaceAction?>(null)
        private set
    var price by mutableStateOf("")
    var recipient by mutableStateOf("")

    /** The action [price] and [recipient] were typed for. */
    private var typedFor: MarketplaceAction? = null

    /** What the form holds now, to tell later whether it still does ([finished]). */
    val inputs: Inputs get() = Inputs(typedFor, price, recipient)

    data class Inputs(val action: MarketplaceAction?, val price: String, val recipient: String)

    fun open(action: MarketplaceAction) {
        if (typedFor != action) clear()
        typedFor = action
        this.action = action
    }

    /** Close the dialog and keep what was typed. */
    fun dismiss() {
        action = null
    }

    /**
     * The trade [action] describes with what is typed now.
     *
     * @throws IllegalArgumentException when an input is missing or malformed.
     */
    fun trade(action: MarketplaceAction): MarketplaceTrade = when (action) {
        is MarketplaceAction.SetPrice -> MarketplaceTrade.SetPrice(
            action.name,
            requireNotNull(price.toULongOrNull()) { "Enter a price in credits" },
        )
        is MarketplaceAction.Delist -> MarketplaceTrade.Delist(action.name)
        is MarketplaceAction.Transfer -> MarketplaceTrade.Transfer(
            action.name,
            requireNotNull(Base58.decodeIdentifier(recipient)) { "Enter a valid recipient identity" },
        )
        is MarketplaceAction.Purchase -> MarketplaceTrade.Purchase(action.name, action.expectedPriceCredits)
    }

    /** The trade built from [sent] succeeded: forget them, unless something else was typed since. */
    fun finished(sent: Inputs) {
        if (inputs == sent) clear()
    }

    private fun clear() {
        price = ""
        recipient = ""
        typedFor = null
    }
}
