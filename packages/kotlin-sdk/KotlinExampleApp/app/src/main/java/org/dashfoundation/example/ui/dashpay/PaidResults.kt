package org.dashfoundation.example.ui.dashpay

import android.util.Log

/**
 * Closes what a call that may have paid returned. Closing only gives memory
 * back, so one that fails is logged and changes nothing: how the call ended is
 * what the user is told.
 */
internal fun AutoCloseable.closeAfterCall() {
    runCatching { close() }.onFailure { failed ->
        runCatching { Log.w("DashPay", "Could not close the result of a contact request", failed) }
    }
}

/** [read] of what such a call returned, then [closeAfterCall]. */
internal inline fun <R : AutoCloseable, T> R.readThenClose(read: (R) -> T): T = try {
    read(this)
} finally {
    closeAfterCall()
}
