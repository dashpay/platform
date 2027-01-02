package org.dashfoundation.example.ui.dashpay

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

/** [dashPayWaitingText]: what the DashPay tab says while work waits for an unlock. */
class DashPayWaitingTextTest {

    @Test
    fun `should say nothing when nothing waits`() {
        assertNull(dashPayWaitingText(0))
    }

    /** The same words stand in the Swift and React Native example apps. */
    @Test
    fun `should name what may wait and what Unlock does`() {
        assertEquals(
            "DashPay setup is waiting: contact accounts to build, or requests from your contact code " +
                "to check. Unlock finishes it and reads the saved names and notes of contacts.",
            dashPayWaitingText(1),
        )
    }

    /** The SDK counts operations: two contacts of a restored wallet are four. */
    @Test
    fun `should not pass the number of operations off as contacts`() {
        val text = dashPayWaitingText(4)
        assertEquals(dashPayWaitingText(1), text)
        assertFalse(text.orEmpty().any(Char::isDigit))
    }
}
