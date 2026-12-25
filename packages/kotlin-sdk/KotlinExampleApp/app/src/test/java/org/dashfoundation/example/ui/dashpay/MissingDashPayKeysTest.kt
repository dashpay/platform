package org.dashfoundation.example.ui.dashpay

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** [missingDashPayKeysToOffer]: which one card the DashPay tab shows, from Rust's two answers. */
class MissingDashPayKeysTest {

    @Test
    fun `should offer the classical keys first whatever the key exchange answer is`() {
        for (needsKeyExchangeKeys in listOf(true, false, null)) {
            assertEquals(MissingDashPayKeys.CLASSICAL, missingDashPayKeysToOffer(true, needsKeyExchangeKeys))
        }
    }

    @Test
    fun `should offer the key exchange keys once the classical ones are not missing`() {
        assertEquals(MissingDashPayKeys.KEY_EXCHANGE, missingDashPayKeysToOffer(false, true))
    }

    @Test
    fun `should offer nothing when no key is missing or a read failed`() {
        assertNull(missingDashPayKeysToOffer(false, false))
        assertNull(missingDashPayKeysToOffer(false, null))
        assertNull(missingDashPayKeysToOffer(null, true))
        assertNull(missingDashPayKeysToOffer(null, false))
        assertNull(missingDashPayKeysToOffer(null, null))
    }

    /** The tags are the accessibility identifiers of the Swift app. */
    @Test
    fun `should name each card and its tags as the Swift app does`() {
        assertEquals("Turn on contact requests", MissingDashPayKeys.CLASSICAL.title)
        assertEquals("dashpay.classicalKeys", MissingDashPayKeys.CLASSICAL.testTag)
        assertEquals("Get ready for private key exchanges", MissingDashPayKeys.KEY_EXCHANGE.title)
        assertEquals("dashpay.keyExchangeKeys", MissingDashPayKeys.KEY_EXCHANGE.testTag)
    }
}
