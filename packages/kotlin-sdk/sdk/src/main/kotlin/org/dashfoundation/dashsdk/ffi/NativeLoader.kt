package org.dashfoundation.dashsdk.ffi

import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * Loads `libdash_sdk_jni.so` exactly once per process and runs the one-time
 * Rust library initialization (`dash_sdk_init`). Loading also maps the
 * failures Rust prepared for heap pressure into [DashSdkError]
 * ([DashSdkError.prepareFallbacks]), before any paid call can dispatch: a
 * payment's failure then keeps Rust's class even when the heap cannot hold
 * its error.
 *
 * Every entry point into the SDK calls [ensureLoaded] before touching a
 * native method; the volatile fast-path makes repeated calls free.
 */
object NativeLoader {

    private const val LIBRARY_NAME = "dash_sdk_jni"

    // Set to true ONLY after both load + init succeed. A failure (e.g. a
    // transient split-install race for the .so, or an init error) leaves
    // it false so the next call retries rather than short-circuiting into
    // a poisoned state where every native entry point throws.
    @Volatile
    private var loaded = false

    // Set once load + init succeed, so a retry after a failed preparation
    // does not initialize the Rust library again.
    private var initialized = false

    /**
     * Load the native library and initialize the Rust runtime. Idempotent
     * and thread-safe; retries on a prior failed attempt.
     *
     * @throws UnsatisfiedLinkError if the library is missing for this ABI —
     *   run `packages/kotlin-sdk/build_android.sh` to produce it.
     */
    fun ensureLoaded() {
        if (loaded) return
        synchronized(this) {
            if (loaded) return
            if (!initialized) {
                System.loadLibrary(LIBRARY_NAME)
                SdkNative.nativeInit()
                initialized = true
            }
            DashSdkError.prepareFallbacks(
                checkNotNull(preparedHandbackFailure()) { "the handback failure is not prepared" },
                checkNotNull(preparedFallbacks()) { "the payment fallbacks are not prepared" },
            )
            loaded = true
        }
    }

    /**
     * Rust's prepared handback failure (`handback.rs`), `null` when the JVM
     * cannot build it.
     */
    private external fun preparedHandbackFailure(): DashSDKException?

    /**
     * Rust's prepared fallback per payment class, indexed by the native class
     * discriminant (`handback.rs`), `null` when the JVM cannot build it.
     */
    private external fun preparedFallbacks(): Array<DashSDKException?>?
}
