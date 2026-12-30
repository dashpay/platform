package org.dashfoundation.example.ui.contracts.feeshares

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Pins what the fee share forms read from their text fields (← `FeeShareAmountsTests.swift`).
 * The forms only turn text into the numbers the SDK takes: nothing here says what a number may
 * be, which is Rust's and Platform's to judge.
 */
class FeeShareAmountsTest {

    @Test
    fun shouldReadSharesAsAWholeNumberOf32Bits() {
        assertEquals(100_000u, FeeShareAmounts.shares("100000"))
        assertEquals(1_000_000u, FeeShareAmounts.shares(" 1,000,000 "))
        assertEquals(UInt.MAX_VALUE, FeeShareAmounts.shares("4294967295"))
        for (text in listOf("", "abc", "-1", "1.5", "4294967296")) {
            assertNull(text, FeeShareAmounts.shares(text))
        }
    }

    /**
     * The form does not refuse numbers Rust refuses: 0 shares and more shares than a contract
     * can have are passed on, and Rust answers.
     */
    @Test
    fun shouldNotJudgeANumberOfShares() {
        assertEquals(0u, FeeShareAmounts.shares("0"))
        assertEquals(1_000_001u, FeeShareAmounts.shares("1000001"))
        assertEquals(0uL, FeeShareAmounts.credits("0"))
    }

    @Test
    fun shouldReadCreditsUpToTheLastValue64BitsHold() {
        assertEquals(1_000uL, FeeShareAmounts.credits("1000"))
        assertEquals(ULong.MAX_VALUE, FeeShareAmounts.credits("18_446_744_073_709_551_615"))
        for (text in listOf("", "ten", "-5", "0.5", "18446744073709551616")) {
            assertNull(text, FeeShareAmounts.credits(text))
        }
    }

    /** The hint beside a purchase's total: the cost at the price shown, and nothing when 64 bits do not hold it. */
    @Test
    fun shouldShowTheCostAtThePriceShownOrNothingWhenItOverflows() {
        assertEquals(50_000_000uL, FeeShareAmounts.cost(50_000u, 1_000uL))
        assertEquals(0uL, FeeShareAmounts.cost(0u, ULong.MAX_VALUE))
        assertEquals(ULong.MAX_VALUE, FeeShareAmounts.cost(1u, ULong.MAX_VALUE))
        assertNull(FeeShareAmounts.cost(2u, ULong.MAX_VALUE))
        assertNull(FeeShareAmounts.cost(UInt.MAX_VALUE, ULong.MAX_VALUE))
    }

    @Test
    fun shouldNameEachRequest() {
        val id = ByteArray(32) { 7 }
        assertEquals("Claim", FeeShareRequest.Claim.title)
        assertEquals("Transfer", FeeShareRequest.Transfer(id, 1u).title)
        assertEquals("Offer", FeeShareRequest.Offer(1u, 1uL).title)
        assertEquals("Withdraw offer", FeeShareRequest.WithdrawOffer.title)
        assertEquals("Purchase", FeeShareRequest.Purchase(id, 1u, 1uL).title)
    }
}
