package org.dashfoundation.example.ui.credits

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.createSavedStateHandle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.example.ui.wallet.feeAboveLimitText
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.PaymentRecovery

/**
 * The payment of one form: whether it runs, how it ended, and whether the
 * form may pay again. It outlives the form's composition, so a rotation or a
 * tab switch neither drops the outcome of a running payment nor forgets one
 * that may have gone through. A payment the process died in is kept too, as
 * one whose outcome is not known, because the form's fields are restored then.
 * One form pays once: after a success another payment needs a new form.
 */
class PaymentFormViewModel(private val saved: SavedStateHandle) : ViewModel() {
    var isSubmitting by mutableStateOf(false)
        private set
    var isDone by mutableStateOf(saved.get<String>(STATE) == DONE)
        private set

    /** The text to show in the form's alert. */
    var error by mutableStateOf<String?>(null)
        private set

    /**
     * The last failed payment, by the class Rust gave it. While it holds its
     * slot ([PaymentFailure.holdsSlot]) the form offers no other payment.
     */
    var failure by mutableStateOf(
        if (saved.get<String>(STATE) == OUTSTANDING) {
            PaymentFailure(PaymentRecovery.Unconfirmed, "The app was closed before the outcome was known.")
        } else {
            null
        },
    )
        private set

    /** Counts ended attempts: what the form read before one may be stale after it. */
    var attempts by mutableIntStateOf(0)
        private set

    val permitsPayment: Boolean
        get() = !isSubmitting && !isDone && PaymentFailure.permitsFreshPayment(failure)

    /**
     * Run [pay] unless a payment runs, is held or went through. [check] comes
     * first and sends nothing: its text, when it gives one, is shown and
     * nothing is paid.
     *
     * [resuming] names the asset lock [pay] finishes: only that runs while a
     * failed payment holds the lock, and a resume that was not sent leaves the
     * hold as it was, since the lock is still there.
     */
    fun submit(
        resuming: AssetLockBuiltOutPoint? = null,
        check: suspend () -> String? = { null },
        pay: suspend () -> Unit,
    ) {
        if (isSubmitting || isDone || failure?.permitsRestart(resuming) == false) return
        isSubmitting = true
        // Before the first suspension: Android may save the state while [check]
        // runs, and that snapshot must already know of a payment sent after it.
        saved[STATE] = OUTSTANDING
        viewModelScope.launch {
            try {
                val refusal = check()
                if (refusal != null) {
                    error = refusal
                    saved.remove<String>(STATE)
                    return@launch
                }
                try {
                    pay()
                    isDone = true
                    failure = null
                    saved[STATE] = DONE
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    val next = PaymentFailure.keptAfter(failure, e)
                    if (resuming == null || next?.holdsSlot == true) failure = next
                    error = (e as? DashSdkError.PlatformWallet.AddressFeeAboveLimit)?.let(::feeAboveLimitText)
                        ?: PaymentFailure.ofPayment(e)?.message
                        ?: e.message
                        ?: "The payment failed"
                    if (failure?.holdsSlot != true) saved.remove<String>(STATE)
                }
            } finally {
                isSubmitting = false
                attempts++
            }
        }
    }

    fun dismissError() {
        error = null
    }

    /** The user checked the original payment and lets the form pay again. */
    fun release() {
        failure = null
        saved.remove<String>(STATE)
    }

    private companion object {
        const val STATE = "paymentState"
        const val OUTSTANDING = "outstanding"
        const val DONE = "done"
    }
}

@Composable
internal fun paymentFormViewModel(): PaymentFormViewModel =
    viewModel { PaymentFormViewModel(createSavedStateHandle()) }
