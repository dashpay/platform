package org.dashfoundation.dashsdk.services

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceSource
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate
import org.dashfoundation.dashsdk.wallet.ShieldedLocalAccountBalance
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceSnapshot
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceState
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.dashfoundation.dashsdk.wallet.latestShieldedBalances
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Reduction, cumulative counters, balances and binding turns of
 * [ShieldedService]. Reduction is exercised directly (bind() is gated on the
 * native `hasShielded()` probe, which is unavailable under Robolectric).
 */
@RunWith(RobolectricTestRunner::class)
class ShieldedServiceTest {

    private lateinit var service: ShieldedService

    private val walletId = ByteArray(32) { 7 }
    private val otherWallet = ByteArray(32) { 8 }

    @Before
    fun setUp() {
        service = ShieldedService()
    }

    @After
    fun tearDown() {
        service.close()
    }

    @Test
    fun successfulResultAccumulatesCounters() {
        service.reduce(
            walletId,
            WalletSyncEvent.ShieldedResult(
                walletId = walletId,
                success = true,
                skipped = false,
                cooldownSkip = false,
                newNotes = 3,
                totalScanned = 100,
                newlySpent = 1,
                balance = 5_000,
                errorMessage = null,
            ),
        )
        service.reduce(
            walletId,
            WalletSyncEvent.ShieldedResult(
                walletId = walletId,
                success = true,
                skipped = false,
                cooldownSkip = false,
                newNotes = 2,
                totalScanned = 50,
                newlySpent = 0,
                balance = 7_500,
                errorMessage = null,
            ),
        )
        val s = service.state.value
        assertEquals(2, s.lastNewNotes)
        assertEquals(150L, s.totalScanned) // 100 + 50
        assertEquals(5L, s.totalNewNotes) // 3 + 2
    }

    @Test
    fun cooldownSkipPreservesPriorState() {
        service.reduce(
            walletId,
            WalletSyncEvent.ShieldedResult(
                walletId, true, false, false, 4, 200, 0, 9_000, null,
            ),
        )
        // A cooldown-skip pass carries all-zero numerics — must NOT clobber.
        service.reduce(
            walletId,
            WalletSyncEvent.ShieldedResult(
                walletId, true, false, true, 0, 0, 0, 0, null,
            ),
        )
        val s = service.state.value
        assertEquals(200L, s.totalScanned)
        assertEquals(4L, s.totalNewNotes)
    }

    @Test
    fun resultForOtherWalletIsIgnored() {
        service.reduce(
            walletId,
            WalletSyncEvent.ShieldedResult(
                otherWallet, true, false, false, 9, 999, 0, 1, null,
            ),
        )
        assertEquals(0L, service.state.value.totalScanned)
    }

    @Test
    fun passCompletedIncrementsSyncCount() {
        assertEquals(0, service.state.value.syncCountSinceLaunch)
        service.reduce(walletId, WalletSyncEvent.ShieldedPassCompleted(1_700_000_000, 1))
        service.reduce(walletId, WalletSyncEvent.ShieldedPassCompleted(1_700_000_100, 1))
        assertEquals(2, service.state.value.syncCountSinceLaunch)
    }

    @Test
    fun progressAndTreeEventsUpdateLiveCounters() {
        service.reduce(walletId, WalletSyncEvent.ShieldedProgress(4_096, 12_345))
        // Progress feeds the LIVE counter only — the lifetime total must
        // not move until the pass completes (a progress+result pair would
        // otherwise double-count the pass).
        assertEquals(4_096L, service.state.value.currentSyncScanned)
        assertEquals(0L, service.state.value.totalScanned)
        service.reduce(walletId, WalletSyncEvent.ShieldedTreeProgress(500, 1_000))
        assertEquals(500L, service.state.value.treeLeavesCommitted)
        assertEquals(1_000L, service.state.value.treeTotalTarget)
    }

    private fun update(
        revision: Long,
        ordinary: Long,
        established: Boolean = true,
        wallet: ByteArray = walletId,
        vararg accounts: Pair<Int, Long>,
    ) = ShieldedBalanceUpdate(
        wallet,
        revision,
        ShieldedLocalBalanceState.Ready(
            ShieldedLocalBalanceSnapshot(
                ordinarySpendableCredits = ordinary,
                ordinaryBalanceEstablished = established,
                accounts = accounts.associate { (index, spendable) ->
                    index to ShieldedLocalAccountBalance(
                        spendableCredits = spendable,
                        established = true,
                        lastScannedIndex = 1,
                        source = ShieldedBalanceSource.SCANNED_THIS_SESSION,
                    )
                },
            ),
        ),
    )

    private fun announce(vararg updates: ShieldedBalanceUpdate): MutableStateFlow<Map<String, ShieldedBalanceUpdate>> {
        val announced = MutableStateFlow(
            updates.fold(emptyMap<String, ShieldedBalanceUpdate>()) { held, next ->
                latestShieldedBalances(held, next)
            },
        )
        service.balanceUpdates.value = announced
        return announced
    }

    @Test
    fun shouldShowRustsTotalAndTheAccountASendSpendsFrom() = runTest {
        val identityAccount = 0x4000_0000
        // Rust's total leaves the identity account out; the service shows
        // that number as it is, not a sum over the accounts or the notes.
        announce(update(1, 150, accounts = arrayOf(0 to 100, 1 to 50, identityAccount to 900)))
        assertEquals(150L, service.ordinaryBalance(walletId).first())
        assertEquals(100L, service.accountBalance(walletId, 0).first())
        assertEquals(900L, service.accountBalance(walletId, identityAccount).first())
        // An account that is not bound, and a wallet that was not announced:
        // not known, which is not zero.
        assertNull(service.accountBalance(walletId, 9).first())
        assertNull(service.ordinaryBalance(otherWallet).first())
    }

    @Test
    fun shouldShowWhatUnsettledPaymentsHoldNextToTheBalance() = runTest {
        val held = ShieldedLocalBalanceSnapshot(
            ordinarySpendableCredits = 12,
            ordinaryBalanceEstablished = true,
            accounts = mapOf(
                0 to ShieldedLocalAccountBalance(
                    spendableCredits = 12,
                    established = true,
                    lastScannedIndex = 1,
                    source = ShieldedBalanceSource.SCANNED_THIS_SESSION,
                    reservedCredits = 1_000,
                ),
            ),
            ordinaryReservedCredits = 1_000,
        )
        announce(ShieldedBalanceUpdate(walletId, 1, ShieldedLocalBalanceState.Ready(held)))
        assertEquals(12L, service.ordinaryBalance(walletId).first())
        assertEquals(1_000L, service.ordinaryReservedCredits(walletId).first())
        assertEquals(1_000L, service.accountReservedCredits(walletId, 0).first())
        // An account that is not bound and a wallet not announced hold nothing known.
        assertEquals(0L, service.accountReservedCredits(walletId, 9).first())
        assertEquals(0L, service.ordinaryReservedCredits(otherWallet).first())
    }

    @Test
    fun shouldNotShowABalanceThatIsNotEstablishedOrHasNoNumbers() = runTest {
        // Readable but never scanned: zero credits without evidence.
        announce(update(1, 0, established = false, accounts = arrayOf(0 to 0)))
        assertNull(service.ordinaryBalance(walletId).first())

        announce(ShieldedBalanceUpdate(walletId, 2, ShieldedLocalBalanceState.RestoreIncomplete))
        assertNull(service.ordinaryBalance(walletId).first())
        assertNull(service.localBalance(walletId).first())

        // An unbound wallet was not read at all: not a known zero.
        announce(ShieldedBalanceUpdate(walletId, 3, ShieldedLocalBalanceState.Unbound))
        assertNull(service.ordinaryBalance(walletId).first())
    }

    @Test
    fun shouldFollowEveryUpdateAndARebindToAnotherManager() = runTest {
        val announced = announce(update(1, 150, accounts = arrayOf(0 to 150)))
        val seen = mutableListOf<Long?>()
        val collecting = launch(UnconfinedTestDispatcher(testScheduler)) {
            service.ordinaryBalance(walletId).collect { seen += it }
        }
        // A spend reserved notes: Rust announces the lower amount.
        announced.value = latestShieldedBalances(announced.value, update(2, 40, accounts = arrayOf(0 to 40)))
        // Another manager (another network) knows nothing of this wallet yet.
        val other = announce()
        other.value = latestShieldedBalances(other.value, update(1, 7, accounts = arrayOf(0 to 7)))
        collecting.cancel()
        assertEquals(listOf(150L, 40L, null, 7L), seen)
    }

    @Test
    fun shouldNotLetABindThatWasOvertakenFinish() {
        // A re-bind of the old manager starts and suspends in native code; a
        // switch to another manager binds meanwhile; the first bind resumes
        // and must not attach its subscriptions.
        val turns = BindingTurns()
        val log = mutableListOf<String>()
        val overtaken = turns.begin { log += "old manager installed" }
        val switch = turns.begin { log += "new manager installed" }
        assertFalse(turns.finish(overtaken) { log += "old manager attached" })
        assertTrue(turns.finish(switch) { log += "new manager attached" })
        assertEquals(
            listOf("old manager installed", "new manager installed", "new manager attached"),
            log,
        )

        // An unbind takes a turn too: a bind it overtook does not attach.
        val bind = turns.begin { }
        turns.begin { log += "unbound" }
        assertFalse(turns.finish(bind) { log += "attached after unbind" })
        assertEquals("unbound", log.last())

        // A bind nothing overtook finishes.
        val alone = turns.begin { }
        assertTrue(turns.finish(alone) { log += "attached" })
        assertEquals("attached", log.last())
    }

    @Test
    fun shouldGiveABindItsOwnTurnWhenItsInstallWakesAnUnbind() {
        // An observer woken by a bind's first writes calls unbind on the
        // same thread, inside the lock. The bind must get its own turn
        // back, not the unbind's, so it knows it was overtaken.
        val turns = BindingTurns()
        var unbindTurn = 0L
        val bindTurn = turns.begin { unbindTurn = turns.begin { } }
        assertEquals(1L, bindTurn)
        assertEquals(2L, unbindTurn)
        assertFalse(turns.isLatest(bindTurn))
        assertFalse(turns.finish(bindTurn) { })
    }

    @Test
    fun shouldNotLetABindsInstallWriteOverTheUnbindItWoke() {
        // The bind publishes "can resume", a collector answers with an
        // unbind on the same thread, and the bind's install goes on. Its
        // remaining writes (the balance source among them) must not land
        // on top of what the unbind published.
        val turns = BindingTurns()
        val published = mutableListOf<String>()
        turns.begin { stillThisTurn ->
            if (stillThisTurn()) published += "bind: can resume"
            turns.begin { published += "unbind: no balance source" }
            if (stillThisTurn()) published += "bind: old balance source"
        }
        assertEquals(listOf("bind: can resume", "unbind: no balance source"), published)
    }

    @Test
    fun shouldNotLetAnOvertakenBindTouchTheNativeRegistration() {
        // Two binds of one wallet: [0] takes its turn first but reaches the
        // native calls second. The later bind's accounts must stand.
        val turns = BindingTurns()
        val registered = mutableListOf<String>()
        val older = turns.begin { }
        val newer = turns.begin { }
        if (turns.isLatest(newer)) registered += "[1]"
        if (turns.isLatest(older)) registered += "[0]"
        assertEquals(listOf("[1]"), registered)
    }

    @Test
    fun shouldNotStartABindsJobsOnceItsLastWriteWokeAnUnbind() {
        // The bind publishes "is bound", a collector answers with an unbind
        // on the same thread, and the bind's last step goes on. It must not
        // start its jobs, and it must report that it was overtaken.
        val turns = BindingTurns()
        val done = mutableListOf<String>()
        val bind = turns.begin { }
        val finished = turns.finish(bind) { stillThisTurn ->
            done += "bind: is bound"
            turns.begin { done += "unbind" }
            if (stillThisTurn()) done += "bind: jobs started"
        }
        assertFalse(finished)
        assertEquals(listOf("bind: is bound", "unbind"), done)

        // Nothing woken: the jobs start and the bind is the latest.
        val alone = turns.begin { }
        assertTrue(turns.finish(alone) { stillThisTurn -> if (stillThisTurn()) done += "jobs started" })
        assertEquals("jobs started", done.last())
    }

    @Test
    fun shouldShowNoBalanceAfterUnbind() = runTest {
        announce(update(1, 150, accounts = arrayOf(0 to 150)))
        service.unbind()
        assertNull(service.ordinaryBalance(walletId).first())
    }

    @Test
    fun shouldTellACollectorOfTheBoundBalanceThatItIsUnknownAfterUnbind() = runTest {
        // A screen follows `shieldedBalance` from one inner flow to the next.
        val seen = mutableListOf<Long?>()
        val collecting = launch(UnconfinedTestDispatcher(testScheduler)) {
            service.shieldedBalance.flatMapLatest { it }.collect { seen += it }
        }
        service.unbind()
        collecting.cancel()
        // Not an empty flow: the collector is told the balance is not known.
        assertEquals(listOf<Long?>(null), seen)
    }

    @Test
    fun unbindResetsState() {
        service.reduce(
            walletId,
            WalletSyncEvent.ShieldedResult(walletId, true, false, false, 1, 10, 0, 500, null),
        )
        service.unbind()
        val s = service.state.value
        assertEquals(0L, s.totalScanned)
        assertEquals(0, s.syncCountSinceLaunch)
    }

    @Test
    fun bindingFlowsDefaultFalseAndHardUnbindResetsThem() {
        // A fresh service is neither bound nor resumable.
        assertEquals(false, service.isBound.value)
        assertEquals(false, service.canResume.value)
        // A hard unbind (network-switch path) must drive both back to false so
        // a retry is not offered when there is nothing to resume to.
        service.unbind()
        assertEquals(false, service.isBound.value)
        assertEquals(false, service.canResume.value)
    }
}
