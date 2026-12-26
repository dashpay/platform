package org.dashfoundation.example.ui.dashpay

import java.util.Date
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeContactSyncResult
import org.dashfoundation.dashsdk.wallet.DashPaySyncSummary
import org.dashfoundation.example.ui.dashpay.ContactRequestReads.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestReads.Result
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** How far the contact requests of an identity were read, which says what an empty list means (TEST_PLAN DP-43). */
@OptIn(ExperimentalCoroutinesApi::class)
class ContactRequestReadsTest {

    private val alice = Key("aa", storedAt = 1)
    private val bob = Key("bb", storedAt = 1)
    private val reads = ContactRequestReads(TestScope(UnconfinedTestDispatcher()))

    private fun stateOf(key: Key) = reads.state.value.of(key)

    private val left = ContactRequestReadState.Incomplete("why")

    /** Swift's words. */
    @Test
    fun `should say of a list how far it was read, and offer the read where it helps`() {
        for ((state, empty, filled) in listOf(
            Triple(
                ContactRequestReadState.NotRead,
                "Not read yet. Private contact requests are read when this list is refreshed, and that has not " +
                    "happened since the app was started." to "Read now",
                null to null,
            ),
            Triple(
                ContactRequestReadState.Reading,
                "Reading contact requests. The first time can take a minute." to null,
                "Reading contact requests. The first time can take a minute." to null,
            ),
            Triple(left, "why" to "Read again", "why" to "Read again"),
            Triple(ContactRequestReadState.Complete, null to null, null to null),
        )) {
            assertEquals("$state", empty, state.text(isListEmpty = true) to state.control(isListEmpty = true))
            assertEquals("$state", filled, state.text(isListEmpty = false) to state.control(isListEmpty = false))
        }
    }

    @Test
    fun `should say that it reads until every read is over, then what the last one left`() = runTest {
        val first = CompletableDeferred<Result>()
        val second = CompletableDeferred<Result>()
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))

        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { reads.read(setOf(alice)) { first.await() } }
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { reads.read(setOf(alice)) { second.await() } }
        assertEquals(ContactRequestReadState.Reading, stateOf(alice))
        assertEquals("another identity", ContactRequestReadState.NotRead, stateOf(bob))

        first.complete(Result(setOf(alice), missing = left))
        assertEquals("the other one still runs", ContactRequestReadState.Reading, stateOf(alice))
        second.complete(Result(setOf(alice), missing = null))
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))

        reads.read(setOf(alice)) { Result(setOf(alice), missing = left) }
        assertEquals(left, stateOf(alice))
    }

    /** Two refreshes can overlap, and the older one can take longer. */
    @Test
    fun `should not let an older read replace what a newer one came to`() = runTest {
        val older = CompletableDeferred<Result>()
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { reads.read(setOf(alice)) { older.await() } }
        reads.read(setOf(alice)) { Result(setOf(alice), missing = null) }
        older.complete(Result(setOf(alice), missing = left))
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))

        reads.read(setOf(alice)) { Result(setOf(alice), missing = left) }
        assertEquals("a newer one does", left, stateOf(alice))
    }

    /** After a switch of the network and back the wallet is another one, and has read nothing yet. */
    @Test
    fun `should forget what was read for a wallet manager that was replaced`() = runTest {
        val running = CompletableDeferred<Result>()
        reads.read(setOf(alice)) { Result(setOf(alice), missing = null) }
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { reads.read(setOf(bob)) { running.await() } }
        reads.forgetAll()
        running.complete(Result(setOf(bob), missing = null))
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))
        assertEquals("it read with the one before", ContactRequestReadState.NotRead, stateOf(bob))

        reads.read(setOf(alice)) { Result(setOf(alice), missing = null) }
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))
    }

    /** Rust answers a read that ran before it had the identity as one that left nothing. */
    @Test
    fun `should not take a read for one of an identity that was not loaded`() = runTest {
        reads.read(setOf(alice, bob)) { Result(setOf(bob), missing = null) }
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))
        assertEquals(ContactRequestReadState.Complete, stateOf(bob))
    }

    @Test
    fun `should not read for ever when a read is stopped`() = runTest {
        suspend fun stopped() =
            runCatching { reads.read(setOf(alice)) { throw CancellationException("the wallet is being closed") } }
        stopped()
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))
        reads.read(setOf(alice)) { Result(setOf(alice), missing = null) }
        stopped()
        assertEquals("as the read before left it", ContactRequestReadState.Complete, stateOf(alice))
    }

    /** Deleted and restored, it has a new row, and nothing was read for that one. */
    @Test
    fun `should tell an identity that was restored from the one before`() {
        fun row(storedAt: Long, balance: Long = 0) = IdentityEntity(
            identityId = ByteArray(32) { 7 }, networkRaw = 1, balance = balance, createdAt = Date(storedAt),
        )
        assertEquals("the same row, changed since", Key.of(row(1)), Key.of(row(1, balance = 5)))
        assertNotEquals(Key.of(row(1)), Key.of(row(2)))
    }

    private fun result(notYet: Long = 0, waiting: Long = 0) = KeyExchangeContactSyncResult(
        newRequestCount = 0,
        entriesRead = 1,
        requestsOpened = 0,
        requestsRejected = 0,
        entriesNotYet = notYet,
        entriesNotServed = 0,
        bucketsReadCount = 31,
        identitiesWaitingCount = waiting,
        unpersistedIdentityCount = 0,
        identitiesReplacedCount = 0,
        wrappingKeyUnavailable = false,
    )

    /** Entries that arrived while it read may be other people's: only what a second read leaves too is said. */
    @Test
    fun `should read once more where only newer entries were left`() = runTest {
        suspend fun readsOf(vararg results: KeyExchangeContactSyncResult): Pair<Int, String?> {
            var calls = 0
            val result = readingNewerEntries { results[calls++] }
            return calls to KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked = false,
                unpersistedIdentityCount = 0,
                isComplete = result.isComplete,
            )
        }
        assertEquals(1 to null, readsOf(result()))
        assertEquals(2 to null, readsOf(result(notYet = 3), result()))
        val notice = "Not every contact request could be read yet, so some may be missing. Try again in a moment."
        assertEquals(2 to notice, readsOf(result(notYet = 3), result(notYet = 1)))
        assertEquals("the user reads again", 1 to notice, readsOf(result(notYet = 3, waiting = 1)))
    }

    // region The refresh of Requests and Contacts

    private fun row(id: Int) = IdentityEntity(ByteArray(32) { id.toByte() }, networkRaw = 1, createdAt = Date(1))

    private val shown = row(1)
    private val other = row(2)

    /** A wallet with [shown] and [other], whose reads end as set. */
    private class FakeWallet(
        var loaded: Set<String>,
        var publicRequests: UnreadContactRequests? = null,
        var olderPrivate: UnreadContactRequests? = null,
        var throughKeyExchanges: UnreadContactRequests? = null,
    ) : ContactRequestWallet {
        val calls = mutableListOf<String>()

        override suspend fun loadedIdentities() = loaded.also { calls += "loaded" }
        override suspend fun readPublic() = publicRequests.also { calls += "public" }
        override suspend fun readOlderPrivate() = olderPrivate.also { calls += "older" }
        override suspend fun readThroughKeyExchanges() = throughKeyExchanges.also { calls += "exchanges" }
    }

    private val wallet = FakeWallet(loaded = setOf(shown, other).mapTo(mutableSetOf()) { Key.of(it).identityIdHex })

    private suspend fun refresh(
        wallet: ContactRequestWallet? = this.wallet,
        syncDashPay: suspend () -> Boolean = { true },
    ): ContactRequestReadState {
        reads.refresh(shown, ofWallet = { listOf(shown, other) }, syncDashPay = syncDashPay, wallet = { wallet })
        return stateOf(Key.of(shown))
    }

    private fun failed(text: String) = UnreadContactRequests("could not be read: $text", failure = text)

    @Test
    fun `should read for every identity of the wallet, in order, and once`() = runTest {
        var isReading = false
        val state = refresh(syncDashPay = {
            isReading = listOf(shown, other).all { stateOf(Key.of(it)) == ContactRequestReadState.Reading }
            wallet.calls += "DashPay"
            true
        })
        assertTrue("both say so meanwhile", isReading)
        assertEquals(ContactRequestReadState.Complete, state)
        assertEquals(ContactRequestReadState.Complete, stateOf(Key.of(other)))
        assertEquals(listOf("DashPay", "loaded", "older", "exchanges"), wallet.calls)
    }

    /** A list must not be called empty after it, and it says so until a later read succeeds. */
    @Test
    fun `should say after any read that failed that the list may be incomplete`() = runTest {
        val said = "Contact requests could not be read, so this list may be incomplete. no node answered"
        for (fail in listOf<FakeWallet.(UnreadContactRequests?) -> Unit>(
            { publicRequests = it },
            { olderPrivate = it },
            { throughKeyExchanges = it },
        )) {
            wallet.fail(failed("no node answered"))
            assertEquals(ContactRequestReadState.Incomplete(said, hasFailed = true), refresh(syncDashPay = { false }))
            assertEquals("Read again", stateOf(Key.of(shown)).control(isListEmpty = false))

            wallet.fail(null)
            assertEquals(ContactRequestReadState.Complete, refresh(syncDashPay = { false }))
        }
    }

    /**
     * The DashPay sync does not say why it failed, nor, when it only waited for
     * one that ran already, how that ended. The wallet is asked then, unless
     * another read said already that requests are missing.
     */
    @Test
    fun `should ask for the public requests where the sync does not say that it read them`() = runTest {
        refresh(syncDashPay = { false })
        assertEquals(listOf("loaded", "older", "exchanges", "public"), wallet.calls)

        wallet.calls.clear()
        wallet.olderPrivate = failed("no node answered")
        refresh(syncDashPay = { false })
        assertFalse("the user waits for one failure, not two", "public" in wallet.calls)
    }

    @Test
    fun `should know a DashPay sync that read for every wallet`() {
        assertTrue(DashPaySyncSummary(success = 2, errors = 0, syncUnixSeconds = 5).readEveryWallet())
        assertFalse(DashPaySyncSummary(success = 1, errors = 1, syncUnixSeconds = 5).readEveryWallet())
        assertFalse("another one ran", DashPaySyncSummary(success = 0, errors = 0, syncUnixSeconds = 0).readEveryWallet())
    }

    /** What the user can act on keeps its own words, beside a failure too. */
    @Test
    fun `should keep the better words the app has for a reason`() = runTest {
        val locked = UnreadContactRequests(KeyExchangeContactRefreshNotice.SECURE_STORE_LOCKED_MESSAGE)
        wallet.throughKeyExchanges = locked
        assertEquals(ContactRequestReadState.Incomplete(locked.notice), refresh())

        wallet.olderPrivate = failed("no node answered")
        assertEquals(
            ContactRequestReadState.Incomplete(
                "Contact requests could not be read, so this list may be incomplete. no node answered\n${locked.notice}",
                hasFailed = true,
            ),
            refresh(),
        )

        val notComplete = UnreadContactRequests(KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE)
        wallet.throughKeyExchanges = notComplete
        assertEquals(
            "the failure says it",
            "Contact requests could not be read, so this list may be incomplete. no node answered",
            refresh().text(isListEmpty = true),
        )
        wallet.olderPrivate = notComplete
        assertEquals("once", ContactRequestReadState.Incomplete(notComplete.notice), refresh())
    }

    @Test
    fun `should not call a list empty where nothing could be read for it`() = runTest {
        assertEquals(
            ContactRequestReadState.Incomplete(
                "No wallet is loaded for this identity, so its private contact requests cannot be read.",
            ),
            refresh(wallet = null),
        )
        wallet.loaded = setOf(Key.of(other).identityIdHex)
        assertEquals("not loaded yet", ContactRequestReadState.NotRead, refresh())
        assertEquals(ContactRequestReadState.Complete, stateOf(Key.of(other)))
    }

    /** The user goes back while it reads: the list says so when they return, and then what it came to. */
    @Test
    fun `should read on when the list is left`() = runTest {
        val sync = CompletableDeferred<Boolean>()
        val screen = backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { refresh(syncDashPay = { sync.await() }) }
        screen.cancel()
        assertEquals(ContactRequestReadState.Reading, stateOf(Key.of(shown)))
        sync.complete(true)
        assertEquals(ContactRequestReadState.Complete, stateOf(Key.of(shown)))
    }

    // endregion
}
