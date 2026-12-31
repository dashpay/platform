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
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.POSSIBLE
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Place
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
    )

    /** The wallet has read everything, and nothing is on its way. */
    private val nothingWaits = ContactStanding.Settled(
        LatestContactRequests(LatestContactRequest.NONE, LatestContactRequest.NONE, POSSIBLE),
    )

    private fun TestScope.coordinator() =
        ContactRequestCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))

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

    @Test
    fun `should start another one after one that is settled`() = runTest {
        val coordinator = coordinator()
        for (end in listOf(
            ContactRequestEnd.Sent,
            ContactRequestEnd.NotSent("no node answered"),
            sentUnsettled,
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
        assertTrue("the wallet has to be asked again", state.hasAttempt(key, after = 1))
    }

    // endregion
    // region How one ends

    private suspend fun runRequest(
        route: suspend () -> ContactRequestRouteState.Read = { ContactRequestRouteState.Loaded(KEY_EXCHANGE) },
        way: Way = Way.KEY_EXCHANGE,
        send: suspend (called: () -> Unit) -> ContactRequestEnd,
    ) = runContactRequest(
        agreedTo = if (way == Way.KEY_EXCHANGE) KEY_EXCHANGE else CLASSICAL,
        readRoute = route,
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
        coordinator.start(other("06"), first) { refusedAsPending(delivery = 1) }
        val over = coordinator.state.value.ended.keys

        coordinator.start(other("04"), first) { ContactRequestEnd.Sent }
        coordinator.start(other("05"), first) { sentUnsettled }
        coordinator.start(other("07"), rotation) { sentUnsettled }
        coordinator.start(other("09"), first) { CompletableDeferred<ContactRequestEnd>().await() }
        coordinator.state.value.ended.keys.forEach(coordinator::told)
        coordinator.start(other("10"), first) { refused() }

        val before = coordinator.state.value
        coordinator.walletReplaced()
        assertEquals("not seen yet stays too", before.copy(ended = before.ended - over), coordinator.state.value)

        // The new wallet holds nothing for a public one, so its answer must not settle that one.
        coordinator.start(key, first.copy(way = Way.PUBLIC)) { sentUnsettled }
        coordinator.told(key)
        coordinator.walletReplaced()
        val settled = LatestContactRequests(LatestContactRequest.NONE, LatestContactRequest.NONE, POSSIBLE)
        coordinator.settle(key, settled, askedAt = Int.MAX_VALUE)
        assertEquals(ContactRequestEnd.Interrupted, coordinator.state.value.ended[key]?.end)
        assertEquals("the user was told otherwise before", 1, coordinator.state.value.notices(setOf("aa")).count { it.key == key })
        coordinator.told(key)
        coordinator.walletReplaced()
        assertEquals("told once", 0, coordinator.state.value.notices(setOf("aa")).count { it.key == key })
    }

    /** From the call on a failure may mean that it was paid for, a wait that was only cut off included. */
    @Test
    fun `should take a send that was called as possibly sent`() = runTest {
        val unclassified = DashSdkError.PlatformWallet.WalletOperation("no class", DashSDKException(1006, "no class"))
        for (error in listOf(unclassified, CancellationException("gone"), OutOfMemoryError("heap"))) {
            val end = runRequest { called -> called(); throw error }
            assertTrue("$error", end.isWithContact)
            assertEquals("Submitted", end.closingNotice?.title)
            assertTrue("$error", ended(first, end).isUnsettled)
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
        assertTrue(state.running.isEmpty())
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

    /** It is sent, with or without the proof: nothing waits. */
    @Test
    fun `should treat a request from a code that was sent as any other that was`() = runTest {
        for (hasProof in listOf(true, false)) {
            val coordinator = coordinator()
            val end = ContactRequestEnd.SentFromCode(hasProof)
            assertTrue(end.isDelivered && end.isWithContact)
            assertNull(end.failure)
            coordinator.start(key, scanned) { end }
            val state = coordinator.state.value
            assertTrue(state.unsettledKeys(setOf("aa")).isEmpty())
            assertNull(state.answer(key, Place.ADD_CONTACT, nothingWaits))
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
            assertTrue(state.notices(setOf("aa")).single().text.endsWith(why))
        }
        assertEquals(ContactRequestEnd.Sent, (null as MissingShieldedAddress?).asSentEnd())
    }

    /** The wallet looks the username up again. A refusal for that sent nothing. */
    @Test
    fun `should say that nothing was sent where the code's username has a new owner`() = runTest {
        val moved = DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch(
            "86",
            DashSDKException(1086, "86", null, paymentDelivery = PaymentDelivery.NOT_SENT),
        )
        val refused = runRequest { called -> called(); throw moved }
        val why = "The username of this code belongs to somebody else now. " +
            "Scan the code again to see whom a request would go to."
        assertEquals("Nothing was sent. $why", refused.failure)
        assertFalse(refused.isWithContact)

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
    fun `should say that it may have been sent after an error with no class only from the paying call on`() = runTest {
        val mayHave = ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
        for (error in unclassed) {
            val before = runRequest { throw error }
            assertEquals("Nothing was sent. ${error.message}", (before as ContactRequestEnd.NotSent).text)
            assertFalse(ended(first, before).isUnsettled || before.isWithContact)

            val after = runRequest { called -> called(); throw error }
            assertEquals(ContactRequestClosingNotice("Submitted", mayHave), after.closingNotice)
            assertTrue("$error", ended(first, after).isUnsettled)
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
            ended(first, end).answerText,
        )
        assertEquals(
            "Accept failed: Nothing was sent. ${ContactRequestSubmissionOutcome.NO_SHIELDED_FUNDS_MESSAGE}",
            ended(reply, end).answerText,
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

    /** Code 76 is about an earlier public request: this one was not sent. */
    @Test
    fun `should not take a request refused for an earlier public one as sent`() {
        val refused = ContactRequestEnd.Failed(
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
            ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
        )
        val message = ended(first, refused).message
        assertTrue(message, message.contains("was not sent, because an earlier one"))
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

    /** Code 71 of a send, an accept or a rotation that was called, through the constructor the JNI library calls. */
    private suspend fun refusedAsPending(
        delivery: Int,
    ): ContactRequestEnd = runRequest { called ->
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
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.PrivateRequestPending, text),
            refused,
        )
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { refused }
            val state = coordinator.state.value
            assertFalse("$request", refused.isWithContact)
            assertNull("$request: not Submitted", refused.closingNotice)
            assertEquals("$request", text, state.ended.getValue(key).answerText)
        }
        for ((request, what) in mapOf(first to "request", reply to "reply")) {
            assertEquals("Your private $what to bob was not sent. $text", ended(request, refused).message)
        }
    }

    /** The same code as maybe sent: this one is paid for and not read back yet, so it is not offered as one that failed. */
    @Test
    fun `should say that a request is paid for and not read back`() = runTest {
        val text = ContactRequestSubmissionOutcome.PAID_NOT_READ_BACK_MESSAGE
        val paid = refusedAsPending(delivery = 2)
        assertEquals(
            ContactRequestEnd.Failed(ContactRequestSubmissionOutcome.PaidNotReadBack, text),
            paid,
        )
        assertEquals(ContactRequestClosingNotice("Submitted", text), paid.closingNotice)
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { paid }
            val state = coordinator.state.value
            assertTrue("$request", paid.isWithContact && state.ended.getValue(key).isUnsettled)
            assertEquals("$request", text, state.ended.getValue(key).answerText)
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
        assertShows("Nothing was sent. $RAW_TEXT") { ended(first, it).answerText }
    }

    @Test
    fun `should say on a Requests row first that nothing was sent`() = runTest {
        assertShows("Accept failed: Nothing was sent. $RAW_TEXT") { ended(reply, it).answerText }
    }

    @Test
    fun `should say on the contact's page first that nothing was sent`() = runTest {
        assertShows("Nothing was sent. $RAW_TEXT") { end ->
            ContactRequestCoordinator.State(ended = mapOf(key to ended(rotation, end)))
                .let { KeyExchangeRotationState.of(key, it, nothingWaits).text }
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
        assertEquals("Nothing was sent. $RAW_TEXT", ended(reply, end).answerText)
        assertEquals("Your private reply to bob was not sent. $RAW_TEXT", ended(reply, end).message)
    }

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
        assertEquals("no class", ended(Request(Kind.FIRST, "bob", Way.PUBLIC), refused).answerText)
    }

    /** In Add Contact, on a Requests row and in the lines elsewhere, as for a request through a key exchange. */
    @Test
    fun `should say first that nothing was sent when an older request was refused`() = runTest {
        for (older in olderRequests) {
            for (retryable in listOf(true, false)) {
                val refused = ended(older, refusedByTheNetwork(retryable, older.way))
                val prefix = if (older.kind == Kind.REPLY) "Accept failed: " else ""
                assertEquals("${prefix}Nothing was sent. $RAW_TEXT", refused.answerText)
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
            for (text in listOf(ended(older, end).answerText!!, ended(older, end).message)) {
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
}

/** What the wallet said on the devnet when the network refused a send before anything left. */
private const val RAW_TEXT =
    "contact request failed: SDK error: Dapi client error: transport error: grpc error: code: 'Unknown error'"
