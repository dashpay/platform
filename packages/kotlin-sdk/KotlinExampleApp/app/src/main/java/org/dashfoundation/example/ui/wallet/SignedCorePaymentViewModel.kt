package org.dashfoundation.example.ui.wallet

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.wallet.CoreTransactionBuilder
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.parseDashToDuffs
import org.dashfoundation.example.util.toHex

/** A Core payment that is signed, with its inputs reserved, and not sent. */
internal interface SignedCorePaymentHandle {
    val txid: String
    val feeDuffs: Long
    val rawTxHex: String

    /** What the one recipient gets; 0 when Rust names no single recipient. */
    val deliverableDuffs: Long

    /** Send it; answers the txid. Rust takes the reservation, whatever the outcome. */
    suspend fun broadcast(): String

    /** Give the inputs back. Nothing happens when it was sent or released before. */
    suspend fun release()
}

/** What the form asks Rust to build and sign. */
internal data class SignedCorePaymentRequest(
    val address: String,
    /** 0 with [sendAll]: Rust works the amount out. */
    val amountDuffs: Long,
    val sendAll: Boolean,
    /** The text of a zero-value OP_RETURN output, UTF-8; null for none. */
    val opReturn: String?,
    val preserveOutputOrder: Boolean,
    val changeToFirstInput: Boolean,
)

/** [SignedCorePaymentHandle] over a live wallet. */
internal class WalletSignedCorePayment private constructor(
    private val wallet: ManagedPlatformWallet,
    private val payment: ManagedPlatformWallet.SignedCoreTransaction,
) : SignedCorePaymentHandle {
    override val txid: String get() = payment.txidHex
    override val feeDuffs: Long get() = payment.feeDuffs
    override val rawTxHex: String get() = payment.rawTxBytes.toHex()
    override val deliverableDuffs: Long get() = payment.deliverableAmountDuffs
    override suspend fun broadcast(): String = wallet.broadcastSigned(payment)
    override suspend fun release() = wallet.releaseReservation(payment)

    companion object {
        suspend fun build(
            wallet: ManagedPlatformWallet,
            network: Network,
            coreSignerHandle: Long,
            request: SignedCorePaymentRequest,
        ): SignedCorePaymentHandle = WalletSignedCorePayment(
            wallet,
            wallet.buildSignedPayment(
                recipients = listOf(request.address to request.amountDuffs),
                network = network,
                coreSignerHandle = coreSignerHandle,
                opReturnData = request.opReturn?.toByteArray(Charsets.UTF_8),
                preserveOutputOrder = request.preserveOutputOrder,
                changeToFirstInput = request.changeToFirstInput,
                selectionStrategy = CoreTransactionBuilder.SelectionStrategy.ALL.takeIf { request.sendAll },
            ),
        )
    }
}

/**
 * The form of [SignedCorePaymentScreen] and the one payment it signed. The
 * broadcast itself is the payment form's (`PaymentFormViewModel`), which
 * holds the screen after an outcome that is not known.
 *
 * A signed payment reserves its inputs in memory. Leaving the screen gives
 * them back in [cleanupScope], which outlives it, so a payment nobody can
 * send any more blocks no other.
 */
internal class SignedCorePaymentViewModel(private val cleanupScope: CoroutineScope) : ViewModel() {
    var address by mutableStateOf("")
    var amountText by mutableStateOf("")
    var sendAll by mutableStateOf(false)
    var opReturnText by mutableStateOf("")
    var preserveOutputOrder by mutableStateOf(false)
    var changeToFirstInput by mutableStateOf(false)

    /** The payment that is signed and not sent. */
    var payment by mutableStateOf<SignedCorePaymentHandle?>(null)
        private set
    var isWorking by mutableStateOf(false)
        private set

    /** What happened last, for the status line. */
    var status by mutableStateOf<String?>(null)
        private set
    var statusIsError by mutableStateOf(false)
        private set

    /** What the form asks for; null while the address or the amount is missing. */
    val request: SignedCorePaymentRequest?
        get() {
            val recipient = address.trim().takeIf { it.isNotEmpty() } ?: return null
            val amount = if (sendAll) 0L else parseDashToDuffs(amountText) ?: return null
            return SignedCorePaymentRequest(
                address = recipient,
                amountDuffs = amount,
                sendAll = sendAll,
                opReturn = opReturnText.takeIf { it.isNotEmpty() },
                preserveOutputOrder = preserveOutputOrder,
                changeToFirstInput = changeToFirstInput,
            )
        }

    /** Build and sign the form's payment with [build]. One at a time: release the last one first. */
    fun build(build: suspend (SignedCorePaymentRequest) -> SignedCorePaymentHandle) {
        val asked = request ?: return
        if (isWorking || payment != null) return
        work {
            payment = build(asked)
            say("Signed and not sent. Its inputs are reserved.")
        }
    }

    /** Give the signed payment's inputs back without sending it. */
    fun release() {
        val signed = payment ?: return
        if (isWorking) return
        work {
            signed.release()
            payment = null
            say("Released. Nothing was sent and the inputs can be spent again.")
        }
    }

    /**
     * Send the signed payment, to run as the payment form's payment; null
     * when there is none. Rust takes the reservation with the first try,
     * whatever its outcome, so the payment is gone from here after it: one
     * that was not sent is built again, and one that may have been sent is
     * the form's to hold.
     */
    fun broadcast(): (suspend () -> Unit)? {
        val signed = payment ?: return null
        if (isWorking) return null
        return {
            say("Broadcasting…")
            try {
                val txid = signed.broadcast()
                say("Broadcast. Txid: $txid")
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                say("The broadcast failed or is not confirmed. See below.", isError = true)
                throw e
            } finally {
                payment = null
                // Does nothing after a broadcast that took the reservation; the inputs of
                // one Rust refused before taking it are given back.
                withContext(NonCancellable) { runCatching { signed.release() } }
            }
        }
    }

    private fun work(run: suspend () -> Unit) {
        isWorking = true
        viewModelScope.launch {
            try {
                run()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                say(errorMessageWithCode(e) ?: e.javaClass.simpleName, isError = true)
            } finally {
                isWorking = false
            }
        }
    }

    private fun say(text: String, isError: Boolean = false) {
        status = text
        statusIsError = isError
    }

    override fun onCleared() {
        payment?.let { signed -> cleanupScope.launch { runCatching { signed.release() } } }
    }
}
