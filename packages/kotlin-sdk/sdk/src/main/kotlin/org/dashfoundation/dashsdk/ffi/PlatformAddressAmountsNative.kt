package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s Platform address calls of a
 * requested amount (`platform_address_wallet_total_credits`,
 * `platform_address_wallet_preflight_withdrawal_amount`,
 * `platform_address_wallet_withdraw_amount_to_address`), implemented in
 * `rs-unified-sdk-jni/src/platform_address_amounts.rs`. Each call opens and
 * destroys a transient platform-address handle of the wallet. The method
 * descriptors there are checked only at runtime: change both sides together
 * and keep `SyncAndAddressSymbolsSmokeTest` passing.
 */
internal object PlatformAddressAmountsNative {
    init { NativeLoader.ensureLoaded() }

    /** The wallet's Platform credits, its P2PQKH addresses included. */
    external fun totalCredits(walletHandle: Long): Long

    /**
     * `{"canWithdraw":bool,"amount":long,"estimatedFee":long,"inputCount":int,
     * "minWithdrawable":long|null,"maxWithdrawable":long|null,"reason":string|null}`.
     */
    external fun preflightWithdrawalAmount(
        walletHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
        coreFeePerByte: Int,
    ): String

    /** The changeset blob of `WalletManagerNative.walletPlatformAddressWithdraw`. */
    external fun withdrawAmount(
        walletHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
        coreAddress: String,
        coreFeePerByte: Int,
        signerHandle: Long,
    ): ByteArray
}
