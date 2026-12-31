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
import org.dashfoundation.example.ui.dashpay.ContactRequestReads.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestReads.Result
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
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

        first.complete(Result(setOf(alice), missing = mapOf(alice to left)))
        assertEquals("the other one still runs", ContactRequestReadState.Reading, stateOf(alice))
        second.complete(Result(setOf(alice)))
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))

        reads.read(setOf(alice)) { Result(setOf(alice), missing = mapOf(alice to left)) }
        assertEquals(left, stateOf(alice))
    }

    /** Two refreshes can overlap, and the older one can take longer. */
    @Test
    fun `should not let an older read replace what a newer one came to`() = runTest {
        val older = CompletableDeferred<Result>()
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { reads.read(setOf(alice)) { older.await() } }
        reads.read(setOf(alice)) { Result(setOf(alice)) }
        older.complete(Result(setOf(alice), missing = mapOf(alice to left)))
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))

        reads.read(setOf(alice)) { Result(setOf(alice), missing = mapOf(alice to left)) }
        assertEquals("a newer one does", left, stateOf(alice))
    }

    /** After a switch of the network and back the wallet is another one, and has read nothing yet. */
    @Test
    fun `should forget what was read for a wallet manager that was replaced`() = runTest {
        val running = CompletableDeferred<Result>()
        reads.read(setOf(alice)) { Result(setOf(alice)) }
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { reads.read(setOf(bob)) { running.await() } }
        reads.forgetAll()
        running.complete(Result(setOf(bob)))
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))
        assertEquals("it read with the one before", ContactRequestReadState.NotRead, stateOf(bob))

        reads.read(setOf(alice)) { Result(setOf(alice)) }
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))
    }

    /** Rust answers a read that ran before it had the identity as one that left nothing. */
    @Test
    fun `should not take a read for one of an identity that was not loaded`() = runTest {
        reads.read(setOf(alice, bob)) { Result(setOf(bob)) }
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))
        assertEquals(ContactRequestReadState.Complete, stateOf(bob))
    }

    @Test
    fun `should not read for ever when a read is stopped`() = runTest {
        suspend fun stopped() =
            runCatching { reads.read(setOf(alice)) { throw CancellationException("the wallet is being closed") } }
        stopped()
        assertEquals(ContactRequestReadState.NotRead, stateOf(alice))
        reads.read(setOf(alice)) { Result(setOf(alice)) }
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

    // region The refresh of Requests and Contacts

    private fun row(id: Int) = IdentityEntity(ByteArray(32) { id.toByte() }, networkRaw = 1, createdAt = Date(1))

    private val shown = row(1)
    private val other = row(2)

    /** A wallet with [shown] and [other], whose reads end as set. */
    private class FakeWallet(
        var loaded: Set<String>,
        var publicRequests: List<UnreadContactRequests> = emptyList(),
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

    private suspend fun result(
        wallet: ContactRequestWallet? = this.wallet,
        syncDashPay: suspend () -> Unit = {},
        settle: (suspend () -> String?)? = null,
    ): Result = reads.refresh(shown, ofWallet = { listOf(shown, other) }, syncDashPay, settle, wallet = { wallet })

    private suspend fun refresh(
        wallet: ContactRequestWallet? = this.wallet,
        syncDashPay: suspend () -> Unit = {},
    ): ContactRequestReadState {
        result(wallet, syncDashPay)
        return stateOf(Key.of(shown))
    }

    private fun failed(text: String) = UnreadContactRequests("could not be read: $text", failure = text)

    @Test
    fun `should read for every identity of the wallet, in order, and once`() = runTest {
        var isReading = false
        val state = refresh(syncDashPay = {
            isReading = listOf(shown, other).all { stateOf(Key.of(it)) == ContactRequestReadState.Reading }
            wallet.calls += "DashPay"
        })
        assertTrue("both say so meanwhile", isReading)
        assertEquals(ContactRequestReadState.Complete, state)
        assertEquals(ContactRequestReadState.Complete, stateOf(Key.of(other)))
        assertEquals(listOf("DashPay", "loaded", "older", "exchanges", "public"), wallet.calls)
    }

    /**
     * The shielded sync drops the record of a payment as it begins, so it comes after the read
     * that finds the request, and before the one that has to reach its block.
     */
    @Test
    fun `should run every sync that can settle a request in order`() = runTest {
        val result = result(syncDashPay = { wallet.calls += "DashPay" }, settle = { wallet.calls += "shielded"; null })
        assertEquals(listOf("DashPay", "loaded", "older", "shielded", "exchanges", "public"), wallet.calls)
        assertNull(result.settleFailure(Key.of(shown), isPublic = false))
        assertNull(result.settleFailure(Key.of(shown), isPublic = true))
    }

    /**
     * **Check again** beside a public request says why that could not be checked. Beside a private
     * one a public read that failed says nothing.
     */
    @Test
    fun `should say why what the contact waits for was not settled`() = runTest {
        val key = Key.of(shown)
        for (identities in listOf(null, setOf(key.identityIdHex))) {
            wallet.publicRequests = listOf(failed("no node answered").copy(identities = identities))
            val result = result(settle = { null })
            assertEquals(
                "Contact requests could not be read. no node answered",
                result.settleFailure(key, isPublic = true),
            )
            assertNull(result.settleFailure(key, isPublic = false))
            assertTrue(result.isReadPrivately(key))
        }
        wallet.publicRequests = emptyList()
        for (isPublic in listOf(true, false)) {
            assertEquals("still running", result(settle = { "still running" }).settleFailure(key, isPublic))
        }
        wallet.olderPrivate = failed("no node answered")
        val unread = result(settle = { "still running" })
        assertFalse(unread.isReadPrivately(key))
        assertEquals(
            "why it was not read comes first",
            "Contact requests could not be read. no node answered",
            unread.settleFailure(key, isPublic = false),
        )
        assertNotNull("no wallet", result(wallet = null).settleFailure(key, isPublic = false))
    }

    /** There is no shielded sync, so none is missed, and the public read is the one that counts. */
    @Test
    fun `should settle a public request without shielded support`() = runTest {
        val key = Key.of(shown)
        val none = ShieldedSettlingPass.where(hasShielded = false, { error("no such call") }, { error("no such call") })
        suspend fun failure(): String? = result(syncDashPay = { wallet.calls += "DashPay" }, settle = none?.let { it::run })
            .settleFailure(key, waitsForPublicRead(hasShielded = false) { error("not needed") })

        assertNull("no sync failed", failure())
        assertEquals(listOf("DashPay", "loaded", "older", "exchanges", "public"), wallet.calls)
        wallet.publicRequests = listOf(failed("no node answered"))
        assertEquals("Contact requests could not be read. no node answered", failure())

        for (unsettled in UnsettledContactRequest.entries) {
            assertEquals(unsettled == UnsettledContactRequest.PUBLIC, waitsForPublicRead(hasShielded = true) { unsettled })
        }
    }

    /** A list must not be called empty after it, and it says so until a later read succeeds. */
    @Test
    fun `should say after any read that failed that the list may be incomplete`() = runTest {
        val said = "Contact requests could not be read, so this list may be incomplete. no node answered"
        for (fail in listOf<FakeWallet.(UnreadContactRequests?) -> Unit>(
            { publicRequests = listOfNotNull(it) },
            { olderPrivate = it },
            { throughKeyExchanges = it },
        )) {
            wallet.fail(failed("no node answered"))
            assertEquals(ContactRequestReadState.Incomplete(said, hasFailed = true), refresh())
            assertEquals("Read again", stateOf(Key.of(shown)).control(isListEmpty = false))

            wallet.fail(null)
            assertEquals(ContactRequestReadState.Complete, refresh())
        }
    }

    /** Only that identity's list says so. The DashPay sync counts the wallet as fine then. */
    @Test
    fun `should say of one identity alone that its public requests were not read`() = runTest {
        val missed = Key.of(other)
        wallet.publicRequests = listOf(failed("no answer for it").copy(identities = setOf(missed.identityIdHex)))
        assertEquals(ContactRequestReadState.Complete, refresh())
        val state = stateOf(missed) as ContactRequestReadState.Incomplete
        assertTrue(state.hasFailed)
        assertTrue(state.reason, state.reason.endsWith("no answer for it"))

        wallet.publicRequests = listOf(failed("for none"))
        refresh()
        for (row in listOf(shown, other)) assertTrue(stateOf(Key.of(row)) is ContactRequestReadState.Incomplete)
    }

    /** Also where a private read failed: which identities the public one missed is not known otherwise. */
    @Test
    fun `should read the public requests in every refresh`() = runTest {
        wallet.olderPrivate = failed("no node answered")
        refresh()
        assertEquals(listOf("loaded", "older", "exchanges", "public"), wallet.calls)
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

        val blocked = UnreadContactRequests(KeyExchangeContactRefreshNotice.BLOCKED_MESSAGE)
        wallet.throughKeyExchanges = blocked
        assertEquals(
            "the failure does not say that reading again right now does not help",
            "Contact requests could not be read, so this list may be incomplete. no node answered\n${blocked.notice}",
            refresh().text(isListEmpty = true),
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
        val sync = CompletableDeferred<Unit>()
        val screen = backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { refresh(syncDashPay = { sync.await() }) }
        screen.cancel()
        assertEquals(ContactRequestReadState.Reading, stateOf(Key.of(shown)))
        sync.complete(Unit)
        assertEquals(ContactRequestReadState.Complete, stateOf(Key.of(shown)))
    }

    // endregion
}
