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
 * Start the prover's key build and return once the prover is ready. [warmUp] returns when the
 * build ends, which takes up to about 30 s; [isReady] is polled after it only for a build that
 * failed, until a shielded send has built the key.
 */
internal suspend fun awaitProverReady(
    warmUp: suspend () -> Unit,
    isReady: suspend () -> Boolean,
) {
    runCatching { warmUp() }
    while (!runCatching { isReady() }.getOrDefault(false)) delay(PROVER_POLL_MILLIS)
}
