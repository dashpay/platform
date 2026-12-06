package org.dashfoundation.dashsdk.security

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.persistence.DerivedKeyStoreResult
import org.dashfoundation.dashsdk.persistence.PrivateKeyDeriver
import org.dashfoundation.dashsdk.persistence.toHex

/**
 * Production [PrivateKeyDeriver]: derives an identity key's private key via
 * Rust, by the key's type, and encrypts it into [WalletStorage].
 *
 * This is the Android realization of the `packages/kotlin-sdk/CLAUDE.md`
 * "one allowed exception" — Rust performs the whole `mnemonic → seed →
 * path → key` derivation behind a single FFI call; Kotlin only encrypts
 * the returned bytes into Keystore-backed storage and never derives.
 *
 * ## Rust decides the key
 *
 * Every derive goes through
 * [IdentityNative.deriveIdentityKeyOfTypeWithResolver] with the row's key
 * type and the row's public key data as the expected data. Rust derives the
 * key as the wallet derives that type (the ECDSA identity path for
 * `ECDSA_SECP256K1` / `ECDSA_HASH160`, the hardened tree for `ML_DSA_65`,
 * `SLH_DSA_SHA2_128S` and `ML_DSA_65_HASH256`) and hands it back only when
 * its public key data is the key's; otherwise it answers
 * [DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND], which this deriver
 * turns into [IdentityKeyDerivationMismatchException] before anything is
 * stored. Kotlin compares no key bytes. The private key's length depends on
 * the key type; it is stored as Rust gives it.
 *
 * ## Why the resolver-keyed FFI
 *
 * The identity-key persist callback fires synchronously from inside a
 * platform-wallet operation that holds the wallet-manager **write** lock
 * (`registration.rs` persists the identity changeset under
 * `wallet_manager.write().await`). A wallet-handle-keyed derive would
 * re-`blocking_read` that same RwLock in its capability check and
 * **deadlock**. The resolver-keyed derive is pure (`resolver → mnemonic →
 * seed → key`) and never touches the wallet-manager registry, so it is safe
 * from the callback. The mnemonic is resolved on the
 * [mnemonicResolverHandle] keyed by `walletId`.
 *
 * Reference: `PlatformWalletPersistenceHandler.swift`'s
 * `deriveAndStoreIdentityKey` (Swift inlines the pipeline; we push it
 * down to Rust, per doctrine).
 *
 * @param network the manager's network (network-locked); its
 *   [Network.ffiValue] is the FFINetwork ordinal the FFI derive expects.
 * @param mnemonicResolverHandle the live `MnemonicResolverHandle`.
 * @param walletStorage where the encrypted private key lands, keyed by
 *   public-key hex so [KeystoreSigner] can locate it at signing time.
 */
class IdentityKeyPrivateKeyDeriver(
    private val network: Network,
    private val mnemonicResolverHandle: Long,
    private val walletStorage: WalletStorage,
) : PrivateKeyDeriver {

    /**
     * Throws [IdentityKeyDerivationMismatchException], on both the store and
     * the repair ([force]) path, when the key Rust derives at the slot is not
     * the key whose data is [publicKeyData]; nothing is stored then. The
     * persistence callback records such a key watch-only with a pending
     * repair entry naming the mismatch, as it does for any failed derive.
     */
    override fun deriveAndStore(
        walletId: ByteArray,
        publicKeyData: ByteArray,
        identityIndex: Int,
        keyIndex: Int,
        keyType: Int,
        force: Boolean,
    ): DerivedKeyStoreResult {
        val pubkeyHex = publicKeyData.toHex()
        var privateKey: ByteArray? = null
        // One derive for both paths, run OUTSIDE WalletStorage's private-key
        // lock (the storeIfAbsent/replacePrivateKey contract). Rust checks the
        // derived key is the key before handing it back, so a wrong slot or a
        // breadcrumb of another key type never reaches storage: a mis-indexed
        // repair (dashpay/platform#4060 blocker 1) would otherwise persist a
        // valid but unusable key that round-trips through encrypt/decrypt.
        val deriveVerified: suspend () -> ByteArray = {
            val pair = try {
                IdentityNative.deriveIdentityKeyOfTypeWithResolver(
                    networkOrd = network.ffiValue,
                    walletId = walletId,
                    resolverHandle = mnemonicResolverHandle,
                    keyType = keyType,
                    identityIndex = identityIndex,
                    keyIndex = keyIndex,
                    expectedPublicKeyData = publicKeyData,
                )
            } catch (e: DashSDKException) {
                if (e.code != DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND) throw e
                throw IdentityKeyDerivationMismatchException(
                    "the key type $keyType key derived at slot $identityIndex/$keyIndex is " +
                        "not the identity key $pubkeyHex — refusing to store an unusable " +
                        "key (the derivation breadcrumbs are wrong or corrupt)",
                    e,
                )
            }
            privateKey = pair.firstOrNull()
            check(pair.size == 2) { "key derive returned ${pair.size} elements" }
            pair[0]
        }
        // WalletStorage.storeIfAbsent is suspend; the callback thread
        // already runs everything under runBlocking on the persistence
        // dispatcher, so a nested runBlocking here is consistent with the
        // handler's own pattern (Room DAOs, resolver reads). It checks for
        // an existing (decryptable) entry and records ownerWalletId's
        // ownership atomically with the store, so it derives via Rust ONLY
        // when the alias doesn't already have a usable stored private key
        // under ANY owner — a re-derive of an existing key would just
        // reproduce the same deterministic bytes.
        //
        // force = true (the repair path, dashpay/platform#4060 finding 6)
        // routes through WalletStorage.replacePrivateKey instead: the
        // usability short-circuit is exactly what must NOT run when a
        // shape+fingerprint-valid but undecryptable blob is being repaired.
        val wasNewlyCreated = try {
            runBlocking {
                if (force) {
                    walletStorage.replacePrivateKey(
                        pubkeyHex,
                        ownerWalletId = walletId,
                        derive = deriveVerified,
                    )
                    true
                } else {
                    walletStorage.storeIfAbsent(
                        pubkeyHex,
                        ownerWalletId = walletId,
                        derive = deriveVerified,
                    )
                }
            }
        } finally {
            // Scrub the only copy that escaped Rust, if a derive happened.
            privateKey?.fill(0)
        }
        // Recorded identifier on the persisted row — mirrors the
        // `WalletStorage` privkey storage-key prefix (`"privkey."`) and
        // Swift's keychain account string, so the explorer/signer can
        // reason about it uniformly.
        return DerivedKeyStoreResult(PRIVKEY_IDENTIFIER_PREFIX + pubkeyHex, wasNewlyCreated)
    }

    override fun deleteUnownedStored(
        pubkeyHexes: Collection<String>,
        excludingWalletId: ByteArray,
    ): Set<String> =
        // Rollback counterpart of the store above — a failed changeset
        // round deletes the aliases it CREATED (their rows never commit).
        // Same nested-runBlocking rationale as deriveAndStore; the
        // ownership check and the delete run under WalletStorage's own
        // single lock hold (see deleteUnownedPrivateKeys), so a sibling
        // wallet's concurrent storeIfAbsent can't adopt one of these
        // aliases in a window between a separate check and this delete.
        // Throws on an atomicity failure, per the interface contract (the
        // handler keeps the cleanup record alive until a deletion
        // succeeds).
        runBlocking { walletStorage.deleteUnownedPrivateKeys(pubkeyHexes, excludingWalletId) }

    internal companion object {
        /** Matches `WalletStorage`'s private `PRIVKEY_PREFIX`. */
        const val PRIVKEY_IDENTIFIER_PREFIX = "privkey."
    }
}

/**
 * Rust derived a key at the requested slot, of the requested key type, that
 * is not the identity key it was asked for — the (identityIndex, keyIndex)
 * or the key type do not belong to the key's public key data (Rust's
 * `NotFound`, [DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND]). Thrown
 * BEFORE any Keystore write, on the store and the repair path alike, so a
 * mis-indexed derive persists nothing and a repair never clears the
 * pending-repair state (dashpay/platform#4060 blocker 1).
 */
class IdentityKeyDerivationMismatchException(
    message: String,
    cause: Throwable? = null,
) : RuntimeException(message, cause)
