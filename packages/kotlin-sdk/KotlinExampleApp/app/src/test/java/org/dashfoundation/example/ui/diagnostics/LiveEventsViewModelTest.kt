package org.dashfoundation.example.ui.diagnostics

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.consumeAsFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.last
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent
import org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter
import org.dashfoundation.example.ui.diagnostics.LiveEventsViewModel.Status
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * The Live events screen's state (port of `LiveEventsView.swift`): it lists the events as they
 * arrive, shows the resume height Rust reports and saves it per filter and network, resumes
 * from the saved height, stops on request and shows the SDK's error.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class LiveEventsViewModelTest {

    private val dispatcher = StandardTestDispatcher()
    private val contract = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
    private val documents = LiveFilterChoice.Documents(contract, "note")

    @Before
    fun setMain() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun resetMain() {
        Dispatchers.resetMain()
    }

    private class FakeSubscription : LiveSubscription {
        val channel = Channel<SubscriptionEvent>(Channel.UNLIMITED)
        override val events: Flow<SubscriptionEvent> = channel.consumeAsFlow()
        override val resumeHeight = MutableStateFlow<ULong?>(null)
        var cancelled = false

        override fun cancel() {
            cancelled = true
            channel.close()
        }
    }

    private class FakeSubscriber : LiveEventsSubscriber {
        val subscriptions = mutableListOf<FakeSubscription>()
        val requests = mutableListOf<Pair<List<SubscriptionFilter>, ULong?>>()

        override fun subscribe(filters: List<SubscriptionFilter>, fromBlockHeight: ULong?): LiveSubscription {
            requests += filters to fromBlockHeight
            return FakeSubscription().also { subscriptions += it }
        }
    }

    private class MapStore : ResumeHeightStore {
        val heights = mutableMapOf<String, ULong>()
        override suspend fun load(key: String): ULong? = heights[key]
        override suspend fun save(key: String, height: ULong) {
            heights[key] = height
        }
    }

    @Test
    fun shouldListEventsNewestFirstAndShowTheResumeHeight() = runTest(dispatcher) {
        val store = MapStore()
        val subscriber = FakeSubscriber()
        val state = LiveEventsViewModel(store)

        state.start(subscriber, documents, "testnet", fromSaved = false)
        val subscription = subscriber.subscriptions.single()
        subscription.resumeHeight.value = 10uL
        subscription.channel.send(
            SubscriptionEvent.StateTransition(9u, 1u, 16u, ByteArray(32) { 0xab.toByte() }, byteArrayOf(1), listOf(0u), emptyList()),
        )
        subscription.channel.send(SubscriptionEvent.Checkpoint(9u))
        advanceUntilIdle()

        assertEquals(Status.Running, state.status)
        assertEquals(listOf("Checkpoint", "State transition"), state.rows.map { it.kind })
        assertEquals("ab".repeat(32), state.rows[1].hashHex)
        assertEquals(listOf(0u), state.rows[1].matchedFilters)
        assertEquals(10uL, state.resumeHeight)
        assertEquals(listOf(SubscriptionFilter.Documents(contract, "note")), subscriber.requests.single().first)
        assertNull(subscriber.requests.single().second)
    }

    @Test
    fun shouldSaveTheResumeHeightPerFilterAndResumeFromIt() = runTest(dispatcher) {
        val store = MapStore()
        val subscriber = FakeSubscriber()
        val state = LiveEventsViewModel(store)
        state.showSaved(documents, "testnet")
        state.start(subscriber, documents, "testnet", fromSaved = false)
        val first = subscriber.subscriptions.single()
        first.resumeHeight.value = 9_007_199_254_740_993uL
        advanceUntilIdle()

        state.stop()
        advanceUntilIdle()

        assertEquals(Status.Stopped, state.status)
        assertEquals(true, first.cancelled)
        assertEquals(9_007_199_254_740_993uL, store.heights[documents.storeKey("testnet")])
        assertEquals(9_007_199_254_740_993uL, state.savedHeight)

        state.start(subscriber, documents, "testnet", fromSaved = true)
        assertEquals(9_007_199_254_740_993uL, subscriber.requests.last().second)
    }

    /** A new view model over the same store, as after process death, offers the saved height. */
    @Test
    fun shouldResumeFromTheHeightSavedBeforeARestart() = runTest(dispatcher) {
        val store = MapStore()
        val before = LiveEventsViewModel(store)
        val subscriber = FakeSubscriber()
        before.start(subscriber, documents, "testnet", fromSaved = false)
        subscriber.subscriptions.single().resumeHeight.value = 1_234uL
        advanceUntilIdle()

        val after = LiveEventsViewModel(store)
        after.showSaved(documents, "testnet")
        advanceUntilIdle()
        assertEquals(1_234uL, after.savedHeight)

        val resumed = FakeSubscriber()
        after.start(resumed, documents, "testnet", fromSaved = true)
        assertEquals(1_234uL, resumed.requests.single().second)
    }

    @Test
    fun shouldKeepEachFilterAndNetworkApart() = runTest(dispatcher) {
        val store = MapStore()
        store.heights[documents.storeKey("testnet")] = 50uL
        val addresses = LiveFilterChoice.WalletAddresses("aa".repeat(32), listOf("tdash1a"))
        val state = LiveEventsViewModel(store)

        state.showSaved(documents, "testnet")
        advanceUntilIdle()
        assertEquals(50uL, state.savedHeight)

        state.showSaved(documents, "devnet")
        advanceUntilIdle()
        assertNull(state.savedHeight)

        state.showSaved(addresses, "testnet")
        advanceUntilIdle()
        assertNull(state.savedHeight)
        assertEquals(listOf(SubscriptionFilter.Addresses(listOf("tdash1a"))), addresses.filters())
    }

    @Test
    fun shouldShowTheSdkErrorAndKeepTheLastResumeHeight() = runTest(dispatcher) {
        val store = MapStore()
        val subscriber = FakeSubscriber()
        val state = LiveEventsViewModel(store)
        state.start(subscriber, documents, "testnet", fromSaved = false)
        val subscription = subscriber.subscriptions.single()
        subscription.resumeHeight.value = 77uL
        subscription.channel.close(DashSdkError.ProtocolError("protocol version 16 is not active"))
        advanceUntilIdle()

        assertEquals(Status.Failed("protocol version 16 is not active"), state.status)
        assertEquals(77uL, state.resumeHeight)
        assertEquals(77uL, store.heights[documents.storeKey("testnet")])
    }

    @Test
    fun shouldNotStartASecondSubscriptionWhileOneRuns() = runTest(dispatcher) {
        val subscriber = FakeSubscriber()
        val state = LiveEventsViewModel(MapStore())
        state.start(subscriber, documents, "testnet", fromSaved = false)
        state.start(subscriber, documents, "testnet", fromSaved = false)

        assertEquals(1, subscriber.subscriptions.size)
    }

    /** From protocol version 16 only a post-quantum address can be credited. */
    @Test
    fun shouldWatchThePostQuantumAddressesFirstAndSayWhatIsLeftOut() {
        val all = WatchedAddresses.of(postQuantum = listOf("q2", "q1"), classical = listOf("p1"))
        assertEquals("in the order given", listOf("q2", "q1", "p1"), all.all)
        assertEquals("3 (2 post-quantum, 1 P2PKH)", all.summary)
        assertEquals(0, all.leftOut)

        val cut = WatchedAddresses.of(listOf("q1", "q2"), listOf("p1", "p2"), limit = 3)
        assertEquals(listOf("q1", "q2", "p1"), cut.all)
        assertEquals(1, cut.leftOut)
        assertEquals(3, WatchedAddresses.of(listOf("q1", "q2", "q3", "q4"), listOf("p1"), limit = 2).leftOut)
    }

    /** A node takes 256 addresses in a filter and 16 filters, and refuses more. */
    @Test
    fun shouldSplitALongListIntoFiltersANodeTakes() {
        fun watched(count: Int) = WatchedAddresses.of(List(count) { "q%05d".format(it) }, emptyList()).all
        fun sizes(count: Int) = LiveFilterChoice.WalletAddresses("aa", watched(count)).filters()
            .map { it.addresses.size }

        assertEquals(listOf(256), sizes(256))
        assertEquals(listOf(256, 1), sizes(257))
        assertEquals(List(16) { 256 }, sizes(5_000))
        val split = LiveFilterChoice.WalletAddresses("aa", watched(600)).filters().flatMap { it.addresses }
        assertEquals("every address, once", watched(600), split)
    }

    /** A height saved for one list says nothing about an address that was not on it. */
    @Test
    fun shouldNotResumeAChangedAddressListFromTheOldHeight() = runTest(dispatcher) {
        val wallet = "aa".repeat(32)
        val before = LiveFilterChoice.WalletAddresses(wallet, listOf("p1", "p2"))
        val grown = LiveFilterChoice.WalletAddresses(wallet, listOf("p1", "p2", "q1"))
        val store = MapStore()
        store.heights[before.storeKey("devnet")] = 50uL
        // What versions before this list was part of the key saved.
        store.heights["devnet.addresses.$wallet"] = 40uL
        val state = LiveEventsViewModel(store)

        state.showSaved(before, "devnet")
        advanceUntilIdle()
        assertEquals(50uL, state.savedHeight)
        state.showSaved(grown, "devnet")
        advanceUntilIdle()
        assertNull(state.savedHeight)

        assertEquals(
            "the order does not matter",
            before.storeKey("devnet"),
            LiveFilterChoice.WalletAddresses(wallet, listOf("p2", "p1")).storeKey("devnet"),
        )
        assertNotEquals(before.storeKey("devnet"), LiveFilterChoice.WalletAddresses("bb", listOf("p1", "p2")).storeKey("devnet"))
    }

    @Test
    fun shouldKeepWhatTheSubscriptionWasStartedWith() = runTest(dispatcher) {
        val started = LiveFilterChoice.WalletAddresses("aa", listOf("p1"))
        val state = LiveEventsViewModel(MapStore())
        assertNull(state.watching)
        state.start(FakeSubscriber(), started, "devnet", fromSaved = false)
        assertEquals(started, state.watching)
        state.stop()
        advanceUntilIdle()
    }

    @Test
    fun shouldSayWhatIsNotWatched() {
        val both = WatchedAddresses.of(listOf("q1"), listOf("p1"))
        assertEquals(emptyList<String>(), walletAddressNotes(both, null, earlierListSize = null))
        assertEquals(emptyList<String>(), walletAddressNotes(null, null, earlierListSize = null))

        fun only(watched: WatchedAddresses, error: String? = null, earlier: Int? = null) =
            walletAddressNotes(watched, error, earlier).single()
        val classical = WatchedAddresses.of(emptyList(), listOf("p1"))
        assertTrue(only(classical).contains("no post-quantum address"))
        assertTrue(only(classical, error = "wallet closed").contains("wallet closed"))
        assertTrue(only(WatchedAddresses.of(listOf("q1"), listOf("p1", "p2"), limit = 1)).startsWith("2 more"))
        assertTrue(only(both, earlier = 20).endsWith("the earlier list of 20."))
    }

    private fun row(hash: Int, keyType: Int = 5, index: Long = 0, isUsed: Boolean = false, balance: Long? = null) =
        PlatformP2pqkhAddressEntity(
            walletId = ByteArray(32), accountIndex = 0, keyClass = 0, keyType = keyType, addressIndex = index,
            addressHash = ByteArray(32) { hash.toByte() }, balance = balance, isUsed = isUsed,
            createdAtMillis = 0, lastUpdatedMillis = 0,
        )

    /** As Rust does, whatever the wallet lists. */
    private val write: suspend (List<ByteArray>) -> List<String> = { hashes -> hashes.map { "q${it[0]}" } }

    private suspend fun watched(vararg rows: PlatformP2pqkhAddressEntity): List<String>? =
        postQuantumAddressesToWatch(flowOf(rows.toList()), write).last()?.getOrThrow()

    /**
     * Of a key type a search found unused the wallet stores one address, which it does not list.
     * The screen used to wait for the wallet to list it, so it could never start.
     */
    @Test
    fun shouldWatchAWalletThatStoresAddressesItDoesNotList() = runTest(dispatcher) {
        val onlyWatched = arrayOf(row(8, keyType = 6), row(9, keyType = 7))
        val listed = arrayOf(row(1, index = 0, isUsed = true), row(2, index = 1))

        assertEquals("unused ones first", listOf("q2", "q8", "q9", "q1"), watched(*listed, *onlyWatched))
        assertEquals("no waiting", 0, testScheduler.currentTime)
    }

    /** It is stored before the wallet's own list has it. */
    @Test
    fun shouldWatchAnAddressDerivedAMomentAgo() = runTest(dispatcher) {
        for (onlyWatched in listOf(emptyList(), listOf(row(8, keyType = 6)))) {
            val stored = MutableStateFlow(onlyWatched + row(1))
            val shown = mutableListOf<List<String>?>()
            val reading = launch { postQuantumAddressesToWatch(stored, write).collect { shown += it?.getOrThrow() } }
            advanceUntilIdle()
            val before = onlyWatched.map { "q8" } + "q1"
            assertEquals(listOf(null, before), shown)

            stored.value = onlyWatched + row(1) + row(2, index = 1)
            advanceUntilIdle()
            assertEquals("the list without it is not offered meanwhile", listOf(null, before, null, before + "q2"), shown)

            stored.value = onlyWatched + row(1, isUsed = true, balance = 5) + row(2, index = 1)
            advanceUntilIdle()
            assertEquals("a balance write changes nothing", 4, shown.size)
            reading.cancel()
        }
    }

    @Test
    fun shouldSayWhyTheAddressesCouldNotBeRead() = runTest(dispatcher) {
        val read = postQuantumAddressesToWatch(flowOf(listOf(row(1)))) { error("closed") }.toList()
        assertNull(read.first())
        assertEquals("closed", read.last()?.exceptionOrNull()?.message)
    }

    /** Also once an earlier list was read: that one is not offered any more. */
    @Test
    fun shouldSayWhyTheStoredAddressesCouldNotBeRead() = runTest(dispatcher) {
        for (rowsBefore in listOf(emptyList(), listOf(listOf(row(1))))) {
            val stored = flow {
                rowsBefore.forEach { emit(it) }
                error("database closed")
            }
            val last = postQuantumAddressesToWatch(stored, write).last()
            assertEquals("database closed", last?.exceptionOrNull()?.message)
        }
    }
}
