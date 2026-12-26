package org.dashfoundation.example.ui.dashpay

import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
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

    /** The tab can show another identity and come back while the update runs. */
    @Test
    fun `should run one addition at a time for each identity`() {
        val additions = DashPayKeyAdditions()
        assertTrue(additions.start("aa", MissingDashPayKeys.CLASSICAL))
        assertFalse(additions.start("aa", MissingDashPayKeys.KEY_EXCHANGE))
        assertFalse(additions.start("aa", MissingDashPayKeys.CLASSICAL))
        assertTrue(additions.start("bb", MissingDashPayKeys.KEY_EXCHANGE))
        assertEquals(MissingDashPayKeys.CLASSICAL, additions.running("aa"))

        additions.finish("aa", MissingDashPayKeys.CLASSICAL, succeeded = true)
        assertNull(additions.running("aa"))
        assertEquals(MissingDashPayKeys.KEY_EXCHANGE, additions.running("bb"))
        assertEquals(1, additions.completed)
        assertTrue(additions.start("aa", MissingDashPayKeys.KEY_EXCHANGE))
    }

    @Test
    fun `should keep why an addition failed until it is tried again`() {
        val additions = DashPayKeyAdditions()
        additions.start("aa", MissingDashPayKeys.CLASSICAL)
        additions.finish("aa", MissingDashPayKeys.CLASSICAL, succeeded = false, error = "refused")
        assertEquals("refused", additions.error("aa", MissingDashPayKeys.CLASSICAL))
        assertNull(additions.error("aa", MissingDashPayKeys.KEY_EXCHANGE))
        assertNull(additions.error("bb", MissingDashPayKeys.CLASSICAL))
        assertEquals(0, additions.completed)

        additions.start("aa", MissingDashPayKeys.CLASSICAL)
        assertNull(additions.error("aa", MissingDashPayKeys.CLASSICAL))
    }

    /** The older pair turns contact requests on only for an identity that sends none without it. Swift's words. */
    @Test
    fun `should say what the older keys add by what the identity can send`() {
        assertEquals(
            "Private contact requests already work. These keys add the older kind, which contacts need to pay " +
                "you on the Core chain today. Paid from the identity's credits.",
            MissingDashPayKeys.CLASSICAL.text(ContactRequestRoute.KEY_EXCHANGE),
        )
        for (route in ContactRequestRoute.entries - ContactRequestRoute.KEY_EXCHANGE + null) {
            assertEquals(
                "$route",
                "This identity lacks keys it needs to send and receive contact requests. Adding them is paid " +
                    "from the identity's credits.",
                MissingDashPayKeys.CLASSICAL.text(route),
            )
        }
        assertEquals(
            MissingDashPayKeys.KEY_EXCHANGE.text(null),
            MissingDashPayKeys.KEY_EXCHANGE.text(ContactRequestRoute.KEY_EXCHANGE),
        )
        assertTrue(MissingDashPayKeys.CLASSICAL.addFirstMessage.contains("\"Add contact request keys\""))
    }

    /** The tags are the accessibility identifiers of the Swift app. */
    @Test
    fun `should name each card and its tags as the Swift app does`() {
        assertEquals("Add contact request keys", MissingDashPayKeys.CLASSICAL.title)
        assertEquals("dashpay.classicalKeys", MissingDashPayKeys.CLASSICAL.testTag)
        assertEquals("Get ready for private key exchanges", MissingDashPayKeys.KEY_EXCHANGE.title)
        assertEquals("dashpay.keyExchangeKeys", MissingDashPayKeys.KEY_EXCHANGE.testTag)
    }
}
