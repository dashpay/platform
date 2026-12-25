package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * Owns the further contact requests through a key exchange (rotations) being
 * sent, so each outlives the screen that started it. Every rotation pays, a
 * repeated one included, and it proves for tens of seconds: a screen that is
 * left or recreated meanwhile must neither start a second one nor lose how the
 * first ended. It holds no payment rule: whether one may be sent is the
 * wallet's to say.
 */
class ContactRequestRotationCoordinator(private val scope: CoroutineScope) {

    /** One rotation at a time per wallet, identity and contact (lowercase hex ids). */
    data class Key(val walletIdHex: String, val identityIdHex: String, val contactIdHex: String)

    sealed interface State {
        data object Sending : State

        /** The contact has the new request. */
        data object Sent : State

        /**
         * It did not go through, or nobody knows. [message] says how it ended,
         * null while the wallet's own hold on the contact says it.
         *
         * [unsettled]: it may have been paid for and the wallet holds nothing
         * for it, so nothing will say when it is settled. No other one starts
         * for the contact until the app is restarted.
         */
        data class Ended(val message: String?, val unsettled: Boolean) : State
    }

    private val _states = MutableStateFlow<Map<Key, State>>(emptyMap())
    val states: StateFlow<Map<Key, State>> = _states.asStateFlow()

    /**
     * Start [rotate] for [key] unless one is running or left [State.Ended.unsettled].
     * Returns whether it started. [rotate] runs on the application scope and
     * says how it ended.
     */
    fun start(key: Key, rotate: suspend () -> State): Boolean {
        // Launch only after this caller's own compare-and-set took the slot,
        // so two taps can never both pay.
        while (true) {
            val current = _states.value
            val state = current[key]
            if (state == State.Sending || (state as? State.Ended)?.unsettled == true) return false
            if (_states.compareAndSet(current, current + (key to State.Sending))) break
        }
        scope.launch {
            // [rotate] maps what the send threw. Anything it still throws says
            // nothing about the payment.
            val ended = runCatching { rotate() }
                .getOrElse { State.Ended(it.message ?: "The outcome is not known.", unsettled = true) }
            _states.update { it + (key to ended) }
        }
        return true
    }
}
