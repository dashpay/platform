package org.dashfoundation.dashsdk.ffi

/**
 * On failure JNI fills errorJson[0] before throwing [DashSDKException]. The two submissions never
 * throw once the batch went through: they return null for an outcome that cannot be handed over.
 */
internal object BatchNative {
    external fun executeSdk(
        sdkHandle: Long,
        ownerId: ByteArray,
        itemsJson: String,
        keyHandle: Long,
        signerHandle: Long,
        userFeeIncrease: Int,
        proveStateBeforeBlock: Boolean,
        errorJson: Array<String?>,
    ): String?

    external fun executeWallet(
        walletHandle: Long,
        identityId: ByteArray,
        itemsJson: String,
        userFeeIncrease: Int,
        signerHandle: Long,
        errorJson: Array<String?>,
    ): String?

    external fun listPendingBatches(walletHandle: Long, identityId: ByteArray): String

    external fun retryPendingBatch(
        walletHandle: Long,
        identityId: ByteArray,
        intentId: ByteArray,
        errorJson: Array<String?>,
    ): String

    external fun resolvePendingBatch(
        walletHandle: Long,
        identityId: ByteArray,
        intentId: ByteArray,
        errorJson: Array<String?>,
    ): String
}
