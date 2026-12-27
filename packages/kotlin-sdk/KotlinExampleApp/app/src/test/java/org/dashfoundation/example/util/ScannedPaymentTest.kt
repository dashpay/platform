package org.dashfoundation.example.util

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ScannedPaymentTest {

    private val address = "XrHQ1dnAyTP9F3UsjaSVuoYhP3bngqsLgJ"

    @Test
    fun `should keep the address and amount of a dash URI`() {
        assertEquals(
            ScannedPayment(address, "1.5"),
            ScannedPayment.parse("dash:$address?amount=1.5&label=x"),
        )
    }

    @Test
    fun `should keep the address and drop an amount with a malformed percent escape`() {
        assertEquals(ScannedPayment(address, null), ScannedPayment.parse("dash:$address?amount=%zz"))
        assertEquals(ScannedPayment(address, null), ScannedPayment.parse("dash:$address?amount=1%"))
    }

    @Test
    fun `should give nothing for blank input`() {
        assertNull(ScannedPayment.parse("   "))
    }
}
