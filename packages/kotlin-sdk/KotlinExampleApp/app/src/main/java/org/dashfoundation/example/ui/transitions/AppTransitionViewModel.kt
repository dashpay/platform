package org.dashfoundation.example.ui.transitions

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.identity.AppTransitionException
import org.dashfoundation.dashsdk.identity.AppTransitionOutcome
import org.dashfoundation.dashsdk.identity.AppTransitionReview
import org.dashfoundation.dashsdk.identity.ParsedStateTransitionKind
import org.dashfoundation.dashsdk.identity.SignedAppTransition
import org.dashfoundation.example.services.transitions.SignedAppTransitionStore
import org.dashfoundation.example.services.transitions.StoredAppTransition
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex
import java.util.Base64

/**
 * The bytes [text] spells: hex, or base64 in either alphabet, whitespace
 * ignored. Text that reads as hex is hex. Null when it is neither.
 */
internal fun transitionBytes(text: String): ByteArray? {
    val compact = text.filterNot { it.isWhitespace() }
    if (compact.isEmpty()) return null
    if (compact.length % 2 == 0 && compact.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
        return compact.lowercase().hexToBytes()
    }
    val standard = compact.replace('-', '+').replace('_', '/').trimEnd('=')
    return try {
        Base64.getDecoder().decode(standard)
    } catch (_: IllegalArgumentException) {
        null
    }
}

/** The wallet calls the screen makes, bound to one wallet when a button is pressed. */
internal interface AppTransitionCalls {
    val walletIdHex: String
    suspend fun review(transition: ByteArray): AppTransitionReview
    suspend fun sign(transition: ByteArray, expectedKeyId: Int, expectedHash: ByteArray): SignedAppTransition
    suspend fun submit(signedBytes: ByteArray, mayHaveBeenSent: Boolean): AppTransitionOutcome
    suspend fun refreshIdentity(identityId: ByteArray)
}

/** What the last submission came to, in words. [isFinal]: the transition is done with, one way or the other. */
internal data class AppTransitionResult(val text: String, val isError: Boolean, val isFinal: Boolean)

internal fun appTransitionResult(outcome: AppTransitionOutcome): AppTransitionResult = when (outcome) {
    AppTransitionOutcome.Confirmed ->
        AppTransitionResult("Confirmed: proved to have executed on Platform.", isError = false, isFinal = true)
    AppTransitionOutcome.Pending -> AppTransitionResult(
        "Pending: it may have reached Platform and its result is not known. Submit the same bytes again to " +
            "find out; do not sign a new transition for the same change.",
        isError = false,
        isFinal = false,
    )
    AppTransitionOutcome.NotSent ->
        AppTransitionResult("Not sent: no node took it. Submitting it again is safe.", isError = true, isFinal = false)
    AppTransitionOutcome.Stale -> AppTransitionResult(
        "Stale: its nonce or revision is out of date. The app has to build it again.", isError = true, isFinal = true,
    )
    AppTransitionOutcome.InsufficientCredits ->
        AppTransitionResult("Refused: the identity cannot pay for it.", isError = true, isFinal = true)
    is AppTransitionOutcome.Rejected ->
        AppTransitionResult("Platform refused it: ${outcome.message}", isError = true, isFinal = true)
}

/** Why a transition was not reviewed or signed. Nothing was sent. */
internal fun appTransitionRefusal(error: Throwable): String = when (error) {
    is AppTransitionException.Unsupported -> "Not supported by this wallet: ${error.message}"
    is AppTransitionException.Invalid -> "Invalid transition: ${error.message}"
    is AppTransitionException.NotHeld -> "The selected wallet does not hold the identity that has to sign: ${error.message}"
    is AppTransitionException.NoEligibleKey -> "No key of this wallet may sign it: ${error.message}"
    is AppTransitionException.KeyChanged ->
        "Key #${error.currentKeyId.toUInt()} would sign now, not the reviewed one. Review it again."
    is AppTransitionException.ReadFailed -> "Platform could not be read. Try again: ${error.message}"
    is AppTransitionException.SigningFailed -> "Not signed: ${error.message}"
    else -> errorMessageWithCode(error) ?: error.toString()
}

/**
 * Review, sign and submit a state transition an app built and cannot sign
 * itself (ID-44), over `PlatformWalletManager.appTransitions`. Every decision
 * is Rust's; this keeps what the host owes: what was reviewed is what is
 * signed, and the signed bytes are stored before they are first sent, so a
 * transition whose result is not known is only ever sent again as the same
 * bytes, also after a relaunch.
 */
internal class AppTransitionViewModel(
    private val store: SignedAppTransitionStore,
    private val networkRaw: Int,
) : ViewModel() {

    enum class Step { REVIEW, SIGN, SUBMIT }

    var bytesText by mutableStateOf("")
        private set
    var review by mutableStateOf<AppTransitionReview?>(null)
        private set
    private var reviewedBytes: ByteArray? = null
    private var reviewedWith: String? = null

    /** The signed transition that is not done with; restored after a relaunch. */
    var stored by mutableStateOf<StoredAppTransition?>(null)
        private set
    var result by mutableStateOf<AppTransitionResult?>(null)
        private set
    var error by mutableStateOf<String?>(null)
        private set
    var running by mutableStateOf<Step?>(null)
        private set

    /** Whether the store was read, without which an unfinished transition could be missed. */
    var isLoaded by mutableStateOf(false)
        private set

    /** Whether the last read of the store failed: [load] reads it again, [discardUnreadable] gives it up. */
    var loadFailed by mutableStateOf(false)
        private set

    init {
        load()
    }

    fun load() {
        if (isLoaded) return
        loadFailed = false
        error = null
        viewModelScope.launch {
            try {
                stored = store.load(networkRaw)
                isLoaded = true
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                loadFailed = true
                error = "The stored transition could not be read: ${e.message}"
            }
        }
    }

    /** A new transition is taken only while no signed one is unfinished. */
    val acceptsNew: Boolean get() = isLoaded && stored == null && running == null

    fun editBytes(text: String) {
        if (!acceptsNew) return
        bytesText = text
        // A review answers for the bytes it was given, never for others.
        review = null
        reviewedBytes = null
        result = null
        error = null
    }

    fun review(calls: AppTransitionCalls) {
        if (!acceptsNew) return
        val bytes = transitionBytes(bytesText)
        if (bytes == null) {
            error = "The transition is neither hex nor base64."
            return
        }
        review = null
        result = null
        run(Step.REVIEW) {
            review = calls.review(bytes)
            reviewedBytes = bytes
            reviewedWith = calls.walletIdHex
        }
    }

    fun sign(calls: AppTransitionCalls) {
        val reviewed = review ?: return
        val bytes = reviewedBytes ?: return
        if (!acceptsNew) return
        if (calls.walletIdHex != reviewedWith) {
            error = "Another wallet is selected than the one it was reviewed with. Review it again."
            return
        }
        run(Step.SIGN) {
            val signed = try {
                calls.sign(bytes, reviewed.signingKey.id, reviewed.transitionHash)
            } catch (e: AppTransitionException.KeyChanged) {
                // The reviewed key no longer signs: the review shown is out of date.
                review = null
                throw e
            }
            val record = StoredAppTransition(
                signedHex = signed.signedBytes.toHex(),
                transactionIdHex = signed.transactionId.toHex(),
                walletIdHex = calls.walletIdHex,
                ownerIdHex = reviewed.ownerId.toHex(),
                kindName = reviewed.summary.kindName,
                updatesIdentity = reviewed.summary.kind is ParsedStateTransitionKind.IdentityUpdate,
            )
            store.save(networkRaw, record)
            stored = record
        }
    }

    /** Send the stored bytes, and no others. */
    fun submit(calls: AppTransitionCalls) {
        val record = stored ?: return
        result = null
        run(Step.SUBMIT) {
            // Recorded before the bytes leave, so a process that dies now
            // comes back knowing they may have been sent.
            keep(record.copy(mayHaveBeenSent = true))
            val outcome = try {
                calls.submit(record.signedHex.hexToBytes(), record.mayHaveBeenSent)
            } catch (e: DashSdkError) {
                // The SDK reports a possible send as Pending, so this means nothing was sent.
                keep(record)
                throw e
            }
            if (outcome == AppTransitionOutcome.NotSent) keep(record)
            val ended = appTransitionResult(outcome)
            if (ended.isFinal) forgetStored()
            result = ended
            if (outcome == AppTransitionOutcome.Confirmed && record.updatesIdentity) {
                try {
                    calls.refreshIdentity(record.ownerIdHex.hexToBytes())
                } catch (e: DashSdkError) {
                    error = "Confirmed, but the wallet's copy of the identity could not be refreshed: ${e.message}"
                }
            }
        }
    }

    /** The user gave up on the signed transition, confirmed in a dialog. Nothing is sent. */
    fun forget() {
        if (running != null) return
        run(Step.SUBMIT) {
            forgetStored()
            result = null
        }
    }

    /** The user gave up on a stored transition that cannot be read, confirmed in a dialog. Nothing is sent. */
    fun discardUnreadable() {
        if (!loadFailed) return
        run(Step.SUBMIT) {
            forgetStored()
            loadFailed = false
            isLoaded = true
        }
    }

    private suspend fun keep(record: StoredAppTransition) {
        store.save(networkRaw, record)
        stored = record
    }

    private suspend fun forgetStored() {
        store.remove(networkRaw)
        stored = null
        review = null
        reviewedBytes = null
        bytesText = ""
    }

    private fun run(step: Step, block: suspend () -> Unit) {
        if (running != null) return
        running = step
        error = null
        viewModelScope.launch {
            try {
                block()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = appTransitionRefusal(e)
            } finally {
                running = null
            }
        }
    }
}
