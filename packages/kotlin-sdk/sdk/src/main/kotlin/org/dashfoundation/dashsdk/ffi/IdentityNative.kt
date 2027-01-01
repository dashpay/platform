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
     * Resume registration from the exact tracked Core outpoint.
     *
     * JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_resumeIdentityWithExistingAssetLock`
     * Descriptor:
     * `(J[BII[BJJZ[Ljava/lang/String;)Lorg/dashfoundation/dashsdk/ffi/IdentityRegistrationNativeResult;`
     *
     * Thinly marshals
     * `platform_wallet_resume_identity_with_existing_asset_lock_signer_with_wait_result`
     * (`waitResultOut`: null, or a one-element array that receives the
     * write's evidence on success),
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
        waitResultOut: Array<String?>?,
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
     * Derive the ECDSA secp256k1 keypairs at key ids 0..[count] of the fixed
     * [identityIndex] on the DIP-9 identity authentication path. Unlike
     * [previewRegistrationKeys] (which fixes the MASTER key slot and walks
     * the *identity* index for the discovery preview), this fixes the
     * identity index and walks the *key* index.
     *
     * Not the keys a new identity registers: those are Rust's decision for
     * the network's protocol version, from [newIdentityKeys]. [count] < 0
     * derives as many keys as the wallet's classical key set holds. Returns
     * the same flat BLOB layout as [previewRegistrationKeys], decoded by
     * [org.dashfoundation.dashsdk.identity.IdentityKeyPreview.decodeAll];
     * each row carries only the derived ECDSA keypair, no role.
     *
     * @param resolverHandle `MnemonicResolverHandle`, needed for
     *   watch-only / external-signable wallets; ignored for resident-key
     *   wallets.
     */
    external fun previewRegistrationKeySet(
        walletHandle: Long,
        resolverHandle: Long,
        identityIndex: Int,
        count: Int,
    ): ByteArray

    /**
     * The keys the identity at [identityIndex] of the wallet registers, with
     * their private keys. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityKeys`;
     * descriptor `(JJI)[B`. Thin marshaler over
     * `platform_wallet_new_identity_keys`: Rust decides the keys at the
     * protocol version the network proves now (how many there are, and each
     * key's type, purpose, security level and derivation path), reading the
     * wallet's seed through [resolverHandle], and estimates the credits an
     * asset lock funding exactly these keys must hold. Blocks on the network,
     * so it is called off the main thread.
     *
     * Returns a flat BLOB (all integers big-endian), decoded by
     * [org.dashfoundation.dashsdk.identity.NewIdentityKeySet.decode]:
     * `u64 fundingMinimumCredits` (for these keys only, without the DashPay
     * pair the host adds; [newIdentityFundingMinimum] gives the figure with
     * it), `u8 takesClassicalDashPayKeys` (Rust's answer at the version the
     * keys were derived at, 0 or 1), `u32 count`, then per key `u32 keyId,
     * u8 keyType, u8 purpose, u8 securityLevel`, a `u16` length and the
     * public key, a `u16` length and the UTF-8 derivation path, a `u16` length
     * and the private key, then the key's contract bounds: `u8 kind` (0 none,
     * 1 a contract, 2 a document type, 3 a contract group), the 32-byte id
     * unless the kind is 0, and for kind 2 a `u16` length and the UTF-8
     * document type. The blob
     * carries the private keys: the caller zeroes it. The Rust copies are
     * wiped before this returns.
     *
     * Throws [DashSDKException]: code 1 for a negative [identityIndex];
     * otherwise the platform-wallet code offset by 1000 (3 for a null
     * resolver handle, 98 for a wallet handle Rust does not know or a wallet
     * removed or re-created while its keys were derived, 6 for a resolver
     * failure or a call inside a runtime, 75 for keys the network admits that
     * the SDK's pinned protocol version cannot build, 81 for a network
     * protocol version this build has no tables for, 99 when the network's
     * version could not be proved or the resolver gave another wallet's
     * mnemonic). Each is marked as not sent.
     */
    external fun newIdentityKeys(
        walletHandle: Long,
        resolverHandle: Long,
        identityIndex: Int,
    ): ByteArray

    /**
     * Provisions a new identity of the wallet: the slot it registers at and
     * its keys, with their private keys. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_provisionNewIdentity`;
     * descriptor `(JJZ)[B`. Thin marshaler over
     * `platform_wallet_provision_new_identity_with_private_keys`: Rust picks
     * the identity index (slot) and holds it, derives the keys a new identity
     * registers there at the protocol version the network proves now and,
     * with [withClassicalDashPayKeys], the classical DashPay pair after them
     * where the network takes it, reading the wallet's seed through
     * [resolverHandle]. Blocks on the network, so it is called off the main
     * thread.
     *
     * Returns a flat BLOB (all integers big-endian), decoded by
     * [org.dashfoundation.dashsdk.identity.NewIdentityKeySet.decodeProvisioned]:
     * `u32 identityIndex` (the slot Rust picked), `u8
     * includesClassicalDashPayKeys` (0 or 1), then the blob of
     * [newIdentityKeys] for all the rows, the pair's included. The blob
     * carries the private keys: the caller zeroes it. The Rust copies are
     * wiped before this returns.
     *
     * Throws [DashSDKException] with the platform-wallet code offset by 1000
     * (3 for a null resolver handle, 98 for a wallet handle Rust does not know
     * or a wallet removed or re-created while its keys were derived, 6 for a
     * resolver failure or a call inside a runtime, 75 for keys the network
     * admits that the SDK's pinned protocol version cannot build, 81 for a
     * network protocol version this build has no tables for, 99 when the
     * network's version could not be proved or the resolver gave another
     * wallet's mnemonic, or the wallet has no identity index left). Each is
     * marked as not sent, and the slot is no longer held.
     */
    external fun provisionNewIdentity(
        walletHandle: Long,
        resolverHandle: Long,
        withClassicalDashPayKeys: Boolean,
    ): ByteArray

    /**
     * Gives back the slot [provisionNewIdentity] provisioned at
     * [identityIndex], for a host that registers nothing there. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_releaseProvisionedIdentitySlot`;
     * descriptor `(JI)Z`. Thin marshaler over
     * `platform_wallet_release_provisioned_identity_slot`: only the wallet's
     * in-memory hold ends. Returns whether a hold was ended.
     *
     * Throws [DashSDKException]: code 1 for a negative [identityIndex];
     * otherwise the platform-wallet code offset by 1000 (98 for a wallet
     * handle Rust does not know, 6 for a call inside a runtime).
     */
    external fun releaseProvisionedIdentitySlot(
        walletHandle: Long,
        identityIndex: Int,
    ): Boolean

    /**
     * The credits an asset lock funding a new identity of the wallet must
     * hold, for a screen to show before any key is derived. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityFundingMinimum`;
     * descriptor `(JZ)J`. Thin marshaler over
     * `platform_wallet_new_identity_funding_minimum`: Rust estimates it at the
     * protocol version the network proves now, for the keys a new identity
     * registers there and, with [includeDashpayKeys], the DashPay pair the
     * host registers after them. Needs no seed. Blocks on the network, so it
     * is called off the main thread.
     *
     * Returns the credits (divide by 1,000, rounding up, for duffs). Throws
     * [DashSDKException] with the platform-wallet code offset by 1000: 98 for
     * a wallet handle Rust does not know, 6 for a call inside a runtime, 75
     * for keys the SDK's pinned protocol version cannot build, 81 for a
     * network protocol version this build has no tables for, and the SDK's
     * code when the network's version could not be proved.
     */
    external fun newIdentityFundingMinimum(
        walletHandle: Long,
        includeDashpayKeys: Boolean,
    ): Long

    /**
     * Whether a new identity of the wallet may register the classical DashPay
     * pair after its keys, at the protocol version the network proves now,
     * for a screen to decide before any key is derived. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityTakesClassicalDashPayKeys`;
     * descriptor `(J)Z`. Thin marshaler over
     * `platform_wallet_new_identity_takes_classical_dashpay_keys`: true where
     * the network has no key exchange contract, false where it has (protocol
     * version 16 on). The [newIdentityKeys] blob carries the same answer for
     * the version its keys were derived at, the one to follow once the keys
     * are at hand. Needs no seed. Blocks on the network, so it is called off
     * the main thread.
     *
     * Throws [DashSDKException] with the platform-wallet code offset by 1000:
     * 98 for a wallet handle Rust does not know, 6 for a call inside a
     * runtime, 81 for a network protocol version this build has no tables
     * for, and the SDK's code when the network's version could not be proved.
     */
    external fun newIdentityTakesClassicalDashPayKeys(walletHandle: Long): Boolean

    /**
     * The keys the identity [identityId] (32 bytes) of the wallet lacks for
     * key exchanges (protocol version 16), with their private keys. JNI
     * symbol: `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_keyExchangeKeys`;
     * descriptor `(JJ[B)[B`. Thin marshaler over
     * `platform_wallet_key_exchange_keys_with_private_keys`: Rust decides
     * whether a key is needed (the network proves a version with key
     * exchanges and the identity, as the network holds it, lacks an enabled
     * key of either role), picks the key ids (normally after the identity's
     * highest, otherwise a lower free id the wallet can derive at), and
     * derives the keys from the wallet's seed,
     * resolved through [resolverHandle] only when a key is needed. Blocks on
     * the network, so it is called off the main thread.
     *
     * Returns the [newIdentityKeys] blob layout, decoded by
     * [org.dashfoundation.dashsdk.identity.KeyExchangeKeySet.decode]: a
     * funding minimum of 0 and a classical DashPay pair byte of 0, then the
     * rows in key id order (a key's role is its type and purpose, not its
     * position), each with its private key (112 bytes for the
     * `ML_KEM_768_ECDH_P384` key, 48 for the `ECDSA_P384` key) and
     * its bounds (kind 2, the key exchange contract, `keyExchange`); no rows
     * when the identity needs no key. The caller zeroes the array once it has
     * stored the keys.
     *
     * Throws [DashSDKException]: code 1 for an [identityId] that is not 32
     * bytes; otherwise the platform-wallet code offset by 1000 (7 for an
     * identity the wallet does not hold, 98 for an unknown wallet handle, 75
     * for an SDK pinned below the version that brought a key type).
     */
    external fun keyExchangeKeys(
        walletHandle: Long,
        resolverHandle: Long,
        identityId: ByteArray,
    ): ByteArray

    /**
     * Whether the identity [identityId] (32 bytes) of the wallet has yet to
     * add a key for key exchanges. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityNeedsKeyExchangeKeys`;
     * descriptor `(J[B)Z`. Thin marshaler over
     * `platform_wallet_identity_needs_key_exchange_keys`: true where the
     * network proves a protocol version with key exchanges and the identity,
     * as the network holds it, lacks an enabled key an exchange can be
     * written to or one that can sign an exchange; false where the network
     * has no key exchanges. Reads no seed. Blocks on the network, so it is
     * called off the main thread.
     *
     * Throws [DashSDKException]: code 1 for an [identityId] that is not 32
     * bytes; otherwise the platform-wallet code offset by 1000 (7 for an
     * identity the wallet does not hold, 98 for an unknown wallet handle).
     */
    external fun identityNeedsKeyExchangeKeys(walletHandle: Long, identityId: ByteArray): Boolean

    /**
     * The classical DashPay keys the identity [identityId] (32 bytes) of the
     * wallet lacks, with their private keys: the secp256k1 ENCRYPTION and
     * DECRYPTION keys a `contactRequest` and a `privateContactRequest` are
     * encrypted with and to. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_classicalDashPayKeys`;
     * descriptor `(JJ[B)[B`. Thin marshaler over
     * `platform_wallet_classical_dashpay_keys_with_private_keys`: Rust decides
     * whether a key is needed, picks the key ids and derives the keys from the
     * wallet's seed, resolved through [resolverHandle] only when a key is
     * needed. Blocks on the network, so it is called off the main thread.
     *
     * Returns the blob [keyExchangeKeys] does, decoded by
     * [org.dashfoundation.dashsdk.identity.ClassicalDashPayKeySet.decode]:
     * each private key is 32 bytes and each key is bound to DashPay's
     * `contactRequest` type. The caller zeroes the array once it has stored
     * the keys.
     *
     * Throws [DashSDKException] with the codes of [keyExchangeKeys], and 1119
     * where Platform would refuse the keys in an identity update.
     */
    external fun classicalDashPayKeys(
        walletHandle: Long,
        resolverHandle: Long,
        identityId: ByteArray,
    ): ByteArray

    /**
     * Whether the identity [identityId] (32 bytes) of the wallet has yet to
     * add a classical DashPay key. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityNeedsClassicalDashPayKeys`;
     * descriptor `(J[B)Z`. Thin marshaler over
     * `platform_wallet_identity_needs_classical_dashpay_keys`: true where the
     * identity, as the network holds it, has no enabled key it can send a
     * `contactRequest` or a `privateContactRequest` with, or none such a
     * request can be encrypted to, at any protocol version. Reads no seed.
     * Blocks on the network, so it is called off the main thread.
     *
     * Throws [DashSDKException] with the codes of
     * [identityNeedsKeyExchangeKeys].
     */
    external fun identityNeedsClassicalDashPayKeys(walletHandle: Long, identityId: ByteArray): Boolean

    /**
     * Resolver-keyed derive of the identity key of [keyType] at
     * ([identityIndex], [keyIndex]), as the wallet derives that key type:
     * the ECDSA identity path for `ECDSA_SECP256K1`, `ECDSA_HASH160` and
     * `EDDSA_25519_HASH160`, the hardened tree for the post-quantum, ML-KEM
     * and composite types, the P-384 tree for `ECDSA_P384`. Bridges
     * `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`.
     *
     * Safe from the **persistence callback**: that callback fires
     * synchronously inside a platform-wallet operation that holds the
     * wallet-manager write lock, so a derive whose capability check re-locks
     * the manager registry would deadlock. This derive is pure (`resolver →
     * mnemonic → seed → key`) and never touches the registry. The network and
     * [walletId] are passed explicitly because the callback has no wallet
     * handle; the resolver resolves the mnemonic keyed by [walletId].
     *
     * @param networkOrd FFINetwork ordinal: 0=Mainnet, 1=Testnet,
     *   2=Devnet, 3=Regtest.
     *
     * With [expectedPublicKeyData] (the identity key's data) Rust returns the
     * key only when it is that key; otherwise it throws [DashSDKException]
     * with [DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND]. `null` skips
     * the check. A key type the wallet does not derive (BLS, a script hash)
     * or a value that names no key type throws as an invalid parameter.
     *
     * @return `[privateKey, publicKeyData]`: the private key in the form dpp
     *   takes it for the key's type (32 bytes for a secp256k1 scalar or an
     *   ML-DSA or SLH-DSA seed, 48 for a P-384 scalar, 64 for an ML-KEM seed,
     *   80 for the ML-DSA-65 + P-384 composite), and the key's data as an
     *   identity holds it. The caller zeroes the private half; the native
     *   copy is wiped before return.
     */
    external fun deriveIdentityKeyOfTypeWithResolver(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        keyType: Int,
        identityIndex: Int,
        keyIndex: Int,
        expectedPublicKeyData: ByteArray?,
    ): Array<ByteArray>

    /**
     * Resolver-keyed sign for an identity key with the key the wallet
     * derives at [derivationPath], the key's breadcrumb path. Bridges
     * `dash_sdk_sign_with_identity_key_at_path_with_resolver`: Rust reads the
     * slot from the path, refuses a path that is not [keyType]'s identity
     * path, and signs only when the key it derives there is the key whose
     * data is [publicKeyData]. Kotlin keeps no breadcrumb path today (it
     * signs identity keys with the private key stored at persist time); this
     * is the counterpart of `KeychainSigner.signIdentityKeyOnDemand` on iOS.
     *
     * @return the signature in the key type's scheme. Throws
     *   [DashSDKException] with the platform-wallet code (offset by 1000):
     *   [DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND] when the wallet
     *   derives no private key of this key at the path, invalid parameter
     *   for a key type not signed this way or a path that does not parse,
     *   signing key unavailable when no mnemonic is stored for [walletId].
     */
    external fun signWithIdentityKeyAtPathWithResolver(
        resolverHandle: Long,
        walletId: ByteArray,
        networkOrd: Int,
        keyType: Int,
        derivationPath: String,
        publicKeyData: ByteArray,
        data: ByteArray,
    ): ByteArray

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
     *   row carries its keyId, DPP role, and any contract bounds (the rows
     *   of [provisionNewIdentity], or the new identity's own keys from
     *   [newIdentityKeys], then any rows
     *   [org.dashfoundation.dashsdk.identity.RegistrationKeys] adds).
     * @param signerHandle identity-key `SignerHandle`.
     * @param coreSignerHandle `MnemonicResolverHandle` for the asset-lock
     *   credit-spend signature.
     * @param waitResultOut null, or a one-element array that receives the
     *   write's evidence on success
     *   (`platform_wallet_register_identity_with_funding_signer_with_wait_result`).
     * @return the 32-byte identity id. Throws [DashSDKException] with the
     *   platform-wallet code offset by 1000 on a failure; 100
     *   (`ErrorIdentityFundingBelowMinimum`, not sent) when [amountDuffs] is
     *   below Rust's estimate for the keys in [pubkeysBlob], refused before
     *   any asset lock is built, its message the JSON
     *   `{"fundingDuffs":<u64>,"minimumDuffs":<u64>}`.
     */
    external fun registerIdentityWithFunding(
        walletHandle: Long,
        amountDuffs: Long,
        accountIndex: Int,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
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
     * Register a new identity funded by the wallet's Platform-payment
     * (DIP-17) address balances, with Rust choosing the input addresses: the
     * ID-08 create path of [registerIdentityFromAddresses] without the
     * host's inputs. JNI symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_IdentityNative_registerIdentityFromAddressesAuto`;
     * descriptor `(JI[BJIJ)[B`. Thin marshaler over
     * `platform_wallet_register_identity_with_signer_auto`: Rust selects the
     * inputs among the platform addresses of [accountIndex], reading their
     * balances from Platform, so the new identity is created holding
     * [amountCredits] and the first input (the one that pays the fee) keeps
     * at least the fee Rust estimates for the identity's keys. No change
     * output; nonces are fetched Rust-side.
     *
     * @param pubkeysBlob the rich key rows to register (same layout as
     *   [registerIdentityWithFunding], encoded by
     *   [org.dashfoundation.dashsdk.identity.IdentityPubkeyCodec.encode]).
     * @param signerHandle used for **both** the identity-key and the
     *   platform-address signing roles (the native `VTableSigner`
     *   dispatches by key-type byte).
     * @return the 32-byte identity id. Throws [DashSDKException]: code 1 for
     *   a negative [identityIndex] or [accountIndex] or an [amountCredits]
     *   that is not positive; otherwise the platform-wallet code offset by
     *   1000, a selection that cannot be made being refused as not sent
     *   before anything is signed (14 `ErrorNoSelectableInputs` when no
     *   address of the account can be an input, the wallet's own codes when
     *   no selection covers the amount with the fee left on the first input
     *   or it needs more inputs than one transition takes).
     */
    external fun registerIdentityFromAddressesAuto(
        walletHandle: Long,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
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
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Create + broadcast a new data contract owned by [ownerIdentityId],
     * signed via [signerHandle]. Thin marshaler over
     * `platform_wallet_create_data_contract_with_signer_with_wait_result` — the whole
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
        waitResultOut: Array<String?>?,
    ): ByteArray

    /**
     * Update + broadcast the existing data contract [contractId] (32 bytes)
     * owned by [ownerIdentityId], signed via [signerHandle]. Thin marshaler
     * over `platform_wallet_update_data_contract_with_signer_with_wait_result` — the wallet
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
        waitResultOut: Array<String?>?,
    ): ByteArray
}
