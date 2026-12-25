package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over the wallet's handback class, implemented in
 * `rs-unified-sdk-jni/src/handback.rs` (← Swift
 * `PlatformPaymentClass.handbackFailure`). The method descriptor there is
 * checked only at runtime: change both sides together and keep
 * `FfiSmokeTest.handbackFailureCarriesTheWalletsClass` passing.
 */
internal object HandbackNative {
    init { NativeLoader.ensureLoaded() }

    /**
     * Throws the [DashSDKException] for an output Kotlin cannot read after a
     * paid call reported success: the class Rust gives its own failed
     * handbacks (`MaybeSent`, not retryable). Never returns normally.
     */
    external fun throwFailure(message: String)
}
