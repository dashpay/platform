package org.dashfoundation.example.ui.shielded

import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import kotlinx.coroutines.delay
import org.dashfoundation.dashsdk.funding.ShieldedProver

internal const val PROVER_POLL_MILLIS = 2_000L

/**
 * Whether the Halo 2 prover is ready, for a screen that shows it. While [active], starts the
 * key build on entry, so the first proof does not wait for it, and follows it to its end.
 */
@Composable
internal fun rememberProverReady(active: Boolean = true): State<Boolean> =
    produceState(initialValue = false, active) {
        if (active && !value) {
            awaitProverReady(ShieldedProver::warmUp, ShieldedProver::isReady)
            value = true
        }
    }

/**
 * Start the prover's key build and return once it is done. [warmUp] returns at once and the
 * build takes up to about 30 s with no signal at its end, so [isReady] is polled.
 */
internal suspend fun awaitProverReady(
    warmUp: suspend () -> Unit,
    isReady: suspend () -> Boolean,
) {
    runCatching { warmUp() }
    while (!runCatching { isReady() }.getOrDefault(false)) delay(PROVER_POLL_MILLIS)
}
