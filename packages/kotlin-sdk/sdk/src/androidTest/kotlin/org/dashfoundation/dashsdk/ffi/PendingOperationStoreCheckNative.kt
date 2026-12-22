package org.dashfoundation.dashsdk.ffi

/**
 * Test-only JNI entry point: Rust's own check of a host's pending operation
 * store (`platform_wallet_pending_operation_store_check`), run through the
 * same trampolines a manager uses. Declared in the androidTest source set
 * only, and compiled into the native library only with the `test-hooks`
 * cargo feature (`./build_android.sh --test-hooks`); without it a call is an
 * [UnsatisfiedLinkError].
 */
internal object PendingOperationStoreCheckNative {

    init { NativeLoader.ensureLoaded() }

    /**
     * Run the cases every store must pass against [bridge]. The check
     * writes and removes rows of two wallet ids no wallet has, so it must
     * not run while a manager uses the same rows. Throws [DashSDKException]
     * with the case and the reason when one does not hold.
     */
    external fun check(bridge: NativePendingOperationStoreBridge)
}
