package org.dashfoundation.example.ui.contracts.feeshares

/**
 * Reads the numbers a fee share form takes (← `FeeShareAmounts.swift`). It only turns text
 * into the number the SDK call takes: what a number may be (at least one share, a price of at
 * least one credit, no more shares than a contract has) is Rust's to judge, and its refusal
 * is shown where the form was sent.
 */
object FeeShareAmounts {
    /**
     * [text] as a number of shares, null when it is not a whole number 32 bits hold. Digit
     * grouping (`,`, `_`, spaces) is ignored.
     */
    fun shares(text: String): UInt? = digits(text).toUIntOrNull()

    /**
     * [text] as an amount of credits, null when it is not a whole number 64 bits hold. Digit
     * grouping (`,`, `_`, spaces) is ignored.
     */
    fun credits(text: String): ULong? = digits(text).toULongOrNull()

    /**
     * What [shares] cost at [pricePerShare], for the hint a purchase form shows beside the
     * total the user types; null when 64 bits do not hold it. The total a purchase agrees to
     * is always the user's own number.
     */
    fun cost(shares: UInt, pricePerShare: ULong): ULong? {
        if (shares == 0u || pricePerShare == 0uL) return 0uL
        val cost = shares.toULong() * pricePerShare
        return cost.takeIf { it / pricePerShare == shares.toULong() }
    }

    private fun digits(text: String): String =
        text.filterNot { it.isWhitespace() || it == ',' || it == '_' }
}

/** What a fee share form asks the screen to send (← `FeeShareRequest`). */
sealed class FeeShareRequest(val title: String) {
    /** Claim what the acting identity's holding is owed. */
    data object Claim : FeeShareRequest("Claim")

    /** Hand [shares] to [recipientId] (32 bytes). */
    class Transfer(val recipientId: ByteArray, val shares: UInt) : FeeShareRequest("Transfer")

    /** Offer [shares] at [pricePerShare] credits each. */
    data class Offer(val shares: UInt, val pricePerShare: ULong) : FeeShareRequest("Offer")

    /** Withdraw the acting identity's offer. */
    data object WithdrawOffer : FeeShareRequest("Withdraw offer")

    /** Buy [shares] from the offer of [sellerId] (32 bytes) for at most [totalAgreedPrice] credits in all. */
    class Purchase(
        val sellerId: ByteArray,
        val shares: UInt,
        val totalAgreedPrice: ULong,
    ) : FeeShareRequest("Purchase")
}
