package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.wallet.DashPaySyncSummary
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * When Your Profile may treat a miss in the wallet's own-profile cache as
 * "no profile" ([OwnProfileCheckGate]). No JNI or network: the gate only
 * sees the manager's last completed DashPay pass time.
 */
class OwnProfileCheckGateTest {

    @Test
    fun shouldWaitForASecondPassAfterAnOldBaseline() {
        val gate = OwnProfileCheckGate()
        assertFalse("baseline", gate.observe(1_000))
        assertFalse("same pass", gate.observe(1_000))
        assertFalse("the pass running at open may predate the identity", gate.observe(1_015))
        assertTrue("the next pass started after the screen opened", gate.observe(1_030))
        assertTrue("stays passed", gate.observe(1_030))
    }

    @Test
    fun shouldCountPassesWithoutABusyFlagOrRoomWrite() {
        // Only the pass time changes; the gate needs nothing else. A real
        // zero (no pass recorded yet) is a valid baseline.
        val gate = OwnProfileCheckGate()
        gate.observe(0)
        assertFalse(gate.observe(500))
        assertTrue(gate.observe(515))
    }

    @Test
    fun shouldNotCountAZeroOrARestoredValueAsAPass() {
        val gate = OwnProfileCheckGate()
        gate.observe(1_000)
        assertFalse("zero is no completion", gate.observe(0))
        assertFalse("the baseline again is no new pass", gate.observe(1_000))
        assertFalse(gate.observe(1_015))
        assertFalse(gate.observe(0))
        assertTrue(gate.observe(1_030))
    }

    @Test
    fun shouldCountPassesAfterTheClockMovesBackward() {
        val gate = OwnProfileCheckGate()
        gate.observe(2_000)
        assertFalse(gate.observe(1_500))
        assertTrue("change, not order, counts", gate.observe(1_515))
    }

    @Test
    fun shouldNotTakeAFailedReadAsTheBaseline() {
        val gate = OwnProfileCheckGate()
        assertFalse("a failed read is unknown", gate.observe(null))
        assertFalse("first real value is the baseline", gate.observe(500))
        assertFalse(gate.observe(515))
        assertFalse(gate.observe(null))
        assertTrue(gate.observe(530))
    }

    @Test
    fun shouldPollUntilASecondPassAfterOpenWithNothingElseChanging() = runTest {
        // The profile stays a miss and only the pass time moves, as when a
        // pass finds no profile, writes no Room row and the busy flag is
        // never sampled.
        var lastSync = 1_000L
        val checker = OwnProfileChecker(readProfile = { null }, readLastSync = { lastSync })
        val answers = mutableListOf<OwnProfileChecker.Answer>()
        val job = launch { checker.pollUntilChecked(intervalMs = 2_000) { if (checker.take(it)) answers += it } }
        runCurrent()
        assertFalse(answers.last().checked)
        assertFalse("a miss waits for sync; it is not unreadable", answers.last().unreadable)

        lastSync = 1_015
        advanceTimeBy(2_000)
        runCurrent()
        assertFalse("one pass may predate the screen", answers.last().checked)

        lastSync = 1_030
        advanceTimeBy(2_000)
        runCurrent()
        assertTrue(answers.last().checked)
        assertEquals(null, answers.last().raw)
        assertTrue("polling stops once checked", job.isCompleted)
    }

    /** A miss asks for a pass, and is an answer as soon as that pass ended. */
    @Test
    fun shouldAnswerAfterItsOwnPassWithoutWaitingForTheApps() = runTest {
        var passes = 0
        val checker = OwnProfileChecker(
            readProfile = { null },
            readLastSync = { 1_000L },
            runPass = {
                delay(5_000)
                passes++
                DashPaySyncSummary(success = 1, errors = 0, syncUnixSeconds = 1_007)
            },
        )
        val answers = mutableListOf<OwnProfileChecker.Answer>()
        checker.pollUntilChecked { if (checker.take(it)) answers += it }
        assertEquals(listOf(false, true), answers.map { it.checked })
        assertEquals(5_000L, testScheduler.currentTime)
        assertEquals(1, passes)
    }

    /** The wallet answers with no time stamp while another pass holds its only slot. */
    @Test
    fun shouldAskAgainWhileAnotherPassRuns() = runTest {
        var asked = 0
        val checker = OwnProfileChecker(
            readProfile = { null },
            readLastSync = { 1_000L },
            runPass = {
                asked++
                DashPaySyncSummary(if (asked < 3) 0 else 1, 0, if (asked < 3) 0 else 1_007)
            },
        )
        checker.pollUntilChecked(intervalMs = 2_000) { checker.take(it) }
        assertEquals(3, asked)
        assertEquals(4_000L, testScheduler.currentTime)
    }

    /** A pass with an error says nothing about the profile, and is not repeated every two seconds. */
    @Test
    fun shouldNotCountItsOwnPassWhenItFailed() = runTest {
        var asked = 0
        var lastSync = 1_000L
        val checker = OwnProfileChecker(
            readProfile = { null },
            readLastSync = { lastSync },
            runPass = {
                asked++
                lastSync = 1_007 // the wallet records a failed pass too
                DashPaySyncSummary(success = 0, errors = 1, syncUnixSeconds = 1_007)
            },
        )
        val job = launch { checker.pollUntilChecked(intervalMs = 2_000) { checker.take(it) } }
        advanceTimeBy(60_000)
        runCurrent()
        assertFalse(checker.shownAnswerChecked())
        assertEquals(1, asked)
        job.cancel()
    }

    /**
     * The wallet records the time of a failed pass too. With the pass that was
     * running when the screen opened, that makes two, and neither checked the
     * profile. The app's next pass does.
     */
    @Test
    fun shouldNotLetItsFailedPassBeTheSecondOne() = runTest {
        var lastSync = 1_000L
        var asked = 0
        lateinit var checker: OwnProfileChecker
        checker = OwnProfileChecker(
            readProfile = { null },
            readLastSync = { lastSync },
            runPass = {
                if (++asked == 1) {
                    lastSync = 1_005 // the pass that held the slot ends
                    DashPaySyncSummary(0, 0, 0)
                } else {
                    lastSync = 1_012
                    // The screen reads when a pass ends, maybe before the result is back.
                    assertFalse(checker.read().checked)
                    DashPaySyncSummary(success = 0, errors = 1, syncUnixSeconds = 1_012)
                }
            },
        )
        val job = launch { checker.pollUntilChecked(intervalMs = 2_000) { checker.take(it) } }
        advanceTimeBy(30_000)
        runCurrent()
        assertEquals(2, asked)
        assertFalse("no pass checked the profile", checker.shownAnswerChecked())

        lastSync = 1_132
        advanceTimeBy(2_000)
        runCurrent()
        assertTrue("the next pass did", checker.shownAnswerChecked())
        assertTrue(job.isCompleted)
    }

    /** A miss read while the pass still ran may be older than the profile the pass stored. */
    @Test
    fun shouldNotCountAMissReadBeforeItsPassEnded() = runTest {
        val slowRead = CompletableDeferred<String?>()
        var reads = 0
        val checker = OwnProfileChecker(
            readProfile = { if (++reads == 2) slowRead.await() else null },
            readLastSync = { 1_000L },
            runPass = {
                delay(1_000)
                DashPaySyncSummary(success = 1, errors = 0, syncUnixSeconds = 1_007)
            },
        )
        val poll = launch { checker.pollUntilChecked { checker.take(it) } }
        runCurrent()
        val during = async { checker.read() }
        runCurrent()
        poll.join()
        slowRead.complete(null)
        assertFalse(during.await().checked)
    }

    /**
     * A read after an unreadable one answers afresh: once the wallet can read
     * the profile again (the reload on Cancel), the screen acts on it.
     */
    @Test
    fun shouldAnswerAReadableProfileAfterAnUnreadableOne() = runTest {
        var readable = false
        val checker = OwnProfileChecker(
            readProfile = {
                if (!readable) throw IllegalStateException("profile field holds a NUL")
                "{\"displayName\":\"Alice\"}"
            },
            readLastSync = { 1_000L },
        )
        val unreadable = checker.read()
        assertTrue(unreadable.unreadable)
        assertFalse(unreadable.checked)
        readable = true
        val answer = checker.read()
        assertFalse(answer.unreadable)
        assertTrue(answer.checked)
        assertEquals("{\"displayName\":\"Alice\"}", answer.raw)
    }

    /**
     * A save reserves its identity, and no second reservation is granted
     * while it holds: not while it runs, and not after it may have gone
     * through, which nothing but a restart releases. A save that ended with
     * its outcome known frees the identity; a late release drops no newer hold.
     */
    @Test
    fun shouldRefuseASecondProfileSaveWhileTheIdentityIsHeld() {
        val id = "aa".repeat(32)
        val other = "bb".repeat(32)
        try {
            val first = ProfileSaveHolds.reserve(id)!!
            assertEquals(PROFILE_SAVE_RUNNING_MESSAGE, ProfileSaveHolds.holds.value[id]?.message)
            assertEquals("a running save refuses a second one", null, ProfileSaveHolds.reserve(id))
            assertEquals(null, ProfileSaveHolds.current(other))

            ProfileSaveHolds.release(id, first)
            assertEquals("success or nothing sent frees the identity", null, ProfileSaveHolds.current(id))

            val second = ProfileSaveHolds.reserve(id)!!
            ProfileSaveHolds.holdUntilRestart(id, second, "may have gone through")
            assertEquals("may have gone through\n$PROFILE_SAVE_HELD_UNTIL_RESTART", ProfileSaveHolds.current(id)?.message)
            ProfileSaveHolds.release(id, second)
            assertEquals("a late release keeps the hold", null, ProfileSaveHolds.reserve(id))
            assertTrue(ProfileSaveHolds.current(id) != null)
        } finally {
            ProfileSaveHolds.current(id)?.let { ProfileSaveHolds.release(id, it) }
        }
    }

    /**
     * Edit opens a new draft only on a checked answer with no hold, no reread
     * after one and no save of the screen still running: a save left running
     * by Cancel closes the editor when it ends, even after its hold released.
     */
    @Test
    fun shouldNotOpenANewDraftWhileTheScreensSaveRuns() {
        assertTrue(profileEditCanOpen(checked = true, held = false, reloadingAfterHold = false, saving = false))
        assertEquals(
            "a save released its hold but still runs",
            false,
            profileEditCanOpen(checked = true, held = false, reloadingAfterHold = false, saving = true),
        )
        assertEquals(false, profileEditCanOpen(checked = true, held = true, reloadingAfterHold = false, saving = false))
        assertEquals(false, profileEditCanOpen(checked = true, held = false, reloadingAfterHold = true, saving = false))
        assertEquals(false, profileEditCanOpen(checked = false, held = false, reloadingAfterHold = false, saving = false))
    }

    @Test
    fun shouldAnswerAtOnceOnACacheHit() = runTest {
        val checker = OwnProfileChecker(readProfile = { "{\"displayName\":\"Alice\"}" }, readLastSync = { 1_000L })
        val answers = mutableListOf<OwnProfileChecker.Answer>()
        checker.pollUntilChecked { if (checker.take(it)) answers += it }
        assertEquals(1, answers.size)
        assertTrue(answers.single().checked)
    }

    /**
     * A cached profile the wallet cannot read is unknown, never "no
     * profile" (which would offer a second, paid create), even after passes:
     * the poll goes on instead of ending the screen's effect.
     */
    @Test
    fun shouldKeepPollingWhenTheCachedProfileCannotBeRead() = runTest {
        var lastSync = 1_000L
        val checker = OwnProfileChecker(
            readProfile = { throw IllegalStateException("profile field holds a NUL") },
            readLastSync = { lastSync },
        )
        val answers = mutableListOf<OwnProfileChecker.Answer>()
        val job = launch { checker.pollUntilChecked(intervalMs = 2_000) { if (checker.take(it)) answers += it } }
        for (pass in listOf(1_015L, 1_030L, 1_045L)) {
            runCurrent()
            lastSync = pass
            advanceTimeBy(2_000)
        }
        runCurrent()
        assertTrue(answers.size >= 3)
        assertTrue(answers.none { it.checked })
        assertTrue("reported as unreadable, not as a pending sync", answers.all { it.unreadable })
        job.cancel()
    }

    @Test
    fun shouldNotLetAnOlderReadReplaceANewerAnswer() = runTest {
        var readable = false
        val checker = OwnProfileChecker(
            readProfile = { if (readable) "{\"displayName\":\"Alice\"}" else error("unreadable") },
            readLastSync = { 1_000L },
        )
        // The older read fails; a later one, after a republish, succeeds.
        val older = checker.read()
        readable = true
        val newer = checker.read()

        // The newer answer arrives first and is taken; the older one, ending
        // last, is not.
        assertTrue(checker.take(newer))
        assertFalse(checker.take(older))
        // A read started after both is taken again.
        assertTrue(checker.take(checker.read()))
    }

    /**
     * The poll's checked answer arrives after a newer, unchecked one was
     * shown, and is refused: the poll goes on until a shown answer is
     * checked, instead of ending with the screen still unchecked.
     */
    @Test
    fun shouldKeepPollingWhileTheShownAnswerIsUnchecked() = runTest {
        val firstReadEnds = CompletableDeferred<Unit>()
        var calls = 0
        var readable = true
        val checker = OwnProfileChecker(
            readProfile = {
                calls += 1
                if (calls == 1) firstReadEnds.await()
                if (readable) "{\"displayName\":\"Alice\"}" else error("unreadable")
            },
            readLastSync = { 1_000L },
        )
        val shown = mutableListOf<OwnProfileChecker.Answer>()
        val job = launch { checker.pollUntilChecked(intervalMs = 2_000) { if (checker.take(it)) shown += it } }
        runCurrent()

        // A sync-driven read starts after the poll's and answers first, unchecked.
        readable = false
        val newer = checker.read()
        assertTrue(checker.take(newer))
        shown += newer
        readable = true

        firstReadEnds.complete(Unit)
        runCurrent()
        assertEquals("the poll's older, checked answer is refused", 1, shown.size)
        assertFalse("the poll goes on", job.isCompleted)

        advanceTimeBy(2_000)
        runCurrent()
        assertTrue(shown.last().checked)
        assertTrue("polling stops once the shown answer is checked", job.isCompleted)
    }

    /**
     * The screen decides what is shown: while its state says unchecked (an
     * answer refused while the editor is open, a save that found the profile
     * unreadable), the poll goes on even though the checker took a checked
     * answer before.
     */
    @Test
    fun shouldPollWhileTheScreenShowsAnUncheckedAnswer() = runTest {
        val checker = OwnProfileChecker(readProfile = { "{\"displayName\":\"Alice\"}" }, readLastSync = { 1_000L })
        assertTrue(checker.take(checker.read()))
        var screenChecked = false
        var reads = 0
        val job = launch {
            checker.pollUntilChecked(intervalMs = 2_000, shownChecked = { screenChecked }) { reads += 1 }
        }
        runCurrent()
        advanceTimeBy(2_000)
        runCurrent()
        assertEquals(2, reads)
        assertFalse(job.isCompleted)

        screenChecked = true
        advanceTimeBy(2_000)
        runCurrent()
        assertTrue(job.isCompleted)
    }

    /**
     * The screen turns unchecked again right after a poll ended on a checked
     * answer (a newer read found the profile unreadable): the loop polls
     * again instead of staying finished.
     */
    @Test
    fun shouldPollAgainWhenTheScreenTurnsUncheckedAfterAPollEnded() = runTest {
        val checker = OwnProfileChecker(readProfile = { "{\"displayName\":\"Alice\"}" }, readLastSync = { 1_000L })
        val shown = MutableStateFlow(false)
        var reads = 0
        val job = launch {
            checker.pollWheneverUnchecked(shownStates = shown, shownChecked = { shown.value }) {
                reads += 1
                shown.value = it.checked
            }
        }
        runCurrent()
        assertEquals(1, reads)
        assertTrue(shown.value)

        shown.value = false
        runCurrent()
        assertEquals(2, reads)
        assertTrue(shown.value)
        job.cancel()
    }
}
