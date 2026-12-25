package org.dashfoundation.example.ui.diagnostics

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.consumeAsFlow
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent
import org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter
import org.dashfoundation.example.ui.diagnostics.LiveEventsViewModel.Status
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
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
}
