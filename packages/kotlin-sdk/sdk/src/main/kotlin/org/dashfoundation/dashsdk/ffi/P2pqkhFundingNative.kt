package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s payments to an identity from
 * the wallet's own post-quantum (P2PQKH) Platform addresses as well as its
 * P2PKH ones
 * (`platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result`,
 * `platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result`),
 * implemented in `rs-unified-sdk-jni/src/platform_address_p2pqkh_funding.rs`.
 * The method descriptors there are checked only at runtime: change both sides
 * together and keep `SyncAndAddressSymbolsSmokeTest` passing.
 *
 * `waitResultOut` is null, or a one-element array that receives the write's
 * evidence on success.
 */
internal object P2pqkhFundingNative {
    /** Returns the identity's new balance. */
    external fun topUpIdentity(
        walletHandle: Long,
        identityId: ByteArray,
        accountIndex: Int,
        amountCredits: Long,
        feeReserveCredits: Long,
        signerHandle: Long,
        resolverHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long

    /** [pubkeysBlob] as `IdentityNative.registerIdentityFromAddressesAuto` takes it; returns the 32-byte id. */
    external fun registerIdentity(
        walletHandle: Long,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        resolverHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray
}
