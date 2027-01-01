package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.example.util.PaymentFailure

/**
 * Owns the shielded transfer (type 16) a form of this app started, past that
 * form: one proves for tens of seconds, and a rotation or a tab switch makes
 * the form anew meanwhile. The call runs on the application scope, and the form
 * that is shown next sees it running, or how it ended, and starts no second one.
 *
 * It is kept in memory only and holds no payment rule. Whether a wallet may
 * send a shielded transfer is the wallet's own answer: it holds itself after
 * one that may have been sent (`PlatformWalletManager.shieldedTransferHold`)
 * and refuses the next one, also after the app was started again.
 */
class ShieldedTransferCoordinator(private val scope: CoroutineScope) {

    sealed interface State {
        /** The wallet call is running. */
        data object InFlight : State

        /** The call returned. Kept until a form has said so. */
        data object Completed : State

        /** The call threw. Kept until a form has said so. */
        data class Failed(val failure: PaymentFailure) : State
    }

    private val _states = MutableStateFlow<Map<String, State>>(emptyMap())

    /** The transfer of each wallet (lowercase hex id) that runs, or whose end no form has shown yet. */
    val states: StateFlow<Map<String, State>> = _states.asStateFlow()

    /**
     * Start [pay] for [walletIdHex], unless one of it runs or its end was not
     * shown yet. Returns whether it started. [pay] is the paying call alone,
     * and what it throws is shown by its payment class.
     */
    fun start(walletIdHex: String, pay: suspend () -> Unit): Boolean {
        // Launch only after this caller's own compare-and-set took the slot, so
        // two taps can never both pay.
        while (true) {
            val current = _states.value
            if (walletIdHex in current) return false
            if (_states.compareAndSet(current, current + (walletIdHex to State.InFlight))) break
        }
        scope.launch {
            val end = try {
                pay()
                State.Completed
            } catch (e: Throwable) {
                State.Failed(PaymentFailure.of(e))
            }
            _states.update { it + (walletIdHex to end) }
        }
        return true
    }

    /** A form has shown how the last one ended. One that runs stays. */
    fun told(walletIdHex: String) {
        _states.update { current ->
            if (current[walletIdHex] is State.InFlight) current else current - walletIdHex
        }
    }
}
