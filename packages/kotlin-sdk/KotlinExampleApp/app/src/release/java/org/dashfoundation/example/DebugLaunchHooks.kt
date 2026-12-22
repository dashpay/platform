package org.dashfoundation.example

import android.content.Intent
import android.os.Bundle

/**
 * The release twin of the debug build's launch hooks: it reads nothing and
 * does nothing, so a release build has no way to be started into a crash.
 */
internal object DebugLaunchHooks {

    @Suppress("UNUSED_PARAMETER")
    fun apply(intent: Intent?, savedInstanceState: Bundle?) = Unit
}
