package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL_KEYS_MISSING
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** How the app asks Rust for the route to a contact and follows it. */
class ContactRequestRoutesTest {

    private val notRead = DashSdkError.PlatformWallet.PrivateContactStoreNotRead("not read yet")

    @Test
    fun `should read the requests through key exchanges before it asks for the route`() = runTest {
        val calls = mutableListOf<String>()
        val state = ContactRequestRouteReader.read(
            sync = { calls += "sync"; null },
            route = { calls += "route"; KEY_EXCHANGE },
        )
        assertEquals(listOf("sync", "route"), calls)
        assertEquals(ContactRequestRouteState.Loaded(KEY_EXCHANGE), state)
    }

    /** Rust says whether the route needs the read: one it can answer without it stands. */
    @Test
    fun `should follow a route Rust gives although the read did not finish`() = runTest {
        assertEquals(
            ContactRequestRouteState.Loaded(CLASSICAL),
            ContactRequestRouteReader.read(sync = { "the device was locked" }, route = { CLASSICAL }),
        )
    }

    /** Code 74 says only that the read is missing: the read's own reason is the one to act on. */
    @Test
    fun `should say why the read did not finish when the route waits for it`() = runTest {
        assertEquals(
            ContactRequestRouteState.Failed("the device was locked"),
            ContactRequestRouteReader.read(sync = { "the device was locked" }, route = { throw notRead }),
        )
        assertEquals(
            ContactRequestRouteState.Failed(ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE),
            ContactRequestRouteReader.read(sync = { null }, route = { throw notRead }),
        )
        assertEquals(
            ContactRequestRouteState.Failed("no node answered"),
            ContactRequestRouteReader.read(
                sync = { "the device was locked" },
                route = { throw DashSdkError.NetworkError("no node answered") },
            ),
        )
    }

    @Test
    fun `should not swallow the cancellation of a screen that was left`() = runTest {
        try {
            ContactRequestRouteReader.read(sync = { null }, route = { throw CancellationException("left") })
            fail("the cancellation is thrown on")
        } catch (e: CancellationException) {
            assertEquals("left", e.message)
        }
    }

    @Test
    fun `should stay quiet where the network has no key exchanges`() {
        assertNull(ContactRequestRouteReader.unfinished(DashSdkError.PlatformWallet.ProtocolVersionNotActive("15")))
        assertNull(ContactRequestRouteReader.unfinished(secureStoreLocked = false))
        assertTrue(ContactRequestRouteReader.unfinished(secureStoreLocked = true)!!.contains("Unlock the device"))
        assertTrue(
            ContactRequestRouteReader.unfinished(DashSdkError.NetworkError("no node answered"))!!
                .endsWith("Try again. no node answered"),
        )
    }

    /** A paid request is never sent on a tap that did not say so. */
    @Test
    fun `should ask before a request that is paid for`() {
        assertEquals(ContactRequestStep.AskFirst, Loaded(KEY_EXCHANGE).nextStep(agreedTo = null))
        assertEquals(ContactRequestStep.Go(KEY_EXCHANGE), Loaded(KEY_EXCHANGE).nextStep(agreedTo = KEY_EXCHANGE))
        assertEquals(ContactRequestStep.Go(CLASSICAL), Loaded(CLASSICAL).nextStep(agreedTo = null))
        assertEquals(ContactRequestStep.Go(CLASSICAL), Loaded(CLASSICAL).nextStep(agreedTo = CLASSICAL))
    }

    /** Neither a paid request nor a public one goes out on a decision made about the other. */
    @Test
    fun `should send nothing when the route changed since the user decided`() {
        for ((agreed, now) in listOf(CLASSICAL to KEY_EXCHANGE, KEY_EXCHANGE to CLASSICAL)) {
            assertEquals(ContactRequestStep.Stop(ROUTE_CHANGED_MESSAGE), Loaded(now).nextStep(agreedTo = agreed))
        }
        assertEquals(
            ContactRequestStep.Stop("no node answered"),
            ContactRequestRouteState.Failed("no node answered").nextStep(agreedTo = KEY_EXCHANGE),
        )
    }

    @Test
    fun `should name the card that adds the keys a route waits for`() {
        for ((route, keys) in mapOf(
            KEY_EXCHANGE_KEYS_MISSING to MissingDashPayKeys.KEY_EXCHANGE,
            CLASSICAL_KEYS_MISSING to MissingDashPayKeys.CLASSICAL,
        )) {
            for (agreedTo in listOf(null, KEY_EXCHANGE, CLASSICAL)) {
                assertEquals(ContactRequestStep.Stop(keys.addFirstMessage), Loaded(route).nextStep(agreedTo))
            }
            assertEquals(keys.addFirstMessage, route.note)
            assertTrue(keys.addFirstMessage.contains("\"${keys.title}\" on the DashPay tab"))
        }
    }

    @Test
    fun `should say of a request through a key exchange that it is private and paid for`() {
        assertEquals(PRIVATE_AND_PAID_NOTE, KEY_EXCHANGE.note)
        assertTrue(PRIVATE_AND_PAID_NOTE.contains("paid from this wallet's shielded balance"))
        assertNull("the older requests go out as before", CLASSICAL.note)
    }

    /** As Rust's `parse_dashpay_contact_uri` reads it: the last `du`, taken as it stands. */
    @Test
    fun `should read the username of a contact QR code as Rust does`() {
        assertEquals("bob", ContactQrCode.username("dash:?du=bob&dapk=key"))
        assertEquals("bob", ContactQrCode.username("dash:Xabc123?amount=0.1&dapk=key&du=bob"))
        assertEquals("carol", ContactQrCode.username("dash:?du=bob&du=carol&dapk=key"))
        assertEquals("bob", ContactQrCode.username("dash:du=bob&dapk=key"))
        assertEquals("a%20b", ContactQrCode.username("dash:?du=a%20b"))
        for (other in listOf("", "bob", "http:?du=bob", "dash:?dapk=key", "dash:?du=&dapk=key", "dash:?dub=bob")) {
            assertNull(other, ContactQrCode.username(other))
        }
    }

    private fun Loaded(route: ContactRequestRoute) = ContactRequestRouteState.Loaded(route)
}
