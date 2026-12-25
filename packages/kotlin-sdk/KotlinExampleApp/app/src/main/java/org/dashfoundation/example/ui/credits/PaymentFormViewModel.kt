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
import org.dashfoundation.example.ui.wallet.feeAboveLimitText
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.PaymentRecovery

/**
 * The payment of one form: whether it runs, how it ended, and whether the
 * form may pay again. It outlives the form's composition, so a rotation or a
 * tab switch neither drops the outcome of a running payment nor forgets one
 * that may have gone through. A payment the process died in is kept too, as
 * one whose outcome is not known, because the form's fields are restored then.
 * Leaving the form ends it.
 */
class PaymentFormViewModel(private val saved: SavedStateHandle) : ViewModel() {
    var isSubmitting by mutableStateOf(false)
        private set
    var isDone by mutableStateOf(false)
        private set

    /** The text to show in the form's alert. */
    var error by mutableStateOf<String?>(null)
        private set

    /**
     * The last failed payment, by the class Rust gave it. While it holds its
     * slot ([PaymentFailure.holdsSlot]) the form offers no other payment.
     */
    var failure by mutableStateOf(
        if (saved.get<Boolean>(OUTSTANDING) == true) {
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
        get() = !isSubmitting && PaymentFailure.permitsFreshPayment(failure)

    /**
     * Run [pay] unless a payment runs or is held. [check] comes first and
     * sends nothing: its text, when it gives one, is shown and nothing is paid.
     */
    fun submit(check: suspend () -> String? = { null }, pay: suspend () -> Unit) {
        if (!permitsPayment) return
        isSubmitting = true
        isDone = false
        viewModelScope.launch {
            try {
                val refusal = check()
                if (refusal != null) {
                    error = refusal
                    return@launch
                }
                saved[OUTSTANDING] = true
                try {
                    pay()
                    isDone = true
                    failure = null
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    failure = PaymentFailure.keptAfter(failure, e)
                    error = (e as? DashSdkError.PlatformWallet.AddressFeeAboveLimit)?.let(::feeAboveLimitText)
                        ?: PaymentFailure.ofPayment(e)?.message
                        ?: e.message
                        ?: "The payment failed"
                }
                saved[OUTSTANDING] = failure?.holdsSlot == true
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
        saved[OUTSTANDING] = false
    }

    private companion object {
        const val OUTSTANDING = "paymentOutstanding"
    }
}

@Composable
internal fun paymentFormViewModel(): PaymentFormViewModel =
    viewModel { PaymentFormViewModel(createSavedStateHandle()) }
