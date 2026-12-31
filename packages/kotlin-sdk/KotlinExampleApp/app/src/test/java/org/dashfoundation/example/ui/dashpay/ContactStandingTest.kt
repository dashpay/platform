package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.services.ShieldedService.ShieldedSyncState
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.EARLIER_UNSETTLED
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.NOTHING_TO_FOLLOW
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.NOT_READ_YET
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.POSSIBLE
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.REFERENCES_USED_UP
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Place
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.State
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.dashfoundation.example.ui.dashpay.ContactRequestSubmissionOutcome.KeyExchangePending
import org.dashfoundation.example.ui.dashpay.ContactRequestSubmissionOutcome.MayHaveGoneThrough
import org.dashfoundation.example.ui.dashpay.ContactRequestSubmissionOutcome.PaidNotReadBack
import org.dashfoundation.example.ui.dashpay.ContactRequestSubmissionOutcome.PrivateRequestPending
import org.dashfoundation.example.ui.dashpay.ContactRequestSubmissionOutcome.PublicRequestUnconfirmed
import org.dashfoundation.example.ui.dashpay.KeyExchangeRotationState.Kind.ALREADY_SENT
import org.dashfoundation.example.ui.dashpay.KeyExchangeRotationState.Kind.MESSAGE
import org.dashfoundation.example.ui.dashpay.KeyExchangeRotationState.Kind.RUNNING
import org.dashfoundation.example.ui.dashpay.KeyExchangeRotationState.Kind.SENT
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * From the wallet's answer about a contact to what every screen offers and says
 * (TEST_PLAN DP-26 to DP-29, DP-62, DP-63, DP-65). The app has no rule of its own but
 * that nothing is offered while a call of this session runs.
 * ← Swift `ContactStandingTests`.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ContactStandingTest {

    private val key = Key("aa", "01")
    private val other = Key("aa", "02")
    private val first = Request(Kind.FIRST, "bob")
    private val reply = Request(Kind.REPLY, "bob")
    private val rotation = Request(Kind.ROTATION, "bob")

    private fun TestScope.coordinator() =
        ContactRequestCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))

    private fun latest(rotation: KeyExchangeRotation, sent: LatestContactRequest = LatestContactRequest.NONE) =
        LatestContactRequests(sent, LatestContactRequest.NONE, rotation)

    private fun standing(
        answer: LatestContactRequests?,
        unsettled: UnsettledContactRequest = UnsettledContactRequest.NOT_NAMED,
        restoring: String? = null,
    ) = ContactStanding.of(answer, unsettled).orRestoring(restoring)

    private fun page(state: State, standing: ContactStanding) = KeyExchangeRotationState.of(key, state, standing)

    private fun row(state: State, standing: ContactStanding) = IncomingRequestState.of(key, state, standing)

    private fun form(state: State, standing: ContactStanding, error: String? = null) =
        AddContactNotes.of(standing, key in state.running, state.answer(key, Place.ADD_CONTACT, standing), error)

    /** All that the three screens say of the contact. */
    private fun said(state: State, standing: ContactStanding) = listOfNotNull(
        page(state, standing).text,
        row(state, standing).message,
        form(state, standing).wait?.text,
        form(state, standing).answer?.text,
    )

    private fun failed(outcome: ContactRequestSubmissionOutcome) =
        ContactRequestEnd.Failed(outcome, outcome.text(IllegalStateException("x")))

    /** The ends whose text says that a request, this one or an earlier one, may be on its way. */
    private val unsettledEnds =
        listOf(MayHaveGoneThrough, PaidNotReadBack, PrivateRequestPending, KeyExchangePending, PublicRequestUnconfirmed)
            .map(::failed)

    private fun readiness(restored: Boolean) = Dashpay.PrivateContactReadiness(
        privatePaymentsRestored = restored,
        privateStoreRead = true,
        unresolvedPrivatePayment = false,
        privatePaymentsRestoreFailed = false,
    )

    /** The wallet, as a screen asks it. */
    private class Wallet {
        var answer: LatestContactRequests? = null
        var unsettled = UnsettledContactRequest.NOT_NAMED
        var payments = PrivatePaymentsStanding()
        val asked = mutableListOf<Key>()

        /** Runs while the wallet is asked. */
        var meanwhile: suspend () -> Unit = {}

        val calls = ContactRequestAnswers.Calls(
            payments = { _, _ -> payments },
            ask = {
                askWallet(
                    hasShielded = true,
                    latest = {
                        asked += it
                        meanwhile()
                        answer
                    },
                    unsettled = { unsettled },
                    isPublicUnconfirmed = { error("not asked where there is a whole answer") },
                )
            },
        )
    }

    // region The controls

    @Test
    fun `should offer only what the wallet's answer allows`() {
        for ((rotation, submits, rotates) in listOf(
            Triple(POSSIBLE, true, true),
            Triple(NOTHING_TO_FOLLOW, true, false),
            Triple(REFERENCES_USED_UP, true, false),
            // A send and an accept read on before they decide.
            Triple(NOT_READ_YET, true, false),
            Triple(EARLIER_UNSETTLED, false, false),
        )) {
            for (sent in LatestContactRequest.entries) {
                val standing = standing(latest(rotation, sent))
                assertEquals("$rotation", submits, standing.offersSubmission)
                assertEquals("$rotation", rotates, standing.offersRotation)
                assertEquals("$rotation", submits, row(State(), standing).offersAnswer)
                assertEquals("$rotation", rotates, page(State(), standing).offersRotation)
            }
        }
        for (standing in listOf(ContactStanding.NotAsked, ContactStanding.Unknown, ContactStanding.Restoring("x"))) {
            assertFalse("$standing", standing.offersSubmission || standing.offersRotation)
        }
    }

    /** While a call runs only that is said, on whatever screen, and nothing is offered. */
    @Test
    fun `should offer nothing while a call runs whatever the wallet answers`() = runTest {
        for (request in listOf(first, reply, rotation, first.copy(way = Way.PUBLIC))) {
            val coordinator = coordinator()
            coordinator.start(key, request) { CompletableDeferred<ContactRequestEnd>().await() }
            val state = coordinator.state.value
            for (rotation in KeyExchangeRotation.entries) {
                val standing = standing(latest(rotation, LatestContactRequest.KEY_EXCHANGE))
                val page = page(state, standing)
                assertFalse(page.offersRotation || page.offersSync)
                assertEquals(RUNNING, page.kind)
                assertEquals(request.runningMessage, page.text)
                assertEquals(request.kind == Kind.ROTATION, page.isRotating)
                val row = row(state, standing)
                assertTrue(!row.offersAnswer && row.isBusy)
                assertEquals(request.runningMessage, row.running)
                assertNull(row.message ?: row.sync)
                assertEquals(AddContactNotes(), form(state, standing))
            }
        }
    }

    @Test
    fun `should offer nothing on a row that is being looked at or ignored`() {
        val settled = standing(latest(NOTHING_TO_FOLLOW))
        val row = IncomingRequestState.of(key, State(), settled, isWorking = true)
        assertTrue(!row.offersAnswer && row.isBusy)
        val failed = IncomingRequestState.of(key, State(), settled, rowError = "Ignore failed: x")
        assertTrue(failed.offersAnswer && failed.isError)
        assertEquals("Ignore failed: x", failed.message)
    }

    /** An answer from before a call began or ended says nothing of what it left. */
    @Test
    fun `should count only an answer asked for since the last call`() = runTest {
        val coordinator = coordinator()
        val answers = ContactRequestAnswers()
        val wallet = Wallet().apply { answer = latest(POSSIBLE, LatestContactRequest.KEY_EXCHANGE) }
        fun standing() = answers.standing(key, coordinator.state.value)
        assertEquals(ContactStanding.NotAsked, standing())

        answers.ask(listOf(key), coordinator, wallet.calls)
        assertTrue(standing().offersRotation)
        coordinator.start(other, first) { ContactRequestEnd.Sent }
        assertTrue("another contact's", standing().offersRotation)

        val running = CompletableDeferred<ContactRequestEnd>()
        coordinator.start(key, rotation) { running.await() }
        assertEquals(ContactStanding.NotAsked, standing())
        answers.ask(listOf(key), coordinator, wallet.calls)
        running.complete(ContactRequestEnd.NotSent("x"))
        assertEquals("asked while it ran", ContactStanding.NotAsked, standing())
        assertEquals(
            "the page keeps its section",
            LatestContactRequest.KEY_EXCHANGE,
            answers.lastKnown(key)?.sent,
        )

        // One began and ended while the wallet was asked.
        wallet.meanwhile = { coordinator.start(key, rotation) { failed(MayHaveGoneThrough) } }
        answers.ask(listOf(key), coordinator, wallet.calls)
        assertEquals(ContactStanding.NotAsked, standing())
        assertTrue("nor does it settle that one", coordinator.state.value.ended.getValue(key).isUnsettled)

        wallet.meanwhile = {}
        answers.ask(listOf(key), coordinator, wallet.calls)
        assertTrue(standing().offersRotation)
        assertFalse(coordinator.state.value.ended.getValue(key).isUnsettled)
    }

    /** Syncs end every few seconds and the wallet can wait for its store: what came meanwhile is asked once more. */
    @Test
    fun `should ask once more for what came while the wallet was asked`() = runTest {
        val coordinator = coordinator()
        val answers = ContactRequestAnswers()
        val wallet = Wallet().apply { answer = latest(EARLIER_UNSETTLED) }
        wallet.meanwhile = {
            if (wallet.asked.size == 1) {
                repeat(3) { answers.ask(listOf(key), coordinator, wallet.calls) }
                wallet.answer = latest(NOTHING_TO_FOLLOW)
            }
        }
        answers.ask(listOf(key), coordinator, wallet.calls)
        assertEquals(listOf(key, key), wallet.asked)
        assertTrue(answers.standing(key, coordinator.state.value).offersSubmission)

        answers.ask(listOf(other), coordinator, wallet.calls)
        assertEquals("nothing is kept", ContactStanding.NotAsked, answers.standing(key, coordinator.state.value))
    }

    /** A question that failed is no answer: nothing is offered, and the text says so. */
    @Test
    fun `should offer nothing where the wallet could not say`() = runTest {
        val coordinator = coordinator()
        val answers = ContactRequestAnswers()
        val wallet = Wallet()
        assertFalse("not asked yet", answers.showsRotation(key, hasSentRequest = true))
        answers.ask(listOf(key), coordinator, wallet.calls)
        val unknown = answers.standing(key, coordinator.state.value)
        assertEquals(ContactStanding.Unknown, unknown)
        assertEquals(ContactStanding.UNKNOWN_MESSAGE, unknown.wait?.text)
        assertEquals(ContactRequestSync.SYNC_PRIVATE, row(State(), unknown).sync)
        assertTrue("the section says it", answers.showsRotation(key, hasSentRequest = true))
        assertFalse("nothing of ours to follow", answers.showsRotation(key, hasSentRequest = false))

        for (sent in LatestContactRequest.entries) {
            wallet.answer = latest(NOTHING_TO_FOLLOW, sent)
            answers.ask(listOf(key), coordinator, wallet.calls)
            wallet.answer = null
            answers.ask(listOf(key), coordinator, wallet.calls)
            assertEquals(ContactStanding.Unknown, answers.standing(key, coordinator.state.value))
            assertEquals(
                "what it said before",
                sent == LatestContactRequest.KEY_EXCHANGE,
                answers.showsRotation(key, hasSentRequest = true),
            )
        }
    }

    // endregion
    // region A build without shielded support

    /** `build_android.sh --no-shielded`: the wallet sends public requests alone, and says of those. */
    private suspend fun askWithoutShielded(isPublicUnconfirmed: suspend () -> Boolean) = askWallet(
        hasShielded = false,
        latest = { error("that build has no such call") },
        unsettled = { error("nor is it needed") },
        isPublicUnconfirmed,
    )

    @Test
    fun `should offer a request and a reply without shielded support while no public one awaits its outcome`() =
        runTest {
            val coordinator = coordinator()
            val answers = ContactRequestAnswers()
            var read: suspend () -> Boolean = { false }
            var payments = PrivatePaymentsStanding(readiness(restored = true))
            val calls = ContactRequestAnswers.Calls({ _, _ -> payments }, { askWithoutShielded { read() } })
            suspend fun ask(): ContactStanding {
                answers.ask(listOf(key), coordinator, calls)
                assertFalse("the section stays away", answers.showsRotation(key, hasSentRequest = true))
                assertNull("nothing is made up of what was sent", answers.lastKnown(key))
                return answers.standing(key, coordinator.state.value)
            }

            val free = ask()
            assertTrue(free.offersSubmission && row(State(), free).offersAnswer)
            assertFalse(free.offersRotation || free.hasOurRequest)
            assertEquals("no word that is not known", AddContactNotes(), form(State(), free))
            assertNull(row(State(), free).message)

            read = { true }
            val waiting = ask()
            assertEquals(ContactStanding.Unsettled(UnsettledContactRequest.PUBLIC), waiting)
            assertFalse(waiting.offersSubmission)
            assertEquals(ContactRequestSync.CHECK_PUBLIC, row(State(), waiting).sync)

            read = { throw DashSdkError.PlatformWallet.WalletOperation("x") }
            assertEquals(ContactStanding.Unknown, ask())

            read = { false }
            payments = PrivatePaymentsStanding(readiness(restored = false))
            assertTrue("that comes first there too", ask() is ContactStanding.Restoring)
        }

    /** What only this wallet cannot say is not taken for its answer: a shielded build stays off. */
    @Test
    fun `should not fall back to the public requests where a shielded wallet could not say`() = runTest {
        val answer = askWallet(
            hasShielded = true,
            latest = { null },
            unsettled = { error("nothing is known to be unsettled") },
            isPublicUnconfirmed = { error("must not be asked") },
        )
        assertEquals(WalletAnswer(ContactStanding.Unknown), answer)
        assertFalse(answer.standing.offersSubmission)
    }

    /** It is settled, and the wallet does not say whether it arrived, so neither does the text. */
    @Test
    fun `should say without shielded support that nothing is on its way any more`() = runTest {
        for (request in listOf(first, reply).map { it.copy(way = Way.PUBLIC) }) for (end in unsettledEnds) {
            val coordinator = coordinator()
            val answers = ContactRequestAnswers()
            var isUnconfirmed = true
            val calls = ContactRequestAnswers.Calls({ _, last -> last }, { askWithoutShielded { isUnconfirmed } })
            coordinator.start(key, request) { end }
            val before = coordinator.state.value
            answers.ask(listOf(key), coordinator, calls)
            assertEquals("it may still arrive", before, coordinator.state.value)

            isUnconfirmed = false
            answers.ask(listOf(key), coordinator, calls)
            val expected = if (end.mayHaveBeenSent) NOTHING_ON_ITS_WAY_MESSAGE else EARLIER_SETTLED_MESSAGE
            for (state in listOf(before, coordinator.state.value)) {
                val row = row(state, ContactStanding.NothingPublicOnItsWay)
                assertEquals(expected, row.message)
                assertTrue(row.offersAnswer && !row.isError && row.sync == null)
            }
        }
    }

    // endregion
    // region When the wallet is asked

    /** The defect: after a start the wallet had read everything, and the page waited for a tap. */
    @Test
    fun `should ask again whenever a sync ended that can change the answer`() = runTest {
        val coordinator = coordinator()
        val syncs = MutableStateFlow(0)
        val isDashPaySyncing = MutableStateFlow(false)
        val shielded = MutableStateFlow(ShieldedSyncState())
        val isBound = MutableStateFlow(false)
        var asked = 0
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
            contactRequestQuestions(coordinator.state, syncs, isDashPaySyncing, shielded, isBound).collect { asked++ }
        }
        suspend fun assertAsks(what: String, times: Int = 1, change: suspend () -> Unit) {
            asked = 0
            change()
            assertEquals(what, times, asked)
        }
        assertAsks("a sync that this app ran") { syncs.value++ }
        assertAsks("not as one begins", times = 0) { isDashPaySyncing.value = true }
        assertAsks("the DashPay sync") { isDashPaySyncing.value = false }
        assertAsks("not as one begins", times = 0) { shielded.value = ShieldedSyncState(isSyncing = true) }
        assertAsks("not while it goes on", times = 0) {
            shielded.value = ShieldedSyncState(isSyncing = true, totalScanned = 5)
        }
        assertAsks("the shielded sync") { shielded.value = ShieldedSyncState(totalScanned = 5) }
        assertAsks("one that never showed as running") {
            shielded.value = ShieldedSyncState(totalScanned = 5, syncCountSinceLaunch = 1)
        }
        assertAsks("the bind, which restores private payments") { isBound.value = true }
        val end = CompletableDeferred<ContactRequestEnd>()
        assertAsks("a request that begins") { coordinator.start(key, first) { end.await() } }
        assertAsks("and ends") { end.complete(ContactRequestEnd.Sent) }
    }

    @Test
    fun `should count a sync that this app ran also where it failed`() = runTest {
        val before = ContactRequestSyncs.ended.value
        assertEquals("x", ContactRequestSyncs.counting { "x" })
        runCatching { ContactRequestSyncs.counting { error("no node answered") } }
        assertEquals(before + 2, ContactRequestSyncs.ended.value)
    }

    // endregion
    // region The sentence beside them

    /** Every text that asks for a sync has the control for it. */
    @Test
    fun `should say what the contact waits for with the sync that settles it`() {
        for ((unsettled, text) in mapOf(
            UnsettledContactRequest.PUBLIC to ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            UnsettledContactRequest.OLDER_PRIVATE to ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE,
            UnsettledContactRequest.THROUGH_KEY_EXCHANGE to
                ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
            UnsettledContactRequest.NOT_NAMED to
                "An earlier request to this contact is not settled yet. Sync private requests to check.",
        )) {
            val control = if (unsettled == UnsettledContactRequest.PUBLIC) {
                ContactRequestSync.CHECK_PUBLIC
            } else {
                ContactRequestSync.SYNC_PRIVATE
            }
            val standing = standing(latest(EARLIER_UNSETTLED, LatestContactRequest.KEY_EXCHANGE), unsettled)
            assertEquals(ContactRequestWait(text, control), standing.wait)
            val row = row(State(), standing)
            assertEquals(text, row.message)
            assertEquals(control, row.sync)
            assertTrue("the sync stands in place of the buttons", row.isError && !row.isBusy && !row.offersAnswer)
            val page = page(State(), standing)
            assertEquals(text, page.text)
            assertTrue(page.isError && page.offersSync && !page.offersRotation)
            assertEquals(AddContactNotes(standing.wait), form(State(), standing))
        }
        for (rotation in KeyExchangeRotation.entries - EARLIER_UNSETTLED) {
            assertNull(standing(latest(rotation), UnsettledContactRequest.THROUGH_KEY_EXCHANGE).wait)
        }
    }

    @Test
    fun `should ask which request is unsettled only to word the text`() = runTest {
        suspend fun read(isPublic: Boolean, isThroughKeyExchange: Boolean, isPrivate: Boolean) =
            unsettledContactRequest({ isPublic }, { isThroughKeyExchange }, { isPrivate })
        assertEquals(UnsettledContactRequest.PUBLIC, read(true, true, true))
        assertEquals(UnsettledContactRequest.THROUGH_KEY_EXCHANGE, read(false, true, true))
        assertEquals(UnsettledContactRequest.OLDER_PRIVATE, read(false, false, true))
        assertEquals(UnsettledContactRequest.NOT_NAMED, read(false, false, false))
        val closed: suspend () -> Boolean = { throw DashSdkError.PlatformWallet.WalletOperation("x") }
        assertEquals(UnsettledContactRequest.NOT_NAMED, unsettledContactRequest({ false }, closed, { true }))
    }

    /** Code 72 holds the wallet, not one contact, and no sync lifts it. It comes before every answer. */
    @Test
    fun `should say how the restoration of private payments goes`() = runTest {
        val coordinator = coordinator()
        val answers = ContactRequestAnswers()
        val wallet = Wallet()
        // An answer can be older than the readiness, and there is none without the shielded store.
        for (answer in KeyExchangeRotation.entries.map { latest(it) } + null) {
            wallet.answer = answer
            for ((payments, text) in mapOf(
                PrivatePaymentsStanding(readiness(restored = false)) to
                    ContactRequestSubmissionOutcome.SETTING_UP_PRIVATE_PAYMENTS_MESSAGE,
                PrivatePaymentsStanding(readiness(restored = false), restoreFailure = "x") to
                    ContactRequestSubmissionOutcome.restoreFailedMessage("x"),
                PrivatePaymentsStanding(readiness(restored = false), "x", storeFailure = "disk full") to
                    ContactRequestSubmissionOutcome.shieldedStoreFailedMessage("disk full"),
            )) {
                wallet.payments = payments
                answers.ask(listOf(key), coordinator, wallet.calls)
                val standing = answers.standing(key, coordinator.state.value)
                assertEquals("$answer", ContactStanding.Restoring(text), standing)
                val row = row(State(), standing)
                assertTrue(row.isBusy && !row.offersAnswer && row.sync == null)
                assertEquals(text, row.message)
                assertFalse(page(State(), standing).offersSync || page(State(), standing).offersRotation)
            }
        }
        wallet.payments = PrivatePaymentsStanding(readiness(restored = true), storeFailure = "of before")
        wallet.answer = latest(NOTHING_TO_FOLLOW)
        answers.ask(listOf(key), coordinator, wallet.calls)
        assertTrue("the wallet says so", answers.standing(key, coordinator.state.value).offersSubmission)
        assertNotNull(PrivatePaymentsStanding(storeFailure = "x").restoringText)
    }

    /** The DashPay tab asks about contacts of several identities, which can be in several wallets. */
    @Test
    fun `should hold the contacts of the identity whose private payments are restored and of no other`() = runTest {
        val coordinator = coordinator()
        val answers = ContactRequestAnswers()
        val another = Key("bb", "01")
        val read = mutableListOf<String>()
        for (restoring in listOf("aa", "bb")) {
            val calls = ContactRequestAnswers.Calls(
                payments = { identity, _ ->
                    read += identity
                    PrivatePaymentsStanding(readiness(restored = identity != restoring))
                },
                ask = { WalletAnswer(standing(latest(NOTHING_TO_FOLLOW))) },
            )
            answers.ask(listOf(key, other, another), coordinator, calls)
            assertEquals("once for each identity", listOf("aa", "bb"), read)
            read.clear()
            assertEquals(setOf(restoring), answers.restoring.keys)
            for (contact in listOf(key, other, another)) {
                val standing = answers.standing(contact, coordinator.state.value)
                assertEquals("$contact", contact.identityIdHex != restoring, standing.offersSubmission)
                assertEquals("$contact", contact.identityIdHex == restoring, standing is ContactStanding.Restoring)
            }
        }
    }

    /** The first identity on the screen is restored, and another one is not: the timer goes on for that one. */
    @Test
    fun `should ask again on the timer while the payments of any identity are not restored`() = runTest {
        val coordinator = coordinator()
        val answers = ContactRequestAnswers()
        var left = 3
        val calls = ContactRequestAnswers.Calls(
            payments = { identity, _ -> PrivatePaymentsStanding(readiness(restored = identity == "aa" || left == 0)) },
            ask = { WalletAnswer(standing(latest(NOTHING_TO_FOLLOW))) },
        )
        val keys = listOf(key, Key("bb", "01"))
        answers.ask(keys, coordinator, calls)
        val pauses = mutableListOf<Long>()
        answers.recheckWhileRestoring(sleep = { pauses += it }) {
            left--
            answers.ask(keys, coordinator, calls)
        }
        assertEquals(List(3) { PrivatePaymentsRecovery.FAST_RECHECK_INTERVAL_MS }, pauses)
        assertTrue(answers.restoring.isEmpty())
    }

    /** What one wallet said of the identity is not true of another one it is in later. */
    @Test
    fun `should keep nothing of another wallet of the identity`() {
        val held = PrivatePaymentsStanding(readiness(restored = false), "x", walletIdHex = "01")
        val unread = PrivatePaymentsRecovery.Refreshed(read = null, storeFailure = null)
        assertEquals("one that could not be read keeps it", held, held.inWallet("01").after(unread))
        assertEquals(PrivatePaymentsStanding(walletIdHex = "02"), held.inWallet("02").after(unread))
    }

    /** After a start: said on the contact's page, whose button follows it. */
    @Test
    fun `should say that not every request is read`() {
        val notRead = standing(latest(NOT_READ_YET, LatestContactRequest.KEY_EXCHANGE))
        val page = page(State(), notRead)
        assertEquals(ContactStanding.NOT_READ_YET_MESSAGE, page.text)
        assertTrue(page.offersSync && !page.isError)
        assertNull(row(State(), notRead).message)
        assertEquals(AddContactNotes(), form(State(), notRead))
    }

    // endregion
    // region How the last attempt ended

    /**
     * The text of an attempt that may be paid for stays text. It turns no control off, and none
     * that sends stands beside it: the wallet's next answer takes it away.
     */
    @Test
    fun `should keep no text of a request on its way beside a control that sends`() = runTest {
        for (request in listOf(first, reply, rotation, first.copy(way = Way.PUBLIC))) for (end in unsettledEnds) {
            val coordinator = coordinator()
            coordinator.start(key, request) { end }
            val state = coordinator.state.value
            assertFalse(row(state, ContactStanding.NotAsked).offersAnswer)
            assertFalse(page(state, ContactStanding.NotAsked).offersRotation)
            assertTrue(end.text in said(state, ContactStanding.NotAsked))

            for (sent in LatestContactRequest.entries) for (rotation in KeyExchangeRotation.entries) {
                val answer = latest(rotation, sent)
                val standing = standing(answer)
                // Before the answer reached the store of the texts, and after.
                val settled = coordinator().apply {
                    start(key, request) { end }
                    settle(key, answer, askedAt = 2)
                }.state.value
                for (now in listOf(state, settled)) {
                    val label = "$request, ${end.outcome}, $rotation, $sent"
                    assertEquals(label, standing.offersSubmission, row(now, standing).offersAnswer)
                    assertEquals(label, standing.offersRotation, page(now, standing).offersRotation)
                    assertFalse(label, said(now, standing).any { it.contains(end.text) && standing.offersSubmission })
                }
            }
        }
    }

    /** The tap is answered all the same: what became of it takes the place of the text. Swift's words. */
    @Test
    fun `should say what became of an attempt once the wallet settled it`() = runTest {
        val none = LatestContactRequest.NONE
        val older = LatestContactRequest.OLDER_TYPE
        val throughKeyExchange = LatestContactRequest.KEY_EXCHANGE
        val public = first.copy(way = Way.PUBLIC)
        val notArrived = "did not arrive, and nothing is on its way any more. You can send it again."
        val earlier = "Nothing new was sent, because an earlier request to this contact was not settled. It is now, " +
            "so you can try again."
        val alreadySent = ContactRequestSubmissionOutcome.ALREADY_SENT_MESSAGE
        val nothing = "Nothing is on its way to this contact any more."
        for ((request, sent, texts) in listOf(
            Triple(first, none, "Your private request to bob $notArrived" to earlier),
            // An older request from before says nothing of one through a key exchange.
            Triple(first, older, "Your private request to bob $notArrived" to earlier),
            Triple(first, throughKeyExchange, "Your private request to bob was sent." to alreadySent),
            Triple(reply, throughKeyExchange, "Your private reply to bob was sent." to alreadySent),
            Triple(public, older, "Your request to bob was sent." to alreadySent),
            Triple(public, none, "Your request to bob $notArrived" to earlier),
            // That the contact has one says nothing of another.
            Triple(
                rotation,
                throughKeyExchange,
                "$nothing Check when the last private address was sent before you send another: each one sent is " +
                    "paid for." to earlier,
            ),
            Triple(public.copy(isAgain = true), older, nothing to earlier),
        )) for (end in unsettledEnds) {
            val coordinator = coordinator()
            coordinator.start(key, request) { end }
            coordinator.told(key)
            coordinator.settle(key, latest(EARLIER_UNSETTLED, sent), askedAt = 2)
            coordinator.settle(other, latest(POSSIBLE, sent), askedAt = 2)
            coordinator.settle(key, latest(POSSIBLE, sent), askedAt = 1)
            assertTrue("$request", coordinator.state.value.ended.getValue(key).isUnsettled)
            assertEquals(listOf(key), coordinator.state.value.unsettledKeys(setOf("aa")))

            coordinator.settle(key, latest(POSSIBLE, sent), askedAt = 2)
            val state = coordinator.state.value
            val answer = state.answer(key, Place.CONTACT_PAGE, standing(latest(POSSIBLE, sent)))
            assertEquals("$request, $end", if (end.mayHaveBeenSent) texts.first else texts.second, answer?.text)
            assertFalse(answer!!.isError || answer.offersSync)
            assertTrue(state.unsettledKeys(setOf("aa")).isEmpty())
            assertEquals("told of what may have been sent", !end.mayHaveBeenSent, state.ended.getValue(key).isTold)
            assertEquals(end.mayHaveBeenSent && "was sent." in answer.text, state.ended.getValue(key).end.isDelivered)
        }
    }

    /** An ordinary failure stays, whatever the wallet answers, until the next attempt. */
    @Test
    fun `should keep why an attempt failed`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, reply) { ContactRequestEnd.NotSent("No funds.") }
        coordinator.settle(key, latest(POSSIBLE), askedAt = 2)
        val row = row(coordinator.state.value, standing(latest(NOTHING_TO_FOLLOW)))
        assertEquals("Nothing was sent. No funds.", row.message)
        assertTrue(row.isError && row.offersAnswer && row.sync == null)
        assertEquals(
            "one that may be paid for comes first",
            listOf(ContactStanding.UNSETTLED_MESSAGE, "Nothing was sent. No funds."),
            row(coordinator.state.value, standing(latest(EARLIER_UNSETTLED))).message?.split("\n"),
        )
        coordinator.start(key, reply) { failed(ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored) }
        assertNull("the wallet's answer says that", coordinator.state.value.answer(key, Place.CONTACT_PAGE, ContactStanding.NotAsked))
    }

    /**
     * Why the sync that the text asked for failed stands below what may be paid for, and neither
     * hides the other. What became of an attempt stays beside a later sync that failed, and after
     * the next one that did not.
     */
    @Test
    fun `should say why the sync failed below what is said of the request`() = runTest {
        val failure = "no node answered"
        val held = standing(latest(EARLIER_UNSETTLED), UnsettledContactRequest.THROUGH_KEY_EXCHANGE)
        val possible = latest(POSSIBLE, LatestContactRequest.KEY_EXCHANGE)
        for (end in unsettledEnds) {
            val coordinator = coordinator()
            coordinator.start(key, rotation) { end }
            coordinator.syncEnded(key, Place.CONTACT_PAGE, "of before the tap", startedAt = 1)
            for (place in Place.entries) coordinator.syncEnded(key, place, failure, startedAt = 2)
            var state = coordinator.state.value
            assertEquals("${end.text}\n$failure", page(state, ContactStanding.NotAsked).text)
            for (said in listOf(page(state, held).text, row(state, held).message)) {
                assertEquals("${ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE}\n$failure", said)
            }

            coordinator.settle(key, possible, askedAt = 2)
            val settled = page(coordinator.state.value, standing(possible))
            assertFalse(settled.text!!.contains(failure))
            assertTrue(settled.offersRotation && !settled.isError)

            coordinator.syncEnded(key, Place.CONTACT_PAGE, failure, startedAt = 2)
            state = coordinator.state.value
            val later = page(state, standing(possible))
            assertEquals("${settled.text}\n$failure", later.text)
            assertTrue(later.isError && later.offersSync && later.offersRotation)
            coordinator.syncEnded(key, Place.CONTACT_PAGE, null, startedAt = 2)
            assertEquals(settled, page(coordinator.state.value, standing(possible)))
            coordinator.syncEnded(key, Place.CONTACT_PAGE, failure, startedAt = 2)
            coordinator.forgetFailedReads("aa")
            assertEquals("a read of a list too", settled, page(coordinator.state.value, standing(possible)))
        }
        // Nothing may be paid for: the button stays, with the sync beside it.
        val idle = page(coordinator().apply { syncEnded(key, Place.CONTACT_PAGE, failure, startedAt = 0) }.state.value, standing(possible))
        assertEquals(failure, idle.text)
        assertTrue(idle.isError && idle.offersSync && idle.offersRotation)
    }

    /** Two screens can each have a failed sync to tell. Leaving one takes nothing from the other. */
    @Test
    fun `should keep why a sync failed for the screen that was asked`() = runTest {
        val settled = standing(latest(POSSIBLE))
        for (left in Place.entries) {
            val coordinator = coordinator()
            for (place in Place.entries) coordinator.syncEnded(key, place, "failed on $place", startedAt = 0)
            coordinator.syncEnded(other, left, "of another contact", startedAt = 0)
            fun said() = Place.entries.associateWith { coordinator.state.value.answer(key, it, settled)?.text }
            assertEquals(Place.entries.associateWith { "failed on $it" }, said())
            assertEquals("failed on REQUESTS", row(coordinator.state.value, settled).message)
            assertEquals("failed on CONTACT_PAGE", page(coordinator.state.value, settled).text)

            coordinator.forgetSyncFailures("bb", left)
            assertEquals("another identity's screen", Place.entries.associateWith { "failed on $it" }, said())
            if (left == Place.CONTACT_PAGE) {
                coordinator.leftContactPage(key)
                assertNotNull("another contact's page", coordinator.state.value.syncFailure(other, left))
            } else {
                coordinator.forgetSyncFailures("aa", left)
            }
            assertEquals(Place.entries.associateWith { p -> "failed on $p".takeIf { p != left } }, said())

            // That one read what every screen waits for.
            coordinator.syncEnded(key, left, null, startedAt = 0)
            assertEquals(Place.entries.associateWith { null }, said())
        }
    }

    /** A sync on one screen that succeeded ends what that screen said, not the answer to a tap on another. */
    @Test
    fun `should leave the answer to a tap on another screen to that one`() = runTest {
        for (request in listOf(first, reply, rotation)) for (place in Place.entries) {
            val coordinator = coordinator()
            coordinator.start(key, request) { ContactRequestEnd.NotSent("No funds.") }
            coordinator.syncEnded(key, place, null, startedAt = 2)
            val isOwn = (request == rotation) == (place == Place.CONTACT_PAGE)
            assertEquals("$request, $place", !isOwn, key in coordinator.state.value.ended)
        }
    }

    // endregion
    // region The contact's page

    /** That it was sent is said first, and why no other follows below it. */
    @Test
    fun `should say why no other rotation follows the one that was sent`() = runTest {
        val state = coordinator().apply { start(key, rotation) { ContactRequestEnd.Sent } }.state.value
        val ours = LatestContactRequest.KEY_EXCHANGE
        for ((standing, below) in mapOf(
            standing(latest(POSSIBLE, ours)) to null,
            standing(latest(NOT_READ_YET, ours)) to ContactStanding.NOT_READ_YET_MESSAGE,
            standing(latest(REFERENCES_USED_UP, ours)) to ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE,
            ContactStanding.Unknown to ContactStanding.UNKNOWN_MESSAGE,
        )) {
            val page = page(state, standing)
            assertEquals(listOfNotNull(ROTATION_SENT_MESSAGE, below).joinToString("\n"), page.text)
            assertEquals(SENT, page.kind)
            assertFalse(page.isError)
        }
        val held = page(state, standing(latest(EARLIER_UNSETTLED), UnsettledContactRequest.THROUGH_KEY_EXCHANGE))
        assertEquals(ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE, held.text)
        assertEquals("the wallet's hold comes first", MESSAGE, held.kind)
    }

    /** The wallet found an earlier rotation that it had not read. Its text stands before a hold, until the sync. */
    @Test
    fun `should say that the contact had a newer address before a hold`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { ContactRequestEnd.AlreadySent }
        for (rotation in listOf(POSSIBLE, EARLIER_UNSETTLED)) {
            val page = page(coordinator.state.value, standing(latest(rotation, LatestContactRequest.KEY_EXCHANGE)))
            assertEquals(ALREADY_SENT, page.kind)
            assertEquals(ROTATION_ALREADY_SENT_MESSAGE, page.text)
            assertTrue(page.offersSync && !page.isError)
            assertEquals(rotation == POSSIBLE, page.offersRotation)
        }
        coordinator.syncEnded(key, Place.CONTACT_PAGE, null, startedAt = 2)
        assertNull(page(coordinator.state.value, standing(latest(POSSIBLE))).text)
    }

    /** The wallet refused a tap because none is left: said once, and again when the page is opened later. */
    @Test
    fun `should say once that every request is used up`() = runTest {
        val coordinator = coordinator()
        coordinator.start(key, rotation) { failed(ContactRequestSubmissionOutcome.REQUESTS_USED_UP) }
        val usedUp = standing(latest(REFERENCES_USED_UP, LatestContactRequest.KEY_EXCHANGE))
        val answer = "Nothing was sent. ${ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE}"
        val page = page(coordinator.state.value, usedUp)
        assertEquals(answer, coordinator.state.value.ended.getValue(key).answerText)
        assertEquals(answer, page.text)
        assertTrue(page.isError && !page.offersRotation)

        coordinator.leftContactPage(key)
        val later = page(coordinator.state.value, usedUp)
        assertEquals(ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE, later.text)
        assertFalse("no tap was refused", later.isError || later.offersRotation)
    }

    // endregion
    // region A scanned code

    /** The wallet's answer about the owner stands in the way before anything is sent, and it is said as a refusal is. */
    @Test
    fun `should tell a scan that an earlier request is not settled, and once it is`() = runTest {
        for ((unsettled, text) in mapOf(
            UnsettledContactRequest.PUBLIC to ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            UnsettledContactRequest.THROUGH_KEY_EXCHANGE to
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
        )) {
            val coordinator = coordinator()
            coordinator.refuse(key, first, ContactStanding.Unsettled(unsettled))
            val state = coordinator.state.value
            assertTrue("an answer from before it is over", state.hasAttempt(key, after = 0))
            assertTrue("the form says it, no line elsewhere", state.notices(setOf("aa")).isEmpty())
            assertEquals(text, state.answer(key, Place.CONTACT_PAGE, ContactStanding.NotAsked)?.text)

            coordinator.settle(key, latest(NOTHING_TO_FOLLOW), askedAt = 1)
            assertEquals(
                EARLIER_SETTLED_MESSAGE,
                coordinator.state.value.answer(key, Place.CONTACT_PAGE, standing(latest(NOTHING_TO_FOLLOW)))?.text,
            )
        }
    }

    @Test
    fun `should not end what is told of a request by a scan that sent nothing`() = runTest {
        val coordinator = coordinator()
        val unsettled = ContactStanding.Unsettled(UnsettledContactRequest.NOT_NAMED)
        coordinator.start(key, first) { failed(MayHaveGoneThrough) }
        coordinator.refuse(key, first, unsettled)
        assertEquals(failed(MayHaveGoneThrough), coordinator.state.value.ended[key]?.end)
        coordinator.start(key, first) { CompletableDeferred<ContactRequestEnd>().await() }
        val running = coordinator.state.value
        coordinator.refuse(key, first, unsettled)
        assertEquals(running, coordinator.state.value)
    }

    /** That one runs is said by its own line, but for a rotation, as this stays until the next scan. */
    @Test
    fun `should say after a scan what runs to the owner only where no line does`() = runTest {
        for (request in listOf(first, reply, rotation)) {
            val coordinator = coordinator()
            coordinator.start(key, request) { CompletableDeferred<ContactRequestEnd>().await() }
            val state = coordinator.state.value
            val expected = rotationRunsMessage("bob").takeIf { request == rotation }
            assertEquals(expected, state.scanAnswerWhileOneRuns(key, stopped = null))
            assertEquals(
                "Nothing new was sent. Try again.",
                state.scanAnswerWhileOneRuns(key, stopped = "Nothing was sent. Try again."),
            )
        }
    }

    /** With an earlier request that may have been sent, "nothing was sent" would deny that one. */
    @Test
    fun `should say in Add Contact that nothing new was sent beside an earlier request`() {
        val error = "Your contact requests could not be read, so nothing was sent."
        assertEquals(error, form(State(), standing(latest(NOTHING_TO_FOLLOW)), error).error)
        assertEquals(
            "Your contact requests could not be read, so nothing new was sent.",
            form(State(), standing(latest(EARLIER_UNSETTLED)), error).error,
        )
    }

    // endregion
}

/**
 * The shielded sync that settles a request which was read back (TEST_PLAN DP-27): the wallet drops
 * the record of its payment as a pass begins. ← Swift `ShieldedSettlingPassTests`.
 */
class ShieldedSettlingPassTest {
    /** How many more times the pass that runs is seen running. */
    private var left = 0
    private var begun = 0

    /** Runs right before the call. */
    private var before: () -> Unit = {}

    /** As the wallet's shielded sync: a call made while a pass runs starts none. */
    private val pass = ShieldedSettlingPass(
        isSyncing = { left > 0 },
        sync = {
            before()
            if (left == 0) begun++
        },
        pause = { left-- },
    )

    @Test
    fun `should begin a pass after the one that runs`() = runTest {
        left = 5
        assertNull(pass.run())
        assertEquals("the one that ran began before the request was read", 1, begun)
    }

    /** Another pass began in between: it began after the read too, so it is waited for. */
    @Test
    fun `should wait for a pass that began in between`() = runTest {
        before = { left = 3 }
        assertNull(pass.run())
        assertEquals(0, begun)
        assertEquals(0, left)
    }

    @Test
    fun `should run no pass without shielded support`() = runTest {
        assertNull(ShieldedSettlingPass.where(hasShielded = false, { error("no such call") }, { error("no such call") }))
        assertNull(ShieldedSettlingPass.where(hasShielded = true, { false }, { begun++ })?.run())
        assertEquals(1, begun)
    }

    @Test
    fun `should say that the pass did not end`() = runTest {
        left = ShieldedSettlingPass.POLLS * 2
        assertEquals(ShieldedSettlingPass.STILL_RUNNING_MESSAGE, pass.run())
        assertEquals(0, begun)

        left = 0
        before = { throw DashSdkError.PlatformWallet.WalletOperation("no node answered") }
        val failed = pass.run()
        assertTrue(failed, failed!!.startsWith("The shielded sync failed: ") && "no node answered" in failed)
    }
}
