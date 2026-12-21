package org.dashfoundation.dashsdk.errors

import org.dashfoundation.dashsdk.ffi.DashSDKException

/**
 * A Rust result code behind a [DashSdkError], read from
 * [DashSdkError.nativeResultCode]: the value as Rust numbers it, and the Rust
 * enum it belongs to. The two enums share small numbers (6 is a crypto error
 * in one and a wallet operation failure in the other), so a code means
 * nothing without its [family].
 *
 * @param family the Rust enum [value] belongs to.
 * @param value the code as Rust numbers it.
 */
data class NativeResultCode(
    val family: Family,
    val value: Int,
) {
    /** The Rust enum a [NativeResultCode] belongs to. */
    enum class Family {
        /** `DashSDKErrorCode` in `rs-sdk-ffi/src/error.rs`. */
        SDK,

        /** `PlatformWalletFFIResultCode` in `rs-platform-wallet-ffi/src/error.rs`. */
        PLATFORM_WALLET,
    }

    internal companion object {
        /**
         * The code of [native]. The JNI bridge throws a platform-wallet code
         * shifted by [DashSdkError.PLATFORM_WALLET_CODE_OFFSET] and an
         * rs-sdk-ffi code as it is (`support.rs` in `rs-unified-sdk-jni`);
         * this undoes the shift.
         */
        fun of(native: DashSDKException): NativeResultCode =
            if (native.code >= DashSdkError.PLATFORM_WALLET_CODE_OFFSET) {
                NativeResultCode(
                    Family.PLATFORM_WALLET,
                    native.code - DashSdkError.PLATFORM_WALLET_CODE_OFFSET,
                )
            } else {
                NativeResultCode(Family.SDK, native.code)
            }
    }
}
