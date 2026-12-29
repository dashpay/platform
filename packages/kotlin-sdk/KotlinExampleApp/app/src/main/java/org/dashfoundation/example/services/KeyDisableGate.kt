package org.dashfoundation.example.services

import kotlinx.coroutines.CancellationException

/**
 * Whether Disable Key is offered for a key, as the wallet answers it
 * (`IdentityUpdates.keyDisableRefusal`): port of `KeyDisableGate.swift`. Nothing is decided
 * here, and the update itself checks again in Rust.
 */
sealed interface KeyDisableGate {
    data object Allowed : KeyDisableGate

    /** [reason] is Rust's text, shown to the user. */
    data class Refused(val reason: String) : KeyDisableGate

    companion object {
        /** The gate for the answer of [refusal]. A failure to answer does not allow the key. */
        suspend fun ask(refusal: suspend () -> String?): KeyDisableGate = try {
            refusal()?.let(::Refused) ?: Allowed
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Refused(e.message ?: "The wallet could not check this key.")
        }
    }
}
