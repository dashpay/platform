package org.dashfoundation.example.ui.contracts

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.formatCredits

/**
 * What a document's price means to a buyer: port of `DocumentPriceOffer.swift`.
 * No price and a price of 0 are two different things: without a price nobody
 * can buy the document, at 0 anyone who may buy it can take it for the fees
 * alone, once the network carries out such a purchase.
 */
internal sealed interface DocumentPriceOffer {
    /** The document has no price. */
    data object NotForSale : DocumentPriceOffer

    /** Priced at 0, on a network that carries out a purchase at 0. */
    data object Free : DocumentPriceOffer

    /** Priced at 0, on a network that does not ([known]), or that has not shown its version yet. */
    data class ZeroNotOffered(val known: Boolean) : DocumentPriceOffer

    data class Priced(val credits: Long) : DocumentPriceOffer

    /** The price a purchase offers, or null when none is offered. */
    val purchasePrice: Long?
        get() = when (this) {
            Free -> 0
            is Priced -> credits
            NotForSale, is ZeroNotOffered -> null
        }

    /** The price row. */
    val priceText: String
        get() = when (this) {
            NotForSale -> "Not for sale"
            Free -> "Free, only the fees are paid"
            is ZeroNotOffered -> "0 credits"
            is Priced -> formatPrice(credits)
        }

    /** Why no purchase is offered, or null when one is. */
    val refusal: String?
        get() = when (this) {
            NotForSale -> "This document is not currently for sale."
            is ZeroNotOffered -> if (known) {
                "This document is priced at 0. Before protocol version 16 the network usually " +
                    "cannot carry out such a purchase, so it is not offered."
            } else {
                "This document is priced at 0, and it is not known yet whether the network " +
                    "carries out a purchase at 0. Look the document up again."
            }
            Free, is Priced -> null
        }

    /** The purchase button, which names what the tap agrees to pay. */
    val purchaseTitle: String
        get() = when (this) {
            Free -> "Purchase for Free (only the fees)"
            is Priced -> "Purchase for ${formatPrice(credits)}"
            NotForSale, is ZeroNotOffered -> "Purchase"
        }

    companion object {
        /**
         * The offer of a document priced at [price] (null: it has none).
         * [zeroPriceIsFree] is the SDK's answer for the network
         * ([ProtocolVersionInfo.zeroPriceIsFree][org.dashfoundation.dashsdk.queries.ProtocolVersionInfo.zeroPriceIsFree]).
         */
        fun of(price: Long?, zeroPriceIsFree: Boolean?): DocumentPriceOffer = when {
            price == null -> NotForSale
            price != 0L -> Priced(price)
            zeroPriceIsFree == true -> Free
            else -> ZeroNotOffered(known = zeroPriceIsFree != null)
        }

        /** In credits below 0.00001 DASH, which [formatCredits] would round, down to 0 DASH. */
        private fun formatPrice(credits: Long): String =
            if (credits < 1_000_000) "$credits credits" else formatCredits(credits)
    }
}

/** What an owner who enters a price of 0 reads before the tap; the same text in every example app. */
internal const val ZERO_PRICE_WARNING =
    "At a price of 0 the document is free: from protocol version 16 anyone who may buy it can " +
        "take it, paying only the fees."

/** The owner's price field, with [ZERO_PRICE_WARNING] once it holds 0. */
@Composable
internal fun NewPriceField(text: String, enabled: Boolean, onChange: (String) -> Unit) {
    OutlinedTextField(
        value = text,
        onValueChange = { onChange(it.filter(Char::isDigit)) },
        label = { Text("New price (credits)") },
        supportingText = {
            Text(
                "0 does not take the document off sale. This app cannot do that: it takes a " +
                    "transfer to the current owner from another client.",
            )
        },
        singleLine = true,
        enabled = enabled,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        modifier = Modifier.fillMaxWidth().testTag("documentWithPrice.newPrice"),
    )
    if (text.toLongOrNull() == 0L) {
        Text(
            ZERO_PRICE_WARNING,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("documentWithPrice.zeroPriceWarning"),
        )
    }
}

/**
 * The buyer's section. [offer] is null until a document is looked up. A type
 * without a trade mode ([noTrading]) says that instead of why the price
 * offers nothing. [canSubmit] is all the button needs besides the offer.
 */
@Composable
internal fun PurchaseSection(
    offer: DocumentPriceOffer?,
    noTrading: Boolean,
    canSubmit: Boolean,
    isSubmitting: Boolean,
    onPurchase: (price: Long) -> Unit,
) {
    FormSection(title = "Purchase") {
        val refusal = offer?.refusal
        if (noTrading) {
            NoTradingWarning()
        } else if (refusal != null) {
            Text(
                refusal,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("documentWithPrice.refusal"),
            )
        }
        val price = offer?.purchasePrice
        SubmitButton(
            text = offer?.purchaseTitle ?: "Purchase",
            isLoading = isSubmitting,
            enabled = canSubmit && !noTrading && price != null,
            modifier = Modifier.fillMaxWidth().testTag("documentWithPrice.purchase"),
        ) {
            if (price != null) onPurchase(price)
        }
    }
}
