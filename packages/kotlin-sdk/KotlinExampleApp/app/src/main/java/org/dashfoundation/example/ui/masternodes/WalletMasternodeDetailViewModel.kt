package org.dashfoundation.example.ui.masternodes

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalSigningKey
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.example.ui.components.WithdrawalPayoutText
import org.dashfoundation.example.util.KeyLimitsFormatting

/**
 * What [WalletMasternodeDetailScreen] shows of the masternode [proTxHash]
 * (wire order) of the wallet [walletId]: its record, the masternodes that
 * vote with its voting key, and the claim of its Platform credits. Rust
 * aggregates the record, says which withdrawal keys the wallet holds and
 * what an amount may be; this holds its answers.
 *
 * The claim's submission, its outcome and the hold after an unknown one are
 * `PaymentFormViewModel`'s, as on the app's other payment forms; [claim] is
 * what it runs.
 */
internal class WalletMasternodeDetailViewModel(
    private val walletId: ByteArray,
    private val proTxHash: ByteArray,
) : ViewModel() {
    var loaded by mutableStateOf(false)
        private set
    var record by mutableStateOf<PlatformMasternode?>(null)
        private set
    var recordError by mutableStateOf<String?>(null)
        private set

    /** The masternodes that vote with this one's voting key, in display order; null until asked. */
    var votingKeyMasternodes by mutableStateOf<List<String>?>(null)
        private set
    var votingKeyLoading by mutableStateOf(false)
        private set
    var votingKeyError by mutableStateOf<String?>(null)
        private set

    /** Which withdrawal keys the wallet holds; null until read. */
    var keys by mutableStateOf<MasternodeWithdrawalKeys?>(null)
        private set
    var keysError by mutableStateOf<String?>(null)
        private set

    var balance by mutableStateOf<Long?>(null)
        private set
    var balanceLoading by mutableStateOf(false)
        private set
    var balanceError by mutableStateOf<String?>(null)
        private set

    var formOpen by mutableStateOf(false)
        private set

    /** What Rust says a claim from [balance] may be; null until the open form read it. */
    var amounts by mutableStateOf<IdentityWithdrawalAmounts?>(null)
        private set
    var amountsError by mutableStateOf<String?>(null)
        private set
    var amountText by mutableStateOf("")
    var destinationText by mutableStateOf("")

    /** What the claim that went through comes to. */
    var claimResult by mutableStateOf<String?>(null)
        private set

    /** The typed amount in credits; null when Rust would not allow it. */
    val amountCredits: Long?
        get() = amounts?.let { MasternodeCredits.withdrawalAmount(amountText, it) }

    val canClaim: Boolean get() = (balance ?: 0) > 0 && keys?.canWithdraw == true

    private var managerOwner: WeakReference<Any>? = null
    private var sdkOwner: WeakReference<Any>? = null
    private var calls: WalletMasternodeCalls? = null
    private var readBalance: (suspend (identityIdBase58: String) -> Long?)? = null

    /** Counts manager and SDK changes: an answer whose call began under another count is dropped. */
    private var generation = 0

    /**
     * Read through [calls], which go to [manager], and [readBalance], which
     * goes to [sdk]; null for one that is not there yet. Another manager or
     * SDK starts the reads over; the same ones change nothing.
     */
    fun bind(
        manager: Any?,
        calls: WalletMasternodeCalls?,
        sdk: Any?,
        readBalance: (suspend (identityIdBase58: String) -> Long?)?,
    ) {
        val same = manager != null && managerOwner?.get() === manager && sdkOwner?.get() === sdk
        this.calls = calls.takeIf { manager != null }
        this.readBalance = readBalance.takeIf { sdk != null }
        if (same) return
        generation++
        managerOwner = manager?.let(::WeakReference)
        sdkOwner = sdk?.let(::WeakReference)
        loaded = false
        record = null
        recordError = null
        votingKeyMasternodes = null
        votingKeyLoading = false
        votingKeyError = null
        keys = null
        keysError = null
        balance = null
        balanceLoading = false
        balanceError = null
        formOpen = false
        amounts = null
        open()
    }

    /** The screen left: nothing here keeps the manager or the SDK; [bind] gives them back. */
    fun screenLeft() {
        calls = null
        readBalance = null
    }

    private fun open() {
        val calls = calls ?: return
        val started = generation
        viewModelScope.launch {
            try {
                val read = calls.masternodes(walletId).firstOrNull { it.proTxHash.contentEquals(proTxHash) }
                if (started == generation) record = read
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == generation) recordError = describeError(e)
            }
            if (started != generation) return@launch
            loaded = true
            // Only evonodes take part in Platform and hold credits.
            if (record?.isEvonode != true) return@launch
            readKeys(calls, started)
            refreshBalance()
        }
    }

    private suspend fun readKeys(calls: WalletMasternodeCalls, started: Int) {
        try {
            val hint = record?.ownerAddress?.let { calls.storedAddressIndex(walletId, it) }
            val read = calls.withdrawalKeys(walletId, proTxHash, hint)
            if (started == generation) keys = read
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started == generation) keysError = "Couldn't resolve the withdrawal keys: ${describeError(e)}"
        }
    }

    fun loadVotingKeyMasternodes() {
        val calls = calls ?: return
        val votingKeyId = record?.votingKeyHash ?: return
        if (votingKeyLoading) return
        val started = generation
        votingKeyLoading = true
        viewModelScope.launch {
            try {
                val hashes = calls.proTxHashes(votingKeyId)
                if (started != generation) return@launch
                votingKeyMasternodes = hashes.map { it.toDisplayHex() }
                votingKeyError = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started != generation) return@launch
                // No count after a failed lookup: it would read as "none".
                votingKeyMasternodes = null
                votingKeyError = "Lookup failed: ${describeError(e)}"
            } finally {
                if (started == generation) votingKeyLoading = false
            }
        }
    }

    fun refreshBalance() {
        if (record?.isEvonode != true || balanceLoading) return
        val read = readBalance
        if (read == null) {
            balanceError = "Platform SDK not ready"
            return
        }
        val started = generation
        balanceLoading = true
        balanceError = null
        viewModelScope.launch {
            try {
                val credits = read(MasternodeCredits.identityIdBase58(proTxHash))
                if (started != generation) return@launch
                balance = credits
                if (credits == null) balanceError = "This masternode has no Platform identity yet."
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started != generation) return@launch
                balance = null
                balanceError = "Couldn't read the balance. Try Refresh.\n\n${describeError(e)}"
            } finally {
                if (started == generation) balanceLoading = false
            }
        }
    }

    /** Open the claim form, filled with the largest claim Rust allows and the payout address. */
    fun openForm() {
        val calls = calls ?: return
        val shown = balance ?: return
        amounts = null
        amountsError = null
        amountText = ""
        destinationText = keys?.payoutAddress.orEmpty()
        formOpen = true
        val started = generation
        viewModelScope.launch {
            try {
                val read = calls.withdrawalAmounts(shown)
                if (started != generation) return@launch
                amounts = read
                val maximum = read.maximum
                if (amountText.isEmpty() && maximum != null) {
                    amountText = KeyLimitsFormatting.dashNumber(maximum.toULong())
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == generation) amountsError = describeError(e)
            }
        }
    }

    fun closeForm() {
        formOpen = false
    }

    /** The Core fee of a claim of [amount] credits and what arrives; null when Rust cannot say. */
    suspend fun payout(amount: Long): WithdrawalPayout? = calls?.let { payoutOf(it, amount) }

    private suspend fun payoutOf(calls: WalletMasternodeCalls, amount: Long): WithdrawalPayout? = try {
        calls.withdrawalPayout(amount)
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    }

    /**
     * The claim the form describes now, to run as its payment; null when it
     * describes none. Everything is read here, so nothing typed or read
     * while the claim runs changes it.
     */
    fun claim(): (suspend () -> Unit)? {
        val calls = calls ?: return null
        val amount = amountCredits ?: return null
        val held = keys ?: return null
        val signingKey = held.preferredSigningKey ?: return null
        // The owner key pays the registered payout address: the form offers no destination for it.
        val destination = destinationText.trim()
            .takeIf { signingKey == MasternodeWithdrawalSigningKey.TRANSFER && it.isNotEmpty() }
        val started = generation
        return {
            val remaining = calls.withdraw(
                walletId, proTxHash, amount, signingKey, destination, held.ownerKeyIndex,
            )
            val payout = payoutOf(calls, amount)
            claimResult = WithdrawalPayoutText.submitted(amount, payout) + " New balance: " +
                KeyLimitsFormatting.dash(remaining.toULong())
            if (started == generation) {
                balance = remaining
                balanceError = null
                formOpen = false
            }
        }
    }

    private fun ByteArray.toDisplayHex(): String = reversedArray().joinToString("") { "%02x".format(it) }
}
