package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL_KEYS_MISSING
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING
import org.dashfoundation.example.ui.dashpay.ContactRequestRouteState.Failed
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeReadDisposition.BLOCKED
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeReadDisposition.COMPLETE
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeReadDisposition.READ_AGAIN
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
            ContactRequestRouteReader.read(sync = { Failed("the device was locked") }, route = { CLASSICAL }),
        )
    }

    /** Code 74 says only that the read is missing: the read's own reason is the one to act on. */
    @Test
    fun `should say why the read did not finish when the route waits for it`() = runTest {
        assertEquals(
            Failed("the device was locked"),
            ContactRequestRouteReader.read(sync = { Failed("the device was locked") }, route = { throw notRead }),
        )
        assertEquals(
            Failed(
                "Still reading private contact requests. Try again in a moment.",
                afterTap = ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE,
            ),
            ContactRequestRouteReader.read(sync = { null }, route = { throw notRead }),
        )
    }

    /**
     * With no node in reach the route itself fails first, whatever became of
     * the read. The wallet's text never stands alone: what it means for the
     * user comes before it.
     */
    @Test
    fun `should say in plain words that a route could not be read`() = runTest {
        for (unfinished in listOf(null, Failed("the device was locked"))) {
            assertEquals(
                Failed(
                    "Your contact requests could not be read. Try again. no node answered",
                    afterTap = "Your contact requests could not be read, so nothing was sent. " +
                        "Try again. no node answered",
                ),
                ContactRequestRouteReader.read(
                    sync = { unfinished },
                    route = { throw DashSdkError.NetworkError("no node answered") },
                ),
            )
        }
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
        assertNull(ContactRequestRouteReader.unfinished(keyExchangeRead(COMPLETE)))
        assertTrue(
            ContactRequestRouteReader.unfinished(DashSdkError.NetworkError("no node answered"))!!
                .message.endsWith("Try again. no node answered"),
        )
    }

    /**
     * The form reads by itself as soon as a recipient is picked, also right after
     * a request was paid for. "Nothing was sent" would be taken for that one, so
     * only the answer to a tap that asked to send says it.
     */
    @Test
    fun `should say that nothing was sent only in answer to a tap`() = runTest {
        val phraseMissing = DashSdkError.PlatformWallet.SigningKeyUnavailable("31")
        val failures = listOf(
            ContactRequestRouteReader.unfinished(DashSdkError.NetworkError("no node answered")),
            ContactRequestRouteReader.unfinished(phraseMissing),
            ContactRequestRouteReader.unfinished(keyExchangeRead(BLOCKED, isLocked = true)),
            ContactRequestRouteReader.unfinished(keyExchangeRead(READ_AGAIN, unsaved = 1)),
            ContactRequestRouteReader.unfinished(keyExchangeRead(BLOCKED)),
            ContactRequestRouteReader.read(sync = { null }, route = { throw notRead }) as Failed,
        )
        for (failed in failures) {
            assertFalse(failed!!.message, failed.message.contains("nothing", ignoreCase = true))
            val accepted = acceptOnRoute<Request>(
                failed,
                CollisionAccept.ThroughKeyExchange,
                { error("no route") },
                { false },
                { _, _ -> null },
            )
            val answers = listOf(
                (failed.nextStep(agreedTo = KEY_EXCHANGE) as ContactRequestStep.Stop).message,
                (accepted as AcceptResult.Stopped).message,
                (failed.afterTap() as Failed).message,
            )
            for (answer in answers) assertTrue(answer, answer.contains("nothing was sent", ignoreCase = true))
        }
    }

    /** Each reason names what the user can do about it. */
    @Test
    fun `should say why a read that ended is unfinished`() {
        assertNull("the wallet's word", ContactRequestRouteReader.unfinished(keyExchangeRead(COMPLETE, isLocked = true, unsaved = 1)))
        val locked = ContactRequestRouteReader.unfinished(keyExchangeRead(BLOCKED, isLocked = true, unsaved = 1))
        assertTrue(locked!!.message, locked.message.contains("Unlock the device"))
        assertEquals(
            Failed(
                "Your contact requests were read but could not be saved. Try again.",
                afterTap = "Your contact requests were read but could not be saved, so nothing was sent. Try again.",
            ),
            ContactRequestRouteReader.unfinished(keyExchangeRead(READ_AGAIN, unsaved = 1)),
        )
        assertEquals(
            Failed(
                "Some of your contact requests cannot be read right now. Try again later.",
                afterTap = "Some of your contact requests cannot be read right now, so nothing was sent. Try again later.",
            ),
            ContactRequestRouteReader.unfinished(keyExchangeRead(BLOCKED)),
        )
        assertNull("the route says it", ContactRequestRouteReader.unfinished(keyExchangeRead(READ_AGAIN)))
    }

    /**
     * Code 31, which Rust classes as maybe sent although the read pays for
     * nothing. It is said as what it is, and with no advice to try again.
     */
    @Test
    fun `should say that the recovery phrase is missing`() {
        val error = DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 31,
                message = "signer_error:key_unavailable: x",
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
            ),
        )
        for (text in listOf(
            ContactRequestRouteReader.unfinished(error)?.message,
            ContactRequestRouteReader.unfinished(error)?.afterTap,
            KeyExchangeContactRefreshNotice.notice(error),
            PrivateContactRefreshNotice.notice(error),
        )) {
            assertTrue(text, text!!.contains("recovery phrase is not stored on this device"))
            for (wrong in listOf("signer_error", "ry again", "may have gone through")) {
                assertFalse(text, text.contains(wrong))
            }
        }
        assertNull(ContactRequestRouteReader.missingRecoveryPhrase(DashSdkError.NetworkError("no node answered")))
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

    /**
     * The read before the route can find our own reply. The request is then
     * gone because it is answered, not because the wallet lost it.
     */
    @Test
    fun `should take a request that is gone as answered only for a contact`() = runTest {
        assertEquals(RequestToAccept.Answered, RequestToAccept.find<String>({ null }, { true }))
        assertEquals(RequestToAccept.Missing, RequestToAccept.find<String>({ null }, { false }))
        // One that waits is accepted, also from a contact who sent a new one.
        assertEquals(
            RequestToAccept.Waiting("theirs"),
            RequestToAccept.find({ "theirs" }, { throw AssertionError("asked only without a request") }),
        )
    }

    @Test
    fun `should not take a failed read for an answer`() = runTest {
        val failed = DashSdkError.PlatformWallet.WalletOperation("read failed")
        for (find in listOf<suspend () -> RequestToAccept<String>>(
            { RequestToAccept.find({ throw failed }, { true }) },
            { RequestToAccept.find({ null }, { throw failed }) },
        )) {
            assertEquals("read failed", runCatching { find() }.exceptionOrNull()?.message)
        }
    }

    /** On a first tap after a restart too: nobody is asked to pay for what is done. */
    @Test
    fun `should look whether a request is answered before it asks the user to pay`() = runTest {
        val theirs = Request()
        assertEquals(AcceptResult.AlreadyAnswered, theirs.accept(KEY_EXCHANGE, RequestToAccept.Answered))
        // Nor is it stopped by keys that are missing for a reply nobody needs.
        assertEquals(AcceptResult.AlreadyAnswered, theirs.accept(KEY_EXCHANGE_KEYS_MISSING, RequestToAccept.Answered))
        assertEquals(AcceptResult.Missing, theirs.accept(KEY_EXCHANGE, RequestToAccept.Missing))
        assertEquals(emptyList<CollisionAccept>(), theirs.acceptedAs)

        assertEquals(
            AcceptResult.AskFirst(CollisionAccept.ThroughKeyExchange),
            theirs.accept(KEY_EXCHANGE, RequestToAccept.Waiting(theirs)),
        )
        assertEquals(
            AcceptResult.Stopped(ROUTE_CHANGED_MESSAGE),
            theirs.accept(CLASSICAL, RequestToAccept.Waiting(theirs), agreedTo = CollisionAccept.ThroughKeyExchange),
        )
        assertEquals("nothing is sent without an answer", emptyList<CollisionAccept>(), theirs.acceptedAs)
        assertEquals("the handle is released each time", 2, theirs.closed)
    }

    /** Whichever private kind it is: an older one costs the same as one through a key exchange. */
    @Test
    fun `should ask before every reply that is paid from the shielded balance`() = runTest {
        for ((route, accept) in listOf(
            KEY_EXCHANGE to CollisionAccept.ThroughKeyExchange,
            CLASSICAL to CollisionAccept.PrivateReply,
        )) {
            val theirs = Request(camePrivately = true)
            val waits = RequestToAccept.Waiting(theirs)
            assertTrue(accept.isPaidFromShieldedBalance)
            assertEquals(AcceptResult.AskFirst(accept), theirs.accept(route, waits))
            assertEquals("$route: nothing is sent before", emptyList<CollisionAccept>(), theirs.acceptedAs)
            assertEquals(1, theirs.closed)

            assertEquals(AcceptResult.Accepted(), theirs.accept(route, waits, agreedTo = accept))
            assertEquals("and then what was asked about", listOf(accept), theirs.acceptedAs)
        }
        val stopped = Request(camePrivately = true)
        assertEquals(
            AcceptResult.Stopped(ROUTE_CHANGED_MESSAGE),
            stopped.accept(KEY_EXCHANGE, RequestToAccept.Waiting(stopped), agreedTo = CollisionAccept.PrivateReply),
        )
        assertEquals(emptyList<CollisionAccept>(), stopped.acceptedAs)
    }

    /** Whether the wallet would pay is not known then, so neither a question nor a reply follows. */
    @Test
    fun `should send nothing when it cannot tell whether the reply is paid for`() = runTest {
        val theirs = Request()
        val failed = runCatching {
            acceptOnRoute(
                route = Loaded(CLASSICAL),
                agreedTo = null,
                find = { RequestToAccept.Waiting(theirs) },
                repliesPrivately = { throw DashSdkError.PlatformWallet.WalletOperation("read failed") },
                accept = { _, reply -> theirs.answer(reply) },
            )
        }
        assertEquals("read failed", failed.exceptionOrNull()?.message)
        assertEquals(emptyList<CollisionAccept>(), theirs.acceptedAs)
        assertEquals(1, theirs.closed)
    }

    @Test
    fun `should accept a request that waits on the route the user agreed to`() = runTest {
        val theirs = Request()
        assertEquals(
            AcceptResult.Accepted(),
            theirs.accept(KEY_EXCHANGE, RequestToAccept.Waiting(theirs), agreedTo = CollisionAccept.ThroughKeyExchange),
        )
        assertEquals("a public one asks nothing", AcceptResult.Accepted(), theirs.accept(CLASSICAL, RequestToAccept.Waiting(theirs)))
        assertEquals(listOf(CollisionAccept.ThroughKeyExchange, CollisionAccept.PublicReply), theirs.acceptedAs)
        assertEquals(2, theirs.closed)
        assertEquals("and so is each contact it gave", 2, theirs.contactsClosed)
    }

    @Test
    fun `should pass on why the reply carries no shielded address`() = runTest {
        val missing = MissingShieldedAddress(MissingShieldedAddress.Reason.IDENTITY_NOT_PROVED, isExpected = false)
        val theirs = Request(missing = missing)
        assertEquals(AcceptResult.Accepted(missing), theirs.accept(CLASSICAL, RequestToAccept.Waiting(theirs)))
        assertEquals(1, theirs.contactsClosed)
    }

    /** A route that could not be read, or a look that failed, sends nothing. */
    @Test
    fun `should send nothing when a read before the accept failed`() = runTest {
        val theirs = Request()
        assertEquals(
            AcceptResult.Stopped("no node answered"),
            acceptOnRoute(
                route = ContactRequestRouteState.Failed("no node answered"),
                agreedTo = CollisionAccept.ThroughKeyExchange,
                find = { throw AssertionError("there is no route to look it up for") },
                repliesPrivately = { false },
                accept = { _: Request, reply -> theirs.answer(reply) },
            ),
        )
        val failed = runCatching {
            acceptOnRoute(
                route = Loaded(KEY_EXCHANGE),
                agreedTo = CollisionAccept.ThroughKeyExchange,
                find = { throw DashSdkError.PlatformWallet.WalletOperation("read failed") },
                repliesPrivately = { false },
                accept = { _: Request, reply -> theirs.answer(reply) },
            )
        }
        assertEquals("read failed", failed.exceptionOrNull()?.message)
        assertEquals("the screens note the reply only here", emptyList<CollisionAccept>(), theirs.acceptedAs)
    }

    /** Stands in for the native request, which has to be closed. */
    private class Request(
        val camePrivately: Boolean = false,
        val missing: MissingShieldedAddress? = null,
    ) : AutoCloseable {
        val acceptedAs = mutableListOf<CollisionAccept>()
        var closed = 0
        var contactsClosed = 0

        override fun close() {
            closed++
        }

        suspend fun accept(
            route: ContactRequestRoute,
            found: RequestToAccept<Request>,
            agreedTo: CollisionAccept? = null,
        ) = acceptOnRoute(
            ContactRequestRouteState.Loaded(route),
            agreedTo,
            { found },
            { camePrivately },
            { _, reply -> answer(reply) },
        )

        /** Accepts it with [reply]; closing the contact that gives is counted too. */
        fun answer(reply: CollisionAccept): AcceptedReply {
            acceptedAs += reply
            return AcceptedReply({ contactsClosed++ }, missing)
        }
    }

    /** The wallet alone reads a code. What it refuses is not looked up, so nothing can be sent for it. */
    @Test
    fun `should take the username of a scanned code from the wallet, and refuse what it refuses`() {
        val asked = mutableListOf<String>()
        assertEquals(ScannedCode.Names("bob"), ScannedCode.of("dash:?du=bob&dapk=key") { asked += it; "bob" })
        assertEquals(listOf("dash:?du=bob&dapk=key"), asked)
        assertEquals(
            ScannedCode.Refused("This contact code could not be read, so nothing was sent. contact URI missing dapk (key)"),
            ScannedCode.of("dash:?du=bob") {
                throw DashSdkError.PlatformWallet.WalletOperation("contact URI missing dapk (key)")
            },
        )
    }

    private fun Loaded(route: ContactRequestRoute) = ContactRequestRouteState.Loaded(route)
}
