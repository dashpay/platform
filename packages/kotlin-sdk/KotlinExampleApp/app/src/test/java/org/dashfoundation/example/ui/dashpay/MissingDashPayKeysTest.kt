package org.dashfoundation.example.ui.dashpay

import org.junit.Assert.assertEquals
import org.junit.Test

/** [missingDashPayKeysToOffer]: which cards the DashPay tab shows, from Rust's two answers. */
class MissingDashPayKeysTest {

    /** Neither kind needs the other, so an identity that lacks both can add either one. */
    @Test
    fun `should offer each kind the wallet said is missing`() {
        val classical = MissingDashPayKeys.CLASSICAL
        val keyExchange = MissingDashPayKeys.KEY_EXCHANGE
        assertEquals(listOf(classical, keyExchange), missingDashPayKeysToOffer(true, true))
        assertEquals(listOf(classical), missingDashPayKeysToOffer(true, false))
        assertEquals(listOf(keyExchange), missingDashPayKeysToOffer(false, true))
        assertEquals(emptyList<MissingDashPayKeys>(), missingDashPayKeysToOffer(false, false))
    }

    @Test
    fun `should not offer a kind whose read failed`() {
        assertEquals(listOf(MissingDashPayKeys.KEY_EXCHANGE), missingDashPayKeysToOffer(null, true))
        assertEquals(listOf(MissingDashPayKeys.CLASSICAL), missingDashPayKeysToOffer(true, null))
        assertEquals(emptyList<MissingDashPayKeys>(), missingDashPayKeysToOffer(null, null))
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
