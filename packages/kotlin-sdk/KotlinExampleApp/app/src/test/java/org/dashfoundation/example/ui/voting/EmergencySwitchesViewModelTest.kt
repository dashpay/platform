package org.dashfoundation.example.ui.voting

import androidx.lifecycle.ViewModelStore
import java.time.ZoneId
import java.util.Locale
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.voting.EmergencySwitchSnapshot
import org.dashfoundation.dashsdk.voting.EmergencySwitchStatus
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * [EmergencySwitchesViewModel] and the wording of [EmergencySwitchesScreen]. The snapshots
 * stand in for what `Sdk.emergencySwitches.snapshot()` returns; no native library is loaded.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class EmergencySwitchesViewModelTest {

    private val dispatcher = StandardTestDispatcher()
    private val utc = ZoneId.of("UTC")

    /** 2027-01-15 08:00 UTC. */
    private val pauseEndMs = 1_800_000_000_000L

    /** 2026-09-21 14:13 UTC. */
    private val offSinceMs = 1_790_000_000_000L

    /** 2027-01-15 08:00 UTC, the time of the block the snapshots describe. */
    private val blockTimeMs = 1_800_000_000_000L

    @Before
    fun setMain() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun resetMain() {
        Dispatchers.resetMain()
    }

    private fun status(
        name: String,
        flipped: Long = 0,
        total: Long = 450,
        tiers: Int = 0,
        pausedUntilMs: Long? = null,
        offSinceMs: Long? = null,
        off: Boolean = false,
        paused: Boolean = false,
    ) = EmergencySwitchStatus(
        emergencySwitch = name,
        id = 0,
        flippedEvonodes = flipped,
        totalEvonodes = total,
        pauseTiersFired = tiers,
        pausedUntilMs = pausedUntilMs,
        offSinceMs = offSinceMs,
        off = off,
        paused = paused,
    )

    private fun snapshot(
        vararg switches: EmergencySwitchStatus,
        height: Long = 1_234,
    ) = EmergencySwitchSnapshot(
        protocolVersion = 16,
        blockHeight = height,
        blockTimeMs = blockTimeMs,
        switches = switches.toList(),
    )

    // The ViewModel.

    @Test
    fun shouldShowTheSnapshotTheSdkReturnedInItsOrder() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        // Not id or name order: the screen keeps the SDK's order as it is.
        val read = snapshot(
            status("shieldedPools"),
            status("stopTransfersToCore"),
            status("keyTypeBls12381"),
        )

        model.load(Any()) { read }
        assertEquals(EmergencySwitchesState.Loading, model.state)
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Loaded(read), model.state)
    }

    @Test
    fun shouldShowTheSdkErrorMessageWhenTheReadFails() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        val message = "Protocol error: getEmergencySwitches is not supported at protocol version 15"

        model.load(Any()) { throw DashSdkError.ProtocolError(message) }
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Failed("Loading failed: $message"), model.state)
    }

    @Test
    fun shouldShowTheEmptyStateWhenNoSwitchExists() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()

        model.load(Any()) { snapshot() }
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Loaded(snapshot()), model.state)
        assertNull(EmergencySwitchesSummary.of(emptyList()))
    }

    @Test
    fun shouldShowThatTheSdkIsMissingWithoutReading() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()

        model.unavailable()
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Failed("SDK not initialized"), model.state)
    }

    /** A rotation or a tab switch composes the screen again; it does not read again. */
    @Test
    fun shouldNotReadAgainFromTheSameSdkUnlessForced() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        val sdk = Any()
        var reads = 0
        val read: suspend () -> EmergencySwitchSnapshot = {
            reads++
            snapshot(status("stopTransfersToCore", flipped = reads.toLong()))
        }

        model.load(sdk, read = read)
        advanceUntilIdle()
        model.load(sdk, read = read)
        advanceUntilIdle()
        assertEquals(1, reads)

        model.load(sdk, force = true, read = read)
        advanceUntilIdle()
        assertEquals(2, reads)
        val loaded = model.state as EmergencySwitchesState.Loaded
        assertEquals(2L, loaded.snapshot.switches.single().flippedEvonodes)
        assertFalse(loaded.refreshing)
    }

    /**
     * A Refresh keeps the snapshot already read, with the block it describes, on screen until
     * the new read returns; then the new one replaces it.
     */
    @Test
    fun shouldKeepTheLastSnapshotOnScreenWhileARefreshRuns() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        val sdk = Any()
        val first = snapshot(status("stopTransfersToCore"), height = 1_000)
        val second = snapshot(status("stopTransfersToCore", flipped = 5), height = 1_010)
        val answer = CompletableDeferred<EmergencySwitchSnapshot>()

        model.load(sdk) { first }
        advanceUntilIdle()
        model.load(sdk, force = true) { answer.await() }
        advanceUntilIdle()
        assertEquals(EmergencySwitchesState.Loaded(first, refreshing = true), model.state)

        answer.complete(second)
        advanceUntilIdle()
        assertEquals(EmergencySwitchesState.Loaded(second), model.state)
    }

    /** A failed Refresh shows the failure, not the snapshot it was meant to replace. */
    @Test
    fun shouldShowAFailedRefreshInsteadOfTheKeptSnapshot() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        val sdk = Any()

        model.load(sdk) { snapshot(status("stopTransfersToCore")) }
        advanceUntilIdle()
        model.load(sdk, force = true) { throw DashSdkError.NetworkError("unreachable") }
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Failed("Loading failed: unreachable"), model.state)
    }

    /** A new SDK is another network or endpoint: its read does not show the old snapshot. */
    @Test
    fun shouldNotKeepAReplacedSdksSnapshotWhileReadingFromTheNewOne() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        val answer = CompletableDeferred<EmergencySwitchSnapshot>()

        model.load(Any()) { snapshot(status("stopTransfersToCore")) }
        advanceUntilIdle()
        model.load(Any()) { answer.await() }
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Loading, model.state)
    }

    /** A network switch replaces the SDK: the old SDK's late answer is not shown. */
    @Test
    fun shouldDropTheAnswerOfAReplacedSdk() = runTest(dispatcher) {
        val model = EmergencySwitchesViewModel()
        val oldAnswer = CompletableDeferred<EmergencySwitchSnapshot>()
        val newSnapshot = snapshot(status("assetLockFunding"))

        model.load(Any()) { oldAnswer.await() }
        advanceUntilIdle()
        model.load(Any()) { newSnapshot }
        oldAnswer.complete(snapshot(status("stopTransfersToCore")))
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Loaded(newSnapshot), model.state)
    }

    /** Leaving the screen clears its entry; the cancelled read is not reported as a failure. */
    @Test
    fun shouldNotReportACancelledReadAsAFailure() = runTest(dispatcher) {
        val store = ViewModelStore()
        val model = EmergencySwitchesViewModel()
        store.put("emergencySwitches", model)
        val answer = CompletableDeferred<EmergencySwitchSnapshot>()

        model.load(Any()) { answer.await() }
        advanceUntilIdle()
        store.clear()
        advanceUntilIdle()

        assertEquals(EmergencySwitchesState.Loading, model.state)
    }

    // The wording.

    /**
     * Reaching the off share at once spends every pause tier without starting a pause: the
     * tiers read spent, and there is no pause end. Rust reports an off switch not paused.
     */
    @Test
    fun shouldWordAnOffSwitchByWhenItTurnedOff() {
        val row = EmergencySwitchRow.of(
            status(
                "stopTransfersToCore",
                flipped = 340,
                tiers = 3,
                offSinceMs = offSinceMs,
                off = true,
            ),
            Locale.US,
            utc,
        )

        assertEquals(EmergencySwitchCondition.OFF, row.condition)
        assertTrue(row.state, row.state.startsWith("Off since Sep 21, 2026"))
        assertTrue(row.state, row.state.endsWith(" UTC"))
        assertEquals("Pause tiers spent: 3", row.pauseTiers)
        assertNull(row.lastPause)

        // Off, its last pause over: off is what the row says, not when that pause ended.
        val offAfterPause = EmergencySwitchRow.of(
            status("stopTransfersToCore", pausedUntilMs = pauseEndMs, offSinceMs = offSinceMs, off = true),
            Locale.US,
            utc,
        )
        assertEquals(EmergencySwitchCondition.OFF, offAfterPause.condition)
        assertNull(offAfterPause.lastPause)
    }

    @Test
    fun shouldWordAPausedSwitchByTheEndOfItsPause() {
        val row = EmergencySwitchRow.of(
            status("stopTransfersToCore", flipped = 120, tiers = 1, pausedUntilMs = pauseEndMs, paused = true),
            Locale.US,
            utc,
        )

        assertEquals(EmergencySwitchCondition.PAUSED, row.condition)
        assertTrue(row.state, row.state.startsWith("Paused until Jan 15, 2027"))
        assertTrue(row.state, row.state.endsWith(" UTC"))
        // 26.67% is cut, not rounded up.
        assertEquals("Flipped by 120 of 450 evonodes (26.6%)", row.flipped)
        assertEquals("Pause tiers spent: 1", row.pauseTiers)
        assertNull(row.lastPause)
    }

    @Test
    fun shouldWordAnEndedPauseAsNotPausedWithItsEnd() {
        val row = EmergencySwitchRow.of(
            status("stopTransfersToCore", flipped = 120, tiers = 1, pausedUntilMs = pauseEndMs),
            Locale.US,
            utc,
        )

        assertEquals(EmergencySwitchCondition.NOT_PAUSED, row.condition)
        assertEquals("Not paused", row.state)
        val lastPause = row.lastPause ?: error("an ended pause is shown")
        assertTrue(lastPause, lastPause.startsWith("Last pause ended Jan 15, 2027"))
        assertTrue(lastPause, lastPause.endsWith(" UTC"))
    }

    /**
     * Paused is Rust's answer for the block that answered, never the device clock: a pause
     * end long past still reads paused when Rust says so, and one far ahead reads not paused
     * when Rust says that.
     */
    @Test
    fun shouldWordThePauseByRustsAnswerNotByTheClock() {
        val pastEnd = EmergencySwitchRow.of(
            status("keyTypeBls12381", pausedUntilMs = 1_000L, paused = true),
            Locale.US,
            utc,
        )
        assertEquals(EmergencySwitchCondition.PAUSED, pastEnd.condition)
        assertTrue(pastEnd.state, pastEnd.state.startsWith("Paused until Jan 1, 1970"))

        val futureEnd = EmergencySwitchRow.of(
            status("keyTypeBls12381", pausedUntilMs = pauseEndMs, paused = false),
            Locale.US,
            utc,
        )
        assertEquals(EmergencySwitchCondition.NOT_PAUSED, futureEnd.condition)
        assertEquals("Not paused", futureEnd.state)
    }

    @Test
    fun shouldWordAClearSwitchWithTheShareThatFlippedIt() {
        val row = EmergencySwitchRow.of(status("shieldedPools", flipped = 0), Locale.US, utc)

        assertEquals(EmergencySwitchCondition.NOT_PAUSED, row.condition)
        assertEquals("Not paused", row.state)
        assertEquals("Flipped by 0 of 450 evonodes (0%)", row.flipped)
        assertEquals("Pause tiers spent: 0", row.pauseTiers)
        assertNull(row.lastPause)
    }

    /** A switch nobody ever voted on keeps no status, so it reads 0 of 0: no share to show. */
    @Test
    fun shouldLeaveTheShareOutWhenNoEvonodeIsCounted() {
        val row = EmergencySwitchRow.of(status("shieldedPools", total = 0), Locale.US, utc)

        assertEquals("No evonode has flipped it", row.flipped)
    }

    /** The share never reads as one the evonodes have not reached. */
    @Test
    fun shouldCutTheShareInsteadOfRoundingItUp() {
        assertEquals("Flipped by 2999 of 4000 evonodes (74.9%)", flipShareText(2_999, 4_000, Locale.US))
        // Worked out in decimal: a double times 100 would show 28.9%.
        assertEquals("Flipped by 29 of 100 evonodes (29%)", flipShareText(29, 100, Locale.US))
        assertEquals("Flipped by 1 of 1 evonode (100%)", flipShareText(1, 1, Locale.US))
    }

    @Test
    fun shouldTurnTheSwitchNameIntoWordsAndKeepTheName() {
        val row = EmergencySwitchRow.of(status("keyTypeMlDsa65EcdsaP384"), Locale.US, utc)

        assertEquals("keyTypeMlDsa65EcdsaP384", row.name)
        assertEquals("Key Type Ml Dsa65 Ecdsa P384", row.title)
        assertEquals("Stop Transfers To Core", switchTitle("stopTransfersToCore"))
        assertEquals("Key Type Ecdsa Secp256k1", switchTitle("keyTypeEcdsaSecp256k1"))
        // A name the app has never seen is worded the same way.
        assertEquals("Some Future Switch2", switchTitle("someFutureSwitch2"))
    }

    // The block.

    /** The block line names the block the snapshot describes, its time in the locale and zone. */
    @Test
    fun shouldWordTheBlockTheSnapshotDescribes() {
        val text = emergencySwitchesBlockText(snapshot(height = 1_234_567), Locale.US, utc)

        assertTrue(text, text.startsWith("As of block 1234567 · Jan 15, 2027"))
        assertTrue(text, text.endsWith(" UTC · protocol version ${snapshot(height = 1_234_567).protocolVersion}"))
    }

    // The summary.

    @Test
    fun shouldSumUpAllClearWhenNoSwitchIsPausedOrOff() {
        val summary = EmergencySwitchesSummary.of(
            listOf(
                // An ended pause is clear.
                status("stopTransfersToCore", flipped = 120, tiers = 1, pausedUntilMs = pauseEndMs),
                status("shieldedPools"),
            ),
        )

        assertEquals(
            EmergencySwitchesSummary(true, "All clear: none of the 2 switches listed is paused or off"),
            summary,
        )
    }

    @Test
    fun shouldCountOffAndPausedSwitches() {
        val summary = EmergencySwitchesSummary.of(
            listOf(
                // Off after a pause that had not ended: Rust reports it not paused.
                status("stopTransfersToCore", pausedUntilMs = pauseEndMs, offSinceMs = offSinceMs, off = true),
                status("shieldedPools", pausedUntilMs = pauseEndMs, paused = true),
                status("assetLockFunding", pausedUntilMs = pauseEndMs, paused = true),
                status("keyTypeBls12381"),
            ),
        )

        assertFalse(summary!!.allClear)
        assertEquals("1 off, 2 paused of 4 switches listed", summary.text)
        assertEquals(
            "1 paused of 1 switch listed",
            EmergencySwitchesSummary.of(listOf(status("shieldedPools", paused = true)))!!.text,
        )
    }
}
