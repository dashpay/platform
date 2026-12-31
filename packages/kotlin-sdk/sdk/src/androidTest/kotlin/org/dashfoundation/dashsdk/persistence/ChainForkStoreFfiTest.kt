package org.dashfoundation.dashsdk.persistence

import androidx.test.platform.app.InstrumentationRegistry
import org.dashfoundation.dashsdk.ffi.ChainForkTestHook
import org.junit.AssumptionViolatedException
import org.junit.Before

/** [ChainForkStoreTest] with Rust's own plan and rules, through the callback tables of a wallet manager. */
class ChainForkStoreFfiTest : ChainForkStoreTest() {
    override val host: ForkHost = NativeForkHost

    /** Skips without the test hook, unless the run asked for it (`-PrequireTestHooks=true`, as CI does). */
    @Before
    fun requireTheTestHook() {
        try {
            val noStore = object : org.dashfoundation.dashsdk.ffi.NativePersistenceBridge() {}
            check(
                ChainForkTestHook.nativeFollowChainFork(
                    noStore, ByteArray(32), 1, ByteArray(0), ByteArray(0), ByteArray(0),
                ) == null,
            ) { "a bridge that overrides nothing follows no fork" }
        } catch (e: UnsatisfiedLinkError) {
            val required = InstrumentationRegistry.getArguments().getString("requireTestHooks")?.toBoolean() == true
            val message = "the library has no test hook; build it with ./build_android.sh --test-hooks"
            throw if (required) AssertionError(message, e) else AssumptionViolatedException(message, e)
        }
    }
}
