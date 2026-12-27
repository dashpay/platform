package org.dashfoundation.example.ui.masternodes

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * [TrackedMasternodesViewModel]: the tracked list, one search and what
 * happens to both when the wallet manager, which is the network, changes.
 * [FakeCalls] stands in for the SDK; no native library is loaded.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class TrackedMasternodesViewModelTest {

    private val dispatcher = StandardTestDispatcher()

    @Before
    fun setMain() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun resetMain() {
        Dispatchers.resetMain()
    }

    @Test
    fun shouldListTheTrackedMasternodesOfTheManager() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls(records = listOf(record(1, "first"), record(2)))

        model.bind(Any(), calls)
        advanceUntilIdle()

        assertEquals(listOf("first", null), model.records.map { it.label })
        assertTrue(model.hasManager)
        assertTrue(model.durable)
        assertNull(model.listError)
    }

    @Test
    fun shouldSayWhenTrackedMasternodesDoNotOutliveTheApp() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        model.bind(Any(), FakeCalls(durable = false))
        advanceUntilIdle()
        assertFalse(model.durable)
    }

    /** The screen appearing again reads the list again and keeps what was typed. */
    @Test
    fun shouldReadTheListAgainWhenTheScreenAppearsAgain() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val manager = Any()
        val calls = FakeCalls(records = listOf(record(1)))
        model.bind(manager, calls)
        advanceUntilIdle()
        model.labelText = "typed"
        calls.records += record(2)

        model.bind(manager, calls)
        advanceUntilIdle()

        assertEquals(2, model.records.size)
        assertEquals("typed", model.labelText)
    }

    @Test
    fun shouldKeepTheListShownWhenAReadFails() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls(records = listOf(record(1)))
        model.bind(Any(), calls)
        advanceUntilIdle()

        calls.listFailure = DashSdkError.InternalError("read failed")
        model.reload()
        advanceUntilIdle()

        assertEquals(1, model.records.size)
        assertEquals("read failed", model.listError)
    }

    /** The text may be a private key: a result clears it. */
    @Test
    fun shouldClearTheSearchTextOnceASearchReturnedAResult() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls()
        calls.locate = { _, _ -> found(match(1, roles = listOf(MasternodeKeyRole.VOTING))) }
        model.bind(Any(), calls)
        advanceUntilIdle()

        model.onSearchTextChange("cVotingKeyInWif")
        model.search()
        assertTrue(model.searching)
        advanceUntilIdle()

        assertEquals(listOf("cVotingKeyInWif" to false), calls.searches)
        assertEquals("", model.searchText)
        assertFalse(model.searching)
        assertEquals(listOf(MasternodeKeyRole.VOTING), model.result!!.matches.single().matchedKeys)
        assertNull(model.searchError)
    }

    /** A refused text stays, to be corrected. */
    @Test
    fun shouldKeepTheSearchTextAfterARefusedSearch() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls()
        calls.locate = { _, _ -> throw DashSdkError.InvalidParameter("not an IP address, proTxHash or private key") }
        model.bind(Any(), calls)
        advanceUntilIdle()

        model.onSearchTextChange("typo")
        model.search()
        advanceUntilIdle()

        assertEquals("typo", model.searchText)
        assertEquals("not an IP address, proTxHash or private key", model.searchError)
        assertNull(model.result)
        assertFalse(model.searching)
    }

    @Test
    fun shouldAskPlatformOnlyWhenTheToggleIsOn() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls()
        model.bind(Any(), calls)
        advanceUntilIdle()
        assertFalse("off by default", model.searchPlatform)

        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()
        model.searchPlatform = true
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()

        assertEquals(listOf("1.2.3.4" to false, "1.2.3.4" to true), calls.searches)
    }

    @Test
    fun shouldSearchNothingForAnEmptyText() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls()
        model.bind(Any(), calls)
        advanceUntilIdle()

        model.search()
        advanceUntilIdle()

        assertTrue(calls.searches.isEmpty())
        assertNull(model.result)
    }

    @Test
    fun shouldForgetTheSearchTextWhenTheScreenLeaves() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        model.bind(Any(), FakeCalls())
        advanceUntilIdle()
        model.onSearchTextChange("cOwnerKeyInWif")

        model.screenLeft()

        assertEquals("", model.searchText)
    }

    /** The screen coming back to the same manager keeps the list and reads it again. */
    @Test
    fun shouldPickUpWhereItLeftWhenTheScreenReturnsToTheSameManager() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val manager = Any()
        val calls = FakeCalls(records = listOf(record(1)))
        calls.locate = { _, _ -> found(match(2)) }
        model.bind(manager, calls)
        advanceUntilIdle()
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()

        model.screenLeft()
        // Nothing is asked of the manager while the screen is away.
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()
        assertEquals(1, calls.searches.size)

        model.bind(manager, FakeCalls(records = listOf(record(1), record(3))))
        advanceUntilIdle()

        assertEquals(2, model.records.size)
        assertEquals("the matches of the same network stay", 1, model.result!!.matches.size)
    }

    /** Another manager is another network: nothing of the previous one stays. */
    @Test
    fun shouldResetEverythingWhenTheManagerChanges() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val testnet = FakeCalls(records = listOf(record(1, "testnet node")))
        testnet.locate = { _, _ -> found(match(2)) }
        testnet.trackFailure = DashSdkError.InvalidParameter("already tracked")
        model.bind(Any(), testnet)
        advanceUntilIdle()
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()
        model.track(model.result!!.matches.single())
        advanceUntilIdle()
        model.onSearchTextChange("cKey")
        model.labelText = "label"
        assertEquals("already tracked", model.trackError)

        val mainnet = FakeCalls(durable = false, records = listOf(record(7, "mainnet node")))
        model.bind(Any(), mainnet)
        assertTrue("the old list is gone before the new one is read", model.records.isEmpty())
        advanceUntilIdle()

        assertEquals(listOf("mainnet node"), model.records.map { it.label })
        assertEquals("", model.searchText)
        assertEquals("", model.labelText)
        assertNull(model.result)
        assertNull(model.searchError)
        assertNull(model.trackError)
        assertFalse(model.durable)
    }

    /** An answer that arrives for the previous network is dropped, not shown. */
    @Test
    fun shouldDropASearchResultOfThePreviousManager() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val testnet = FakeCalls()
        val gate = CompletableDeferred<Unit>()
        testnet.locateGate = gate
        testnet.locate = { _, _ -> found(match(2)) }
        model.bind(Any(), testnet)
        advanceUntilIdle()
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()
        assertTrue(model.searching)

        val mainnet = FakeCalls(records = listOf(record(7)))
        model.bind(Any(), mainnet)
        advanceUntilIdle()
        assertFalse(model.searching)
        gate.complete(Unit)
        advanceUntilIdle()

        assertNull("no match of another network is offered", model.result)
        assertNull(model.searchError)
        assertEquals(1, model.records.size)
        assertEquals(7, model.records.single().proTxHash[0].toInt())
    }

    @Test
    fun shouldShowNothingWithoutAManager() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        model.bind(Any(), FakeCalls(records = listOf(record(1))))
        advanceUntilIdle()

        model.bind(null, null)
        advanceUntilIdle()

        assertTrue(model.records.isEmpty())
        assertFalse(model.hasManager)
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()
        assertNull(model.result)
    }

    @Test
    fun shouldTrackAMatchWithTheLabelAndListIt() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls()
        calls.locate = { _, _ -> found(match(3)) }
        model.bind(Any(), calls)
        advanceUntilIdle()
        model.onSearchTextChange("1.2.3.4")
        model.search()
        advanceUntilIdle()
        val found = model.result!!.matches.single()
        assertFalse(model.isTracked(found))

        model.labelText = "my evonode"
        model.track(found)
        advanceUntilIdle()

        assertEquals(listOf(3 to "my evonode"), calls.tracked)
        assertEquals("", model.labelText)
        assertNull(model.trackError)
        assertEquals(listOf("my evonode"), model.records.map { it.label })
        // The match on screen now reads as tracked, though its own flag is from the search.
        assertFalse(found.alreadyTracked)
        assertTrue(model.isTracked(found))
    }

    /** "Already tracked" follows the list as it is now, not the match's flag. */
    @Test
    fun shouldReadTrackedFromTheCurrentListNotFromTheMatch() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls(records = listOf(record(4)))
        model.bind(Any(), calls)
        advanceUntilIdle()

        assertTrue(model.isTracked(match(4, alreadyTracked = false)))
        // Untracked since the search answered.
        assertFalse(model.isTracked(match(5, alreadyTracked = true)))
    }

    @Test
    fun shouldShowWhyAMatchCouldNotBeTrackedAndKeepTheLabel() = runTest(dispatcher) {
        val model = TrackedMasternodesViewModel()
        val calls = FakeCalls()
        calls.trackFailure = DashSdkError.InvalidParameter("already tracked")
        model.bind(Any(), calls)
        advanceUntilIdle()

        model.labelText = "label"
        model.track(match(3))
        advanceUntilIdle()

        assertEquals("already tracked", model.trackError)
        assertEquals("label", model.labelText)
        assertFalse(model.tracking)
    }
}
