package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the token shielded pool operations an identity signs
 * and pays for: the deposits into a token's pool (shield, purchase, mint)
 * and the spends of the wallet's notes there with the fee paid by an
 * identity (transfer, unshield, burn). Mirrors
 * `rs-unified-sdk-jni/src/shielded_token_identity.rs`; each function is one
 * call into `platform-wallet-ffi` (`shielded_token_deposit` and
 * `shielded_token_identity_spend`). The parameter lists are checked against
 * the exports by that file's tests: change both sides together.
 *
 * Internal: the public API is the `PlatformWalletManager.shieldedToken*FromIdentity`
 * extension functions. Available only when the native library was built
 * with shielded support ([org.dashfoundation.dashsdk.Sdk.hasShielded]);
 * calling these on a non-shielded build throws [UnsatisfiedLinkError].
 *
 * Unsigned 64-bit amounts cross as their two's-complement `Long`.
 * [identitySignerHandle] is a native `SignerHandle` for the identity's key;
 * [resolverHandle] the manager's `MnemonicResolverHandle` (the spend
 * authority over the notes).
 *
 * Each calls the `_with_wait_result` form. The ones that return nothing take
 * `wantWaitResult` and return the write's evidence text when it is set and
 * the wallet wrote it, null otherwise; [shieldFromIdentityV2] keeps its balance
 * and takes `waitResultOut`, null for no evidence or a one-element array that
 * receives the text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
internal object ShieldedTokenIdentityNative {

    /**
     * Type 26 batch with an identity-paid fee (bridges
     * `platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result`).
     *
     * Renamed from `transferFromIdentity` when the evidence flag was added, so a stale native
     * library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments on a
     * paid write.
     */
    @Suppress("LongParameterList")
    external fun transferFromIdentityV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        identityId: ByteArray,
        dataContractId: ByteArray,
        tokenPosition: Int,
        recipientRaw43: ByteArray,
        amount: Long,
        identitySignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Unshield to an identity's token balance, the fee paid by an identity
     * (bridges
     * `platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result`).
     *
     * Renamed from `unshieldFromIdentity` when the evidence flag was added, so a stale native
     * library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments on a
     * paid write.
     */
    @Suppress("LongParameterList")
    external fun unshieldFromIdentityV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        identityId: ByteArray,
        dataContractId: ByteArray,
        tokenPosition: Int,
        recipientIdentityId: ByteArray,
        amount: Long,
        identitySignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Burn tokens from the pool, the fee paid by an identity (bridges
     * `platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result`).
     *
     * Renamed from `burnFromPoolFromIdentity` when the evidence flag was added, so a stale
     * native library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments
     * on a paid write.
     */
    @Suppress("LongParameterList")
    external fun burnFromPoolFromIdentityV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        identityId: ByteArray,
        dataContractId: ByteArray,
        tokenPosition: Int,
        amount: Long,
        identitySignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * An identity's token balance into the pool (bridges
     * `platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result`).
     * Returns the identity's proved token balance as the two's-complement
     * `Long` of the unsigned value.
     *
     * Renamed from `shieldFromIdentity` when the evidence slot was added, so a stale native
     * library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments on a
     * paid write.
     */
    @Suppress("LongParameterList")
    external fun shieldFromIdentityV2(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        identityId: ByteArray,
        dataContractId: ByteArray,
        tokenPosition: Int,
        amount: Long,
        identitySignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long

    /**
     * An identity's credits buy tokens into the pool (bridges
     * `platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result`).
     *
     * Renamed from `purchaseToPoolFromIdentity` when the evidence flag was added, so a stale
     * native library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments
     * on a paid write.
     */
    @Suppress("LongParameterList")
    external fun purchaseToPoolFromIdentityV2(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        identityId: ByteArray,
        dataContractId: ByteArray,
        tokenPosition: Int,
        tokenCount: Long,
        totalAgreedPrice: Long,
        identitySignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * An identity mints tokens into the pool (bridges
     * `platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result`).
     * [publicNote] is null for none.
     *
     * Renamed from `mintToPoolFromIdentity` when the evidence flag was added, so a stale native
     * library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments on a
     * paid write.
     */
    @Suppress("LongParameterList")
    external fun mintToPoolFromIdentityV2(
        managerHandle: Long,
        walletId: ByteArray,
        shieldedAccount: Int,
        identityId: ByteArray,
        dataContractId: ByteArray,
        tokenPosition: Int,
        amount: Long,
        publicNote: String?,
        identitySignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}
