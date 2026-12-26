package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.example.util.PaymentFailure

/**
 * Owns the shielded transfers (type 16) of the Send form past the form that
 * started them. One proves for tens of seconds, and a rotation or a tab switch
 * makes the form anew meanwhile. And one that may have been sent holds its
 * wallet: leaving the form, or closing its message, must not offer a plain
 * second send. Only the user ends that hold ([release]), once they have checked
 * the first one.
 *
 * The hold is for the whole wallet and not for one address: a contact that is
 * paid at its latest address can have given another one since. It ends with the
 * process. Whether a transfer may be made is the wallet's to say.
 */
class ShieldedTransferCoordinator(private val scope: CoroutineScope) {

    /** What is sent, as the form names it: [recipient] is a contact's name or an address, [amount] is in credits. */
    data class Transfer(val recipient: String, val amount: Long)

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

    private val _states = MutableStateFlow<Map<String, State>>(emptyMap())

    /** The last transfer of each wallet (lowercase hex id), while it runs or is left to say or held. */
    val states: StateFlow<Map<String, State>> = _states.asStateFlow()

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
            val current = _states.value
            if (walletIdHex in current) return false
            if (_states.compareAndSet(current, current + (walletIdHex to State.InFlight(transfer)))) break
        }
        scope.launch {
            val end = try {
                pay()
                State.Completed(transfer)
            } catch (e: Throwable) {
                State.Failed(transfer, PaymentFailure.of(e))
            }
            _states.update { it + (walletIdHex to end) }
        }
        return true
    }

    /** The user has seen how the last one ended. That frees the wallet, unless it is held. */
    fun told(walletIdHex: String) = _states.update { current ->
        when (val state = current[walletIdHex]) {
            null, is State.InFlight -> current
            is State.Completed -> current - walletIdHex
            is State.Failed -> if (state.failure.holdsSlot) {
                current + (walletIdHex to state.copy(isTold = true))
            } else {
                current - walletIdHex
            }
        }
    }

    /** The user checked the held one and lets the wallet send again. */
    fun release(walletIdHex: String) = _states.update { current ->
        if ((current[walletIdHex] as? State.Failed)?.failure?.holdsSlot == true) current - walletIdHex else current
    }
}
