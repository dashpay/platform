package org.dashfoundation.dashsdk.ffi

import androidx.test.platform.app.InstrumentationRegistry
import org.junit.AssumptionViolatedException

internal object ShieldedSyncTestHook {
    init { NativeLoader.ensureLoaded() }

    fun deliverTreeInconsistency(bridge: NativeWalletEventBridge) {
        try {
            nativeDeliverTreeInconsistency(bridge)
        } catch (e: UnsatisfiedLinkError) {
            if (InstrumentationRegistry.getArguments().getString("requireTestHooks")?.toBoolean() == true) {
                throw AssertionError("requireTestHooks is set; build with ./build_android.sh --test-hooks", e)
            }
            throw AssumptionViolatedException(
                "library built without the test-hooks feature; run ./build_android.sh --test-hooks",
                e,
            )
        }
    }

    private external fun nativeDeliverTreeInconsistency(bridge: NativeWalletEventBridge)
}
