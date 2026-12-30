package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.EARLIER_UNSETTLED
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.POSSIBLE
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.dashfoundation.example.util.toHex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * What a contact request does to the screens while it runs and once it ended:
 * those through a key exchange (TEST_PLAN DP-61 to DP-63, DP-65) and the older
 * ones (DP-01, DP-02, DP-22, DP-24, DP-25).
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ContactRequestRunsTest {

    private val key = Key("aa", "01")
    private val first = Request(Kind.FIRST, "bob")
    private val reply = Request(Kind.REPLY, "bob")
    private val rotation = Request(Kind.ROTATION, "bob")

    private val sentUnsettled = ContactRequestEnd.Failed(
        ContactRequestSubmissionOutcome.MayHaveGoneThrough,
        ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
        isHeld = false,
    )

    private fun TestScope.coordinator() =
        ContactRequestCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))

    /** The wallet holds the pair of a request that is being sent, as it holds one that outlived its send. */
    private val held = PrivateRepliesPendingSnapshot().recorded(
        ContactRequestHolds(privatelyHeld = setOf("01"), throughKeyExchange = setOf("01")),
        listOf("01"),
    )
    private val free = PrivateRepliesPendingSnapshot().recorded(ContactRequestHolds(), listOf("01"))

    // region One at a time for a pair

    @Test
    fun `should pay once for two taps, also from another screen and for another kind`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<ContactRequestEnd>()
        var paid = 0

        assertTrue(coordinator.start(key, reply) { paid++; proof.await() })
        for (again in listOf(reply, first, rotation)) {
            assertFalse(coordinator.start(key, again) { paid++; ContactRequestEnd.Sent })
        }
        assertTrue(
            "another contact is its own",
            coordinator.start(key.copy(contactIdHex = "02"), first) { ContactRequestEnd.Sent },
        )

        proof.complete(ContactRequestEnd.Sent)
        assertEquals(1, paid)
        assertTrue(coordinator.state.value.running.isEmpty())
        assertEquals(ContactRequestEnd.Sent, coordinator.state.value.ended[key]?.end)
    }

    /**
     * The button follows the wallet's answer, asked after the last one ended. The wallet
     * allows none while a payment may still land, and answers the next one with one that did.
     */
    @Test
    fun `should offer another rotation after an uncertain one as soon as the wallet says that one can follow`() = runTest {
        for (end in listOf(sentUnsettled, sentUnsettled.copy(isHeld = true), refusedAsPending(delivery = 1))) {
            val coordinator = coordinator()
            assertTrue(coordinator.start(key, rotation) { end })
            val state = coordinator.state.value
            for (rotation in KeyExchangeRotation.entries + null) {
                assertEquals("$end, $rotation", rotation == POSSIBLE, state.offersRotation(key, rotation))
            }
            for (holds in listOf(free, held)) {
                val text = state.rotationNotice(key, holds, POSSIBLE, syncNotice = null).text
                assertFalse("$end: $text", text != null && onItsWay.containsMatchIn(text))
            }
            assertNotNull("$end", state.rotationNotice(key, free, EARLIER_UNSETTLED, syncNotice = null).text)
            assertTrue("it is asked for", coordinator.start(key, rotation) { ContactRequestEnd.Sent })
        }
    }

    /** One that runs wins over whatever the wallet said before, and its answer counts only once it is asked again. */
    @Test
    fun `should take the wallet's answer about a rotation only from after the last request`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<ContactRequestEnd>()
        fun current(readAfter: Int) = coordinator.state.value.currentRotation(key, POSSIBLE, readAfter)
        assertEquals(POSSIBLE, current(readAfter = 0))
        for (request in listOf(rotation, first)) {
            val runs = CompletableDeferred<ContactRequestEnd>()
            val before = coordinator.state.value.ends
            coordinator.start(key, request) { runs.await() }
            assertNull("$request runs", current(before))
            assertFalse(coordinator.state.value.offersRotation(key, POSSIBLE))
            assertNull(coordinator.state.value.rotationNotice(key, free, POSSIBLE, syncNotice = null).text)
            assertFalse("a second one", coordinator.start(key, rotation) { proof.await() })
            runs.complete(sentUnsettled.copy(isHeld = true))
            assertNull("asked before it ended", current(before))
            coordinator.forget(listOf(key))
            assertNull("also where another page has synced since", current(before))
            assertEquals(POSSIBLE, current(before + 1))
        }
    }

    /** The wallet judges whether another one can follow. An answer that is not known is never "possible". */
    @Test
    fun `should offer a rotation only where the wallet says that one can follow`() = runTest {
        val state = coordinator().state.value
        for (rotation in KeyExchangeRotation.entries + null) {
            assertEquals("$rotation", rotation == POSSIBLE, state.offersRotation(key, rotation))
        }
        fun notice(rotation: KeyExchangeRotation?, holds: PrivateRepliesPendingSnapshot = free) =
            state.rotationNotice(key, holds, rotation, syncNotice = null)
        val nothing = RotationNotice(null, offersSync = false)
        assertEquals(nothing, notice(POSSIBLE))
        assertEquals("the wallet keeps a hold for one that never landed", nothing, notice(POSSIBLE, held))
        assertEquals(nothing, notice(KeyExchangeRotation.NOTHING_TO_FOLLOW))
        assertEquals(
            RotationNotice(
                "The wallet has not read all requests to this contact yet. Sync private requests first.",
                offersSync = true,
            ),
            notice(KeyExchangeRotation.NOT_READ_YET),
        )
        assertEquals(
            RotationNotice(
                "An earlier request to this contact is not settled yet. Sync private requests to check.",
                offersSync = true,
            ),
            notice(EARLIER_UNSETTLED),
        )
        assertEquals(
            "its hold says more",
            RotationNotice(ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE, offersSync = true),
            notice(EARLIER_UNSETTLED, held),
        )
    }

    /** Else the page would say nothing where the wallet could not be asked, and the button would only be missing. */
    @Test
    fun `should show the section too where the wallet could not say yet how a sent request went`() = runTest {
        assertTrue(showsRotationSection(true, hasSentRequest = true, hasReadFailed = true))
        assertFalse(showsRotationSection(false, hasSentRequest = true, hasReadFailed = true))
        assertTrue(showsRotationSection(null, hasSentRequest = true, hasReadFailed = true))
        assertFalse("nothing was sent", showsRotationSection(null, hasSentRequest = false, hasReadFailed = true))
        assertFalse("not asked yet", showsRotationSection(null, hasSentRequest = true, hasReadFailed = false))
        assertEquals(
            RotationNotice(
                "Could not read whether a private request to this contact is pending. Sync private requests to check again.",
                offersSync = true,
            ),
            coordinator().state.value.rotationNotice(key, free.recorded(null, listOf("01")), rotation = null, null),
        )
    }

    /**
     * A network without key exchanges, before protocol version 16: whatever went between the
     * two went an older way. The contact's page has no section for a private address, and
     * nothing of it waits for requests that cannot be there. ← Swift `LatestRequestsReadTests`.
     */
    @Test
    fun `should say nothing of a private address where the network has no key exchanges`() = runTest {
        val state = coordinator().state.value
        val kinds = listOf(LatestContactRequest.OLDER_TYPE, LatestContactRequest.NONE)
        for (sent in kinds) for (received in kinds) {
            val answer = LatestContactRequests(sent, received, KeyExchangeRotation.NOTHING_TO_FOLLOW)
            for (hasSentRequest in listOf(true, false)) for (hasReadFailed in listOf(true, false)) {
                assertFalse(
                    "$answer, $hasSentRequest, $hasReadFailed",
                    showsRotationSection(answer.isSentThroughKeyExchange, hasSentRequest, hasReadFailed),
                )
            }
            assertEquals(
                RotationNotice(null, offersSync = false),
                state.rotationNotice(key, free, answer.rotation, syncNotice = null),
            )
            assertFalse(state.offersRotation(key, answer.rotation))
        }
        val unsettled = LatestContactRequests(LatestContactRequest.OLDER_TYPE, LatestContactRequest.NONE, EARLIER_UNSETTLED)
        assertFalse("an older one is", showsRotationSection(unsettled.isSentThroughKeyExchange, true, hasReadFailed = false))
    }

    /** Another tap could only be refused again (code 128), and no sync changes that. */
    @Test
    fun `should offer no rotation once all requests to the contact are used up`() = runTest {
        val usedUp = ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE
        val rotationUsedUp = KeyExchangeRotation.REFERENCES_USED_UP
        val coordinator = coordinator()
        var state = coordinator.state.value
        assertFalse(state.offersRotation(key, rotationUsedUp))
        assertEquals(RotationNotice(usedUp, offersSync = false), state.rotationNotice(key, free, rotationUsedUp, null))

        val answer = "Nothing was sent. $usedUp"
        coordinator.start(key, rotation) {
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.Failed(usedUp), answer, isHeld = false)
        }
        state = coordinator.state.value
        assertEquals("once", RotationNotice(answer, offersSync = false), state.rotationNotice(key, free, rotationUsedUp, null))
        coordinator.forget(listOf(key))
        state = coordinator.state.value
        assertEquals("a sync later", RotationNotice(usedUp, offersSync = false), state.rotationNotice(key, free, rotationUsedUp, null))
    }

    @Test
    fun `should start another one after one that is settled`() = runTest {
        val coordinator = coordinator()
        for (end in listOf(
            ContactRequestEnd.Sent,
            ContactRequestEnd.NotSent("no node answered"),
            sentUnsettled.copy(isHeld = true),
        )) {
            assertTrue(coordinator.start(key, rotation) { end })
            assertEquals(end, coordinator.state.value.ended[key]?.end)
        }
    }

    /** What [ContactRequestCoordinator] was not told says nothing about the payment. */
    @Test
    fun `should take a failure nobody read for one that may have been paid for`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { throw OutOfMemoryError("heap") }
        val state = coordinator.state.value
        assertTrue(state.ended.getValue(key).isUnsettled)
        assertNull("the wallet has to be asked again", state.currentRotation(key, POSSIBLE, readAfter = 0))
    }

    // endregion
    // region What is offered

    /**
     * The defect of the first devnet run: the wallet holds the pair of the
     * app's own running accept, and a screen opened again took that for a hold
     * the user can have looked at.
     */
    @Test
    fun `should offer nothing and tell no hold while the app's own request runs`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<ContactRequestEnd>()
        coordinator.start(key, reply) { proof.await() }

        val state = coordinator.state.value
        val holds = held.during(state.busyContacts("aa", readAfter = state.ends))
        assertEquals(ContactRequestOffers(submit = false, retry = false), state.offers(key, holds, false))
        assertNull(rowMessage(holds))
        assertFalse(holds.isPending("01") || holds.isKeyExchangePending("01") || holds.isUnavailable("01"))
        assertEquals(
            "a failed read is not told either",
            null,
            rowMessage(held.recorded(null, listOf("01")).during(setOf("01"))),
        )
        assertEquals(
            "nor is a pair that reads as free",
            ContactRequestOffers(submit = false, retry = false),
            state.offers(key, free.during(setOf("01")), false),
        )
        assertEquals("another identity's contact is not touched", emptySet<String>(), state.busyContacts("bb", 0))
    }

    /** A read made before the request ended says nothing about it; the next one does. */
    @Test
    fun `should offer the retry only once the holds were read after the end`() = runTest {
        val coordinator = coordinator()
        val readBefore = coordinator.state.value.ends
        coordinator.start(key, reply) { sentUnsettled.copy(isHeld = true) }

        val state = coordinator.state.value
        val early = held.during(state.busyContacts("aa", readAfter = readBefore))
        assertEquals(ContactRequestOffers(submit = false, retry = false), state.offers(key, early, false))
        assertNull(rowMessage(early))

        val late = held.during(state.busyContacts("aa", readAfter = state.ends))
        assertEquals(ContactRequestOffers(submit = false, retry = true), state.offers(key, late, false))
        assertEquals(ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE, rowMessage(late))
    }

    @Test
    fun `should offer only the retry after a request that may have been paid for and is not held`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, first) { sentUnsettled }
        coordinator.forget(listOf(key))

        val state = coordinator.state.value
        assertEquals(ContactRequestOffers(submit = false, retry = true), state.offers(key, free, false))
        assertEquals(
            "not known whether it is a rotation",
            ContactRequestOffers(submit = false, retry = false),
            state.offers(key, free, null),
        )
        coordinator.landed(listOf(key))
        coordinator.told(key)
        assertEquals(
            "it arrived",
            ContactRequestOffers(submit = true, retry = false),
            coordinator.state.value.offers(key, free, true),
        )
    }

    /** How a retry can end with nothing sent: stopped before the call, or refused by the wallet in it. */
    private suspend fun retriesThatSentNothing(): List<ContactRequestEnd> = listOf(
        runRequest(route = { ContactRequestRouteState.Failed("no node answered") }) { error("must not be sent") },
        refusedByTheNetwork(retryable = true),
        refusedAsPending(delivery = 1),
    )

    /**
     * The first one may be on the chain, whatever became of a second attempt that
     * sent nothing. So a plain send or accept does not come back, only another
     * look by the wallet, until the request is known to have arrived.
     */
    @Test
    fun `should offer only the retry again after a retry that sent nothing`() = runTest {
        val onlyRetry = ContactRequestOffers(submit = false, retry = true)
        for (request in listOf(first, reply)) for (wasHeld in listOf(true, false)) for (nothing in retriesThatSentNothing()) {
            val case = "$request, held $wasHeld, $nothing"
            val coordinator = coordinator()
            coordinator.start(key, request) { sentUnsettled.copy(isHeld = wasHeld) }
            assertEquals(case, onlyRetry, coordinator.state.value.offers(key, if (wasHeld) held else free, false))

            repeat(2) {
                assertTrue(coordinator.start(key, request.copy(isRetry = true)) { nothing })
                val state = coordinator.state.value
                assertEquals("$case: held on", onlyRetry, state.offers(key, held, false))
                assertEquals("$case: the wallet holds nothing", onlyRetry, state.offers(key, free, false))
                coordinator.forget(listOf(key))
                assertEquals("$case: after a sync", onlyRetry, coordinator.state.value.offers(key, free, false))
            }

            assertFalse("$case: read back", coordinator.state.value.offers(key, free, true).retry)
            coordinator.start(key, request.copy(isRetry = true)) { ContactRequestEnd.AlreadySent }
            assertFalse("$case: it says first that it was sent", coordinator.state.value.offers(key, free, false).submit)
            coordinator.told(key)
            assertTrue("$case: seen", coordinator.state.value.offers(key, free, false).submit)
        }
    }

    /** Why the button is off, and what the retry came to: neither takes the other's place. */
    @Test
    fun `should go on saying that the first one may have gone through`() = runTest {
        val mayHave = ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
        val coordinator = coordinator()
        fun said(holds: PrivateRepliesPendingSnapshot = free, sent: Boolean? = false) =
            coordinator.state.value.unsettledMessage(key, holds, sent)
        assertNull(said())

        coordinator.start(key, first) { sentUnsettled }
        assertEquals(sentUnsettled.text, said())
        coordinator.start(key, first.copy(isRetry = true)) { ContactRequestEnd.NotSent("no node answered") }
        assertEquals(mayHave, said())
        assertNull("the wallet's hold says it", said(holds = held))
        assertNull("the wallet has it", said(sent = true))
        val state = coordinator.state.value
        assertEquals("Nothing new was sent. no node answered", state.ended.getValue(key).messageBesideHolds("01", free))
        assertEquals(
            "Your private request to bob was not sent again. no node answered\n" +
                "An earlier one may have gone through. Do not send it again.",
            state.notices(setOf("aa")).single().text,
        )
        coordinator.forget(listOf(key))
        assertEquals("a sync does not end it", mayHave, said())

        coordinator.start(key, first.copy(isRetry = true)) { refusedAsPending(delivery = 1) }
        assertEquals(
            "that text says it already",
            "Your private request to bob was not sent again. " +
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
            coordinator.state.value.notices(setOf("aa")).single().text,
        )
        coordinator.start(key, first.copy(isRetry = true)) { ContactRequestEnd.Sent }
        assertNull(said())
    }

    /**
     * What each place says of [key], beside what it offers there: never that a
     * request may be on its way next to a control that sends.
     */
    private fun ContactRequestCoordinator.State.said(
        holds: PrivateRepliesPendingSnapshot,
        sent: Boolean?,
    ): List<String> = listOfNotNull(
        rowMessage(holds),
        unsettledMessage(key, holds, sent),
        stillToSay(key, holds, sent) { it.messageBesideHolds("01", holds) },
        stillToSay(key, holds, sent) { ended -> ended.message.takeIf { !ended.isTold } },
    ).also { texts ->
        if (offers(key, holds, sent).submit) texts.forEach { assertFalse(it, onItsWay.containsMatchIn(it)) }
    }

    private val onItsWay =
        Regex("still being sent|may already be paid|may have gone through|is paid for, but|settling|is pending")

    /** The sequence of the Swift tester: held, asked again while it may still land, landed. */
    @Test
    fun `should not say that a request may be on its way beside a send, once it landed`() = runTest {
        val earlier = ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE
        for (request in listOf(first, reply)) for (wasHeld in listOf(true, false)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { sentUnsettled.copy(isHeld = wasHeld) }
            coordinator.start(key, request.copy(isRetry = true)) { refusedAsPending(delivery = 1, isHeld = wasHeld) }

            var state = coordinator.state.value
            for (holds in listOf(held, free)) {
                assertFalse("$request: it may still land", state.offers(key, holds, false).submit)
                assertTrue("$request", earlier in state.said(holds, sent = false))
            }

            assertFalse("$request: not known whether it did", state.offers(key, free, null).submit)
            assertTrue("$request", earlier in state.said(free, sent = null))

            val asked = mutableListOf<String>()
            coordinator.settleLanded("bb") { error("another identity") }
            coordinator.settleLanded("aa") { asked += it.toHex(); false }
            coordinator.settleLanded("aa") { null }
            assertEquals("$request: the wallet does not have it", state, coordinator.state.value)
            coordinator.settleLanded("aa") { true }
            assertEquals(listOf("01"), asked)

            // What is true now takes the place of what might be, a sync does not
            // take it away, and nothing is sent until the user has seen it.
            coordinator.forget(listOf(key))
            state = coordinator.state.value
            val sent = "Your private ${if (request == reply) "reply" else "request"} to bob was sent."
            assertEquals("$request", listOf(sent), state.said(free, sent = true))
            assertEquals(sent, state.landedNotice(key)?.text)
            assertEquals(listOf(sent), state.notices(setOf("aa")).map { it.text })
            assertEquals(ContactRequestOffers(submit = false, retry = false), state.offers(key, free, true))

            coordinator.told(key)
            state = coordinator.state.value
            assertTrue("$request: dismissed", state.offers(key, free, true).submit)
            assertEquals(emptyList<String>(), state.said(free, sent = true))
            assertNull(state.landedNotice(key))
        }
    }

    /** Whatever the first came to, whatever the wallet said when it was asked again, and whatever was read since. */
    @Test
    fun `should never both say that a request may be on its way and offer to send`() = runTest {
        val ends = listOf(true, false).flatMap { isHeld ->
            listOf(
                sentUnsettled.copy(isHeld = isHeld),
                refusedAsPending(delivery = 2, isHeld = isHeld),
                refusedAsPending(delivery = 1, isHeld = isHeld),
            )
        } + refusedByTheNetwork(retryable = true)
        // Nothing was read, a sync read them, it landed, and that was seen.
        val reads = listOf<(ContactRequestCoordinator) -> Unit>(
            { },
            { it.forget(listOf(key)) },
            { it.landed(listOf(key)) },
            { it.landed(listOf(key)); it.told(key) },
        )
        val failedRead = free.recorded(null, listOf("01"))
        val retries = listOf<ContactRequestEnd?>(null) + ends
        for (request in listOf(first, reply)) for (one in ends) for (again in retries) {
            for ((read, change) in reads.withIndex()) {
                val coordinator = coordinator()
                coordinator.start(key, request) { one }
                if (again != null) coordinator.start(key, request.copy(isRetry = true)) { again }
                change(coordinator)
                val state = coordinator.state.value
                for (holds in listOf(held, free, failedRead)) for (sent in listOf(true, false, null)) {
                    val said = state.said(holds, sent)
                    if (key in state.unsettled) {
                        val case = "$one, then $again, read $read, sent $sent"
                        assertFalse(case, state.offers(key, holds, sent).submit)
                        if (holds != failedRead && sent != true) assertTrue(case, said.any(onItsWay::containsMatchIn))
                    }
                }
            }
        }
    }

    /** What the refusal asks for is a read of the requests: neither one that failed nor another attempt is that. */
    @Test
    fun `should offer no send after a refusal for an earlier request until a sync read them all`() = runTest {
        for (request in listOf(first, reply)) {
            val coordinator = coordinator()
            fun offersSend() = coordinator.state.value.offers(key, free, false).submit
            coordinator.start(key, request) { refusedAsPending(delivery = 1) }
            coordinator.settleAfterSync("aa", listOf("01"), hasReadAll = false) { false }
            assertFalse("$request: the sync left some", offersSend())

            val notSent = ContactRequestEnd.NotSent("no node answered")
            for (nothing in listOf(notSent, refusedByTheNetwork(retryable = true))) {
                coordinator.start(key, request.copy(isRetry = true)) { nothing }
                assertFalse("$request: $nothing", offersSend())
                assertEquals(
                    "$request: and it goes on saying why",
                    ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
                    coordinator.state.value.unsettledMessage(key, free, false),
                )
            }

            coordinator.settleAfterSync("aa", listOf("01"), hasReadAll = true) { false }
            assertTrue("$request: synced", offersSend())
        }
    }

    /** The form shows no control for the owner of a scanned code, so the scan runs the sync that is asked for. */
    @Test
    fun `should offer nothing for a scanned code after such a refusal until all requests were read`() = runTest {
        for (hasReadAll in listOf(false, true)) {
            val coordinator = coordinator()
            var syncs = 0
            suspend fun settle() = coordinator.settleBeforeScan(key, syncAll = { syncs++; hasReadAll }) { false }
            settle()
            assertEquals("nothing asks for it", 0, syncs)
            coordinator.start(key, first) { refusedAsPending(delivery = 1) }
            settle()
            assertEquals(1, syncs)
            assertEquals("read all: $hasReadAll", hasReadAll, coordinator.state.value.offers(key, free, false).submit)
        }
    }

    /**
     * What a rotation was told is for the contact's page. The scan of their code reads what
     * the wallet holds itself, and that alone stops it. It is no attempt either, so what the
     * wallet answered about a rotation stays valid.
     * ← Swift `testShouldNotStopACodeByARotationThatIsSettled`.
     */
    @Test
    fun `should not stop a scanned code by how a rotation ended`() = runTest {
        for (end in listOf(
            sentUnsettled,
            sentUnsettled.copy(isHeld = true),
            refusedAsPending(delivery = 1),
            ContactRequestEnd.AlreadySent,
        )) {
            val coordinator = coordinator()
            coordinator.start(key, rotation) { end }
            val before = coordinator.state.value
            coordinator.settleBeforeScan(key, syncAll = { error("nothing asks for it") }) { true }
            val state = coordinator.state.value
            assertEquals("$end", before, state)
            assertEquals("$end", POSSIBLE, state.currentRotation(key, POSSIBLE, readAfter = before.ends))
            assertTrue("$end", state.offers(key, free, sentThroughKeyExchange = true).submit)
            assertFalse("$end", state.offers(key, held, sentThroughKeyExchange = true).submit)
            assertEquals(
                "$end",
                ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                state.scanAnswer(key, held, sentThroughKeyExchange = true, stopped = null),
            )
        }
    }

    /** Also a sync that left some can have read that the one before it is there. */
    @Test
    fun `should say that a request was sent where the one it was refused for landed`() = runTest {
        for (isHeld in listOf(true, false)) for (hasReadAll in listOf(true, false)) {
            val coordinator = coordinator()
            coordinator.start(key, first) { refusedAsPending(delivery = 1, isHeld = isHeld) }
            coordinator.settleAfterSync("aa", listOf("01"), hasReadAll) { true }
            val state = coordinator.state.value
            assertEquals(listOf("Your private request to bob was sent."), state.said(free, sent = true))
            assertFalse(state.offers(key, free, true).submit)
        }
    }

    /** A contact has a request of ours before any rotation, so that there is one says nothing about the last. */
    @Test
    fun `should not take a rotation that may have been paid for as landed`() = runTest {
        for (end in listOf(sentUnsettled, sentUnsettled.copy(isHeld = true), refusedAsPending(delivery = 1))) {
            val coordinator = coordinator()
            coordinator.start(key, rotation) { end }
            val before = coordinator.state.value
            coordinator.settleLanded("aa") { true }
            assertEquals(before, coordinator.state.value)
        }
    }

    /** As after a restart: the wallet knows of a payment that the app does not, and its read holds nothing. */
    @Test
    fun `should offer no plain send beside a refusal for an earlier request, until requests are synced`() = runTest {
        for (request in listOf(first, reply, first.copy(isRetry = true))) {
            val coordinator = coordinator()
            assertTrue(coordinator.state.value.offers(key, free, false).submit)
            coordinator.start(key, request) { refusedAsPending(delivery = 1) }

            val state = coordinator.state.value
            val earlier = ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE
            assertTrue("$request", earlier in state.said(free, false))
            assertEquals("$request", ContactRequestOffers(submit = false, retry = false), state.offers(key, free, false))
            assertEquals(
                "$request: also on a form opened anew, which did not send it",
                earlier,
                state.unsettledMessage(key, free, false),
            )

            // What the sync does that the text asks for.
            coordinator.forget(listOf(key))
            assertEquals("$request", emptyList<String>(), coordinator.state.value.said(free, false))
            assertTrue("$request", coordinator.state.value.offers(key, free, false).submit)
        }
    }

    /** The wallet held the earlier one, so the end of that hold says that it is settled: no sync has to be asked for. */
    @Test
    fun `should offer the send again once the hold a request was refused for is over`() = runTest {
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { refusedAsPending(delivery = 1, isHeld = true) }
            val state = coordinator.state.value
            assertFalse("$request", state.offers(key, held, false).submit || state.offersRotation(key, EARLIER_UNSETTLED))
            assertTrue("$request", state.offers(key, free, false).submit && state.offersRotation(key, POSSIBLE))
            assertEquals("$request", emptyList<String>(), state.said(free, sent = false))
            assertNull("$request", state.rotationNotice(key, free, POSSIBLE, syncNotice = null).text)
        }
    }

    /** Its own hold is over then, whoever settled it. */
    @Test
    fun `should not go on saying that an earlier public request is checked once it is settled`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, first) {
            ContactRequestEnd.Failed(
                ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
                ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
                isHeld = true,
            )
        }
        val state = coordinator.state.value
        assertTrue(state.offers(key, free, false).submit)
        assertEquals(emptyList<String>(), state.said(free, sent = false))
    }

    /** The tap has its answer, which says nothing of an earlier one once the wallet allows another. */
    @Test
    fun `should answer a rotation that was refused for an earlier request`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { refusedAsPending(delivery = 1) }
        val state = coordinator.state.value
        assertEquals(
            RotationNotice(ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE, offersSync = true),
            state.rotationNotice(key, free, EARLIER_UNSETTLED, syncNotice = null),
        )
        assertFalse(state.offersRotation(key, EARLIER_UNSETTLED))
        assertEquals(
            RotationNotice("Nothing new was sent. You can try again now.", offersSync = false),
            state.rotationNotice(key, free, POSSIBLE, syncNotice = null),
        )

        coordinator.forget(listOf(key))
        assertEquals(
            RotationNotice(null, offersSync = false),
            coordinator.state.value.rotationNotice(key, free, POSSIBLE, syncNotice = null),
        )
    }

    /** Neither before nor after another attempt, whichever it was. */
    @Test
    fun `should offer no retry for a rotation that may have been paid for`() = runTest {
        for (wasHeld in listOf(true, false)) {
            val coordinator = coordinator()
            coordinator.start(key, rotation) { sentUnsettled.copy(isHeld = wasHeld) }
            fun assertNoRetry() = listOf(held, free).forEach { holds ->
                for (sent in listOf(true, null)) assertFalse(coordinator.state.value.offers(key, holds, sent).retry)
            }
            assertNoRetry()
            for (nothing in retriesThatSentNothing()) {
                coordinator.start(key, first) { nothing }
                assertNoRetry()
            }
        }
    }

    /** A rotation is never tried again, and neither is one that only might be one. */
    @Test
    fun `should offer no retry for a rotation`() = runTest {
        val coordinator = coordinator()
        assertEquals(
            ContactRequestOffers(submit = true, retry = false),
            coordinator.state.value.offers(key, free, false),
        )
        coordinator.start(key, first) { sentUnsettled.copy(isHeld = true) }
        val state = coordinator.state.value
        for (sentThroughKeyExchange in listOf(true, null)) {
            assertFalse(state.offers(key, held, sentThroughKeyExchange).retry)
        }
        assertTrue(state.offers(key, held, sentThroughKeyExchange = false).retry)
    }

    /**
     * "Ask the wallet again" can pay, so it repeats the request that may have been
     * sent, with the label it had: the form and the lists can show another one by
     * then, and a request of theirs that waits for a reply.
     */
    @Test
    fun `should ask again about the request that was sent and about no other`() = runTest {
        val nothing = ContactRequestEnd.NotSent("no node answered")
        val requests = listOf(first.copy(accountLabel = "Main wallet"), first, reply)
        for (request in requests) for (isHeld in listOf(true, false)) {
            val coordinator = coordinator()
            fun again() = coordinator.state.value.retryOf(key)
            coordinator.start(key, request) { sentUnsettled.copy(isHeld = isHeld) }
            assertEquals("$request", request.copy(isRetry = true), again())

            // Neither a look that sent nothing nor a sync changes which one that is.
            coordinator.start(key, again()!!) { nothing }
            coordinator.forget(listOf(key))
            assertEquals("$request", request.copy(isRetry = true), again())
            coordinator.start(key, again()!!) { refusedAsPending(delivery = 1, isHeld = isHeld) }
            assertEquals("$request", request.copy(isRetry = true), again())
            coordinator.landed(listOf(key))
            assertNull("$request: it is there", again())
        }
    }

    /** Such a tap sent nothing, so there is nothing to ask about. The sync that its text asks for ends the wait. */
    @Test
    fun `should not ask again about a request that was refused, nor about one it does not know`() = runTest {
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            assertNull(coordinator.state.value.retryOf(key))
            coordinator.start(key, request) { refusedAsPending(delivery = 1) }
            assertNull("$request", coordinator.state.value.retryOf(key))
            for (holds in listOf(held, free)) {
                assertFalse("$request", coordinator.state.value.offers(key, holds, false).retry)
            }
            coordinator.settleAfterSync("aa", listOf("01"), hasReadAll = true) { false }
            assertTrue("$request", coordinator.state.value.offers(key, free, false).submit)
        }
        val rotating = coordinator()
        rotating.start(key, rotation) { sentUnsettled }
        assertNull("a rotation pays each time", rotating.state.value.retryOf(key))
    }

    // endregion
    // region How one ends

    private suspend fun runRequest(
        route: suspend () -> ContactRequestRouteState.Read = { ContactRequestRouteState.Loaded(KEY_EXCHANGE) },
        isHeld: Boolean = false,
        way: Way = Way.KEY_EXCHANGE,
        send: suspend (called: () -> Unit) -> ContactRequestEnd,
    ) = runContactRequest(
        agreedTo = if (way == Way.KEY_EXCHANGE) KEY_EXCHANGE else CLASSICAL,
        readRoute = route,
        isHeld = { isHeld },
        mayHaveGoneThrough = way.mayHaveGoneThroughMessage,
        send = send,
    )

    /** Whatever stops it before the send is called sent nothing, and it says so. */
    @Test
    fun `should say that nothing was sent when it stops before the send`() = runTest {
        val failed = ContactRequestRouteState.Failed("no node answered")
        val never: suspend (() -> Unit) -> ContactRequestEnd = { error("must not be sent") }
        val classed = DashSDKException(1006, "read failed", null, paymentDelivery = PaymentDelivery.MAYBE_SENT)
        val ends = listOf(
            runRequest(route = { failed }, send = never),
            runRequest(route = { ContactRequestRouteState.Loaded(CLASSICAL) }, send = never),
            runRequest(route = { throw CancellationException("the screen is gone") }, send = never),
            runRequest(route = { throw OutOfMemoryError("heap") }, send = never),
            runRequest { throw DashSdkError.PlatformWallet.WalletOperation("read failed", classed) },
            // The look at the request to accept, on an identity that the wallet dropped meanwhile.
            runRequest { throw DashSdkError.PlatformWallet.InvalidHandle("no identity snapshot has the handle 7") },
        )
        for (end in ends) {
            assertTrue("$end", end is ContactRequestEnd.NotSent)
            val text = (end as ContactRequestEnd.NotSent).text
            assertTrue(text, text.contains("nothing was sent", ignoreCase = true))
            assertFalse(ended(first, end).isUnsettled || end.isWithContact)
            assertNull("the screen stays open", end.closingNotice)
        }
        assertEquals("the form shows that route", failed, (ends[0] as ContactRequestEnd.NotSent).route)
        assertEquals("says it once", ROUTE_CHANGED_MESSAGE, (ends[1] as ContactRequestEnd.NotSent).text)
    }

    private val unread = ContactRequestRouteState.Failed(
        "Your contact requests could not be read. Try again.",
        afterTap = "Your contact requests could not be read, so nothing was sent. Try again.",
    )

    /** The user asks again only about a request that may have been sent, so "nothing was sent" would deny that one. */
    @Test
    fun `should say that nothing new was sent when the wallet could not be asked again`() = runTest {
        for (request in listOf(first, reply)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { runRequest(route = { unread }) { error("must not be sent") } }
            var ended = coordinator.state.value.ended.getValue(key)
            assertEquals(ContactRequestRouteState.Failed(unread.afterTap), ended.routeAfterTap)
            assertEquals(unread.afterTap, ended.messageBesideHolds("01", free))

            coordinator.start(key, request.copy(isRetry = true)) {
                runRequest(route = { unread }) { error("must not be sent") }
            }
            ended = coordinator.state.value.ended.getValue(key)
            val answer = "Your contact requests could not be read, so nothing new was sent. Try again."
            assertEquals(ContactRequestRouteState.Failed(answer), ended.routeAfterTap)
            assertEquals(answer, ended.messageBesideHolds("01", held))
        }
        val changed =
            ended(first, runRequest(route = { ContactRequestRouteState.Loaded(CLASSICAL) }) { error("never") })
        assertEquals("a route that was read stays", ContactRequestRouteState.Loaded(CLASSICAL), changed.routeAfterTap)
    }

    /** Retry on the route's error reads no older request, so what a refusal asks for is still to be done. */
    @Test
    fun `should keep a refusal for an earlier request when only the route is read again`() = runTest {
        for (request in listOf(first, reply)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { refusedAsPending(delivery = 1) }
            coordinator.start(key, request.copy(isRetry = true)) {
                runRequest(route = { unread }) { error("must not be sent") }
            }
            coordinator.told(key)
            coordinator.forgetFailedReads("aa")
            val state = coordinator.state.value
            assertFalse("$request", state.offers(key, free, false).submit)
            assertEquals(
                "$request",
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
                state.unsettledMessage(key, free, false),
            )
        }
    }

    @Test
    fun `should end what was said of a failed read once a read works`() = runTest {
        val coordinator = coordinator()
        val other = key.copy(contactIdHex = "02")
        for (stopped in listOf(key, other)) {
            coordinator.start(stopped, first) { runRequest(route = { unread }) { error("must not be sent") } }
        }
        val refused = key.copy(contactIdHex = "03")
        coordinator.start(refused, first) { refusedByTheNetwork(retryable = true) }
        listOf(key, refused).forEach(coordinator::told)

        coordinator.forgetFailedReads("bb")
        coordinator.forgetFailedReads("aa", contactIdHex = "04")
        assertEquals("another identity or contact", 3, coordinator.state.value.ended.size)
        coordinator.forgetFailedReads("aa")
        assertEquals("not seen yet, or no failed read", setOf(other, refused), coordinator.state.value.ended.keys)
    }

    /** After a switch of the network and back the wallet is another one. It knows less of a payment than the app does. */
    @Test
    fun `should forget what a replaced wallet manager refused, and nothing that may be paid for`() = runTest {
        val coordinator = coordinator()
        fun other(id: String) = key.copy(contactIdHex = id)
        val refused: suspend () -> ContactRequestEnd = { refusedByTheNetwork(retryable = true) }
        coordinator.start(other("01"), first) { refused() }
        coordinator.start(other("02"), first) { runRequest(route = { unread }) { error("must not be sent") } }
        coordinator.start(other("03"), rotation) { refused() }
        val over = coordinator.state.value.ended.keys

        coordinator.start(other("04"), first) { ContactRequestEnd.Sent }
        coordinator.start(other("05"), first) { sentUnsettled }
        coordinator.start(other("06"), first) { refusedAsPending(delivery = 1) }
        coordinator.start(other("07"), rotation) { sentUnsettled }
        coordinator.start(other("09"), first) { CompletableDeferred<ContactRequestEnd>().await() }
        coordinator.state.value.ended.keys.forEach(coordinator::told)
        coordinator.start(other("10"), first) { refused() }

        val before = coordinator.state.value
        coordinator.forgetRefusals()
        assertEquals("not seen yet stays too", before.copy(ended = before.ended - over), coordinator.state.value)
    }

    /** What the device showed twice for one state: once "Already sent", once "was sent." and Dismiss again. */
    @Test
    fun `should answer a tap for a request that the contact has in the same way each time`() = runTest {
        for (isHeld in listOf(true, false)) {
            val coordinator = coordinator()
            coordinator.start(key, first) { sentUnsettled }
            coordinator.settleLanded("aa") { true }
            coordinator.told(key)
            coordinator.start(key, first) { refusedAsPending(delivery = 1, isHeld = isHeld) }
            coordinator.settleLanded("aa") { true }
            assertEquals(ContactRequestEnd.AlreadySent, coordinator.state.value.ended[key]?.end)

            coordinator.start(key, rotation) { refusedAsPending(delivery = 1, isHeld = isHeld) }
            assertTrue("not of a rotation", coordinator.state.value.ended[key]?.end is ContactRequestEnd.Failed)
        }
    }

    /** "Nothing was paid" would be wrong of a call that may have paid, also where the contact had a request before it. */
    @Test
    fun `should say of a request that may have been paid for that it was sent once a sync finds it`() = runTest {
        for (before in listOf(null, ContactRequestEnd.Sent)) for (isHeld in listOf(true, false)) {
            val coordinator = coordinator()
            before?.let { end ->
                coordinator.start(key, first) { end }
                coordinator.told(key)
            }
            coordinator.start(key, first) { sentUnsettled.copy(isHeld = isHeld) }
            // Another tap that was refused for it changes nothing about that.
            coordinator.start(key, first) { refusedAsPending(delivery = 1, isHeld = isHeld) }
            coordinator.settleLanded("aa") { true }
            assertEquals("Your private request to bob was sent.", coordinator.state.value.ended[key]?.message)
        }
    }

    /** The user knew of the older one alone, so this is the first they hear of the one through a key exchange. */
    @Test
    fun `should say that a request was sent where the contact had only an older one before`() = runTest {
        for (older in olderRequests) {
            val coordinator = coordinator()
            coordinator.start(key, older) { ContactRequestEnd.Sent }
            coordinator.told(key)
            coordinator.start(key, first) { refusedAsPending(delivery = 1) }
            coordinator.settleLanded("aa") { true }
            assertEquals("$older", "Your private request to bob was sent.", coordinator.state.value.ended[key]?.message)
        }
    }

    /**
     * "Ask the wallet again" is about a request that this wallet may have paid for, so
     * what it finds was sent. A send with no hold behind it finds one of an earlier call
     * or of another device: that one had arrived, and nothing was paid.
     */
    @Test
    fun `should say that a request was sent where asking the wallet again finds it`() = runTest {
        for (request in listOf(first, reply)) for (isHeld in listOf(true, false)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { sentUnsettled.copy(isHeld = isHeld) }
            coordinator.start(key, coordinator.state.value.retryOf(key)!!) { ContactRequestEnd.AlreadySent }
            val state = coordinator.state.value
            val what = if (request == reply) "reply" else "request"
            assertEquals("Your private $what to bob was sent.", state.landedNotice(key)?.text)
            assertNull("no dialog says that nothing was paid", state.ended[key]?.end?.closingNotice)
            assertTrue(state.unsettled.isEmpty())
        }
        val coordinator = coordinator()
        coordinator.start(key, first) { ContactRequestEnd.AlreadySent }
        assertEquals(ContactRequestClosingNotice.ALREADY_SENT, coordinator.state.value.ended[key]?.end?.closingNotice)
    }

    /** That one landed before does not say that this one is answered: only the wallet knows what it refused it for. */
    @Test
    fun `should keep a refusal until the wallet says that the contact has the request`() = runTest {
        for (request in listOf(first, reply)) for (isHeld in listOf(true, false)) {
            val coordinator = coordinator()
            coordinator.start(key, first) { ContactRequestEnd.Sent }
            coordinator.told(key)
            val refused = refusedAsPending(delivery = 1, isHeld = isHeld)
            coordinator.start(key, request) { refused }
            for (answer in listOf(false, null)) {
                coordinator.settleLanded("aa") { answer }
                val state = coordinator.state.value
                assertEquals("$request", refused, state.ended[key]?.end)
                assertEquals("it waits for the sync", !isHeld, state.waitsForSync(key))
                assertFalse("$request", state.offers(key, if (isHeld) held else free, false).submit)
            }
        }
    }

    /** From the call on a failure may mean that it was paid for, a wait that was only cut off included. */
    @Test
    fun `should take a send that was called as possibly sent`() = runTest {
        val unclassified = DashSdkError.PlatformWallet.WalletOperation("no class", DashSDKException(1006, "no class"))
        for (error in listOf(unclassified, CancellationException("gone"), OutOfMemoryError("heap"))) {
            for (isHeld in listOf(true, false)) {
                val end = runRequest(isHeld = isHeld) { called -> called(); throw error }
                assertTrue("$error", end.isWithContact)
                assertEquals("Submitted", end.closingNotice?.title)
                assertEquals("the wallet's hold says when it is settled", !isHeld, ended(first, end).isUnsettled)
            }
        }
    }

    /** What a call that paid returned, where Rust panics while it is released. */
    private class PaidResult : AutoCloseable {
        override fun close() = throw RuntimeException("Rust panic in dash_sdk_jni")
    }

    /** A send or a rotation the wallet answered with [outcome], whose result cannot be closed. */
    private suspend fun sentAndNotClosed(outcome: KeyExchangeRequestOutcome) = runRequest { called ->
        called()
        PaidResult().readThenClose { outcome }.asContactRequestEnd()
    }

    /** An accept that returned, where neither their request nor the contact can be closed. */
    private suspend fun acceptedAndNotClosed() = runRequest { called ->
        acceptOnRoute(
            route = ContactRequestRouteState.Loaded(KEY_EXCHANGE),
            agreedTo = CollisionAccept.ThroughKeyExchange,
            find = { RequestToAccept.Waiting(PaidResult()) },
            repliesPrivately = { false },
            accept = { _, _ -> called(); AcceptedReply(PaidResult()) },
        ).asContactRequestEnd()
    }

    /** Once the call returned, its answer is how it ended, whatever fails while the result is released. */
    @Test
    fun `should keep how a paid call ended when its result cannot be closed`() = runTest {
        assertEquals(ContactRequestEnd.Sent, sentAndNotClosed(KeyExchangeRequestOutcome.SENT))
        assertEquals(ContactRequestEnd.AlreadySent, sentAndNotClosed(KeyExchangeRequestOutcome.ALREADY_SENT))
        assertEquals(ContactRequestEnd.Sent, acceptedAndNotClosed())

        val coordinator = coordinator()
        assertTrue(coordinator.start(key, rotation) { sentAndNotClosed(KeyExchangeRequestOutcome.SENT) })
        val state = coordinator.state.value
        assertEquals(ContactRequestEnd.Sent, state.ended[key]?.end)
        assertTrue("it is settled, so another one may follow", state.offersRotation(key, POSSIBLE))
    }

    private val scanned = Request(Kind.FIRST, "bob", code = "dash:?du=bob&dapk=x")

    /** The plain send would carry no proof that the request came from the code. */
    @Test
    fun `should send from the code that was scanned, and otherwise as before`() = runTest {
        for (request in listOf(scanned, first.copy(accountLabel = "Main"))) {
            val sends = mutableListOf<String?>()
            val end = request.sendFirst(
                fromCode = { sends += it; ContactRequestEnd.SentFromCode(true) },
                plain = { sends += it; ContactRequestEnd.Sent },
            )
            assertEquals(listOf(request.code ?: "Main"), sends)
            assertEquals(request.code != null, end is ContactRequestEnd.SentFromCode)
        }
    }

    /** Only what the wallet says of the proof is told. One that it could not be asked about was sent all the same. */
    @Test
    fun `should say what the wallet says of the proof of a request from a code`() {
        val withProof = KeyExchangeRequestOutcome.SENT.asEndFromCode { true }
        val without = KeyExchangeRequestOutcome.SENT.asEndFromCode { false }
        assertEquals(
            ContactRequestClosingNotice(
                "Request sent",
                "Sent, with the proof that it came from their code. They have to accept it.",
            ),
            withProof.closingNotice,
        )
        assertEquals(
            ContactRequestClosingNotice("Request sent", "Sent. They will see it as an ordinary request."),
            without.closingNotice,
        )
        assertEquals(
            "Your private request to bob was sent, with the proof that it came from their code. " +
                "They have to accept it.",
            ended(scanned, withProof).message,
        )
        assertEquals(
            "Your private request to bob was sent. They will see it as an ordinary request.",
            ended(scanned, without).message,
        )
        assertEquals(ContactRequestEnd.Sent, KeyExchangeRequestOutcome.SENT.asEndFromCode { error("no such handle") })
        assertEquals(
            "it was sent before, and nothing is said of a proof",
            ContactRequestEnd.AlreadySent,
            KeyExchangeRequestOutcome.ALREADY_SENT.asEndFromCode { error("not asked") },
        )
    }

    /** It is sent, with or without the proof: nothing waits, nothing is held, and nobody is asked again. */
    @Test
    fun `should treat a request from a code that was sent as any other that was`() = runTest {
        for (hasProof in listOf(true, false)) {
            val coordinator = coordinator()
            val end = ContactRequestEnd.SentFromCode(hasProof)
            assertTrue(end.isDelivered && end.isWithContact)
            assertNull(end.failure)
            coordinator.start(key, scanned) { sentUnsettled }
            assertTrue(key in coordinator.state.value.unsettled)
            coordinator.start(key, scanned.copy(isRetry = true)) { end }
            val state = coordinator.state.value
            assertTrue(state.unsettled.isEmpty() && state.unconfirmed.isEmpty())
            assertTrue(state.offers(key, free, false).submit)
            assertNull(state.stillToSay(key, free, false) { it.messageBesideHolds("01", free) })
            assertTrue(state.notices(setOf("aa")).single().isDelivered)
        }
    }

    /** The choice belongs to the older kinds: another route has no switch, so what the form kept counts for nothing. */
    @Test
    fun `should leave the shielded address out only of an older request and keep that for the next one`() {
        fun submission(route: Dashpay.ContactRequestRoute, noShieldedAddress: Boolean) = ContactRequestSubmission.of(
            recipient = ByteArray(32),
            route = route,
            sendPrivately = false,
            accountLabel = "",
            dpnsLabel = null,
            noShieldedAddress = noShieldedAddress,
        )
        assertEquals(
            ShieldedAddressChoice.LEAVE_OUT,
            submission(CLASSICAL, noShieldedAddress = true).answering(privately = true).shieldedAddress,
        )
        assertEquals(ShieldedAddressChoice.GIVE, submission(CLASSICAL, noShieldedAddress = false).shieldedAddress)
        assertEquals(ShieldedAddressChoice.GIVE, submission(KEY_EXCHANGE, noShieldedAddress = true).shieldedAddress)

        val older = Request(Kind.FIRST, "bob", Way.PUBLIC, shieldedAddress = ShieldedAddressChoice.LEAVE_OUT)
        val again = ContactRequestCoordinator.Ended(older, ContactRequestEnd.AlreadySent, number = 1)
            .toSendAgain(isPrivatePair = true)!!
        assertEquals(ShieldedAddressChoice.LEAVE_OUT, again.shieldedAddress)
        val message = ContactRequestClosingNotice.alreadySentOfferingAgain(again).message
        assertTrue(message, message.contains("no shielded address, also where they had one"))
        assertFalse(message, message.contains("only the shielded address in it is new"))
    }

    /**
     * It is sent, so it ends as any other, but the user is told what the contact did not get. Where
     * Rust says that this is so for every request, there is nothing to tell.
     */
    @Test
    fun `should tell why a sent request carries no shielded address only where that is news`() = runTest {
        val older = Request(Kind.FIRST, "bob", Way.PUBLIC)
        val reasons = mapOf(
            MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT to "the network does not support it yet",
            MissingShieldedAddress.Reason.BUILT_WITHOUT_SHIELDED to "this app was built without shielded support",
            MissingShieldedAddress.Reason.SHIELDED_NOT_SET_UP to
                "this wallet's shielded balance was not set up when the request was sent",
            MissingShieldedAddress.Reason.IDENTITY_NOT_PROVED to
                "this wallet could not confirm that the identity comes from its recovery phrase",
            MissingShieldedAddress.Reason.IDENTITY_CHANGED to "the identity changed while the request was being made",
            MissingShieldedAddress.Reason.NO_SHIELDED_ACCOUNT to "this identity has no shielded account",
            MissingShieldedAddress.Reason.NOT_WANTED to "you chose not to give them one",
        )
        assertEquals(MissingShieldedAddress.Reason.entries.toSet(), reasons.keys)
        for ((reason, because) in reasons) {
            assertEquals(ContactRequestEnd.Sent, MissingShieldedAddress(reason, isExpected = true).asSentEnd())
            val end = MissingShieldedAddress(reason, isExpected = false).asSentEnd()
            val why = (end as ContactRequestEnd.SentWithoutAddress).why
            assertEquals("This contact did not get a shielded address to pay you at, because $because.", why)
            assertTrue(end.isDelivered && end.isWithContact)
            assertNull(end.failure)
            assertEquals("Sent. $why", end.closingNotice?.message)
            assertEquals("Your request to bob was sent. $why", ended(older, end).message)
            assertEquals(end, AcceptResult.Accepted(MissingShieldedAddress(reason, false)).asContactRequestEnd())

            val coordinator = coordinator()
            coordinator.start(key, older) { end }
            val state = coordinator.state.value
            assertTrue(state.offers(key, free, false).submit)
            assertTrue(state.notices(setOf("aa")).single().text.endsWith(why))
        }
        assertEquals(ContactRequestEnd.Sent, (null as MissingShieldedAddress?).asSentEnd())
    }

    /** The same request once more, so from the same code. */
    @Test
    fun `should ask the wallet again about a request from the code it was sent from`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, scanned) { sentUnsettled }
        assertEquals(scanned.copy(isRetry = true), coordinator.state.value.retryOf(key))
    }

    /** The wallet looks the username up again. A refusal for that sent nothing, and says nothing of a send before it. */
    @Test
    fun `should keep a request that may have been sent where the code's username has a new owner`() = runTest {
        val moved = DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch(
            "86",
            DashSDKException(1086, "86", null, paymentDelivery = PaymentDelivery.NOT_SENT),
        )
        val refused = runRequest { called -> called(); throw moved }
        val why = "The username of this code belongs to somebody else now. " +
            "Scan the code again to see whom a request would go to."
        assertEquals("Nothing was sent. $why", refused.failure)
        assertFalse(refused.isWithContact)

        val coordinator = coordinator()
        coordinator.start(key, scanned) { refused }
        assertTrue("nothing is held for it", coordinator.state.value.offers(key, free, false).submit)
        coordinator.start(key, scanned) { sentUnsettled }
        coordinator.start(key, scanned.copy(isRetry = true)) { refused }
        val state = coordinator.state.value
        assertEquals(scanned, state.unsettled[key])
        assertFalse(state.offers(key, free, false).submit)
        assertEquals("Nothing new was sent. $why", state.ended[key]?.messageBesideHolds("01", free))
    }

    /** Nor does the release hide what the wallet said of a call it refused. */
    @Test
    fun `should keep the wallet's refusal when their request cannot be closed`() = runTest {
        val refusal = DashSdkError.PlatformWallet.KeyExchangeNoShieldedFunds(
            "120",
            DashSDKException(1120, "120", null, paymentDelivery = PaymentDelivery.NOT_SENT),
        )
        val end = runRequest { called ->
            acceptOnRoute(
                route = ContactRequestRouteState.Loaded(KEY_EXCHANGE),
                agreedTo = CollisionAccept.ThroughKeyExchange,
                find = { RequestToAccept.Waiting(PaidResult()) },
                repliesPrivately = { false },
                accept = { _, _ -> called(); throw refusal },
            ).asContactRequestEnd()
        }
        assertEquals("Nothing was sent. ${ContactRequestSubmissionOutcome.NO_SHIELDED_FUNDS_MESSAGE}", end.failure)
    }

    /** The errors that carry no class of the wallet: a panic at the native boundary, and what Kotlin raises. */
    private val unclassed = listOf(
        RuntimeException("Rust panic in dash_sdk_jni"),
        IllegalStateException("PlatformWalletManager is closed"),
        IllegalArgumentException("recipientIdentityId must be exactly 32 bytes, got 31"),
        DashSdkError.InvalidState("This build has no shielded support"),
    )

    /** Where such an error was raised decides, not what it is: from the paying call on it may have been paid for. */
    @Test
    fun `should hold after an error with no class only from the paying call on`() = runTest {
        val mayHave = ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
        for (error in unclassed) {
            val before = runRequest { throw error }
            assertEquals("Nothing was sent. ${error.message}", (before as ContactRequestEnd.NotSent).text)
            assertFalse(ended(first, before).isUnsettled || before.isWithContact)

            val after = runRequest { called -> called(); throw error }
            assertEquals(ContactRequestClosingNotice("Submitted", mayHave), after.closingNotice)
            assertTrue("$error", ended(first, after).isUnsettled)
            for (request in listOf(first, reply)) {
                val coordinator = coordinator()
                coordinator.start(key, request) { after }
                val state = coordinator.state.value
                assertEquals(ContactRequestOffers(submit = false, retry = true), state.offers(key, free, false))
                assertEquals(mayHave, state.unsettledMessage(key, free, false))
            }
        }
    }

    /** The older ways do not say where they pay, so such an error of theirs claims neither. */
    @Test
    fun `should not say that nothing was sent after an older call that failed with no class`() = runTest {
        for (way in Way.entries - Way.KEY_EXCHANGE) for (error in unclassed) {
            val before = runRequest(route = { olderRoute }, way = way) { throw error }
            assertEquals("$way", "Nothing was sent. ${error.message}", before.failure)
            val after = runRequest(route = { olderRoute }, way = way) { called -> called(); throw error }
            assertEquals("$way", error.message, after.failure)
            assertFalse("$way", after.isWithContact)
        }
    }

    /** A rotation pays each time, so such an error offers no retry of any kind. */
    @Test
    fun `should take an error with no class from the paying call of a rotation as maybe sent`() = runTest {
        for (error in unclassed) {
            val coordinator = coordinator()
            coordinator.start(key, rotation) { runRequest { called -> called(); throw error } }
            val state = coordinator.state.value
            assertNull("$error", state.currentRotation(key, POSSIBLE, readAfter = 0))
            for (sent in listOf(true, null)) assertFalse("$error", state.offers(key, free, sent).retry)
            assertEquals(
                RotationNotice(ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE, offersSync = true),
                state.rotationNotice(key, free, EARLIER_UNSETTLED, syncNotice = null),
            )
        }
    }

    @Test
    fun `should keep the reason of a send the wallet refused`() = runTest {
        val refusal = DashSdkError.PlatformWallet.KeyExchangeNoShieldedFunds(
            "120",
            DashSDKException(1120, "120", null, paymentDelivery = PaymentDelivery.NOT_SENT),
        )
        val end = runRequest { called -> called(); throw refusal }
        assertFalse(ended(first, end).isUnsettled || end.isWithContact)
        assertNull(end.closingNotice)
        assertEquals(
            "Nothing was sent. ${ContactRequestSubmissionOutcome.NO_SHIELDED_FUNDS_MESSAGE}",
            ended(first, end).messageBesideHolds("01", free),
        )
        assertEquals(
            "Accept failed: Nothing was sent. ${ContactRequestSubmissionOutcome.NO_SHIELDED_FUNDS_MESSAGE}",
            ended(reply, end).messageBesideHolds("01", free),
        )
    }

    @Test
    fun `should follow what an accept came to`() {
        assertEquals(ContactRequestEnd.Sent, AcceptResult.Accepted().asContactRequestEnd())
        assertEquals(ContactRequestEnd.AlreadySent, AcceptResult.AlreadyAnswered.asContactRequestEnd())
        for (result in listOf(AcceptResult.Missing, AcceptResult.Stopped("why"), AcceptResult.AskFirst(CollisionAccept.PrivateReply))) {
            assertTrue("$result", result.asContactRequestEnd() is ContactRequestEnd.NotSent)
        }
    }

    /** The same for the look before the user is asked and for the accept itself. */
    @Test
    fun `should say that nothing was sent where the request to accept is missing`() {
        assertEquals("Nothing was sent. $REQUEST_MISSING_MESSAGE", AcceptResult.Missing.message)
        assertEquals(AcceptResult.Missing.message, AcceptResult.Missing.asContactRequestEnd().failure)
    }

    // endregion
    // region What is said of one

    private fun ended(request: Request, end: ContactRequestEnd) =
        ContactRequestCoordinator.Ended(request, end, number = 1)

    /** The wallet's hold speaks for a request it holds; a retry says its own answer beside it. */
    @Test
    fun `should not repeat what the hold says, but for a retry`() {
        val pending = ContactRequestEnd.Failed(
            ContactRequestSubmissionOutcome.KeyExchangePending,
            ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
            isHeld = true,
        )
        assertNull(ended(reply, pending).messageBesideHolds("01", held))
        assertEquals(pending.text, ended(reply.copy(isRetry = true), pending).messageBesideHolds("01", held))
        assertEquals("nothing else says it", pending.text, ended(reply, pending).messageBesideHolds("01", free))
        assertNull("its hold is over", ended(first, sentUnsettled.copy(isHeld = true)).messageBesideHolds("01", free))
        assertEquals(sentUnsettled.text, ended(first, sentUnsettled).messageBesideHolds("01", free))
    }

    /** A refusal that names a hold keeps the contact held until a read succeeds: a failed one says nothing. */
    @Test
    fun `should keep the hold of a refusal through a read that fails`() = runTest {
        for ((outcome, message) in mapOf(
            ContactRequestSubmissionOutcome.MayHaveGoneThrough to
                ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed to
                ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            ContactRequestSubmissionOutcome.KeyExchangePending to
                ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE,
            ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored to
                ContactRequestSubmissionOutcome.SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
        )) {
            for (request in listOf(first) + olderRequests) {
                val coordinator = coordinator()
                coordinator.start(key, request) { ContactRequestEnd.Failed(outcome, "text", isHeld = false) }
                val state = coordinator.state.value

                val marked = state.markOutcomes(free, "aa", readAfter = 0).recorded(null, listOf("01"))
                assertFalse("$request, $outcome", marked.allowsSubmission("01"))
                assertEquals("$request, $outcome", message, rowMessage(marked))
                assertEquals("told already", free, state.markOutcomes(free, "aa", readAfter = state.ends))
                assertEquals("another identity", free, state.markOutcomes(free, "bb", readAfter = 0))
            }
        }
        val restoring = PrivateRepliesPendingSnapshot().withRestoringRefusal().recorded(ContactRequestHolds(), listOf("01"))
        assertFalse("only a readiness that says restored lifts it", restoring.allowsSubmission("01"))
    }

    /** Add Contact shows it with the sync it asks for, and then not a second time as an error. */
    @Test
    fun `should tell a refusal the wallet holds nothing for apart, but for a retry`() {
        val refused = ContactRequestEnd.Failed(
            ContactRequestSubmissionOutcome.PrivateRequestPending,
            ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
            isHeld = false,
        )
        assertEquals(refused.text, ended(first, refused).unheldNotice("01", free))
        assertEquals("the same text", refused.text, ended(first, refused).messageBesideHolds("01", free))
        assertNull("the hold says it", ended(first, refused).unheldNotice("01", held))
        assertNull(ended(first.copy(isRetry = true), refused).unheldNotice("01", free))
        assertNull(ended(first, ContactRequestEnd.Sent).unheldNotice("01", free))
    }

    /** The form's notes are about its own recipient, so nothing else says how the request of a scan ended. */
    @Test
    fun `should say how the request for a scanned code ended where the form is about somebody else`() = runTest {
        val restoring = free.withRestoringRefusal()
        for (outcome in listOf(
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
            ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored,
            ContactRequestSubmissionOutcome.KeyExchangePending,
        )) for (shown in listOf(free, restoring)) for (recipient in listOf(null, key.copy(contactIdHex = "02"))) {
            val coordinator = coordinator()
            coordinator.start(key, first) { ContactRequestEnd.Failed(outcome, "why", isHeld = true) }
            val said = coordinator.state.value.scannedEndMessage(key, recipient, shown, null)
            assertTrue("$outcome: $said", said.orEmpty().startsWith("Your private request to bob was not sent"))
        }

        val coordinator = coordinator()
        coordinator.start(key, first) {
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.PublicRequestUnconfirmed, "why", isHeld = true)
        }
        assertNull("the note of its hold says it", coordinator.state.value.scannedEndMessage(key, key, held, false))
        for (end in listOf(ContactRequestEnd.Sent, ContactRequestEnd.AlreadySent, sentUnsettled)) {
            coordinator.start(key, first) { end }
            assertNull("$end", coordinator.state.value.scannedEndMessage(key, null, free, null))
        }
    }

    /** A scanned code sends a public request where the older ones go out: it was refused with no word on the form. */
    @Test
    fun `should say how a scanned public request ended where the form is about nobody`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, Request(Kind.FIRST, "bob", Way.PUBLIC)) {
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.PublicRequestUnconfirmed, "why", isHeld = true)
        }
        assertEquals(
            "Your request to bob was not sent, because an earlier one may have gone through and is being checked. " +
                "The next sync settles it.",
            coordinator.state.value.scannedEndMessage(key, recipient = null, free, sentThroughKeyExchange = null),
        )
    }

    /** What a scan answers stays until the next one, so it does not say that a request runs: a line does while it does. */
    @Test
    fun `should not go on saying after a scan that a request runs`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, first) { CompletableDeferred<ContactRequestEnd>().await() }
        val state = coordinator.state.value
        val busy = free.during(setOf("01"))
        assertEquals(listOf(first.runningMessage), state.notices(setOf("aa")).map { it.text })
        assertNull(state.scanAnswer(key, busy, false, stopped = null))
        assertEquals(
            "Your contact requests could not be read, so nothing new was sent. Try again.",
            state.scanAnswer(key, busy, false, stopped = unread.afterTap),
        )
    }

    /** No line on this form says that a rotation runs, so the scan does, as what it found then. */
    @Test
    fun `should say after a scan that a new address is being sent to the contact`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { CompletableDeferred<ContactRequestEnd>().await() }
        val state = coordinator.state.value
        assertTrue("nothing else says it", state.notices(setOf("aa")).isEmpty())
        assertEquals(
            "A new private address was being sent to bob, so nothing new was sent. Scan the code again once that is done.",
            state.scanAnswer(key, free.during(setOf("01")), sentThroughKeyExchange = null, stopped = null),
        )
    }

    /**
     * The contact's lists say that it has a request of an older type, not that it is the one
     * nobody saw: there can be an earlier one. A reply is there once, and a first one through
     * a key exchange is answered with the one that is there.
     */
    @Test
    fun `should not say that a request was sent where the contact may have an earlier one`() = runTest {
        val coordinator = coordinator()
        suspend fun refreshed(hasReadAll: Boolean, isHeld: Boolean = false): String? {
            coordinator.settleUnseen("aa", hasReadAll, isSent = { _, _ -> true }, isHeld = { isHeld })
            return coordinator.state.value.landedNotice(key)?.text
        }
        coordinator.mayHaveSent(key, first.copy(way = Way.PUBLIC))
        assertNull("nothing says yet that it is settled", refreshed(hasReadAll = false))
        assertNull("it may still land", refreshed(hasReadAll = true, isHeld = true))
        assertNotNull(coordinator.state.value.unseenFor(key))
        assertEquals(
            "bob has a request from this identity. It may be an earlier one than the one that was not settled " +
                "yet when the app was closed.",
            refreshed(hasReadAll = true),
        )
        assertFalse("the user is told first", coordinator.state.value.offers(key, free, false).submit)
        assertNull(coordinator.state.value.unseenFor(key))
        for ((request, sent) in mapOf(
            first to "Your private request to bob was sent.",
            reply.copy(way = Way.PUBLIC) to "Your reply to bob was sent.",
        )) {
            coordinator.told(key)
            coordinator.mayHaveSent(key, request)
            assertEquals(sent, refreshed(hasReadAll = false))
        }
    }

    /** The note above the form says it, with the sync that tells. This one's sync could not. */
    @Test
    fun `should not say after a scan a second time that a request may have gone out unseen`() = runTest {
        val coordinator = coordinator()
        coordinator.mayHaveSent(key, first)
        val state = coordinator.state.value
        assertEquals(listOf(first.mayHaveBeenSentMessage), state.unseenMessages("aa"))
        for (holds in listOf(free, held)) {
            assertNull(state.scanAnswer(key, holds, false, stopped = null))
            assertEquals(
                "Your contact requests could not be read, so nothing new was sent. Try again.",
                state.scanAnswer(key, holds, false, stopped = unread.afterTap),
            )
        }
    }

    @Test
    fun `should say after a scan first that an earlier request is not settled`() = runTest {
        val coordinator = coordinator()
        assertEquals(unread.afterTap, coordinator.state.value.scanAnswer(key, free, false, stopped = unread.afterTap))
        val pending = ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE
        val nothingNew = "Your contact requests could not be read, so nothing new was sent. Try again."
        assertEquals(pending, coordinator.state.value.scanAnswer(key, held, false, stopped = null))
        assertEquals(
            "$pending\n$nothingNew",
            coordinator.state.value.scanAnswer(key, held, false, stopped = unread.afterTap),
        )
        coordinator.start(key, first) { refusedAsPending(delivery = 1) }
        assertEquals(
            "${ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE}\n$nothingNew",
            coordinator.state.value.scanAnswer(key, free, false, stopped = unread.afterTap),
        )
    }

    /** Code 76 is about an earlier public request: this one was not sent. */
    @Test
    fun `should not take a request refused for an earlier public one as sent`() {
        val refused = ContactRequestEnd.Failed(
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
            ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            isHeld = true,
        )
        val message = ended(first, refused).message
        assertTrue(message, message.contains("was not sent, because an earlier one"))
        assertNull("its hold is over", ended(first, refused).messageBesideHolds("01", free))
    }

    /**
     * The wallet pays for every rotation it is asked for once the earlier one is
     * settled, so the app keeps a second one away while any request of the pair
     * runs, and until the wallet was asked again after it.
     */
    @Test
    fun `should offer no second rotation until the first is settled`() = runTest {
        val coordinator = coordinator()
        assertTrue(coordinator.state.value.offersRotation(key, POSSIBLE))
        for (running in listOf(rotation, first, reply) + olderRequests) {
            val holder = coordinator()
            holder.start(key, running) { CompletableDeferred<ContactRequestEnd>().await() }
            assertFalse("$running", holder.state.value.offersRotation(key, POSSIBLE))
            assertFalse("$running", holder.start(key, rotation) { error("must not be paid for") })
        }

        val failedRead: ContactRequestHolds? = null
        coordinator.start(key, rotation) {
            runContactRequest(
                agreedTo = KEY_EXCHANGE,
                readRoute = { ContactRequestRouteState.Loaded(KEY_EXCHANGE) },
                isHeld = { failedRead.isKnownToHold("01") },
                mayHaveGoneThrough = Way.KEY_EXCHANGE.mayHaveGoneThroughMessage,
            ) { called -> called(); throw CancellationException("the wait was cut off") }
        }
        coordinator.forget(listOf(key))
        val state = coordinator.state.value
        assertNull("what the wallet said before it", state.currentRotation(key, POSSIBLE, readAfter = 0))
        assertEquals(
            ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
            state.rotationNotice(key, free, EARLIER_UNSETTLED, syncNotice = null).text,
        )
    }

    /**
     * The wallet can have paid and answered while the app could not read that. Nothing is on
     * its way then, but the next one is paid for, so the tap is never left without an answer.
     */
    @Test
    fun `should answer a rotation whose end could not be read also once another one can follow`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { sentUnsettled }
        val state = coordinator.state.value
        assertTrue(state.offersRotation(key, POSSIBLE))
        val answer = RotationNotice(
            "It could not be read how sending the new private address ended. The wallet has settled it since. " +
                "Check when the last one was sent before you send another: each one sent is paid for.",
            offersSync = false,
        )
        assertEquals(answer, state.rotationNotice(key, free, POSSIBLE, syncNotice = null))
        assertEquals(
            "also beside a sync that failed",
            RotationNotice("${answer.text}\nno node answered", offersSync = true),
            state.rotationNotice(key, free, POSSIBLE, syncNotice = "no node answered"),
        )
        coordinator.forget(listOf(key))
        assertEquals("also after a sync", answer, coordinator.state.value.rotationNotice(key, free, POSSIBLE, null))
        coordinator.start(key, rotation) { ContactRequestEnd.Sent }
        assertNull(coordinator.state.value.rotationNotice(key, free, POSSIBLE, syncNotice = null).text)
    }

    /** Its sentence stands with what the tap came to, but for the one that says the same. */
    @Test
    fun `should say why the wallet allows no other rotation beside one that may have been paid for`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { sentUnsettled }
        val state = coordinator.state.value
        for ((rotation, text) in mapOf(
            EARLIER_UNSETTLED to sentUnsettled.text,
            KeyExchangeRotation.NOT_READ_YET to "${sentUnsettled.text}\n$ROTATION_NOT_READ_MESSAGE",
            null to sentUnsettled.text,
        )) {
            assertEquals("$rotation", RotationNotice(text, offersSync = true), state.rotationNotice(key, free, rotation, null))
        }
    }

    /** The wallet's own hold does it where the read says so, and nothing is left behind once that ends. */
    @Test
    fun `should leave a rotation the wallet holds to the wallet`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { sentUnsettled.copy(isHeld = held().isKnownToHold("01")) }
        val state = coordinator.state.value
        assertFalse(state.offersRotation(key, EARLIER_UNSETTLED))
        assertEquals(
            RotationNotice(ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE, offersSync = true),
            state.rotationNotice(key, held, EARLIER_UNSETTLED, syncNotice = null),
        )
        assertTrue("read back", state.offersRotation(key, POSSIBLE))
        assertEquals(RotationNotice(null, offersSync = false), state.rotationNotice(key, free, POSSIBLE, syncNotice = null))
    }

    /** A text that asks for a sync comes with it. */
    @Test
    fun `should offer the sync with every text about a rotation that asks for it`() = runTest {
        fun failed(outcome: ContactRequestSubmissionOutcome, text: String) =
            ContactRequestEnd.Failed(outcome, text, isHeld = false)
        val earlier = ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE
        for (end in listOf(
            failed(ContactRequestSubmissionOutcome.PrivateRequestPending, earlier),
            failed(ContactRequestSubmissionOutcome.KeyExchangePending, earlier),
            sentUnsettled,
        )) {
            val coordinator = coordinator()
            coordinator.start(key, rotation) { end }
            assertEquals(
                RotationNotice(end.text, offersSync = true),
                coordinator.state.value.rotationNotice(key, free, EARLIER_UNSETTLED, syncNotice = null),
            )
            assertEquals(
                "the sync failed: it can be run again",
                RotationNotice("${end.text}\nno node answered", offersSync = true),
                coordinator.state.value.rotationNotice(key, free, EARLIER_UNSETTLED, syncNotice = "no node answered"),
            )
        }

        val coordinator = coordinator()
        val noFunds = ContactRequestSubmissionOutcome.NO_SHIELDED_FUNDS_MESSAGE
        coordinator.start(key, rotation) { failed(ContactRequestSubmissionOutcome.Failed(noFunds), noFunds) }
        assertEquals(
            "a sync would not help",
            RotationNotice(noFunds, offersSync = false),
            coordinator.state.value.rotationNotice(key, free, POSSIBLE, syncNotice = null),
        )
    }

    /**
     * Another request of an older type costs again: the screen that found one offers it, says how
     * it is paid, and promises no new Dash addresses. Neither a reply nor one through a key exchange
     * is offered so.
     */
    @Test
    fun `should offer to send an older request again only with its price`() {
        fun already(kind: Kind, way: Way) =
            ContactRequestCoordinator.Ended(Request(kind, "Bob", way), ContactRequestEnd.AlreadySent, number = 1)
        val prices = mapOf(
            Way.PRIVATE to "shielded balance, about 0.002 DASH",
            Way.PUBLIC to "this identity's credits",
        )
        for ((way, price) in prices) {
            val again = checkNotNull(already(Kind.FIRST, way).toSendAgain(isPrivatePair = false))
            assertEquals(way, again.way)
            assertNull(already(Kind.REPLY, way).toSendAgain(isPrivatePair = false))
            assertNull(already(Kind.FIRST, way).copy(end = ContactRequestEnd.Sent).toSendAgain(isPrivatePair = false))
            assertEquals(Way.PRIVATE, already(Kind.FIRST, way).toSendAgain(isPrivatePair = true)?.way)
            val message = ContactRequestClosingNotice.alreadySentOfferingAgain(again).message
            for (said in listOf("nothing was paid", "If Bob cannot pay you", price, "same Dash addresses as before")) {
                assertTrue(message, said in message)
            }
        }
        assertNull(already(Kind.FIRST, Way.KEY_EXCHANGE).toSendAgain(isPrivatePair = false))
    }

    /**
     * The wallet found an earlier rotation that it had not read. Nothing was paid,
     * so nothing is held: after the sync the text asks for, another one may start.
     */
    @Test
    fun `should offer another rotation after one the contact had already`() = runTest {
        assertEquals(ContactRequestEnd.Sent, KeyExchangeRequestOutcome.SENT.asContactRequestEnd())
        val coordinator = coordinator()
        coordinator.start(key, rotation) { KeyExchangeRequestOutcome.ALREADY_SENT.asContactRequestEnd() }

        var state = coordinator.state.value
        assertEquals(ContactRequestEnd.AlreadySent, state.ended[key]?.end)
        for (holds in listOf(free, held)) {
            assertEquals(
                "its own text stands there, before a hold, with the sync",
                RotationNotice(null, offersSync = true),
                state.rotationNotice(key, holds, if (holds == held) EARLIER_UNSETTLED else POSSIBLE, syncNotice = null),
            )
        }
        assertEquals(
            "the sync says why it failed",
            RotationNotice("no node answered", offersSync = true),
            state.rotationNotice(key, free, POSSIBLE, syncNotice = "no node answered"),
        )
        assertFalse("the wallet holds the contact", state.offersRotation(key, EARLIER_UNSETTLED))

        // What a sync that succeeded does.
        coordinator.forget(listOf(key))
        state = coordinator.state.value
        assertNull(state.ended[key])
        assertEquals(RotationNotice(null, offersSync = false), state.rotationNotice(key, free, POSSIBLE, syncNotice = null))
        assertTrue(state.offersRotation(key, POSSIBLE))
        assertTrue(coordinator.start(key, rotation) { ContactRequestEnd.Sent })
    }

    /** Code 71 of a send, an accept or a rotation that was called, through the constructor the JNI library calls. */
    private suspend fun refusedAsPending(
        delivery: Int,
        isHeld: Boolean = false,
    ): ContactRequestEnd = runRequest(isHeld = isHeld) { called ->
        called()
        throw DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 71,
                message = "a private contact request to 9fRYTJZW is in flight",
                consensusCode = 0,
                consensusKind = 0,
                paymentDelivery = delivery,
                retryable = false,
                heldAssetLock = null,
                platformRefusal = false,
                consensusDetail = null,
            ),
        )
    }

    /** The wallet refuses at once while another call for the contact runs: nothing was paid, and every place says so. */
    @Test
    fun `should say that another request runs where the wallet refuses a second one`() = runTest {
        val text = "Another private request to this contact is still being sent, or may already be paid for, so " +
            "nothing new was sent. Sync requests before you try again."
        val refused = refusedAsPending(delivery = 1)
        assertEquals(
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.PrivateRequestPending, text, isHeld = false),
            refused,
        )
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { refused }
            val state = coordinator.state.value
            assertFalse("$request", refused.isWithContact || state.ended.getValue(key).isUnsettled || key in state.unsettled)
            assertNull("$request: not Submitted", refused.closingNotice)
            assertEquals("$request", text, state.ended.getValue(key).messageBesideHolds("01", free))
        }
        val state = ContactRequestCoordinator.State(ended = mapOf(key to ended(rotation, refused)))
        assertEquals(RotationNotice(text, offersSync = true), state.rotationNotice(key, free, EARLIER_UNSETTLED, null))
        for ((request, what) in mapOf(first to "request", reply to "reply")) {
            assertEquals("Your private $what to bob was not sent. $text", ended(request, refused).message)
        }
    }

    /** The same code as maybe sent: this one is paid for and not read back yet, so it stays held. */
    @Test
    fun `should keep a request that is paid for and not read back from being sent again`() = runTest {
        val text = ContactRequestSubmissionOutcome.PAID_NOT_READ_BACK_MESSAGE
        val paid = refusedAsPending(delivery = 2)
        assertEquals(
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.PaidNotReadBack, text, isHeld = false),
            paid,
        )
        assertEquals(ContactRequestClosingNotice("Submitted", text), paid.closingNotice)
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { paid }
            val state = coordinator.state.value
            assertTrue("$request", paid.isWithContact && state.ended.getValue(key).isUnsettled)
            if (request != rotation) assertFalse("$request", state.offers(key, free, sentThroughKeyExchange = false).submit)
            assertEquals("$request", text, state.ended.getValue(key).messageBesideHolds("01", free))
        }
    }

    /** A send, an accept or a rotation the network refused before anything left, as the wallet reports it. */
    private suspend fun refusedByTheNetwork(retryable: Boolean, way: Way = Way.KEY_EXCHANGE): ContactRequestEnd {
        val native = DashSDKException(
            code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6,
            message = RAW_TEXT,
            consensusError = null,
            paymentDelivery = PaymentDelivery.NOT_SENT,
            retryable = retryable,
        )
        val route = if (way == Way.KEY_EXCHANGE) KEY_EXCHANGE else CLASSICAL
        return runRequest(route = { ContactRequestRouteState.Loaded(route) }, way = way) { called ->
            called()
            throw DashSdkError.fromNative(native)
        }
    }

    /** [place] shows [expected] whether or not Rust says that the same call may be run again. */
    private suspend fun assertShows(expected: String, place: (ContactRequestEnd) -> String?) {
        for (retryable in listOf(true, false)) assertEquals(expected, place(refusedByTheNetwork(retryable)))
    }

    @Test
    fun `should say in Add Contact first that nothing was sent`() = runTest {
        assertShows("Nothing was sent. $RAW_TEXT") { ended(first, it).messageBesideHolds("01", free) }
        for (request in listOf(first.copy(isRetry = true), reply.copy(isRetry = true))) {
            assertShows("Nothing new was sent. $RAW_TEXT") { ended(request, it).messageBesideHolds("01", free) }
        }
    }

    @Test
    fun `should say on a Requests row first that nothing was sent`() = runTest {
        assertShows("Accept failed: Nothing was sent. $RAW_TEXT") { ended(reply, it).messageBesideHolds("01", free) }
        assertShows("Nothing new was sent. $RAW_TEXT") {
            ended(reply.copy(isRetry = true), it).messageBesideHolds("01", free)
        }
    }

    @Test
    fun `should say on the contact's page first that nothing was sent`() = runTest {
        assertShows("Nothing was sent. $RAW_TEXT") { end ->
            ContactRequestCoordinator.State(ended = mapOf(key to ended(rotation, end)))
                .rotationNotice(key, free, POSSIBLE, syncNotice = null).text
        }
    }

    /** The lines on the DashPay tab, on Requests and in Add Contact. */
    @Test
    fun `should say in a line about a request first that it was not sent`() = runTest {
        for ((request, what) in mapOf(first to "request", reply to "reply")) {
            assertShows("Your private $what to bob was not sent. $RAW_TEXT") { end ->
                ContactRequestCoordinator.State(ended = mapOf(key to ended(request, end)))
                    .notices(setOf("aa")).single().text
            }
        }
    }

    /** The sheet of an invitation: the identity stays, whatever became of the request. */
    @Test
    fun `should start with the claimed identity in the sheet of an invitation`() = runTest {
        assertShows("Identity claimed. Contact request: Nothing was sent. $RAW_TEXT") { end ->
            end.failure?.let(ContactRequestSubmissionOutcome::afterClaim)
        }
        for (end in listOf(ContactRequestEnd.Sent, ContactRequestEnd.AlreadySent)) assertNull(end.failure)
    }

    /** The wallet classes a failed read as maybe sent, but nothing was called yet. */
    @Test
    fun `should say first that nothing was sent when a read before the send fails`() = runTest {
        val native = DashSDKException(1006, RAW_TEXT, null, paymentDelivery = PaymentDelivery.MAYBE_SENT)
        val end = runRequest { throw DashSdkError.fromNative(native) }
        assertEquals("Nothing was sent. $RAW_TEXT", ended(reply, end).messageBesideHolds("01", free))
        assertEquals("Your private reply to bob was not sent. $RAW_TEXT", ended(reply, end).message)
    }

    private fun held() = ContactRequestHolds(privatelyHeld = setOf("01"), throughKeyExchange = setOf("01"))

    /** Left while it runs: the screen the user comes back to says that it runs, then how it ended. */
    @Test
    fun `should tell a request the user left until they have seen its end`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<ContactRequestEnd>()
        coordinator.start(key, first) { proof.await() }
        coordinator.start(key.copy(contactIdHex = "02"), rotation) { ContactRequestEnd.Sent }

        val running = coordinator.state.value.notices(setOf("aa")).single()
        assertTrue("a rotation is told on its own page", running.isRunning && running.key == key)
        assertTrue(running.text, running.text.contains("bob") && running.text.contains("goes on if you leave"))
        assertTrue(coordinator.state.value.notices(setOf("aa"), except = setOf("01")).isEmpty())
        assertTrue(coordinator.state.value.notices(setOf("bb")).isEmpty())

        proof.complete(ContactRequestEnd.NotSent("No node answered."))
        val over = coordinator.state.value.notices(setOf("aa")).single()
        assertEquals("Your private request to bob was not sent. No node answered.", over.text)
        assertFalse(over.isRunning)

        coordinator.told(key)
        assertTrue(coordinator.state.value.notices(setOf("aa")).isEmpty())
    }

    // endregion
    // region The older kinds

    private val olderRequests = listOf(Kind.FIRST, Kind.REPLY).flatMap { kind ->
        listOf(Way.PRIVATE, Way.PUBLIC).map { way -> Request(kind, "bob", way) }
    }

    /** The holds the wallet has for a private request, and for a public one whose outcome is not known. */
    private val olderHolds = listOf(
        ContactRequestHolds(privatelyHeld = setOf("01")),
        ContactRequestHolds(publicUnconfirmed = setOf("01")),
    )

    @Test
    fun `should offer nothing and tell no hold while an older request runs`() = runTest {
        for (older in olderRequests) {
            val coordinator = coordinator()
            val proof = CompletableDeferred<ContactRequestEnd>()
            assertTrue(coordinator.start(key, older) { proof.await() })
            for (again in listOf(older, first, reply, rotation)) {
                assertFalse("$older, $again", coordinator.start(key, again) { error("must not be sent") })
            }

            val state = coordinator.state.value
            for (read in olderHolds + ContactRequestHolds()) {
                val holds = PrivateRepliesPendingSnapshot().recorded(read, listOf("01"))
                    .during(state.busyContacts("aa", readAfter = state.ends))
                assertEquals("$older", ContactRequestOffers(submit = false, retry = false), state.offers(key, holds, false))
                assertNull("$older", rowMessage(holds))
            }
            proof.complete(ContactRequestEnd.Sent)
        }
    }

    /**
     * An older request that may have gone through stays held as long as the
     * wallet's read says so, and no longer: the wallet keeps that hold itself.
     * "Ask the wallet again" is for requests through a key exchange only.
     */
    @Test
    fun `should leave an older request that may have gone through to the wallet's hold`() = runTest {
        for (older in olderRequests) {
            val coordinator = coordinator()
            coordinator.start(key, older) { sentUnsettled.copy(text = older.way.mayHaveGoneThroughMessage) }
            val state = coordinator.state.value
            assertFalse(key in state.unsettled)
            assertEquals("Submitted", state.ended.getValue(key).end.closingNotice?.title)

            for (read in olderHolds) {
                val holds = state.markOutcomes(free, "aa", readAfter = 0).recorded(read, listOf("01"))
                    .during(state.busyContacts("aa", readAfter = state.ends))
                assertEquals(ContactRequestOffers(submit = false, retry = false), state.offers(key, holds, false))
                assertTrue("$older", rowMessage(holds) != null)
                assertNull("the hold says it", state.ended.getValue(key).messageBesideHolds("01", holds))
            }
            assertEquals("settled", ContactRequestOffers(submit = true, retry = false), state.offers(key, free, false))
        }
    }

    /** The text asks for a sync, so nothing sends beside it. What the wallet has then is said as what it is. */
    @Test
    fun `should offer nothing after an older request that was refused for an earlier one, until a sync`() = runTest {
        val earlier = ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE
        for (older in olderRequests) for (hasLanded in listOf(false, true)) {
            val coordinator = coordinator()
            coordinator.start(key, older) { refusedAsPending(delivery = 1) }
            coordinator.settleAfterSync("aa", listOf("01"), hasReadAll = false) { false }
            var state = coordinator.state.value
            assertEquals("$older", ContactRequestOffers(submit = false, retry = false), state.offers(key, free, false))
            assertTrue("$older", earlier in state.said(free, sent = false))

            coordinator.settleAfterSync("aa", listOf("01"), hasReadAll = true) { hasLanded }
            state = coordinator.state.value
            val what = if (older.kind == Kind.REPLY) "reply" else "request"
            val sent = listOf("Your private $what to bob was sent.").filter { hasLanded }
            assertEquals("$older", sent, state.said(free, sent = hasLanded))
            assertEquals("$older", ContactRequestOffers(submit = !hasLanded, retry = false), state.offers(key, free, hasLanded))
        }
    }

    @Test
    fun `should say that nothing was sent when an older request stops before the send`() = runTest {
        val never: suspend (() -> Unit) -> ContactRequestEnd = { error("must not be sent") }
        for (older in olderRequests) {
            val ends = listOf(
                runRequest(way = older.way, send = never),
                runRequest(route = { ContactRequestRouteState.Failed("no node answered") }, way = older.way, send = never),
                runRequest(route = { throw CancellationException("gone") }, way = older.way, send = never),
                runRequest(route = { olderRoute }, way = older.way) { AcceptResult.Missing.asContactRequestEnd() },
            )
            for (end in ends) {
                val text = (end as ContactRequestEnd.NotSent).text
                assertTrue(text, text.contains("nothing was sent", ignoreCase = true))
                assertNull(end.closingNotice)
            }
            assertEquals("not on a route the user did not see", ROUTE_CHANGED_MESSAGE, (ends[0] as ContactRequestEnd.NotSent).text)
        }
    }

    /** Each kind keeps its own text for a result that is not known, and Platform's refusal its reason. */
    @Test
    fun `should name the read that shows an older request which may have gone through`() = runTest {
        val unconfirmed = DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed(
            "20",
            DashSDKException(1020, "20", null, paymentDelivery = PaymentDelivery.MAYBE_SENT),
        )
        for ((way, text) in mapOf(
            Way.PRIVATE to ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
            Way.PUBLIC to ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE,
        )) {
            for (error in listOf(unconfirmed, CancellationException("gone"), OutOfMemoryError("heap"))) {
                val end = runRequest(route = { olderRoute }, way = way) { called -> called(); throw error }
                assertEquals("$way, $error", ContactRequestClosingNotice("Submitted", text), end.closingNotice)
                assertTrue(end.isWithContact)
            }
        }
        val unclassified = DashSdkError.PlatformWallet.WalletOperation("no class", DashSDKException(1006, "no class"))
        val refused = runRequest(route = { olderRoute }, way = Way.PUBLIC) { called -> called(); throw unclassified }
        assertEquals("a public request without a class failed, as before", null, refused.closingNotice)
        assertEquals("no class", ended(Request(Kind.FIRST, "bob", Way.PUBLIC), refused).messageBesideHolds("01", free))
    }

    /** In Add Contact, on a Requests row and in the lines elsewhere, as for a request through a key exchange. */
    @Test
    fun `should say first that nothing was sent when an older request was refused`() = runTest {
        for (older in olderRequests) {
            for (retryable in listOf(true, false)) {
                val refused = ended(older, refusedByTheNetwork(retryable, older.way))
                val prefix = if (older.kind == Kind.REPLY) "Accept failed: " else ""
                assertEquals("${prefix}Nothing was sent. $RAW_TEXT", refused.messageBesideHolds("01", free))
                val what = (if (older.way == Way.PRIVATE) "private " else "") +
                    if (older.kind == Kind.REPLY) "reply" else "request"
                assertEquals("Your $what to bob was not sent. $RAW_TEXT", refused.message)
            }
        }
    }

    /** Without a class it is not known that nothing was sent, so no text says it. */
    @Test
    fun `should not say that nothing was sent where that is not known`() = runTest {
        val unclassified = DashSdkError.PlatformWallet.WalletOperation("no class", DashSDKException(1006, "no class"))
        for (older in olderRequests) {
            val end = runRequest(route = { olderRoute }, way = older.way) { called -> called(); throw unclassified }
            for (text in listOf(ended(older, end).messageBesideHolds("01", free)!!, ended(older, end).message)) {
                assertFalse(text, text.contains("not sent") || text.contains("nothing was sent", ignoreCase = true))
                assertTrue(text, text.endsWith("no class"))
            }
        }
    }

    @Test
    fun `should tell an older request by its kind`() = runTest {
        val names = listOf("private request", "request", "private reply", "reply")
        for ((older, name) in olderRequests.zip(names)) {
            val time = if (older.way == Way.PUBLIC) "can take a minute" else "takes a minute or two"
            assertEquals(
                "Sending your $name to bob. This $time, and goes on if you leave this page.",
                older.runningMessage,
            )
            assertEquals("Your $name to bob was sent.", ended(older, ContactRequestEnd.Sent).message)
        }
    }

    private val olderRoute = ContactRequestRouteState.Loaded(CLASSICAL)

    // endregion

    private fun rowMessage(holds: PrivateRepliesPendingSnapshot): String? = ContactRequestSubmissionOutcome.rowMessage(
        pending = holds.isPending("01"),
        awaitingOutcome = holds.isAwaitingOutcome("01"),
        restoring = holds.isRestoringPrivatePayments,
        unavailable = holds.isUnavailable("01"),
        keyExchangePending = holds.isKeyExchangePending("01"),
        error = null,
    )
}

/** What the wallet said on the devnet when the network refused a send before anything left. */
private const val RAW_TEXT =
    "contact request failed: SDK error: Dapi client error: transport error: grpc error: code: 'Unknown error'"
