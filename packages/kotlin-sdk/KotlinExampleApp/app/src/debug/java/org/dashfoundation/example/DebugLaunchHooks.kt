package org.dashfoundation.example

import android.content.Intent
import android.os.Bundle
import android.system.Os
import android.util.Log

/**
 * What a debug build reads from the intent that started it, before any
 * wallet code runs. The release source set has a twin that does nothing.
 *
 * `crashAt <stage>`: makes a pending operation stop the process dead at one
 * of its stages, to test what a restart finds (`TEST_PLAN.md`, the crash
 * points of the pending-operation rows). Rust reads the variable once per
 * process and only in a library built with debug assertions
 * (`./build_android.sh --profile dev`), so the stage must be set before the
 * first operation and a release library ignores it. Start the app with
 *
 * `adb shell am force-stop org.dashfoundation.example`, then
 * `adb shell am start -n org.dashfoundation.example/.MainActivity --es crashAt after_dispatch`
 */
internal object DebugLaunchHooks {

    private const val TAG = "DebugLaunchHooks"
    private const val EXTRA_CRASH_AT = "crashAt"
    private const val CRASH_AT_VARIABLE = "PLATFORM_WALLET_CRASH_AT"

    /**
     * Apply the launch extras of [intent]. Only for the launch that created
     * the process's first activity ([savedInstanceState] is null): an
     * activity the system recreates must not arm a crash again.
     */
    fun apply(intent: Intent?, savedInstanceState: Bundle?) {
        if (savedInstanceState != null) return
        val stage = intent?.getStringExtra(EXTRA_CRASH_AT)?.takeIf { it.isNotBlank() } ?: return
        runCatching { Os.setenv(CRASH_AT_VARIABLE, stage, true) }
            .onSuccess { Log.w(TAG, "pending operations will stop the process at stage=$stage") }
            .onFailure { Log.w(TAG, "could not set the crash stage: ${it.javaClass.name}") }
    }
}
