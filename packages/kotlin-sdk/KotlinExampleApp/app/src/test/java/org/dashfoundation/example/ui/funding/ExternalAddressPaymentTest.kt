package org.dashfoundation.example.ui.funding

import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** What a payment from Core to someone else's Platform address locks, and whom it credits. */
class ExternalAddressPaymentTest {
    private val payee = PlatformAddressDestination(byteArrayOf(2) + ByteArray(32) { 1 })
    private val own = PlatformAddressDestination(byteArrayOf(2) + ByteArray(32) { 2 })
    private val change = OwnFundingTarget(0, own, "tdash1qown", ByteArray(32) { 2 }, isPostQuantum = true)

    @Test
    fun `should credit the payee exactly and return the rest to this wallet`() {
        val payment = externalAddressPayment(payee, "0.5", "0.51", change)!!
        assertEquals(51_000_000L, payment.lockDuffs)
        assertEquals(
            listOf(
                PlatformAddressDestinationFunding(payee, 50_000_000_000L),
                PlatformAddressDestinationFunding(own, null),
            ),
            payment.destinations,
        )
    }

    @Test
    fun `should describe no payment while a field is missing`() {
        assertNull(externalAddressPayment(null, "0.5", "0.01", change))
        assertNull(externalAddressPayment(payee, "0.5", "0.01", null))
        assertNull(externalAddressPayment(payee, "", "0.01", change))
        assertNull(externalAddressPayment(payee, "0.5", "", change))
    }

    @Test
    fun `should describe no payment to the address the rest goes to`() {
        assertNull(externalAddressPayment(own, "0.5", "0.01", change))
    }

    @Test
    fun `should not round an amount that does not fit its unit`() {
        assertNull("finer than a credit", externalAddressPayment(payee, "0.000000000001", "0.51", change))
        assertNull("finer than a duff", externalAddressPayment(payee, "0.5", "0.510000001", change))
    }
}
