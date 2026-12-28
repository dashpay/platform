package org.dashfoundation.example.ui.components

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.staticCompositionLocalOf

/**
 * Who needs the app window secure (FLAG_SECURE: no screenshots, recordings or
 * recents thumbnail) right now. [apply] turns the flag on with the first hold
 * and off with the last. A count and not a switch: when one protected screen
 * opens another, the new one takes its hold before the old one is disposed.
 * Main thread only.
 */
class SecureWindowHolds(private val apply: (Boolean) -> Unit) {
    private var held = 0

    /** Take a hold. Returns its release, which does nothing when called again. */
    fun hold(): () -> Unit {
        if (held++ == 0) apply(true)
        var released = false
        return {
            if (!released) {
                released = true
                if (--held == 0) apply(false)
            }
        }
    }
}

/** The activity's holds. Screens take one through [HoldSecureWindow]. */
val LocalSecureWindowHolds = staticCompositionLocalOf { SecureWindowHolds {} }

/**
 * Block screenshots, screen recording and the recents thumbnail of the app window while the
 * calling composable is shown. For everything that shows or takes a secret: a seed phrase, a
 * private key, a bearer link, decrypted entries.
 */
@Composable
internal fun HoldSecureWindow() {
    val holds = LocalSecureWindowHolds.current
    DisposableEffect(holds) {
        val release = holds.hold()
        onDispose { release() }
    }
}
