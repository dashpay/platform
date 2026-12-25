package org.dashfoundation.example.ui.masternodes

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.example.util.KeyLimitsFormatting

/**
 * The state of [TrackedMasternodeDetailScreen]: one tracked masternode's
 * record, its label, the claimable balance of its owner identity and a
 * withdrawal of it signed with a key the person types.
 *
 * Everything here belongs to one wallet manager and one SDK, which are one
 * network. When the screen is bound to another ([bind]) all of it is reset,
 * the withdrawal hold and the typed key included, and an answer to a call
 * made on the previous one is dropped instead of being shown for a network
 * it does not belong to. One thing outlives the change: while a withdrawal
 * already submitted has not returned, [withdrawing] stays set, so no balance
 * is read and no withdrawal is offered until it has, and the balance is read
 * once it returns.
 *
 * The typed key ([keyText]) lives in this object's memory only: never in
 * saved state, a store, a log or the clipboard. It is cleared when the one
 * attempt it was typed for ends, whatever the outcome and also when the
 * SDK's local key check stopped it, when the form closes, when the manager
 * changes and when the screen leaves.
 */
internal class TrackedMasternodeDetailViewModel : ViewModel() {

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
     * submitted while this is set. It is cleared only by a balance read that
     * returns a balance lower than the one the form held when that
     * withdrawal was submitted. The same or a higher balance proves nothing
     * (the same may be the balance from before the withdrawal executed, a
     * higher one can be credits the evonode earned meanwhile), so it keeps
     * the hold and says so; a failed read, and one that finds no identity,
     * keep it too. A balance read never overlaps a
     * withdrawal, so every read began after it ended. Kept in memory only:
     * it is gone when the screen is closed for good or the network changes.
     */
    var outcomeUnconfirmed by mutableStateOf(false)
        private set

    /** The balance the form held when the withdrawal [outcomeUnconfirmed] is about was submitted. */
    private var unconfirmedSubmittedBalance: Long? = null

    /** The text of that withdrawal's failure, before anything a later balance read added. */
    private var unconfirmedText: String? = null

    /** The key roles Rust says can sign a withdrawal; empty until read. */
    var withdrawalRoles by mutableStateOf<List<MasternodeKeyRole>>(emptyList())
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

    /** Counts manager and SDK changes: an answer whose call began under another count is dropped. */
    private var generation = 0

    /** Withdraw calls submitted and not yet returned, whatever was bound when they began. */
    private var withdrawalsInFlight = 0

    /** Whether [bind] ran before: the first binding always opens the screen. */
    private var loadedOnce = false

    /** The typed amount in credits; null keeps the form's Withdraw button off. */
    val amountCredits: Long?
        get() = MasternodeCredits.withdrawalAmount(amountText, balance ?: 0)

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
     */
    fun bind(
        proTxHash: ByteArray,
        manager: Any?,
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
        withdrawing = withdrawalsInFlight > 0
        withdrawError = null
        withdrawResult = null
        outcomeUnconfirmed = false
        unconfirmedSubmittedBalance = null
        unconfirmedText = null
        withdrawalRoles = emptyList()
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
            if (outcomeUnconfirmed) settleUnconfirmed(credits)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started != generation) return
            balance = null
            balanceError = "Couldn't read the balance. Try Refresh Balance.\n\n${describeError(e)}"
        } finally {
            if (started == generation) balanceLoading = false
        }
    }

    /**
     * What a successful balance read of [credits] means for a held
     * withdrawal: a balance lower than the one it was submitted on releases
     * it, the same or a higher balance keeps it and says so, and no balance
     * at all (no identity found) leaves it as it is. Without a remembered
     * balance to compare with, nothing releases it.
     */
    private fun settleUnconfirmed(credits: Long?) {
        if (credits == null) return
        val submitted = unconfirmedSubmittedBalance ?: return
        if (credits < submitted) {
            outcomeUnconfirmed = false
            unconfirmedSubmittedBalance = null
            unconfirmedText = null
            withdrawError = null
        } else {
            withdrawError = unconfirmedText?.let(MasternodeCredits::stillUnconfirmedText)
        }
    }

    fun openWithdrawForm() {
        val calls = calls ?: return
        // An unknown outcome keeps its hold and its text: reopening the form does not settle it.
        if (!outcomeUnconfirmed && !withdrawing) withdrawError = null
        withdrawResult = null
        keyText = ""
        destinationText = ""
        amountText = KeyLimitsFormatting.dashNumber(MasternodeCredits.defaultWithdrawal(balance ?: 0).toULong())
        withdrawFormOpen = true
        if (withdrawalRoles.isEmpty()) {
            val started = generation
            viewModelScope.launch {
                try {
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
        // What a later balance read is compared with, should the outcome stay unknown.
        val submittedBalance = balance
        withdrawing = true
        withdrawError = null
        viewModelScope.launch {
            var dispatched = false
            try {
                // Only for reading the key text: the withdraw call refuses text that is
                // not a key without a class, which holds the form like an unknown outcome.
                // This check is local, so its failure never holds. Its verdict is not
                // used: it prefers a loaded wallet's record, which can be out of date,
                // while the withdraw call checks the key against the tracked record and
                // reports a mismatch as not sent.
                try {
                    calls.verifyKey(proTxHash, signingRole, key)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (started == generation) withdrawError = MasternodeCredits.keyCheckFailedText(e)
                    return@launch
                }
                if (started != generation) return@launch
                dispatched = true
                withdrawalsInFlight++
                val newBalance = calls.withdraw(proTxHash, amount, signingRole, key, destination)
                if (started != generation) return@launch
                balance = newBalance
                balanceError = null
                withdrawResult = "Withdrawal submitted. New balance: " +
                    KeyLimitsFormatting.dash(newBalance.toULong())
                withdrawFormOpen = false
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started != generation) return@launch
                if (MasternodeCredits.mayHaveBeenSent(e)) {
                    val text = MasternodeCredits.unconfirmedText(e)
                    outcomeUnconfirmed = true
                    unconfirmedSubmittedBalance = submittedBalance
                    unconfirmedText = text
                    withdrawError = text
                } else {
                    withdrawError = describeError(e)
                }
            } finally {
                if (dispatched) withdrawalsInFlight--
                if (started == generation) {
                    // After every attempt, whatever its outcome.
                    keyText = ""
                    withdrawing = false
                } else if (dispatched && withdrawalsInFlight == 0) {
                    // The outcome belongs to the previous network and was dropped. That
                    // cannot lead to a second payment: no balance was read while the call
                    // ran, so the next withdrawal, on either network, is offered only
                    // after a balance read that began after it ended.
                    withdrawing = false
                    refreshBalance()
                }
            }
        }
    }

    override fun onCleared() {
        keyText = ""
    }
}
