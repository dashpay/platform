package org.dashfoundation.example.ui.masternodes

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.MasternodeKeyVerification
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * [TrackedMasternodeDetailViewModel]: the record, the balance and a
 * withdrawal signed with a typed key, including what holds the form and
 * what a change of network does. [FakeCalls] stands in for the SDK; no
 * native library is loaded.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class TrackedMasternodeDetailViewModelTest {

    private val dispatcher = StandardTestDispatcher()

    /** 0.02 DASH. */
    private val balance = 2_000_000_000L

    @Before
    fun setMain() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun resetMain() {
        Dispatchers.resetMain()
    }

    /** A balance source that counts its reads. */
    private class Balances(var answer: Long? = null, var failure: Throwable? = null) {
        val reads = mutableListOf<String>()
        var gate: CompletableDeferred<Unit>? = null
        val read: suspend (String) -> Long? = { id ->
            reads += id
            gate?.await()
            failure?.let { throw it }
            answer
        }
    }

    private fun TestScope.opened(
        calls: FakeCalls = FakeCalls(records = listOf(record(1, "mine"))),
        balances: Balances = Balances(balance),
        manager: Any = Any(),
        sdk: Any = Any(),
        saved: SavedStateHandle = SavedStateHandle(),
    ): TrackedMasternodeDetailViewModel {
        val model = TrackedMasternodeDetailViewModel(saved)
        model.bind(hash(1), manager, TESTNET, calls, sdk, balances.read)
        advanceUntilIdle()
        return model
    }

    /** What Android would hand a new process: a copy of everything [saved] holds. */
    private fun restoredFrom(saved: SavedStateHandle): SavedStateHandle =
        SavedStateHandle(saved.keys().associateWith { saved.get<Any?>(it) })

    /** The form filled for a withdrawal of 0.01 DASH with [key]. */
    private fun TestScope.fill(
        model: TrackedMasternodeDetailViewModel,
        key: String = "cOwnerKeyInWif",
        amount: String = "0.01",
    ) {
        model.openWithdrawForm()
        advanceUntilIdle()
        model.amountText = amount
        model.onKeyTextChange(key)
    }

    private fun unconfirmed() =
        nativeWalletError(42, "the result was not proved", PaymentDelivery.MAYBE_SENT)

    private companion object {
        const val TESTNET = "testnet"
        const val MAINNET = "mainnet"
    }

    // The record.

    /** Rust refuses an owner-key withdrawal until a refresh learned the owner key hash. */
    @Test
    fun shouldReadTheRecordRefreshItOnceAndReadTheBalanceWhenOpened() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1, "mine")))
        calls.refresh = { record(1, "mine", registered = true) }
        val balances = Balances(balance)

        val model = opened(calls, balances)

        assertTrue(model.loaded)
        assertEquals("mine", model.labelText)
        assertEquals(1, calls.refreshes)
        assertTrue("the refreshed record is shown", model.record!!.hasRegistration)
        assertEquals(listOf(MasternodeCredits.identityIdBase58(hash(1))), balances.reads)
        assertEquals(balance, model.balance)
        assertNull(model.balanceError)
        assertNull(model.refreshError)
    }

    /** A rotation or a tab switch binds again to the same manager and SDK: nothing runs again. */
    @Test
    fun shouldDoNothingAgainWhenBoundToTheSameManagerAndSdk() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val balances = Balances(balance)
        val manager = Any()
        val sdk = Any()
        val model = opened(calls, balances, manager, sdk)
        model.labelText = "being typed"

        model.bind(hash(1), manager, TESTNET, calls, sdk, balances.read)
        advanceUntilIdle()

        assertEquals(1, calls.refreshes)
        assertEquals(1, balances.reads.size)
        assertEquals("being typed", model.labelText)
    }

    @Test
    fun shouldSayWhenTheActiveNetworkDoesNotTrackTheMasternode() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(2)))
        val balances = Balances(balance)

        val model = opened(calls, balances)

        assertTrue(model.loaded)
        assertNull(model.record)
        assertEquals(0, calls.refreshes)
        assertTrue(balances.reads.isEmpty())
    }

    /** Only evonodes take part in Platform: a regular masternode has no balance to read. */
    @Test
    fun shouldReadNoBalanceForARegularMasternode() = runTest(dispatcher) {
        val balances = Balances(balance)

        val model = opened(FakeCalls(records = listOf(record(1, isEvonode = false))), balances)

        assertNotNull(model.record)
        assertTrue(balances.reads.isEmpty())
        assertNull(model.balance)
    }

    @Test
    fun shouldKeepTheRecordAndSayWhyWhenARefreshFails() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1, "mine")))
        calls.refreshFailure = DashSdkError.NetworkError("no node answered")

        val model = opened(calls)

        assertEquals("no node answered", model.refreshError)
        assertEquals("mine", model.record!!.label)
        assertFalse(model.refreshing)
        // The balance is still read.
        assertEquals(balance, model.balance)
    }

    @Test
    fun shouldRenameAndShowTheLabelRustKept() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1, "old")))
        val model = opened(calls)

        model.labelText = "new"
        model.rename()
        advanceUntilIdle()
        assertEquals("new", model.record!!.label)
        assertEquals("new", model.labelText)

        // A blank label clears it: Rust decides that, the field shows what it kept.
        model.labelText = "  "
        model.rename()
        advanceUntilIdle()
        assertNull(model.record!!.label)
        assertEquals("", model.labelText)
        assertNull(model.renameError)
    }

    @Test
    fun shouldShowWhyARenameFailedAndKeepWhatWasTyped() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1, "old")))
        calls.labelFailure = DashSdkError.InternalError("failed to persist tracked masternodes")
        val model = opened(calls)

        model.labelText = "new"
        model.rename()
        advanceUntilIdle()

        assertEquals("failed to persist tracked masternodes", model.renameError)
        assertEquals("new", model.labelText)
        assertEquals("old", model.record!!.label)
    }

    @Test
    fun shouldCloseOnceTheMasternodeIsUntracked() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val model = opened(calls)

        model.stopTracking()
        advanceUntilIdle()

        assertTrue(model.stopped)
        assertTrue(calls.records.isEmpty())
    }

    @Test
    fun shouldStayAndSayWhyWhenUntrackingFails() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.untrackFailure = DashSdkError.InternalError("failed to persist tracked masternodes")
        val model = opened(calls)

        model.stopTracking()
        advanceUntilIdle()

        assertFalse(model.stopped)
        assertEquals("failed to persist tracked masternodes", model.stopError)
    }

    // The balance.

    /** Platform answering with no balance is no identity; a failed read is a failure. */
    @Test
    fun shouldTellNoIdentityFromAFailedRead() = runTest(dispatcher) {
        val none = opened(balances = Balances(answer = null))
        assertNull(none.balance)
        assertEquals("This masternode has no Platform identity yet.", none.balanceError)

        val failed = opened(balances = Balances(failure = DashSdkError.NetworkError("no node answered")))
        assertNull(failed.balance)
        assertTrue(failed.balanceError!!.startsWith("Couldn't read the balance."))
        assertTrue(failed.balanceError!!.contains("no node answered"))
    }

    @Test
    fun shouldSayWhenThereIsNoSdkToReadTheBalanceFrom() = runTest(dispatcher) {
        val model = TrackedMasternodeDetailViewModel(SavedStateHandle())
        model.bind(hash(1), Any(), TESTNET, FakeCalls(records = listOf(record(1))), null, null)
        advanceUntilIdle()

        assertNotNull(model.record)
        assertEquals("Platform SDK not ready", model.balanceError)
    }

    // The withdrawal form.

    @Test
    fun shouldStartTheFormFromTheLargestWithdrawalRustAllowsWithNoKey() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val model = opened(calls)

        model.openWithdrawForm()
        advanceUntilIdle()

        assertTrue(model.withdrawFormOpen)
        assertEquals("asked with the balance shown", listOf(balance), calls.amountReads)
        assertEquals("0.016", model.amountText)
        assertEquals(1_600_000_000L, model.amountCredits)
        assertEquals("", model.keyText)
        assertEquals(MasternodeKeyRole.OWNER, model.role)
        // Which keys withdraw is Rust's answer.
        assertEquals(listOf(MasternodeKeyRole.OWNER, MasternodeKeyRole.OWNER_PAYOUT), model.withdrawalRoles)
        assertFalse("no key typed yet", model.canSubmitWithdrawal)
    }

    @Test
    fun shouldKeepSubmitOffForAnAmountOutsideWhatRustAllows() = runTest(dispatcher) {
        val model = opened()
        fill(model)
        assertTrue(model.canSubmitWithdrawal)

        for (refused in listOf("0.0161", "0.0002")) {
            model.amountText = refused
            assertNull(refused, model.amountCredits)
            assertFalse(refused, model.canSubmitWithdrawal)
        }

        model.amountText = "0.016"
        assertTrue(model.canSubmitWithdrawal)
    }

    /** A balance just above the old fixed headroom was offered as a withdrawal of one credit. */
    @Test
    fun shouldOfferNoAmountWhileTheBalanceIsTooSmallToWithdraw() = runTest(dispatcher) {
        val model = opened(balances = Balances(400_000_001L))

        model.openWithdrawForm()
        advanceUntilIdle()
        model.onKeyTextChange("cOwnerKeyInWif")

        assertEquals("", model.amountText)
        assertNull(model.withdrawalAmounts!!.maximum)
        assertFalse(model.canSubmitWithdrawal)
    }

    /** The form can be opened while a balance read runs: it must not keep the old balance's amounts. */
    @Test
    fun shouldFollowABalanceReadWhileTheFormIsOpen() = runTest(dispatcher) {
        val balances = Balances(balance)
        val model = opened(balances = balances)
        balances.gate = CompletableDeferred()
        balances.answer = 1_000_000_000L
        model.refreshBalance()
        fill(model)

        balances.gate!!.complete(Unit)
        advanceUntilIdle()

        assertEquals(600_000_000L, model.withdrawalAmounts!!.maximum)
        assertEquals("what was typed stays", "0.01", model.amountText)
        assertFalse(model.canSubmitWithdrawal)
    }

    /** The balance was read: a failure of the local call is the form's, not the balance's. */
    @Test
    fun shouldSayInTheFormWhyTheAmountsAreNotKnown() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.amounts = { throw DashSdkError.InternalError("no such manager") }
        val model = opened(calls)

        fill(model)

        assertEquals("no such manager", model.withdrawError)
        assertNull(model.balanceError)
        assertEquals(balance, model.balance)
        assertFalse(model.canSubmitWithdrawal)
    }

    @Test
    fun shouldKeepSubmitOffForARoleRustDoesNotLetWithdraw() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.roles = listOf(MasternodeKeyRole.OWNER_PAYOUT)
        val model = opened(calls)

        fill(model)

        // The form moved to a role that can withdraw.
        assertEquals(MasternodeKeyRole.OWNER_PAYOUT, model.role)
        model.role = MasternodeKeyRole.VOTING
        assertFalse(model.canSubmitWithdrawal)
    }

    /** After success the balance shown is the one the call returned. */
    @Test
    fun shouldShowTheBalanceTheWithdrawalReturnedAndCloseTheForm() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.withdraw = { 900_000_000L }
        val balances = Balances(balance)
        val model = opened(calls, balances)
        fill(model)

        model.withdraw()
        assertTrue(model.withdrawing)
        advanceUntilIdle()

        assertEquals(
            listOf(WithdrawCall(1_000_000_000L, MasternodeKeyRole.OWNER, "cOwnerKeyInWif", null)),
            calls.withdrawals,
        )
        assertEquals(900_000_000L, model.balance)
        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. " +
                "Arrives at the address: 0.0097264 DASH. New balance: 0.009 DASH",
            model.withdrawResult,
        )
        assertFalse(model.withdrawFormOpen)
        assertFalse(model.withdrawing)
        assertNull(model.withdrawError)
        assertFalse(model.outcomeUnconfirmed)
        assertEquals("the key is gone after the call", "", model.keyText)
        assertEquals("no balance read replaced what the call returned", 1, balances.reads.size)
    }

    /** A payout Rust cannot name hides nothing else of a withdrawal that succeeded. */
    @Test
    fun shouldShowTheResultWithoutAPayoutRustCannotName() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.withdraw = { 900_000_000L }
        calls.payout = { error("no manager") }
        val model = opened(calls)
        fill(model)

        assertNull(model.withdrawalPayout(1_000_000_000L))
        model.withdraw()
        advanceUntilIdle()

        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.01 DASH. New balance: 0.009 DASH",
            model.withdrawResult,
        )
        assertFalse(model.outcomeUnconfirmed)
    }

    /** The owner key pays the registered payout address: no destination goes with it. */
    @Test
    fun shouldSendADestinationOnlyWithThePayoutAddressKey() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.withdraw = { balance }
        val model = opened(calls)

        fill(model)
        model.destinationText = "yTypedBeforeSwitchingRole"
        model.withdraw()
        advanceUntilIdle()

        fill(model, key = "cPayoutKey")
        model.role = MasternodeKeyRole.OWNER_PAYOUT
        model.destinationText = "  yDestination  "
        model.withdraw()
        advanceUntilIdle()

        fill(model, key = "cPayoutKey")
        model.role = MasternodeKeyRole.OWNER_PAYOUT
        model.destinationText = "   "
        model.withdraw()
        advanceUntilIdle()

        assertEquals(
            listOf(
                WithdrawCall(1_000_000_000L, MasternodeKeyRole.OWNER, "cOwnerKeyInWif", null),
                WithdrawCall(1_000_000_000L, MasternodeKeyRole.OWNER_PAYOUT, "cPayoutKey", "yDestination"),
                WithdrawCall(1_000_000_000L, MasternodeKeyRole.OWNER_PAYOUT, "cPayoutKey", null),
            ),
            calls.withdrawals,
        )
    }

    /**
     * Text that is not a key, or a WIF of another network, is refused by the
     * SDK's local key check before the withdrawal is submitted: the form
     * says nothing was sent, is not held, and takes a corrected key at once.
     */
    @Test
    fun shouldStopAtTheKeyCheckWithNothingSentAndNoHold() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.verifyKey = { _, key ->
            if (key == "mistyped") throw nativeWalletError(2, "not a valid private key", delivery = null)
            MasternodeKeyVerification.MATCHES
        }
        calls.withdraw = { 900_000_000L }
        val balances = Balances(balance)
        val model = opened(calls, balances)
        fill(model, key = "mistyped")

        model.withdraw()
        advanceUntilIdle()

        assertEquals(listOf(MasternodeKeyRole.OWNER to "mistyped"), calls.keyChecks)
        assertTrue("the withdrawal was never submitted", calls.withdrawals.isEmpty())
        assertEquals("Nothing was sent. not a valid private key", model.withdrawError)
        assertFalse("nothing is held", model.outcomeUnconfirmed)
        assertFalse(model.withdrawing)
        assertTrue(model.withdrawFormOpen)
        assertEquals("the key is gone after an attempt the check stopped", "", model.keyText)
        assertEquals(balance, model.balance)
        assertFalse("only the key is missing", model.withdrawalBlocked)

        model.onKeyTextChange("cOwnerKeyInWif")
        assertTrue(model.canSubmitWithdrawal)
        model.withdraw()
        advanceUntilIdle()

        assertEquals(1, calls.withdrawals.size)
        assertEquals(900_000_000L, model.balance)
        assertNull(model.withdrawError)
        assertEquals("no balance read was needed in between", 1, balances.reads.size)
    }

    /** Only a throw of the check stops the withdrawal: its verdict is not used. */
    @Test
    fun shouldSubmitWhateverVerdictTheKeyCheckAnswers() = runTest(dispatcher) {
        for (verdict in MasternodeKeyVerification.entries) {
            val calls = FakeCalls(records = listOf(record(1)))
            calls.verifyKey = { _, _ -> verdict }
            calls.withdraw = { 900_000_000L }
            val model = opened(calls)
            fill(model)
            model.role = MasternodeKeyRole.OWNER_PAYOUT

            model.withdraw()
            advanceUntilIdle()

            assertEquals(listOf(MasternodeKeyRole.OWNER_PAYOUT to "cOwnerKeyInWif"), calls.keyChecks)
            assertEquals("$verdict", 1, calls.withdrawals.size)
            assertEquals(900_000_000L, model.balance)
        }
    }

    /**
     * A key that is not the chosen role's is refused by the withdraw call
     * itself, which Rust classes as not sent: an ordinary error, no hold,
     * and a corrected key can be submitted at once.
     */
    @Test
    fun shouldNotHoldAfterAWithdrawalRustClassedAsNotSent() = runTest(dispatcher) {
        val refusal =
            nativeWalletError(2, "this key does not match the masternode's owner key", PaymentDelivery.NOT_SENT)
        val calls = FakeCalls(records = listOf(record(1)))
        var attempt = 0
        calls.withdraw = { if (attempt++ == 0) throw refusal else 900_000_000L }
        val model = opened(calls)
        fill(model, key = "cAnotherKey")

        model.withdraw()
        advanceUntilIdle()

        assertEquals(refusal.message, model.withdrawError)
        assertFalse("nothing is held", model.outcomeUnconfirmed)
        assertTrue(model.withdrawFormOpen)
        assertEquals("the key is gone after a failed attempt too", "", model.keyText)
        assertFalse("only the key is missing", model.withdrawalBlocked)

        model.onKeyTextChange("cOwnerKeyInWif")
        assertTrue(model.canSubmitWithdrawal)
        model.withdraw()
        advanceUntilIdle()

        assertEquals(2, calls.withdrawals.size)
        assertEquals(900_000_000L, model.balance)
        assertNull(model.withdrawError)
    }

    /**
     * An error of the withdraw call with no class holds the form, whatever
     * its code and text say: the result of a paid call Rust could not hand
     * back arrives that way, so the withdrawal may have been sent.
     */
    @Test
    fun shouldHoldAfterAWithdrawalErrorWithNoClass() = runTest(dispatcher) {
        for (failure in listOf<Throwable>(
            nativeWalletError(2, "not a valid private key", delivery = null),
            RuntimeException("Rust panic in dash_sdk_jni"),
        )) {
            val calls = FakeCalls(records = listOf(record(1)))
            calls.withdraw = { throw failure }
            val balances = Balances(balance)
            val model = opened(calls, balances)
            fill(model)

            model.withdraw()
            advanceUntilIdle()

            assertTrue(model.outcomeUnconfirmed)
            assertTrue(model.withdrawError!!.startsWith(MasternodeCredits.UNCONFIRMED_NOTE))
            assertEquals("", model.keyText)
            model.onKeyTextChange("cOwnerKeyInWif")
            assertFalse(model.canSubmitWithdrawal)
            model.withdraw()
            advanceUntilIdle()
            assertEquals("no second withdrawal was submitted", 1, calls.withdrawals.size)

            // No balance read releases it.
            balances.answer = 900_000_000L
            model.refreshBalance()
            advanceUntilIdle()
            assertTrue(model.outcomeUnconfirmed)
        }
    }

    /** A key check answered after the network changed submits nothing and shows nothing. */
    @Test
    fun shouldDropAKeyCheckOfThePreviousNetwork() = runTest(dispatcher) {
        val testnet = FakeCalls(records = listOf(record(1)))
        val gate = CompletableDeferred<Unit>()
        testnet.verifyKeyGate = gate
        val model = opened(testnet)
        fill(model)
        model.withdraw()
        advanceUntilIdle()
        assertTrue(model.withdrawing)

        model.bind(hash(1), Any(), MAINNET, FakeCalls(records = listOf(record(1))), Any(), Balances(770_000_000L).read)
        advanceUntilIdle()
        gate.complete(Unit)
        advanceUntilIdle()

        assertTrue("nothing was submitted on the previous network", testnet.withdrawals.isEmpty())
        assertNull(model.withdrawError)
        assertFalse(model.withdrawing)
        assertEquals(770_000_000L, model.balance)

        // Nothing was sent, so nothing is held on the network it was typed for either.
        model.bind(hash(1), Any(), TESTNET, testnet, Any(), Balances(balance).read)
        advanceUntilIdle()
        assertFalse(model.outcomeUnconfirmed)
    }

    /** A model whose withdrawal of 0.01 DASH ended with code 42, the form closed. */
    private fun TestScope.heldAfterAnUnconfirmedWithdrawal(
        calls: FakeCalls,
        balances: Balances,
        saved: SavedStateHandle = SavedStateHandle(),
        manager: Any = Any(),
        sdk: Any = Any(),
    ): TrackedMasternodeDetailViewModel {
        calls.withdraw = { throw unconfirmed() }
        val model = opened(calls, balances, manager, sdk, saved)
        fill(model)
        model.withdraw()
        advanceUntilIdle()
        model.closeWithdrawForm()
        return model
    }

    /** Code 42: the withdrawal may have executed, so none is submitted while the form is held. */
    @Test
    fun shouldHoldTheFormAfterAnUnconfirmedWithdrawal() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.withdraw = { throw unconfirmed() }
        val balances = Balances(balance)
        val model = opened(calls, balances)
        assertNull(model.heldWithdrawal)
        assertNull(model.heldBalancesText)
        fill(model)

        model.withdraw()
        advanceUntilIdle()

        assertTrue(model.outcomeUnconfirmed)
        assertTrue(model.withdrawError!!.startsWith(MasternodeCredits.UNCONFIRMED_NOTE))
        assertTrue(model.withdrawError!!.contains("the result was not proved"))
        assertEquals("", model.keyText)
        // A hold the person may release after checking: no lock to resume.
        assertTrue(model.heldWithdrawal!!.releasableAfterReconciliation)
        // No balance was read since: only the one it was submitted on is shown.
        assertEquals("Balance when submitted: 0.02 DASH.", model.heldBalancesText)
        // The form holds whatever is typed into it.
        model.onKeyTextChange("cOwnerKeyInWif")
        assertFalse(model.canSubmitWithdrawal)
        model.withdraw()
        advanceUntilIdle()
        assertEquals("no second withdrawal was submitted", 1, calls.withdrawals.size)

        // Its text outlives the form: closing and reopening settles nothing.
        model.closeWithdrawForm()
        assertFalse(model.withdrawFormOpen)
        assertEquals("", model.keyText)
        assertNotNull(model.withdrawError)
        model.openWithdrawForm()
        advanceUntilIdle()
        assertTrue(model.outcomeUnconfirmed)
        assertNotNull(model.withdrawError)
    }

    /**
     * No balance read releases a held withdrawal: a balance changes for
     * other reasons too (credits the evonode earns, another withdrawal or a
     * transfer from the same identity), so the same, a lower and a higher
     * balance all leave the hold and its text as they are, and a failed read
     * does too. A read that succeeds only shows the balance beside the one
     * the withdrawal was submitted on.
     */
    @Test
    fun shouldNotReleaseTheHoldOnAnyBalanceRead() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val balances = Balances(balance)
        val model = heldAfterAnUnconfirmedWithdrawal(calls, balances)
        val heldText = model.withdrawError!!

        fun assertStillHeld(what: String) {
            assertTrue(what, model.outcomeUnconfirmed)
            assertEquals(what, heldText, model.withdrawError)
            assertNotNull(what, model.heldWithdrawal)
            assertTrue(what, model.withdrawalBlocked)
        }

        // The same balance.
        model.refreshBalance()
        advanceUntilIdle()
        assertStillHeld("the same balance")
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.02 DASH.", model.heldBalancesText)

        // A lower one, by the amount of the withdrawal even.
        balances.answer = balance - 1_000_000_000L
        model.refreshBalance()
        advanceUntilIdle()
        assertStillHeld("a lower balance")
        assertEquals(balance - 1_000_000_000L, model.balance)
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.01 DASH.", model.heldBalancesText)

        // A higher one.
        balances.answer = balance + 500_000_000L
        model.refreshBalance()
        advanceUntilIdle()
        assertStillHeld("a higher balance")
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.025 DASH.", model.heldBalancesText)

        // A failed read changes nothing; there is no balance to show beside the submitted one.
        balances.failure = DashSdkError.NetworkError("no node answered")
        model.refreshBalance()
        advanceUntilIdle()
        assertStillHeld("a failed read")
        assertNull(model.balance)
        assertEquals("Balance when submitted: 0.02 DASH.", model.heldBalancesText)

        // Neither does a read that finds no identity.
        balances.failure = null
        balances.answer = null
        model.refreshBalance()
        advanceUntilIdle()
        assertStillHeld("no identity found")

        // The form stays unsubmittable, whatever is typed.
        balances.answer = balance - 1_000_000_000L
        model.refreshBalance()
        advanceUntilIdle()
        fill(model, amount = "0.004")
        assertFalse(model.canSubmitWithdrawal)
        model.withdraw()
        advanceUntilIdle()
        assertEquals("no second withdrawal was submitted", 1, calls.withdrawals.size)
        assertEquals("no second key check either", 1, calls.keyChecks.size)
    }

    /** The person checked the withdrawal and releases the hold: its text goes and the form submits again. */
    @Test
    fun shouldClearTheHoldAndEnableTheFormWhenReleased() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val balances = Balances(balance)
        val saved = SavedStateHandle()
        val model = heldAfterAnUnconfirmedWithdrawal(calls, balances, saved)
        assertFalse("the hold is in the saved state", saved.keys().isEmpty())

        model.releaseHold()

        assertFalse(model.outcomeUnconfirmed)
        assertNull(model.withdrawError)
        assertNull(model.heldWithdrawal)
        assertNull(model.heldBalancesText)
        assertFalse(model.withdrawalBlocked)
        assertTrue("nothing of it stays saved", saved.keys().isEmpty())
        assertEquals("releasing sends nothing", 1, calls.withdrawals.size)
        assertEquals("and reads nothing", 1, balances.reads.size)

        calls.withdraw = { 900_000_000L }
        fill(model)
        assertTrue(model.canSubmitWithdrawal)
        model.withdraw()
        advanceUntilIdle()
        assertEquals(2, calls.withdrawals.size)
        assertEquals(900_000_000L, model.balance)

        // Releasing with nothing held does nothing.
        model.releaseHold()
        assertNull(model.withdrawError)
    }

    /** A hold is not released while a withdrawal runs. */
    @Test
    fun shouldNotReleaseWhileAnAttemptRuns() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val gate = CompletableDeferred<Unit>()
        calls.withdrawGate = gate
        calls.withdraw = { throw unconfirmed() }
        val model = opened(calls)
        fill(model)
        model.withdraw()
        advanceUntilIdle()
        assertTrue(model.withdrawing)

        model.releaseHold()
        gate.complete(Unit)
        advanceUntilIdle()

        assertTrue(model.outcomeUnconfirmed)
    }

    /**
     * The hold outlives the process: a view model built again from the same
     * saved state holds the form with the same text and the balance the
     * withdrawal was submitted on, and only a release clears it.
     */
    @Test
    fun shouldKeepTheHoldInANewProcess() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val saved = SavedStateHandle()
        val first = heldAfterAnUnconfirmedWithdrawal(calls, Balances(balance), saved)
        val heldText = first.withdrawError!!

        val restoredState = restoredFrom(saved)
        val balances = Balances(balance - 1_000_000_000L)
        val restored = opened(FakeCalls(records = listOf(record(1))), balances, saved = restoredState)

        assertTrue(restored.outcomeUnconfirmed)
        assertEquals(heldText, restored.withdrawError)
        // The screen read the balance when it opened; it informs and releases nothing.
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.01 DASH.", restored.heldBalancesText)
        fill(restored, amount = "0.004")
        assertFalse(restored.canSubmitWithdrawal)
        restored.closeWithdrawForm()

        // Released there, a third process holds nothing.
        restored.releaseHold()
        assertFalse(restored.outcomeUnconfirmed)
        val third = opened(FakeCalls(records = listOf(record(1))), Balances(balance), saved = restoredFrom(restoredState))
        assertFalse(third.outcomeUnconfirmed)
        assertNull(third.withdrawError)
    }

    /**
     * A process ended while a withdrawal ran never saw its outcome: the next
     * one holds the form and says so. A withdrawal that came back, sent or
     * refused before anything was sent, leaves nothing saved.
     */
    @Test
    fun shouldHoldAWithdrawalTheProcessEndedIn() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        calls.withdrawGate = CompletableDeferred()
        val saved = SavedStateHandle()
        val model = opened(calls, saved = saved)
        fill(model)
        model.withdraw()
        advanceUntilIdle()
        assertTrue(model.withdrawing)

        // The process ends here; the call never returns to it.
        val restored = opened(FakeCalls(records = listOf(record(1))), Balances(balance), saved = restoredFrom(saved))

        assertTrue(restored.outcomeUnconfirmed)
        assertEquals(MasternodeCredits.OUTCOME_NOT_RECEIVED_TEXT, restored.withdrawError)
        assertTrue(restored.withdrawError!!.endsWith("The app was closed before the outcome was known."))
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.02 DASH.", restored.heldBalancesText)
        assertFalse(restored.withdrawing)

        // Nothing is left saved once a withdrawal returned.
        for (outcome in listOf<() -> Long>(
            { 900_000_000L },
            { throw nativeWalletError(2, "this key does not match", PaymentDelivery.NOT_SENT) },
        )) {
            val returned = FakeCalls(records = listOf(record(1)))
            returned.withdraw = { outcome() }
            val state = SavedStateHandle()
            val done = opened(returned, saved = state)
            fill(done)
            done.withdraw()
            advanceUntilIdle()
            assertTrue(state.keys().isEmpty())
        }
        // Nor by an attempt the local key check stopped.
        val stopped = FakeCalls(records = listOf(record(1)))
        stopped.verifyKey = { _, _ -> throw nativeWalletError(2, "not a valid private key", delivery = null) }
        val state = SavedStateHandle()
        val checked = opened(stopped, saved = state)
        fill(checked)
        checked.withdraw()
        advanceUntilIdle()
        assertTrue(state.keys().isEmpty())
    }

    /**
     * Only the hold, its text and the balance at submission are saved: the
     * typed key, the amount and the destination are in no saved value, while
     * the attempt runs or after it.
     */
    @Test
    fun shouldNeverSaveTheKey() = runTest(dispatcher) {
        val key = "cSecretPayoutKeyInWif"
        val destination = "yDestinationAddress"
        val calls = FakeCalls(records = listOf(record(1)))
        val gate = CompletableDeferred<Unit>()
        calls.withdrawGate = gate
        calls.withdraw = { throw unconfirmed() }
        val saved = SavedStateHandle()
        val model = opened(calls, saved = saved)

        fun assertNothingSecretIsSaved(whenText: String) {
            assertFalse(whenText, saved.keys().isEmpty())
            for (name in saved.keys()) {
                val value = saved.get<Any?>(name)?.toString().orEmpty()
                assertFalse("$whenText: $name holds the key", value.contains(key))
                assertFalse("$whenText: $name holds the destination", value.contains(destination))
                assertFalse("$whenText: $name names the key", name.contains("key", ignoreCase = true))
            }
            assertEquals(
                whenText,
                setOf(
                    "withdrawalHold.testnet",
                    "withdrawalHoldText.testnet",
                    "withdrawalHoldSubmittedBalance.testnet",
                ),
                saved.keys(),
            )
        }

        fill(model, key = key)
        model.role = MasternodeKeyRole.OWNER_PAYOUT
        model.destinationText = destination
        assertTrue("typing saves nothing", saved.keys().isEmpty())
        model.withdraw()
        advanceUntilIdle()
        assertNothingSecretIsSaved("while the withdrawal runs")

        gate.complete(Unit)
        advanceUntilIdle()
        assertTrue(model.outcomeUnconfirmed)
        assertNothingSecretIsSaved("once it is held")
        assertEquals("2000000000", saved.get<String>("withdrawalHoldSubmittedBalance.testnet"))
    }

    /** The form cannot be closed while a withdrawal runs, and the key field does not change. */
    @Test
    fun shouldNotCloseTheFormWhileAWithdrawalRuns() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val gate = CompletableDeferred<Unit>()
        calls.withdrawGate = gate
        calls.withdraw = { 900_000_000L }
        val balances = Balances(balance)
        val model = opened(calls, balances)
        fill(model)

        model.withdraw()
        advanceUntilIdle()
        assertTrue(model.withdrawing)

        model.closeWithdrawForm()
        assertTrue(model.withdrawFormOpen)
        model.withdraw()
        model.stopTracking()
        model.refreshBalance()
        advanceUntilIdle()
        assertEquals("one withdrawal", 1, calls.withdrawals.size)
        assertEquals("no balance read overlaps it", 1, balances.reads.size)
        assertEquals(1, calls.records.size)

        gate.complete(Unit)
        advanceUntilIdle()
        assertFalse(model.withdrawing)
        assertFalse(model.withdrawFormOpen)
        assertEquals(900_000_000L, model.balance)
    }

    @Test
    fun shouldForgetTheKeyWhenTheFormClosesAndWhenTheScreenLeaves() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val balances = Balances(balance)
        val manager = Any()
        val sdk = Any()
        val model = opened(calls, balances, manager, sdk)
        fill(model)
        model.closeWithdrawForm()
        assertEquals("", model.keyText)

        fill(model)
        model.screenLeft()
        assertEquals("", model.keyText)
        model.bind(hash(1), manager, TESTNET, calls, sdk, balances.read)
        advanceUntilIdle()

        // A form opened again starts without one.
        model.onKeyTextChange("cOwnerKeyInWif")
        model.closeWithdrawForm()
        model.openWithdrawForm()
        advanceUntilIdle()
        assertEquals("", model.keyText)
    }

    /**
     * An unknown outcome is kept while the screen is away (a rotation, a tab
     * switch): only a release ends it, not leaving and coming back.
     */
    @Test
    fun shouldKeepTheHoldWhileTheScreenIsAway() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val balances = Balances(balance)
        val manager = Any()
        val sdk = Any()
        val model = heldAfterAnUnconfirmedWithdrawal(calls, balances, manager = manager, sdk = sdk)
        val heldText = model.withdrawError

        model.screenLeft()
        model.bind(hash(1), manager, TESTNET, calls, sdk, balances.read)
        advanceUntilIdle()

        assertTrue(model.outcomeUnconfirmed)
        assertEquals(heldText, model.withdrawError)
        assertEquals("nothing was read again", 1, balances.reads.size)
        model.releaseHold()
        assertFalse(model.outcomeUnconfirmed)
    }

    // A change of network.

    /** Record, balance, errors, the hold and what was typed belong to the network they were read on. */
    @Test
    fun shouldResetEverythingWhenTheManagerOrTheSdkChanges() = runTest(dispatcher) {
        val testnet = FakeCalls(records = listOf(record(1, "testnet node")))
        testnet.withdraw = { throw unconfirmed() }
        testnet.refreshFailure = DashSdkError.NetworkError("no node answered")
        val model = opened(testnet)
        fill(model)
        model.withdraw()
        advanceUntilIdle()
        model.onKeyTextChange("cTypedAgain")
        assertTrue(model.outcomeUnconfirmed)
        assertNotNull(model.refreshError)

        // The same masternode hash is tracked on the other network too.
        val mainnet = FakeCalls(records = listOf(record(1, "mainnet node")))
        val mainnetBalances = Balances(770_000_000L)
        model.bind(hash(1), Any(), MAINNET, mainnet, Any(), mainnetBalances.read)
        assertNull("the old record is gone before the new one is read", model.record)
        assertNull(model.balance)
        advanceUntilIdle()

        assertEquals("mainnet node", model.record!!.label)
        assertEquals("mainnet node", model.labelText)
        assertEquals(770_000_000L, model.balance)
        assertFalse("the hold belongs to the other network's record", model.outcomeUnconfirmed)
        assertNull(model.withdrawError)
        assertNull(model.heldWithdrawal)
        assertNull(model.heldBalancesText)
        assertNull(model.withdrawResult)
        assertNull(model.refreshError)
        assertFalse(model.withdrawFormOpen)
        assertEquals("", model.keyText)
        assertEquals(1, mainnet.refreshes)
        // Nothing is held here, so a withdrawal of this network's masternode can be submitted.
        mainnet.withdraw = { 7L }
        fill(model, amount = "0.003")
        assertTrue(model.canSubmitWithdrawal)
        model.closeWithdrawForm()

        // A new SDK alone resets the screen too.
        val later = Balances(5L)
        val manager = Any()
        model.bind(hash(1), manager, MAINNET, mainnet, Any(), later.read)
        advanceUntilIdle()
        assertEquals(5L, model.balance)
    }

    /**
     * A manager or an SDK built again for the same network resets the screen
     * and reads the record and the balance again, and the withdrawal held
     * for that network is still held.
     */
    @Test
    fun shouldKeepTheHoldWhenTheManagerIsReplacedOnTheSameNetwork() = runTest(dispatcher) {
        val calls = FakeCalls(records = listOf(record(1)))
        val model = heldAfterAnUnconfirmedWithdrawal(calls, Balances(balance))
        val heldText = model.withdrawError

        val rebuilt = Balances(balance - 1_000_000_000L)
        model.bind(hash(1), Any(), TESTNET, FakeCalls(records = listOf(record(1))), Any(), rebuilt.read)
        advanceUntilIdle()

        assertEquals(1, rebuilt.reads.size)
        assertTrue(model.outcomeUnconfirmed)
        assertEquals(heldText, model.withdrawError)
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.01 DASH.", model.heldBalancesText)
    }

    /**
     * A change of network does not release a held withdrawal: the hold is
     * kept for its own network and is back, with its text, when that network
     * is shown again. Only a release ends it.
     */
    @Test
    fun shouldShowTheHoldAgainWhenItsNetworkIsBoundAgain() = runTest(dispatcher) {
        val testnet = FakeCalls(records = listOf(record(1)))
        val saved = SavedStateHandle()
        val model = heldAfterAnUnconfirmedWithdrawal(testnet, Balances(balance), saved)
        val heldText = model.withdrawError

        model.bind(hash(1), Any(), MAINNET, FakeCalls(records = listOf(record(1))), Any(), Balances(770_000_000L).read)
        advanceUntilIdle()
        assertFalse(model.outcomeUnconfirmed)
        // Releasing here releases nothing of the other network.
        model.releaseHold()

        model.bind(hash(1), Any(), TESTNET, testnet, Any(), Balances(balance).read)
        advanceUntilIdle()

        assertTrue(model.outcomeUnconfirmed)
        assertEquals(heldText, model.withdrawError)
        assertEquals("Balance when submitted: 0.02 DASH. Balance now: 0.02 DASH.", model.heldBalancesText)
        fill(model)
        assertFalse(model.canSubmitWithdrawal)
        model.closeWithdrawForm()

        // A new process on the other network holds nothing, and on this one it does.
        val elsewhere = TrackedMasternodeDetailViewModel(restoredFrom(saved))
        elsewhere.bind(hash(1), Any(), MAINNET, FakeCalls(records = listOf(record(1))), Any(), Balances(770_000_000L).read)
        advanceUntilIdle()
        assertFalse(elsewhere.outcomeUnconfirmed)
        assertTrue(opened(FakeCalls(records = listOf(record(1))), saved = restoredFrom(saved)).outcomeUnconfirmed)
    }

    /**
     * A withdrawal answered after the network changed is not shown for the
     * new network: its result and its balance are dropped. Until it returns
     * the screen stays busy and reads no balance, and the balance is read
     * once it has returned. An outcome that is not known is still held, for
     * the network the withdrawal was submitted on.
     */
    @Test
    fun shouldDropAWithdrawalResultOfThePreviousNetwork() = runTest(dispatcher) {
        for ((outcome, heldOnTestnet) in listOf<Pair<() -> Long, Boolean>>(
            { 900_000_000L } to false,
            { throw unconfirmed() } to true,
        )) {
            val testnet = FakeCalls(records = listOf(record(1)))
            val gate = CompletableDeferred<Unit>()
            testnet.withdrawGate = gate
            testnet.withdraw = { outcome() }
            val model = opened(testnet)
            fill(model)
            model.withdraw()
            advanceUntilIdle()
            assertTrue(model.withdrawing)

            val mainnet = FakeCalls(records = listOf(record(1, "mainnet node")))
            val mainnetBalances = Balances(770_000_000L)
            model.bind(hash(1), Any(), MAINNET, mainnet, Any(), mainnetBalances.read)
            advanceUntilIdle()
            assertEquals("mainnet node", model.record!!.label)
            assertTrue("busy until the submitted withdrawal returns", model.withdrawing)
            assertFalse("a withdrawal that still runs is not held yet", model.outcomeUnconfirmed)
            assertTrue("no balance is read while it runs", mainnetBalances.reads.isEmpty())
            assertNull(model.balance)
            model.refreshBalance()
            model.openWithdrawForm()
            advanceUntilIdle()
            assertTrue(mainnetBalances.reads.isEmpty())
            assertFalse(model.canSubmitWithdrawal)

            gate.complete(Unit)
            advanceUntilIdle()

            assertFalse(model.withdrawing)
            assertEquals("read once the withdrawal returned", 1, mainnetBalances.reads.size)
            assertEquals(770_000_000L, model.balance)
            assertNull(model.withdrawResult)
            assertNull(model.withdrawError)
            assertFalse("nothing of it is shown for the new network", model.outcomeUnconfirmed)
            assertEquals("", model.keyText)

            // Back on the network it was submitted on.
            model.bind(hash(1), Any(), TESTNET, testnet, Any(), Balances(balance).read)
            advanceUntilIdle()
            assertEquals(heldOnTestnet, model.outcomeUnconfirmed)
            assertEquals(heldOnTestnet, model.withdrawError != null)
        }
    }

    /** A balance read answered after the network changed is dropped as well. */
    @Test
    fun shouldDropABalanceOfThePreviousNetwork() = runTest(dispatcher) {
        val testnetBalances = Balances(balance)
        val gate = CompletableDeferred<Unit>()
        testnetBalances.gate = gate
        val model = TrackedMasternodeDetailViewModel(SavedStateHandle())
        model.bind(hash(1), Any(), TESTNET, FakeCalls(records = listOf(record(1))), Any(), testnetBalances.read)
        advanceUntilIdle()
        assertTrue(model.balanceLoading)

        model.bind(hash(1), Any(), TESTNET, FakeCalls(records = listOf(record(1))), Any(), Balances(770_000_000L).read)
        advanceUntilIdle()
        assertEquals(770_000_000L, model.balance)
        gate.complete(Unit)
        advanceUntilIdle()

        assertEquals(770_000_000L, model.balance)
        assertFalse(model.balanceLoading)
    }

    @Test
    fun shouldWaitWithoutAManager() = runTest(dispatcher) {
        val model = TrackedMasternodeDetailViewModel(SavedStateHandle())
        model.bind(hash(1), null, null, null, null, null)
        advanceUntilIdle()

        assertFalse(model.loaded)
        assertNull(model.record)
        model.openWithdrawForm()
        assertFalse(model.withdrawFormOpen)
    }
}
