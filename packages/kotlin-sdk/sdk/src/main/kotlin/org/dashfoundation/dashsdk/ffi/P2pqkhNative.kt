package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s post-quantum (P2PQKH)
 * Platform address APIs (`platform_address_wallet_*p2pqkh*` and the
 * `*_with_mnemonic_resolver` spends), implemented in
 * `rs-unified-sdk-jni/src/platform_address_p2pqkh.rs`. Each call takes the
 * wallet's `PlatformWallet` handle and runs against a transient
 * platform-address handle, except the search for the wallet's addresses
 * ([discover], `platform_wallet_manager_discover_p2pqkh_addresses`), which
 * takes the manager's. Addresses cross as JSON (`{"hash","storageBytes",
 * "bech32m"}`, records adding the slot, `funds` and `isUsed`), decoded by
 * `P2pqkhCodec`. The method descriptors there are checked only at runtime:
 * change both sides together and keep `SyncAndAddressSymbolsSmokeTest`
 * passing.
 */
internal object P2pqkhNative {
    init { NativeLoader.ensureLoaded() }

    /** `[keyType, accountIndex]`: what Rust derives and receives in unless asked for others. */
    external fun defaults(): LongArray

    external fun addresses(walletHandle: Long): String

    /** The addresses of [hashes], the 32-byte hashes end to end, in that order; the wallet need not hold them. */
    external fun addressForms(walletHandle: Long, hashes: ByteArray): String

    /** `[proven, unprovenAddresses]`. */
    external fun balance(walletHandle: Long): LongArray

    external fun awaitingStorage(walletHandle: Long): String

    external fun receiveAddress(walletHandle: Long, accountIndex: Int, keyType: Int): String

    external fun addressesToDerive(walletHandle: Long, keyType: Int): Long

    external fun derive(walletHandle: Long, keyType: Int, resolverHandle: Long): String

    /**
     * Find every P2PQKH address of the wallet in one call, on the manager's
     * handle: `{"end","derived","passes","showsEveryCredit"}`, `end` being
     * the number of Rust's `P2pqkhDiscoveryEndFFI` (only 1 says that every
     * address was found) and a false `showsEveryCredit` Rust's word that the
     * balance may be short. Blocks until the search ends. A [stopHandle] of
     * 0 is a search nothing stops.
     */
    external fun discover(
        managerHandle: Long,
        walletId: ByteArray,
        keyType: Int,
        resolverHandle: Long,
        stopHandle: Long,
    ): String

    /** A stop for one [discover], made before the search starts; free it with [discoveryStopDestroy]. */
    external fun discoveryStopCreate(): Long

    /** End the search that was handed [stopHandle]. Returns at once. */
    external fun discoveryStop(stopHandle: Long)

    /** Free a stop. A handle that names none is ignored. */
    external fun discoveryStopDestroy(stopHandle: Long)

    /** [hashes] holds the 32-byte hashes end to end. */
    external fun refresh(walletHandle: Long, hashes: ByteArray): String

    /** A null [inputsBlob] lets Rust choose; returns the changeset blob. */
    external fun transfer(
        walletHandle: Long,
        accountIndex: Int,
        inputsBlob: ByteArray?,
        outputsBlob: ByteArray,
        signerHandle: Long,
        resolverHandle: Long,
    ): ByteArray

    /** A null [inputsBlob] withdraws everything the account can; returns the changeset blob. */
    external fun withdraw(
        walletHandle: Long,
        accountIndex: Int,
        inputsBlob: ByteArray?,
        coreAddress: String,
        coreFeePerByte: Int,
        signerHandle: Long,
        resolverHandle: Long,
    ): ByteArray

    /**
     * [withdraw] of everything, refused when its fee would be above [maxFeeCredits].
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
     */
    external fun withdrawWithinFeeLimit(
        walletHandle: Long,
        accountIndex: Int,
        coreAddress: String,
        coreFeePerByte: Int,
        maxFeeCredits: Long,
        signerHandle: Long,
        resolverHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    external fun withdrawAmount(
        walletHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
        coreAddress: String,
        coreFeePerByte: Int,
        signerHandle: Long,
        resolverHandle: Long,
    ): ByteArray

    /** `{"canWithdraw","netWithdrawable","estimatedFee","reason"}`. */
    external fun preflightWithdrawal(
        walletHandle: Long,
        accountIndex: Int,
        coreFeePerByte: Int,
        signerHandle: Long,
    ): String

    /** The JSON of `PlatformAddressAmountsNative.preflightWithdrawalAmount`. */
    external fun preflightWithdrawalAmount(
        walletHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
        coreFeePerByte: Int,
        signerHandle: Long,
    ): String
}
