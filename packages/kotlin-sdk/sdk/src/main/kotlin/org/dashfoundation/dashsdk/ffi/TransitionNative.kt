package org.dashfoundation.dashsdk.ffi

internal object TransitionNative {
    init { NativeLoader.ensureLoaded() }

    external fun pair(transaction: ByteArray, witness: ByteArray?): String
    external fun broadcast(sdk: Long, transaction: ByteArray, witness: ByteArray?): String
    external fun verifiedReceipt(sdk: Long, transaction: ByteArray, witness: ByteArray?): String
}
