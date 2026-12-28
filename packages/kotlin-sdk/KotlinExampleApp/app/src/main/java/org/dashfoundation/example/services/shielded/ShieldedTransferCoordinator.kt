package org.dashfoundation.example.services.shielded

import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.Serializable
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.PaymentRecovery
import java.text.DateFormat
import java.util.Date

/**
 * Owns the shielded transfers (type 16) of the Send form past the form that
 * started them. One proves for tens of seconds, and a rotation or a tab switch
 * makes the form anew meanwhile. And one that may have been sent holds its
 * wallet: leaving the form, or closing its message, must not offer a plain
 * second send. Only the user ends that hold ([release]), once they have checked
 * the first one.
 *
 * The hold is for the whole wallet and not for one address: a contact that is
 * paid at its latest address can have given another one since. It is stored
 * ([store]) before the payment is made, so an end of the app does not end it.
 * Whether a transfer may be made is the wallet's to say.
 */
class ShieldedTransferCoordinator(
    private val scope: CoroutineScope,
    private val store: ShieldedTransferStore,
) {

    /** What is sent: [amount] in credits to [address], that of the contact [name] where the form pays one. */
    @Serializable
    data class Transfer(val name: String?, val address: String, val amount: Long, val startedAtMillis: Long) {
        /** As a hold names it. */
        val recipient: String get() = if (name == null) address else "$name at $address"
    }

    sealed interface State {
        val transfer: Transfer

        data class InFlight(override val transfer: Transfer) : State

        /** The call returned. Kept until a form has said so. */
        data class Completed(override val transfer: Transfer) : State

        /**
         * The call threw. Kept until a form has said so ([isTold]), and after
         * that for as long as [failure] holds: then only [release] ends it.
         */
        data class Failed(
            override val transfer: Transfer,
            val failure: PaymentFailure,
            val isTold: Boolean = false,
        ) : State
    }

    private val _states = MutableStateFlow<Map<String, State>?>(null)

    /**
     * The last transfer of each wallet (lowercase hex id), while it runs or is left
     * to say or held. Null until the stored ones are read: nothing starts before.
     */
    val states: StateFlow<Map<String, State>?> = _states.asStateFlow()

    private val _readFailure = MutableStateFlow<String?>(null)

    /** Why the stored ones could not be read. Null once they are, and while nobody knows. */
    val readFailure: StateFlow<String?> = _readFailure.asStateFlow()

    /** One read at a time, so that one which fails late says nothing after another succeeded. */
    private val reading = Mutex()

    init {
        read()
    }

    /** Reads the transfers that an earlier run of the app left. Again after a [readFailure], and never twice. */
    fun read() {
        scope.launch {
            reading.withLock {
                if (_states.value != null) return@withLock
                try {
                    _states.value = store.transfers().mapValues { (_, transfer) ->
                        State.Failed(transfer, leftByEarlierRun(transfer), isTold = true)
                    }
                    _readFailure.value = null
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Throwable) {
                    _readFailure.value = e.message ?: e.javaClass.simpleName
                }
            }
        }
    }

    /**
     * Start [pay] for [walletIdHex], unless it has one that runs, is not told yet
     * or is held. Returns whether it started. [pay] is the paying call alone:
     * whatever it throws may have been sent, unless the wallet says that it was
     * not.
     */
    fun start(walletIdHex: String, transfer: Transfer, pay: suspend () -> Unit): Boolean {
        // Launch only after this caller's own compare-and-set took the slot, so
        // two taps can never both pay.
        while (true) {
            val current = _states.value ?: return false
            if (walletIdHex in current) return false
            if (_states.compareAndSet(current, current + (walletIdHex to State.InFlight(transfer)))) break
        }
        scope.launch {
            val end = storeAndPay(walletIdHex, transfer, pay)
            if (end is State.Failed && !end.failure.holdsSlot) forget(walletIdHex, transfer)
            _states.update { it.orEmpty() + (walletIdHex to end) }
        }
        return true
    }

    private suspend fun storeAndPay(walletIdHex: String, transfer: Transfer, pay: suspend () -> Unit): State {
        try {
            // First, so that wherever the app ends from here on, it finds the transfer at its next start.
            store.put(walletIdHex, transfer)
        } catch (e: Throwable) {
            val reason = "This device could not store the transfer first: ${e.message ?: e.javaClass.simpleName}"
            return State.Failed(transfer, PaymentFailure(PaymentRecovery.Retry, reason))
        }
        return try {
            pay()
            State.Completed(transfer)
        } catch (e: Throwable) {
            State.Failed(transfer, PaymentFailure.of(e))
        }
    }

    /**
     * The user has seen how the last one ended. That frees the wallet, unless it is
     * held. A completed one is stored until then: who has not seen that it went
     * through could send it again.
     */
    fun told(walletIdHex: String) {
        val before = _states.getAndUpdate { current ->
            when (val state = current?.get(walletIdHex)) {
                null, is State.InFlight -> current
                is State.Completed -> current - walletIdHex
                is State.Failed -> if (state.failure.holdsSlot) {
                    current + (walletIdHex to state.copy(isTold = true))
                } else {
                    current - walletIdHex
                }
            }
        }
        (before?.get(walletIdHex) as? State.Completed)?.let { forget(walletIdHex, it.transfer) }
    }

    /** The user checked the held one and lets the wallet send again. Nothing else ends a hold. */
    fun release(walletIdHex: String) {
        val before = _states.getAndUpdate { current ->
            if (current?.get(walletIdHex).isHeld) current.orEmpty() - walletIdHex else current
        }
        before?.get(walletIdHex)?.takeIf { it.isHeld }?.let { forget(walletIdHex, it.transfer) }
    }

    private val State?.isHeld: Boolean get() = (this as? State.Failed)?.failure?.holdsSlot == true

    /** Where this fails, the next start of the app holds the wallet once more. */
    private fun forget(walletIdHex: String, transfer: Transfer) {
        scope.launch {
            try {
                store.remove(walletIdHex, transfer)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                Log.w("ShieldedTransfer", "Could not remove the record of a transfer that is over", e)
            }
        }
    }

    /** What it said when it ended, if it did, is not stored. Any of them may have been sent. */
    private fun leftByEarlierRun(transfer: Transfer): PaymentFailure {
        val startedAt = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT)
            .format(Date(transfer.startedAtMillis))
        return PaymentFailure(
            PaymentRecovery.Reconcile,
            "It was started on $startedAt, before the app was last closed.",
        )
    }
}
