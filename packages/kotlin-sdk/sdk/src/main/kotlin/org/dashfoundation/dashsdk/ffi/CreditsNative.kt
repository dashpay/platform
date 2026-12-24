package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for identity credit movements — transfer, withdraw, and
 * address-input top-up — mirrors `rs-unified-sdk-jni/src/credits.rs`.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.credits.IdentityCredits]. Handles are raw
 * Rust pointers as [Long] (wallet handle, `SignerHandle`); passing a stale
 * or foreign value is undefined behavior, so ownership is confined to the
 * SDK wrapper classes. Errors throw [DashSDKException].
 *
 * Each function is a thin marshaler over a SINGLE `platform-wallet-ffi`
 * entry point — no orchestration crosses this boundary (see
 * `packages/kotlin-sdk/CLAUDE.md`).
 */
internal object CreditsNative {

    /**
     * The `maxFeeDuffs` that sets no Core miner fee ceiling: -1, which the
     * JNI passes on as the export's `u64::MAX`. Any other negative value is
     * refused.
     */
    const val NO_FEE_CEILING: Long = -1L

    /**
     * Resume an identity top-up from the exact tracked Core outpoint.
     *
     * JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityWithExistingAssetLock`
     * Descriptor: `(J[BI[BJZ)J`.
     *
     * Thinly marshals
     * `platform_wallet_topup_identity_with_existing_asset_lock_signer`,
     * forwarding [consumeInvitationVoucher] verbatim (Rust core refuses
     * invitation locks on every generic path — the flag only authorizes
     * the invitation-reclaim flow). Generic recovery call sites always
     * supply `false`; `IdentityCredits.reclaimInvitationAsTopUp` is the
     * sole `true` caller.
     */
    external fun topUpIdentityWithExistingAssetLock(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityId: ByteArray,
        coreSignerHandle: Long,
        consumeInvitationVoucher: Boolean,
    ): Long

    /**
     * Transfer [amount] credits from [fromIdentityId] to [toIdentityId]
     * (both 32 bytes), signed via [signerHandle] (the identity's
     * transfer-purpose key). No balance is returned — the sender's row
     * refreshes through the persistence changeset.
     */
    external fun transferCredits(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toIdentityId: ByteArray,
        amount: Long,
        signerHandle: Long,
    )

    /**
     * Withdraw [amount] credits from [identityId] (32 bytes) to the
     * Base58Check Dash address [toAddress], signed via [signerHandle].
     * Rust validates the address against the wallet's network. The L1
     * payout is pooled + broadcast asynchronously (no txid returned).
     */
    external fun withdrawCredits(
        walletHandle: Long,
        identityId: ByteArray,
        amount: Long,
        toAddress: String,
        signerHandle: Long,
    )

    /**
     * Top up [identityId] (32 bytes), whoever owns the identity, from
     * Platform-address inputs, signed per-address via [signerHandle] (the
     * platform-address signer). Rust fetches the identity from Platform,
     * never adds it to the wallet, and updates the balance of an identity
     * the wallet manages. Returns the identity's post-transition credit
     * balance.
     *
     * @param inputsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 credits`.
     *   Built by [org.dashfoundation.dashsdk.credits.FundingInput.encode].
     */
    external fun topUpIdentityFromAddresses(
        walletHandle: Long,
        identityId: ByteArray,
        inputsBlob: ByteArray,
        signerHandle: Long,
    ): Long

    /**
     * Top up [identityId] (32 bytes), an identity the wallet manages, from
     * Platform-address inputs, signed per-address via [signerHandle] (the
     * platform-address signer). Returns the post-transition credit balance.
     *
     * **Deprecated:** use [topUpIdentityFromAddresses], which tops up any
     * identity; this one refuses an identity the wallet does not manage.
     *
     * @param inputsBlob as for [topUpIdentityFromAddresses].
     */
    @Deprecated(
        "Use topUpIdentityFromAddresses, which tops up any identity.",
        ReplaceWith("topUpIdentityFromAddresses(walletHandle, identityId, inputsBlob, signerHandle)"),
    )
    external fun topUpFromAddresses(
        walletHandle: Long,
        identityId: ByteArray,
        inputsBlob: ByteArray,
        signerHandle: Long,
    ): Long

    /**
     * Transfer credits from [fromIdentityId] (32 bytes) to one or more
     * Platform-address recipients, signed by the identity's transfer key
     * via [signerHandle]. Returns the sender's post-transfer credit balance.
     *
     * @param outputsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 credits` — the
     *   same row shape [topUpFromAddresses] consumes. Built by
     *   [org.dashfoundation.dashsdk.credits.FundingInput.encode].
     */
    external fun transferCreditsToAddresses(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputsBlob: ByteArray,
        signerHandle: Long,
    ): Long

    /**
     * [transferCreditsToAddresses] to recipients of any address type; binds
     * `platform_wallet_transfer_credits_to_addresses_with_signer_typed`. The
     * fixed-row sibling names P2PKH or P2SH addresses only, which protocol
     * version 16 no longer credits.
     *
     * @param outputsBlob big-endian: `u32 rowCount` then per row
     *   `u8 addressLen, u8[addressLen] address, u64 credits`, each address a
     *   `PlatformAddress`'s storage bytes (see
     *   [org.dashfoundation.dashsdk.wallet.PlatformAddressDestination]).
     *   Rust decodes every address and refuses a malformed or repeated one.
     */
    external fun transferCreditsToAddressesTyped(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputsBlob: ByteArray,
        signerHandle: Long,
    ): Long

    /**
     * Top up [identityId] (32 bytes) by building + broadcasting a **new
     * Core asset lock** — the ID-05 funding path, distinct from
     * [topUpFromAddresses] (ID-06). [amountDuffs] is the Dash amount in
     * duffs to lock; [accountIndex] is the BIP44 standard account the
     * asset lock draws from; [coreSignerHandle] is the manager's
     * `MnemonicResolverHandle` (the asset lock's Core key signs the
     * `IdentityTopUp` transition — no identity signer is needed). Returns
     * the post-transition credit balance.
     */
    external fun topUpIdentityFromCore(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
    ): Long

    /**
     * Top up [identityId] (32 bytes), an identity this wallet does not
     * manage, from a new Core asset lock whose row records the identity.
     * Returns its proved post-transition balance. Descriptor
     * `(J[BJJIJ[BLorg/dashfoundation/dashsdk/ffi/AssetLockBuiltBridge;)J`.
     *
     * [maxFeeDuffs] is the Core miner fee ceiling, non-negative, or
     * [NO_FEE_CEILING] for none.
     *
     * [outOutpoint] (36 bytes) receives the built lock's outpoint
     * (`txid[32] ‖ vout_le[4]`) on every outcome, before any exception is
     * thrown. All zero means no lock is left to resume: either nothing was
     * built, or the lock was built and then abandoned before send (code 93),
     * in which case only [onAssetLockBuilt] saw its outpoint.
     *
     * [onAssetLockBuilt] (or null) receives the same outpoint as soon as the
     * lock is built, before its row is stored or it is broadcast, on the
     * SDK's runtime worker thread, inside this call (see
     * [AssetLockBuiltBridge]).
     *
     * Thinly marshals
     * `platform_wallet_top_up_external_identity_with_funding_signer`.
     */
    external fun topUpExternalIdentityFromCore(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        maxFeeDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
        outOutpoint: ByteArray,
        onAssetLockBuilt: AssetLockBuiltBridge?,
    ): Long

    /**
     * Resume the tracked identity top-up at the outpoint to the identity the
     * lock pays; the caller names none. Descriptor
     * `(J[BIJ)Lorg/dashfoundation/dashsdk/ffi/IdentityTopUpNativeResult;`.
     *
     * Thinly marshals
     * `platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`.
     */
    external fun resumeTopUpToRecordedRecipient(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        coreSignerHandle: Long,
    ): IdentityTopUpNativeResult

    /**
     * Assign [identityId] (32 bytes) as the identity the unassigned unbound
     * top-up lock at the outpoint pays. Descriptor `(J[BI[BZ)V`.
     *
     * Thinly marshals `platform_wallet_assign_identity_top_up_recipient`.
     */
    external fun assignTopUpRecipient(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityId: ByteArray,
        acknowledgeUnknownConsumption: Boolean,
    )
}
