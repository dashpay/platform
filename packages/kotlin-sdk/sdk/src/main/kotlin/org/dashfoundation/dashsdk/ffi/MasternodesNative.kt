package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s wallet masternode APIs
 * (`platform_wallet_manager_list_masternodes_v2`,
 * `platform_wallet_manager_masternode_withdrawal_keys`,
 * `platform_wallet_manager_identity_withdrawal_amounts`,
 * `platform_wallet_manager_masternode_withdraw`), implemented in
 * `rs-unified-sdk-jni/src/masternodes.rs`. The method descriptors there are
 * checked only at runtime: change both sides together and keep
 * `FfiSmokeTest.shouldBindTheMasternodeSymbolsAndRejectInvalidInput` passing.
 */
internal object MasternodesNative {
    init { NativeLoader.ensureLoaded() }

    /** A JSON array of the wallet's masternodes, decoded by `MasternodeCodec.decodeList`. */
    external fun list(managerHandle: Long, walletId: ByteArray): String

    /** `{"ownerKeyIndex":int|null,"transferKeyInWallet":bool,"payoutAddress":string|null}`. */
    external fun withdrawalKeys(
        managerHandle: Long,
        walletId: ByteArray,
        proTxHash: ByteArray,
        hasOwnerKeyIndexHint: Boolean,
        ownerKeyIndexHint: Long,
    ): String

    /** `{"minimum":long,"maximum":long|null,"feeReserve":long}`, in credits. */
    external fun withdrawalAmounts(managerHandle: Long, balanceCredits: Long): String

    /** The masternode identity's remaining balance after the claim. */
    external fun withdraw(
        managerHandle: Long,
        walletId: ByteArray,
        proTxHash: ByteArray,
        amountCredits: Long,
        useOwnerKey: Boolean,
        destinationAddress: String?,
        hasOwnerKeyIndexHint: Boolean,
        ownerKeyIndexHint: Long,
        resolverHandle: Long,
    ): Long
}
