package org.dashfoundation.dashsdk.security

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.persistence.DerivedKeyStoreResult
import org.dashfoundation.dashsdk.persistence.PrivateKeyDeriver
import org.dashfoundation.dashsdk.persistence.toHex
import kotlin.coroutines.cancellation.CancellationException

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
 * [DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND]. Kotlin compares no key
 * bytes. The private key's length depends on the key type; it is stored as
 * Rust gives it.
 *
 * ## An entry already stored
 *
 * On the store path (`force = false`) the derive always comes first. The key
 * Rust hands back is the key's, so it is stored, replacing any entry
 * ([WalletStorage.storeVerifiedPrivateKey]): a stale entry an older,
 * unchecked derive left for another key is overwritten, never reported
 * usable on its blob's shape and fingerprint. When Rust derives another key
 * at the slot, or the derive fails (the mnemonic cannot be read, for
 * example), an entry already stored is reported usable only when Rust
 * accepts its private key for the key's type and data
 * ([WalletStorage.checkStoredPrivateKey], checked with
 * [SignerNative.signWithIdentityPrivateKey], whose `NotFound` means "not the
 * key's private key"): a valid imported key the recovery phrase cannot
 * recreate is kept that way. An entry Rust refuses, or one that cannot be
 * read now, is left as it is and not reported usable
 * ([IdentityKeyStoredEntryUnresolvedException]). With no entry stored, Rust
 * deriving another key throws [IdentityKeyDerivationMismatchException] and
 * any other derive failure propagates.
 *
 * The store is a public-key encrypt and never prompts. The mnemonic read the
 * derive needs is a decrypt under the master alias, which carries no
 * user-authentication gate but is lock-bound (`setUnlockedDeviceRequired`)
 * on a device with a secure lock screen; checking a stored entry decrypts it
 * under the identity-keys alias, which under [KeySecurityPolicy.AUTH_GATED]
 * also needs a recent user authentication. Neither prompts here.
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
 * [mnemonicResolverHandle] keyed by `walletId`. The stored-key check is a
 * pure Rust call too.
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
class IdentityKeyPrivateKeyDeriver internal constructor(
    private val network: Network,
    private val mnemonicResolverHandle: Long,
    private val walletStorage: WalletStorage,
    private val native: IdentityKeyNative,
) : PrivateKeyDeriver {

    constructor(
        network: Network,
        mnemonicResolverHandle: Long,
        walletStorage: WalletStorage,
    ) : this(network, mnemonicResolverHandle, walletStorage, IdentityKeyNative.Jni)

    /**
     * See [PrivateKeyDeriver.deriveAndStore] and the class docs. Throws
     * [IdentityKeyDerivationMismatchException] when the key Rust derives at
     * the slot is not the key whose data is [publicKeyData] and no entry is
     * stored for it (on the repair path, [force], whatever is stored);
     * nothing is stored then. Throws
     * [IdentityKeyStoredEntryUnresolvedException] when the derive gave no
     * key and the stored entry is not shown usable. The persistence callback
     * records either as a watch-only key with a pending repair entry naming
     * the reason, as it does for any failed derive.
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
        // Recorded identifier on the persisted row: it mirrors the
        // `WalletStorage` privkey storage-key prefix (`"privkey."`) and
        // Swift's keychain account string, so the explorer/signer can
        // reason about it uniformly.
        val identifier = PRIVKEY_IDENTIFIER_PREFIX + pubkeyHex
        val derive = {
            deriveCheckedPrivateKey(walletId, publicKeyData, identityIndex, keyIndex, keyType)
        }

        // WalletStorage's calls are suspend; the callback thread already runs
        // everything under runBlocking on the persistence dispatcher, so a
        // nested runBlocking here is consistent with the handler's own
        // pattern (Room DAOs, resolver reads). Every native call (the derive,
        // the stored-key check) runs outside WalletStorage's private-key lock.
        if (force) {
            // The repair path (dashpay/platform#4060 finding 6) re-derives and
            // replaces whatever is stored; it never falls back to the entry.
            var privateKey: ByteArray? = null
            try {
                runBlocking {
                    walletStorage.replacePrivateKey(pubkeyHex, ownerWalletId = walletId) {
                        mismatchOrSelf(keyType, identityIndex, keyIndex, pubkeyHex) {
                            derive()
                        }.also { privateKey = it }
                    }
                }
            } finally {
                // Scrub the only copy that escaped Rust, if a derive happened.
                privateKey?.fill(0)
            }
            return DerivedKeyStoreResult(identifier, wasNewlyCreated = true)
        }

        val privateKey = try {
            derive()
        } catch (cancellation: CancellationException) {
            throw cancellation
        } catch (deriveFailure: Exception) {
            return adoptStoredEntry(
                walletId, publicKeyData, pubkeyHex, identifier,
                identityIndex, keyIndex, keyType, deriveFailure,
            )
        }
        try {
            // Rust checked the key against publicKeyData: store it, replacing
            // any entry. An entry that existed before stays "not newly
            // created", so a rolled-back round never deletes it.
            val existed = runBlocking {
                walletStorage.storeVerifiedPrivateKey(pubkeyHex, walletId, privateKey)
            }
            return DerivedKeyStoreResult(identifier, wasNewlyCreated = !existed)
        } finally {
            privateKey.fill(0)
        }
    }

    /**
     * The derive gave no key ([deriveFailure]): an entry already stored for
     * the key counts only when Rust accepts its private key for the key's
     * type and data. With no entry stored, the derive's failure is the
     * outcome, as before ([IdentityKeyDerivationMismatchException] for Rust
     * deriving another key at the slot).
     */
    private fun adoptStoredEntry(
        walletId: ByteArray,
        publicKeyData: ByteArray,
        pubkeyHex: String,
        identifier: String,
        identityIndex: Int,
        keyIndex: Int,
        keyType: Int,
        deriveFailure: Exception,
    ): DerivedKeyStoreResult {
        val check = try {
            runBlocking {
                walletStorage.checkStoredPrivateKey(pubkeyHex, walletId) { storedPrivateKey ->
                    storedPrivateKeySigns(keyType, publicKeyData, storedPrivateKey)
                }
            }
        } catch (cancellation: CancellationException) {
            throw cancellation
        } catch (tombstoned: WalletTombstonedException) {
            throw tombstoned
        } catch (e: Exception) {
            throw IdentityKeyStoredEntryUnresolvedException(
                "the key type $keyType key $pubkeyHex was not derived at slot " +
                    "$identityIndex/$keyIndex (${deriveFailure.message}) and checking the " +
                    "private key stored for it failed (${e.message}); the stored entry is " +
                    "left as it is",
                e,
            )
        }
        return when (check) {
            WalletStorage.StoredPrivateKeyCheck.USABLE ->
                DerivedKeyStoreResult(identifier, wasNewlyCreated = false)
            WalletStorage.StoredPrivateKeyCheck.ABSENT ->
                throw mismatchOrSelf(deriveFailure, keyType, identityIndex, keyIndex, pubkeyHex)
            WalletStorage.StoredPrivateKeyCheck.REFUSED ->
                throw IdentityKeyStoredEntryUnresolvedException(
                    "the key type $keyType key $pubkeyHex was not derived at slot " +
                        "$identityIndex/$keyIndex (${deriveFailure.message}), and Rust refuses " +
                        "the private key stored for it as not this key's; the stored entry is " +
                        "left as it is",
                    deriveFailure,
                )
            WalletStorage.StoredPrivateKeyCheck.UNREADABLE ->
                throw IdentityKeyStoredEntryUnresolvedException(
                    "the key type $keyType key $pubkeyHex was not derived at slot " +
                        "$identityIndex/$keyIndex (${deriveFailure.message}), and the private " +
                        "key stored for it cannot be read now (device locked, authentication " +
                        "needed, or its Keystore key is gone); the stored entry is left as it is",
                    deriveFailure,
                )
        }
    }

    /**
     * Rust's typed, checked derive: the private key of the key of [keyType]
     * at the slot, handed back only when it is the key whose data is
     * [publicKeyData]. The caller owns (and zeroes) the returned array.
     */
    private fun deriveCheckedPrivateKey(
        walletId: ByteArray,
        publicKeyData: ByteArray,
        identityIndex: Int,
        keyIndex: Int,
        keyType: Int,
    ): ByteArray {
        val pair = native.deriveIdentityKeyOfType(
            networkOrd = network.ffiValue,
            walletId = walletId,
            resolverHandle = mnemonicResolverHandle,
            keyType = keyType,
            identityIndex = identityIndex,
            keyIndex = keyIndex,
            expectedPublicKeyData = publicKeyData,
        )
        if (pair.size != 2) {
            pair.firstOrNull()?.fill(0)
            error("key derive returned ${pair.size} elements")
        }
        return pair[0]
    }

    /**
     * Whether Rust signs for the key of [keyType] whose data is
     * [publicKeyData] with [privateKey]: Rust checks the private key is the
     * key's before it signs (`NotFound` otherwise). A fixed message is signed
     * and the signature dropped. Any other failure throws.
     */
    private fun storedPrivateKeySigns(
        keyType: Int,
        publicKeyData: ByteArray,
        privateKey: ByteArray,
    ): Boolean = try {
        native.signWithIdentityPrivateKey(
            keyType = keyType,
            publicKey = publicKeyData,
            privateKey = privateKey,
            networkOrd = network.ffiValue,
            data = STORED_KEY_CHECK_MESSAGE,
        ) != null
    } catch (e: DashSDKException) {
        if (e.code == DashSDKException.CODE_NOT_FOUND) false else throw e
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
        // wallet's concurrent store or adoption can't land on one of these
        // aliases in a window between a separate check and this delete.
        // Throws on an atomicity failure, per the interface contract (the
        // handler keeps the cleanup record alive until a deletion
        // succeeds).
        runBlocking { walletStorage.deleteUnownedPrivateKeys(pubkeyHexes, excludingWalletId) }

    internal companion object {
        /** Matches `WalletStorage`'s private `PRIVKEY_PREFIX`. */
        const val PRIVKEY_IDENTIFIER_PREFIX = "privkey."

        /** What the stored-key check has Rust sign; the signature is dropped. */
        private val STORED_KEY_CHECK_MESSAGE =
            "dash-sdk stored identity key check".toByteArray(Charsets.UTF_8)

        /**
         * Runs [derive], turning Rust's `NotFound` (another key at the slot)
         * into [IdentityKeyDerivationMismatchException].
         */
        private inline fun <T> mismatchOrSelf(
            keyType: Int,
            identityIndex: Int,
            keyIndex: Int,
            pubkeyHex: String,
            derive: () -> T,
        ): T = try {
            derive()
        } catch (e: DashSDKException) {
            throw mismatchOrSelf(e, keyType, identityIndex, keyIndex, pubkeyHex)
        }

        /**
         * [IdentityKeyDerivationMismatchException] for Rust's `NotFound` from
         * the checked derive, [failure] itself otherwise.
         */
        private fun mismatchOrSelf(
            failure: Exception,
            keyType: Int,
            identityIndex: Int,
            keyIndex: Int,
            pubkeyHex: String,
        ): Exception =
            if (failure is DashSDKException &&
                failure.code == DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND
            ) {
                IdentityKeyDerivationMismatchException(
                    "the key type $keyType key derived at slot $identityIndex/$keyIndex is " +
                        "not the identity key $pubkeyHex; refusing to store an unusable " +
                        "key (the derivation breadcrumbs are wrong or corrupt)",
                    failure,
                )
            } else {
                failure
            }
    }
}

/**
 * The two Rust calls [IdentityKeyPrivateKeyDeriver] makes, as a seam: JVM
 * tests stand in for the native library, which they never load. [Jni] is the
 * production binding.
 */
internal interface IdentityKeyNative {
    /** [IdentityNative.deriveIdentityKeyOfTypeWithResolver]. */
    fun deriveIdentityKeyOfType(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        keyType: Int,
        identityIndex: Int,
        keyIndex: Int,
        expectedPublicKeyData: ByteArray?,
    ): Array<ByteArray>

    /** [SignerNative.signWithIdentityPrivateKey]. */
    fun signWithIdentityPrivateKey(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        networkOrd: Int,
        data: ByteArray,
    ): ByteArray?

    /** The JNI bindings. */
    object Jni : IdentityKeyNative {
        override fun deriveIdentityKeyOfType(
            networkOrd: Int,
            walletId: ByteArray,
            resolverHandle: Long,
            keyType: Int,
            identityIndex: Int,
            keyIndex: Int,
            expectedPublicKeyData: ByteArray?,
        ): Array<ByteArray> = IdentityNative.deriveIdentityKeyOfTypeWithResolver(
            networkOrd = networkOrd,
            walletId = walletId,
            resolverHandle = resolverHandle,
            keyType = keyType,
            identityIndex = identityIndex,
            keyIndex = keyIndex,
            expectedPublicKeyData = expectedPublicKeyData,
        )

        override fun signWithIdentityPrivateKey(
            keyType: Int,
            publicKey: ByteArray,
            privateKey: ByteArray,
            networkOrd: Int,
            data: ByteArray,
        ): ByteArray? = SignerNative.signWithIdentityPrivateKey(
            keyType,
            publicKey,
            privateKey,
            networkOrd,
            data,
        )
    }
}

/**
 * Rust derived a key at the requested slot, of the requested key type, that
 * is not the identity key it was asked for — the (identityIndex, keyIndex)
 * or the key type do not belong to the key's public key data (Rust's
 * `NotFound`, [DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND]). Thrown
 * BEFORE any Keystore write, on the repair path always and on the store path
 * when nothing is stored for the key, so a mis-indexed derive persists
 * nothing and a repair never clears the pending-repair state
 * (dashpay/platform#4060 blocker 1).
 */
class IdentityKeyDerivationMismatchException(
    message: String,
    cause: Throwable? = null,
) : RuntimeException(message, cause)

/**
 * The store path derived no key for an identity key (Rust derives another key
 * at its slot, or the derive failed), and the entry already stored for it is
 * not shown usable: Rust refuses its private key for the key's type and data,
 * or it cannot be read now (a locked device, a closed authentication window,
 * a lost Keystore key). The entry is neither reported usable nor replaced nor
 * deleted; the persistence callback records the key with a pending repair
 * entry naming this, as for any failed derive.
 */
internal class IdentityKeyStoredEntryUnresolvedException(
    message: String,
    cause: Throwable? = null,
) : RuntimeException(message, cause)
