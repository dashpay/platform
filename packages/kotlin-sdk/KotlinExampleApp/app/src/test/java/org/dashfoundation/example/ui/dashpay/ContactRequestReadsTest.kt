package org.dashfoundation.example.ui.dashpay

import java.util.Date
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeContactSyncResult
import org.dashfoundation.example.ui.dashpay.ContactRequestReads.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestReads.Result
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** How far the contact requests of an identity were read, which says what an empty list means (TEST_PLAN DP-43). */
@OptIn(ExperimentalCoroutinesApi::class)
class ContactRequestReadsTest {

    private val alice = Key("aa", storedAt = 1)
    private val bob = Key("bb", storedAt = 1)
    private val reads = ContactRequestReads()

    private fun stateOf(key: Key) = reads.state.value.of(key)

    /** Swift's words. */
    @Test
    fun `should say of a list how far it was read, and offer the read where it helps`() {
        val left = ContactRequestReadState.Incomplete("why")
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

        first.complete(Result(setOf(alice), missing = "why"))
        assertEquals("the other one still runs", ContactRequestReadState.Reading, stateOf(alice))
        second.complete(Result(setOf(alice), missing = null))
        assertEquals(ContactRequestReadState.Complete, stateOf(alice))

        reads.read(setOf(alice)) { Result(setOf(alice), missing = "why") }
        assertEquals(ContactRequestReadState.Incomplete("why"), stateOf(alice))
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

    @Test
    fun `should have no words for a list that was read to the end`() {
        assertNull(ContactRequestReadState.Complete.text(isListEmpty = true))
    }
}
