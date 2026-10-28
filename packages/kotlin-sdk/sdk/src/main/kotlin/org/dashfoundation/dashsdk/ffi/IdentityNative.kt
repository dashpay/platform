package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for identity registration, discovery, key preview, and
 * DPNS name registration — mirrors `rs-unified-sdk-jni/src/identity.rs`.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.identity.IdentityRegistration]. Handles are
 * raw Rust pointers as [Long] (wallet handle, `SignerHandle`,
 * `MnemonicResolverHandle`); passing a stale or foreign value is undefined
 * behavior, so ownership is confined to the SDK wrapper classes. Errors
 * throw [DashSDKException].
 *
 * Each function is a thin marshaler over a SINGLE `platform-wallet-ffi`
 * entry point — no orchestration crosses this boundary (see
 * `packages/kotlin-sdk/CLAUDE.md`).
 */
internal object IdentityNative {

    /**
     * Perform one canonical contested-DPNS fetch and full-snapshot cache
     * replacement. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_syncContestedDpnsNames`;
     * descriptor `(J[B)I`. Marshals
     * `platform_wallet_sync_contested_dpns_names` and returns its count. The
     * Android cache is currently process-local and must be refreshed after
     * restart.
     */
    external fun syncContestedDpnsNames(
        walletHandle: Long,
        identityId: ByteArray,
    ): Int

    /**
     * The minimum asset-lock value (duffs) registering the layout with
     * `IdentityCreationKeyLayout.nativeCode` [layout] needs at the wallet's
     * platform version (thin marshal of
     * `platform_wallet_identity_creation_min_funding_duffs`).
     */
    external fun identityCreationMinFundingDuffs(walletHandle: Long, layout: Int): Long

    /**
     * The minimum fees (credits) of an address-funded identity create of
     * [layout], one per input count from 1 to the protocol maximum (thin
     * marshal of `platform_wallet_identity_creation_from_addresses_min_fees`).
     */
    external fun identityCreationFromAddressesMinFees(walletHandle: Long, layout: Int): LongArray

    /**
     * The `IdentityCreationKeyLayout.nativeCode` Rust decides for resuming
     * the tracked registration lock at the outpoint (thin marshal of
     * `platform_wallet_resume_identity_key_layout`): the four pre-DIP-11
     * keys when the lock cannot fund the DIP-11 key set, else the new-identity
     * layout.
     */
    external fun resumeIdentityKeyLayout(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
    ): Int

    /**
     * Resume registration from the exact tracked Core outpoint.
     *
     * JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_resumeIdentityWithExistingAssetLock`
     * Descriptor:
     * `(J[BII[BJJZ)Lorg/dashfoundation/dashsdk/ffi/IdentityRegistrationNativeResult;`
     *
     * Thinly marshals
     * `platform_wallet_resume_identity_with_existing_asset_lock_signer`,
     * forwarding [consumeInvitationVoucher] verbatim (Rust core refuses
     * invitation locks on every generic path — the flag only authorizes
     * the invitation-reclaim flow). Generic recovery call sites always
     * supply `false`;
     * `IdentityRegistration.reclaimInvitationAsNewIdentity` is the sole
     * `true` caller.
     */
    external fun resumeIdentityWithExistingAssetLock(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        consumeInvitationVoucher: Boolean,
    ): IdentityRegistrationNativeResult

    /**
     * Derive the first [count] identity-authentication keypairs the wallet
     * would probe during a discovery scan, starting at [startIndex]. A
     * pure-compute view — no Platform RPCs.
     *
     * Returns a flat BLOB decoded by
     * [org.dashfoundation.dashsdk.identity.IdentityKeyPreview.decodeAll]:
     * `u32 rowCount` then per row `u32 identityIndex, u16 pathLen,
     * pathUtf8, u8[33] pubkey, u8[32] privkey` (all big-endian). The Rust
     * preview buffer (incl. private material) is zeroized + freed before
     * this returns. [count] < 0 uses the Rust gap-limit default.
     *
     * @param resolverHandle `MnemonicResolverHandle`, needed for
     *   watch-only / external-signable wallets; ignored for resident-key
     *   wallets.
     */
    external fun previewRegistrationKeys(
        walletHandle: Long,
        resolverHandle: Long,
        startIndex: Int,
        count: Int,
    ): ByteArray

    /**
     * Derive the full identity-registration key **set** for a single
     * identity at the fixed [identityIndex]. Unlike
     * [previewRegistrationKeys] (which fixes the MASTER key slot and walks
     * the *identity* index for the discovery preview), this fixes the
     * identity index and walks the *key* index — so it returns every
     * keypair a freshly-created identity is built from.
     *
     * One keypair is derived per slot of the Rust identity-creation key
     * layout selected by [layout]. Returns the same flat BLOB layout as [previewRegistrationKeys],
     * decoded by
     * [org.dashfoundation.dashsdk.identity.IdentityKeyPreview.decodeAll].
     * The row carries only the derived ECDSA keypair — the per-key DPP role
     * comes from the same Rust layout via [identityCreationKeyLayout].
     *
     * @param resolverHandle `MnemonicResolverHandle`, needed for
     *   watch-only / external-signable wallets; ignored for resident-key
     *   wallets.
     * @param layout `IdentityCreationKeyLayout.nativeCode` — one keypair is
     *   derived per slot of that layout.
     */
    external fun previewRegistrationKeySet(
        walletHandle: Long,
        resolverHandle: Long,
        identityIndex: Int,
        layout: Int,
    ): ByteArray

    /**
     * The identity-creation key layout Rust owns, as the BLOB decoded by
     * [org.dashfoundation.dashsdk.identity.RegistrationKeys.decodeLayout].
     *
     * @param layout `IdentityCreationKeyLayout.nativeCode`.
     */
    external fun identityCreationKeyLayout(layout: Int): ByteArray

    /**
     * Resolver-keyed single-slot identity private-key derive for the
     * **persistence-callback** path.
     *
     * The identity-key persistence callback fires synchronously from
     * inside a platform-wallet operation that holds the wallet-manager
     * write lock, so any derive whose capability check re-locks the
     * manager registry would deadlock. This variant routes through a
     * **pure** Rust derive (`resolver → mnemonic → master → key`) that
     * never touches the wallet-manager registry, so it is safe to call
     * from the callback.
     *
     * The network + [walletId] are passed explicitly because the callback
     * has no wallet handle; the resolver resolves the mnemonic keyed by
     * [walletId].
     *
     * @param networkOrd FFINetwork ordinal: 0=Mainnet, 1=Testnet,
     *   2=Devnet, 3=Regtest.
     * @return the 32-byte private-key scalar.
     */
    external fun deriveIdentityPrivateKeyWithResolver(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        identityIndex: Int,
        keyIndex: Int,
    ): ByteArray

    /**
     * Keypair variant of the resolver-keyed slot derive:
     * `[privateKey(32), publicKey]`. The public half is required by
     * IdentityUpdateTransition add-key rows.
     */
    external fun deriveIdentityKeyPairWithResolver(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        identityIndex: Int,
        keyIndex: Int,
    ): Array<ByteArray>

    /**
     * DashPay Connect key derivation at the DIP-13 sub-feature paths
     * `m/9'/coin'/5'/<subFeature>'/0'/identityId'/leaf'[/purpose'/rotation']`
     * (dashpay/dips#191). Bridges `dash_sdk_derive_connect_key_v2_with_resolver`,
     * a pure resolver-keyed derive like the slot derives above. Renamed from
     * `deriveConnectKeyWithResolver` when the rotation argument was added, so a
     * stale native library fails with `UnsatisfiedLinkError` instead of
     * receiving mismatched arguments.
     *
     * @param subFeature 6 (session authentication; [leaf] is the request
     *   id) or 7 (app encryption; [leaf] is the bound contract's id).
     * @param identityId the identity's 32-byte id (a DIP-14 hardened child).
     * @param leaf the 32-byte leaf (a DIP-14 hardened child).
     * @param purpose 0 with sub-feature 6 (no purpose level), or the half
     *   of an encryption pair with sub-feature 7: 1 ENCRYPTION,
     *   2 DECRYPTION.
     * @param rotation 0 with sub-feature 6 (no rotation level), or the
     *   non-negative `rotation'` level with sub-feature 7 (0 for the first
     *   pair). Any other combination throws.
     * @return `[privateKey(32), publicKey(33)]`.
     */
    external fun deriveConnectKeyV2WithResolver(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        subFeature: Int,
        identityId: ByteArray,
        leaf: ByteArray,
        purpose: Int,
        rotation: Int,
    ): Array<ByteArray>

    /**
     * Pre-rotation DashPay Connect app encryption key at
     * `m/9'/coin'/5'/7'/0'/identityId'/contractId'/purpose'` (no
     * `rotation'` level), for recognising keys registered on testnet/devnet
     * before DIP-13 gained that level. Bridges
     * `dash_sdk_derive_legacy_app_encryption_key_with_resolver`.
     *
     * @param purpose 1 ENCRYPTION or 2 DECRYPTION; anything else throws.
     * @return `[privateKey(32), publicKey(33)]`.
     */
    external fun deriveLegacyAppEncryptionKeyWithResolver(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        identityId: ByteArray,
        contractId: ByteArray,
        purpose: Int,
    ): Array<ByteArray>

    /**
     * Register a new identity funded from the wallet's Core balance. The
     * single FFI entry point the registration coordinator's body invokes.
     *
     * @param pubkeysBlob the rich key rows to register, encoded by
     *   [org.dashfoundation.dashsdk.identity.IdentityPubkeyCodec.encode] — each
     *   row carries its keyId, DPP role, and any contract bounds (built from
     *   [org.dashfoundation.dashsdk.identity.RegistrationKeys]).
     * @param signerHandle identity-key `SignerHandle`.
     * @param coreSignerHandle `MnemonicResolverHandle` for the asset-lock
     *   credit-spend signature.
     * @return the 32-byte identity id.
     */
    external fun registerIdentityWithFunding(
        walletHandle: Long,
        amountDuffs: Long,
        accountIndex: Int,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray

    /**
     * Register a new identity funded by the wallet's already-committed
     * Platform-payment (DIP-17) address balances — the ID-08 create path,
     * distinct from [registerIdentityWithFunding] (ID-01) which builds a
     * new Core asset lock.
     *
     * @param pubkeysBlob the rich key rows to register (same layout as
     *   [registerIdentityWithFunding], encoded by
     *   [org.dashfoundation.dashsdk.identity.IdentityPubkeyCodec.encode]).
     * @param signerHandle used for **both** the identity-key and the
     *   platform-address signing roles (the native `VTableSigner`
     *   dispatches by key-type byte).
     * @param inputsBlob the funding addresses, big-endian: `u32 rowCount`
     *   then per row `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash,
     *   u64 credits`. Built by
     *   [org.dashfoundation.dashsdk.credits.FundingInput.encode]. Nonces
     *   are auto-fetched Rust-side.
     * @return the 32-byte identity id.
     */
    external fun registerIdentityFromAddresses(
        walletHandle: Long,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        inputsBlob: ByteArray,
    ): ByteArray

    /**
     * Scan the wallet's identity-authentication tree for registered
     * identities (gap-limit walk, Rust-side). Returns the concatenated
     * 32-byte ids (length is a multiple of 32). [startIndex] < 0 uses the
     * Rust default start.
     */
    external fun discoverIdentities(
        walletHandle: Long,
        resolverHandle: Long,
        startIndex: Int,
        gapLimit: Int,
    ): ByteArray

    /**
     * Register a DPNS name for [identityId] (32 bytes), signed via
     * [signerHandle]. Returns the full domain name (e.g. `"alice.dash"`).
     *
     * @param maxContestFund the most, in credits, the identity pays into
     *   the contest a contested name joins; `0` states the current fund to
     *   join, read just before signing. Must be non-negative.
     */
    external fun registerDpnsName(
        walletHandle: Long,
        identityId: ByteArray,
        label: String,
        maxContestFund: Long,
        signerHandle: Long,
    ): String

    /**
     * Create + broadcast a new data contract owned by [ownerIdentityId],
     * signed via [signerHandle]. Thin marshaler over
     * `platform_wallet_create_data_contract_with_signer` — the whole
     * build/validate/broadcast pipeline is in platform-wallet.
     *
     * [documentsSchemaJson] is required; the rest are optional (`null` or
     * empty ⇒ the section is omitted). Returns the 32-byte contract id.
     */
    external fun createDataContract(
        walletHandle: Long,
        ownerIdentityId: ByteArray,
        documentsSchemaJson: String,
        tokensSchemaJson: String?,
        groupsSchemaJson: String?,
        keywordsJson: String?,
        description: String?,
        configJson: String?,
        signerHandle: Long,
    ): ByteArray

    /**
     * Update + broadcast the existing data contract [contractId] (32 bytes)
     * owned by [ownerIdentityId], signed via [signerHandle]. Thin marshaler
     * over `platform_wallet_update_data_contract_with_signer` — the wallet
     * fetches the live contract, bumps its version, and *merges* the
     * supplied sections additively (omitted keys keep their on-chain
     * definition). Unlike the document ops there is **no** `signingKeyId` —
     * the wallet selects the key internally.
     *
     * [documentsSchemaJson] is required; the rest are optional (`null` or
     * empty ⇒ the section is omitted). [expectedCurrentVersion] is the
     * contract version the caller reviewed: the wallet refuses the update
     * when Platform holds another version; 0 means no check. Returns the
     * 32-byte updated contract id.
     */
    external fun updateDataContractAtReviewedVersion(
        walletHandle: Long,
        ownerIdentityId: ByteArray,
        contractId: ByteArray,
        documentsSchemaJson: String,
        tokensSchemaJson: String?,
        groupsSchemaJson: String?,
        keywordsJson: String?,
        description: String?,
        configJson: String?,
        expectedCurrentVersion: Long,
        signerHandle: Long,
    ): ByteArray
}
