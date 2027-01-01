package org.dashfoundation.example.ui.masternodes

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.example.ui.components.WithdrawalPayoutText
import org.dashfoundation.example.util.KeyLimitsFormatting
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.PaymentRecovery

/**
 * The state of [TrackedMasternodeDetailScreen]: one tracked masternode's
 * record, its label, the claimable balance of its owner identity and a
 * withdrawal of it signed with a key the person types.
 *
 * Everything here belongs to one wallet manager and one SDK, which are one
 * network. When the screen is bound to another ([bind]) all of it is reset,
 * the typed key included, and an answer to a call
 * made on the previous one is dropped instead of being shown for a network
 * it does not belong to. One thing outlives the change: while a withdrawal
 * already submitted has not returned, [withdrawing] stays set, so no balance
 * is read and no withdrawal is offered until it has, and the balance is read
 * once it returns.
 *
 * A withdrawal whose outcome is not known holds the form
 * ([outcomeUnconfirmed]) until the person releases it ([releaseHold]). The
 * hold, its text and the balance the withdrawal was submitted on are kept in
 * [saved] under the network they belong to, as `PaymentFormViewModel` keeps
 * a payment's, so they survive the process being ended; nothing else is
 * saved. A hold is shown only while its own network is bound: a change of
 * network resets the screen and shows the new network's hold, if it has one.
 *
 * The typed key ([keyText]) lives in this object's memory only: never in
 * saved state, a store, a log or the clipboard. It is cleared when the one
 * attempt it was typed for ends, whatever the outcome and also when the
 * SDK's local key check stopped it, when the form closes, when the manager
 * changes and when the screen leaves.
 */
internal class TrackedMasternodeDetailViewModel(private val saved: SavedStateHandle) : ViewModel() {

    /** False until the tracked list was read once for the bound manager, and while there is none. */
    var loaded by mutableStateOf(false)
        private set

    /** Null when the active network does not track this masternode. */
    var record by mutableStateOf<PlatformMasternode?>(null)
        private set
    var refreshing by mutableStateOf(false)
        private set
    var refreshError by mutableStateOf<String?>(null)
        private set

    var labelText by mutableStateOf("")
    var renaming by mutableStateOf(false)
        private set
    var renameError by mutableStateOf<String?>(null)
        private set

    var stopping by mutableStateOf(false)
        private set
    var stopError by mutableStateOf<String?>(null)
        private set

    /** Set once the masternode was untracked: the screen then closes. */
    var stopped by mutableStateOf(false)
        private set

    /** The owner identity's credits as last read, or as the last withdrawal returned them. */
    var balance by mutableStateOf<Long?>(null)
        private set
    var balanceLoading by mutableStateOf(false)
        private set
    var balanceError by mutableStateOf<String?>(null)
        private set

    var withdrawFormOpen by mutableStateOf(false)
        private set
    /** An attempt runs: its local key check, or the withdrawal it submitted. */
    var withdrawing by mutableStateOf(false)
        private set
    var withdrawError by mutableStateOf<String?>(null)
        private set
    var withdrawResult by mutableStateOf<String?>(null)
        private set

    /**
     * A withdrawal's outcome is not known: it may have executed, so none is
     * submitted while this is set. Never cleared automatically: no balance
     * read settles it, since a balance changes for other reasons too
     * (credits the evonode earns, another withdrawal or a transfer from the
     * same identity). The person checks whether the withdrawal went through
     * and releases the hold ([releaseHold]). It belongs to the network the
     * withdrawal was submitted on: bound to another network the screen does
     * not show it, and shows it again when that network is bound again.
     * Read from [saved] whenever a manager is bound ([adoptHold]), so a new
     * process holds what the last one held, a withdrawal the process ended
     * in included.
     */
    var outcomeUnconfirmed by mutableStateOf(false)
        private set

    /** The balance the form held when the withdrawal [outcomeUnconfirmed] is about was submitted. */
    private var heldSubmittedBalance by mutableStateOf<Long?>(null)

    /** Whether a balance was read since the hold began: only then is there a "now" to show beside it. */
    private var balanceReadSinceHold by mutableStateOf(false)

    /**
     * While a withdrawal is held: the balance it was submitted on and the
     * one last read since, to inform the person. Null when nothing is held.
     */
    val heldBalancesText: String?
        get() = if (outcomeUnconfirmed) {
            MasternodeCredits.heldBalancesText(heldSubmittedBalance, balance.takeIf { balanceReadSinceHold })
        } else {
            null
        }

    /**
     * The held withdrawal as the app's payment screens present a hold the
     * person may release after checking: an outcome that is not known, with
     * no asset lock to resume (a withdrawal holds none). Null when nothing
     * is held.
     */
    val heldWithdrawal: PaymentFailure?
        get() = if (outcomeUnconfirmed) {
            PaymentFailure(PaymentRecovery.Unconfirmed, withdrawError.orEmpty())
        } else {
            null
        }

    /** The key roles Rust says can sign a withdrawal; empty until read. */
    var withdrawalRoles by mutableStateOf<List<MasternodeKeyRole>>(emptyList())
        private set

    /** What Rust says a withdrawal from [balance] may be; null until the open form read it. */
    var withdrawalAmounts by mutableStateOf<IdentityWithdrawalAmounts?>(null)
        private set

    var amountText by mutableStateOf("")
    var role by mutableStateOf(MasternodeKeyRole.OWNER)
    var destinationText by mutableStateOf("")
    var keyText by mutableStateOf("")
        private set

    private var proTxHash: ByteArray = ByteArray(0)
    private var managerOwner: WeakReference<Any>? = null
    private var sdkOwner: WeakReference<Any>? = null
    private var calls: TrackedMasternodeCalls? = null
    private var readBalance: (suspend (identityIdBase58: String) -> Long?)? = null
    private var network: String = ""

    /** Counts manager and SDK changes: an answer whose call began under another count is dropped. */
    private var generation = 0

    /**
     * Withdrawal attempts begun and not yet ended, whatever was bound when
     * they began, with the network of the one that runs. While one runs
     * [withdrawing] stays set across every [bind], so there is never a second.
     */
    private var attemptsInFlight = 0
    private var attemptNetwork: String? = null

    /** Whether [bind] ran before: the first binding always opens the screen. */
    private var loadedOnce = false

    /** The typed amount in credits; null keeps the form's Withdraw button off. */
    val amountCredits: Long?
        get() = withdrawalAmounts?.let { MasternodeCredits.withdrawalAmount(amountText, it) }

    /** Whether a withdrawal may be submitted now, the form's fields aside. */
    val withdrawalBlocked: Boolean
        get() = outcomeUnconfirmed || balanceLoading || withdrawing

    val canSubmitWithdrawal: Boolean
        get() = !withdrawalBlocked && amountCredits != null && keyText.isNotEmpty() && role in withdrawalRoles

    /**
     * Show the masternode [proTxHash] (wire order) as [manager] tracks it,
     * with [calls] going to that manager and [readBalance] to [sdk] (it
     * answers null for an identity Platform does not hold). Null for a
     * manager or an SDK that is not there yet.
     *
     * The first binding, and every binding to another manager or SDK, resets
     * the state, reads the record, refreshes it once (Rust refuses an
     * owner-key withdrawal until a refresh learned the owner key hash) and
     * reads the balance. Binding again to the same ones changes nothing.
     *
     * [network] names the manager's network: the hold saved for it, if
     * any, is shown, and no other network's.
     */
    fun bind(
        proTxHash: ByteArray,
        manager: Any?,
        network: String?,
        calls: TrackedMasternodeCalls?,
        sdk: Any?,
        readBalance: (suspend (identityIdBase58: String) -> Long?)?,
    ) {
        val same = loadedOnce &&
            this.proTxHash.contentEquals(proTxHash) &&
            managerOwner?.get() === manager && manager != null &&
            sdkOwner?.get() === sdk
        if (same) {
            // The screen is back (a rotation, a tab switch): only what it calls through is new.
            this.calls = calls
            this.readBalance = readBalance
            return
        }
        loadedOnce = true
        generation++
        this.proTxHash = proTxHash
        managerOwner = manager?.let(::WeakReference)
        sdkOwner = sdk?.let(::WeakReference)
        this.calls = calls.takeIf { manager != null }
        this.readBalance = readBalance.takeIf { sdk != null }
        this.network = network.orEmpty()
        reset()
        open()
    }

    private fun reset() {
        loaded = false
        record = null
        refreshing = false
        refreshError = null
        labelText = ""
        renaming = false
        renameError = null
        stopping = false
        stopError = null
        balance = null
        balanceLoading = false
        balanceError = null
        withdrawFormOpen = false
        // A withdrawal already submitted keeps the screen busy until it returns, on
        // whichever network the screen shows by then: no balance is read meanwhile.
        withdrawing = attemptsInFlight > 0
        withdrawError = null
        withdrawResult = null
        outcomeUnconfirmed = false
        heldSubmittedBalance = null
        balanceReadSinceHold = false
        // What is held for the network bound now, if anything.
        adoptHold()
        withdrawalRoles = emptyList()
        withdrawalAmounts = null
        amountText = ""
        role = MasternodeKeyRole.OWNER
        destinationText = ""
        keyText = ""
    }

    private fun open() {
        // No manager yet (it is still being built): nothing is known, so the screen waits.
        val calls = calls ?: return
        val read = readBalance
        val started = generation
        viewModelScope.launch {
            readRecord(calls, started)
            if (started != generation) return@launch
            loaded = true
            labelText = record?.label.orEmpty()
            refreshRecord(calls, started)
            readBalanceNow(read, started)
        }
    }

    /** The record as the registry holds it now; a failed read keeps the one shown. */
    private suspend fun readRecord(calls: TrackedMasternodeCalls, started: Int) {
        try {
            val read = calls.tracked().firstOrNull { it.proTxHash.contentEquals(proTxHash) }
            if (started == generation) record = read
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started == generation) refreshError = describeError(e)
        }
    }

    fun refresh() {
        val calls = calls ?: return
        val started = generation
        viewModelScope.launch { refreshRecord(calls, started) }
    }

    private suspend fun refreshRecord(calls: TrackedMasternodeCalls, started: Int) {
        if (record == null || refreshing) return
        refreshing = true
        refreshError = null
        try {
            val refreshed = calls.refresh(proTxHash)
            if (started != generation) return
            record = refreshed
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started != generation) return
            refreshError = describeError(e)
            // The SDK keeps what a refresh learned before it failed.
            readRecord(calls, started)
        } finally {
            if (started == generation) refreshing = false
        }
    }

    fun rename() {
        val calls = calls ?: return
        if (renaming) return
        val started = generation
        val label = labelText
        renaming = true
        viewModelScope.launch {
            try {
                calls.setLabel(proTxHash, label)
                if (started != generation) return@launch
                renameError = null
                readRecord(calls, started)
                if (started == generation) labelText = record?.label.orEmpty()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == generation) renameError = describeError(e)
            } finally {
                if (started == generation) renaming = false
            }
        }
    }

    fun stopTracking() {
        val calls = calls ?: return
        if (stopping || withdrawing) return
        val started = generation
        stopping = true
        viewModelScope.launch {
            try {
                calls.untrack(proTxHash)
                if (started == generation) stopped = true
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == generation) stopError = describeError(e)
            } finally {
                if (started == generation) stopping = false
            }
        }
    }

    fun refreshBalance() {
        if (calls == null) return
        val read = readBalance
        val started = generation
        viewModelScope.launch { readBalanceNow(read, started) }
    }

    private suspend fun readBalanceNow(read: (suspend (identityIdBase58: String) -> Long?)?, started: Int) {
        // Only evonodes take part in Platform and hold credits.
        if (started != generation || record?.isEvonode != true || balanceLoading || withdrawing) return
        if (read == null) {
            balanceError = "Platform SDK not ready"
            return
        }
        balanceLoading = true
        balanceError = null
        try {
            val credits = read(MasternodeCredits.identityIdBase58(proTxHash))
            if (started != generation) return
            balance = credits
            if (credits == null) balanceError = "This masternode has no Platform identity yet."
            // A held withdrawal is not settled by a balance: the read only informs.
            if (outcomeUnconfirmed && credits != null) balanceReadSinceHold = true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started != generation) return
            balance = null
            balanceError = "Couldn't read the balance. Try Refresh Balance.\n\n${describeError(e)}"
        } finally {
            if (started == generation) balanceLoading = false
        }
        // An open form follows the balance.
        calls?.takeIf { withdrawFormOpen }?.let { readWithdrawalAmounts(it, started) }
    }

    fun openWithdrawForm() {
        val calls = calls ?: return
        // An unknown outcome keeps its hold and its text: reopening the form does not settle it.
        if (!outcomeUnconfirmed && !withdrawing) withdrawError = null
        withdrawResult = null
        keyText = ""
        destinationText = ""
        amountText = ""
        withdrawFormOpen = true
        val started = generation
        viewModelScope.launch {
            try {
                readWithdrawalAmounts(calls, started)
                if (started != generation) return@launch
                // The form starts from the largest withdrawal, unless an amount was typed meanwhile.
                val maximum = withdrawalAmounts?.maximum
                if (amountText.isEmpty() && maximum != null) {
                    amountText = KeyLimitsFormatting.dashNumber(maximum.toULong())
                }
                if (withdrawalRoles.isNotEmpty()) return@launch
                val roles = calls.withdrawalRoles()
                if (started != generation) return@launch
                withdrawalRoles = roles
                if (role !in roles) roles.firstOrNull()?.let { role = it }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == generation && !outcomeUnconfirmed) withdrawError = describeError(e)
            }
        }
    }

    /** What a withdrawal from the balance shown may be, for the open form. */
    private suspend fun readWithdrawalAmounts(calls: TrackedMasternodeCalls, started: Int) {
        // Those of an earlier balance allow nothing now.
        withdrawalAmounts = null
        val shown = balance ?: return
        try {
            val amounts = calls.withdrawalAmounts(shown)
            if (started == generation && balance == shown) withdrawalAmounts = amounts
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started == generation && !outcomeUnconfirmed) withdrawError = describeError(e)
        }
    }

    /** The Core fee of a withdrawal of [amount] credits and what arrives; null when Rust cannot say. */
    suspend fun withdrawalPayout(amount: Long): WithdrawalPayout? = calls?.let { payoutOf(it, amount) }

    private suspend fun payoutOf(calls: TrackedMasternodeCalls, amount: Long): WithdrawalPayout? =
        try {
            calls.withdrawalPayout(amount)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }

    /** Close the form, unless a withdrawal runs: its outcome must land on a form that is there. */
    fun closeWithdrawForm() {
        if (withdrawing) return
        keyText = ""
        withdrawFormOpen = false
    }

    fun onKeyTextChange(text: String) {
        if (!withdrawing) keyText = text
    }

    /**
     * The screen left: the typed key does not outlive it (a running call
     * keeps its own copy until it returns), and neither does this object's
     * hold on the manager and the SDK, which [bind] gives back when the
     * screen returns.
     */
    fun screenLeft() {
        keyText = ""
        calls = null
        readBalance = null
    }

    fun withdraw() {
        val calls = calls ?: return
        if (!canSubmitWithdrawal) return
        val amount = amountCredits ?: return
        val signingRole = role
        val key = keyText
        // The owner key pays the registered payout address: the form offers no destination for it.
        val destination = destinationText.trim().takeIf {
            signingRole == MasternodeKeyRole.OWNER_PAYOUT && it.isNotEmpty()
        }
        val started = generation
        val submittedOn = network
        // Shown beside later balance reads, should the outcome stay unknown.
        val submittedBalance = balance
        withdrawing = true
        withdrawError = null
        attemptsInFlight++
        attemptNetwork = submittedOn
        // Before the first suspension: Android may save the state while the attempt runs,
        // and a process ended then must come back holding a withdrawal sent after the save.
        saveHold(submittedOn, HOLD_OUTSTANDING, text = null, submittedBalance = submittedBalance)
        viewModelScope.launch {
            try {
                // Only for reading the key text, before anything is submitted: this check
                // is local, so its failure never holds. Its verdict is not used: it prefers
                // a loaded wallet's record, which can be out of date, while the withdraw
                // call checks the key against the tracked record and reports a mismatch as
                // not sent.
                try {
                    calls.verifyKey(proTxHash, signingRole, key)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    clearSavedHold(submittedOn)
                    if (started == generation) withdrawError = MasternodeCredits.keyCheckFailedText(e)
                    return@launch
                }
                if (started != generation) {
                    // The manager changed during the check: nothing was sent.
                    clearSavedHold(submittedOn)
                    return@launch
                }
                val newBalance = calls.withdraw(proTxHash, amount, signingRole, key, destination)
                clearSavedHold(submittedOn)
                // Null when Rust cannot say: never in the way of the outcome.
                val payout = payoutOf(calls, amount)
                if (started != generation) return@launch
                balance = newBalance
                balanceError = null
                withdrawResult = WithdrawalPayoutText.submitted(amount, payout) + " New balance: " +
                    KeyLimitsFormatting.dash(newBalance.toULong())
                withdrawFormOpen = false
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (MasternodeCredits.mayHaveBeenSent(e)) {
                    // Kept for its network also when the screen shows another one by now.
                    saveHold(submittedOn, HOLD_HELD, MasternodeCredits.unconfirmedText(e), submittedBalance)
                } else {
                    clearSavedHold(submittedOn)
                    if (started == generation) withdrawError = describeError(e)
                }
            } finally {
                attemptsInFlight--
                attemptNetwork = null
                if (started == generation) {
                    // After every attempt, whatever its outcome.
                    keyText = ""
                    withdrawing = false
                } else if (attemptsInFlight == 0) {
                    // The answer belongs to what was bound before. Its result and its
                    // balance are dropped; a hold it left is kept for its network.
                    // No balance was read while the attempt ran, so read it now.
                    withdrawing = false
                    refreshBalance()
                }
                if (network == submittedOn) adoptHold()
            }
        }
    }

    /**
     * The person checked whether the held withdrawal went through and lets
     * the form submit again. Clears the hold and its text, here and in
     * [saved]; sends nothing. The screen asks for a confirmation first.
     */
    fun releaseHold() {
        if (!outcomeUnconfirmed || withdrawing) return
        clearSavedHold(network)
        outcomeUnconfirmed = false
        heldSubmittedBalance = null
        balanceReadSinceHold = false
        withdrawError = null
    }

    /**
     * Show what [saved] holds for the bound network: a withdrawal whose
     * outcome is not known, or one whose outcome never came back (the
     * process ended while it ran). One that still runs is not held yet: its
     * end decides. Nothing saved leaves the form as it is.
     */
    private fun adoptHold() {
        val state = saved.get<String>(holdKey(HOLD_STATE, network)) ?: return
        if (state == HOLD_OUTSTANDING && attemptNetwork == network) return
        outcomeUnconfirmed = true
        heldSubmittedBalance = saved.get<String>(holdKey(HOLD_SUBMITTED_BALANCE, network))?.toLongOrNull()
        balanceReadSinceHold = false
        withdrawError = saved.get<String>(holdKey(HOLD_TEXT, network))?.takeIf { state == HOLD_HELD }
            ?: MasternodeCredits.OUTCOME_NOT_RECEIVED_TEXT
    }

    /** Only these three values are ever saved: never the key, the amount or the destination. */
    private fun saveHold(network: String, state: String, text: String?, submittedBalance: Long?) {
        saved[holdKey(HOLD_STATE, network)] = state
        saved[holdKey(HOLD_TEXT, network)] = text
        saved[holdKey(HOLD_SUBMITTED_BALANCE, network)] = submittedBalance?.toString()
    }

    private fun clearSavedHold(network: String) {
        for (name in HOLD_NAMES) saved.remove<String>(holdKey(name, network))
    }

    override fun onCleared() {
        keyText = ""
    }

    private companion object {
        /** [HOLD_OUTSTANDING] while an attempt runs, [HOLD_HELD] once its outcome is not known. */
        const val HOLD_STATE = "withdrawalHold"
        const val HOLD_OUTSTANDING = "outstanding"
        const val HOLD_HELD = "held"
        const val HOLD_TEXT = "withdrawalHoldText"

        /** Credits as decimal text. */
        const val HOLD_SUBMITTED_BALANCE = "withdrawalHoldSubmittedBalance"
        val HOLD_NAMES = listOf(HOLD_STATE, HOLD_TEXT, HOLD_SUBMITTED_BALANCE)

        /** One hold per network: the saved-state key of [name] for [network]. */
        fun holdKey(name: String, network: String) = "$name.$network"
    }
}
