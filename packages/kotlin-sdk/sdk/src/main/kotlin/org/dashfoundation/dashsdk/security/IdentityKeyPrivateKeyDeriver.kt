package org.dashfoundation.dashsdk.security

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch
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
 * at the slot, the derive fails (the mnemonic cannot be read, for example),
 * or writing the verified key fails, an entry already stored is reported
 * usable only when Rust matches its private key to the key's type and data
 * ([WalletStorage.checkStoredPrivateKey], checked with
 * [SignerNative.identityPrivateKeyMatch], which signs nothing): a valid
 * imported key the recovery phrase cannot recreate is kept that way. An
 * entry Rust refuses is kept, marked rejected for the key's type so no
 * usability probe asking for that type reports it usable; one Rust cannot
 * check, or one that cannot be read now, is kept as it is, marked
 * unverified for the key's type so the key is still pending repair after a
 * restart. None of them is reported usable
 * ([IdentityKeyStoredEntryUnresolvedException]). With no entry stored, Rust
 * deriving another key throws [IdentityKeyDerivationMismatchException], and
 * any other derive failure, or a failed write of the verified key,
 * propagates.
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
     * key and the stored entry is not shown usable. When writing the derived
     * key fails, the stored entry is checked the same way and kept when Rust
     * matches it; otherwise the write's failure is thrown. The persistence
     * callback records any of these as a watch-only key with a pending repair
     * entry naming the reason, as it does for any failed derive.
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
        val existed = try {
            // Rust checked the key against publicKeyData: store it, replacing
            // any entry. An entry that existed before stays "not newly
            // created", so a rolled-back round never deletes it.
            runBlocking {
                walletStorage.storeVerifiedPrivateKey(pubkeyHex, walletId, privateKey)
            }
        } catch (cancellation: CancellationException) {
            throw cancellation
        } catch (tombstoned: WalletTombstonedException) {
            throw tombstoned
        } catch (writeFailure: Exception) {
            // The verified key is not needed for the check below.
            privateKey.fill(0)
            return keepStoredEntryAfterWriteFailure(
                walletId, publicKeyData, pubkeyHex, identifier, keyType, writeFailure,
            )
        } finally {
            privateKey.fill(0)
        }
        return DerivedKeyStoreResult(identifier, wasNewlyCreated = !existed)
    }

    /**
     * Writing the key Rust derived and checked failed ([writeFailure]): an
     * entry already stored for the key is still usable when Rust matches its
     * private key to the key's type and data, as on [adoptStoredEntry]'s
     * path, and is then reported as it was (not newly created, so a
     * rolled-back round never deletes it). Anything else (no entry, an entry
     * Rust refuses or cannot check, one that cannot be read now, a check
     * that fails) throws [writeFailure], the reason nothing usable is stored.
     */
    private fun keepStoredEntryAfterWriteFailure(
        walletId: ByteArray,
        publicKeyData: ByteArray,
        pubkeyHex: String,
        identifier: String,
        keyType: Int,
        writeFailure: Exception,
    ): DerivedKeyStoreResult {
        val check = try {
            checkStoredEntry(walletId, publicKeyData, pubkeyHex, keyType)
        } catch (cancellation: CancellationException) {
            throw cancellation
        } catch (tombstoned: WalletTombstonedException) {
            tombstoned.addSuppressed(writeFailure)
            throw tombstoned
        } catch (checkFailure: Exception) {
            writeFailure.addSuppressed(checkFailure)
            throw writeFailure
        }
        if (check == WalletStorage.StoredPrivateKeyCheck.USABLE) {
            return DerivedKeyStoreResult(identifier, wasNewlyCreated = false)
        }
        throw writeFailure
    }

    /**
     * [WalletStorage.checkStoredPrivateKey] for the key of [keyType] whose
     * data is [publicKeyData], Rust deciding whether the stored private key
     * is the key's.
     */
    private fun checkStoredEntry(
        walletId: ByteArray,
        publicKeyData: ByteArray,
        pubkeyHex: String,
        keyType: Int,
    ): WalletStorage.StoredPrivateKeyCheck = runBlocking {
        walletStorage.checkStoredPrivateKey(pubkeyHex, keyType, walletId) { storedPrivateKey ->
            native.identityPrivateKeyMatch(
                keyType = keyType,
                publicKey = publicKeyData,
                privateKey = storedPrivateKey,
                networkOrd = network.ffiValue,
            )
        }
    }

    /**
     * The derive gave no key ([deriveFailure]): an entry already stored for
     * the key counts only when Rust matches its private key to the key's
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
            checkStoredEntry(walletId, publicKeyData, pubkeyHex, keyType)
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
                        "kept, marked rejected",
                    deriveFailure,
                )
            WalletStorage.StoredPrivateKeyCheck.UNCHECKED ->
                throw IdentityKeyStoredEntryUnresolvedException(
                    "the key type $keyType key $pubkeyHex was not derived at slot " +
                        "$identityIndex/$keyIndex (${deriveFailure.message}), and Rust cannot " +
                        "check whether the private key stored for it is this key's; the stored " +
                        "entry is left as it is, marked unverified",
                    deriveFailure,
                )
            WalletStorage.StoredPrivateKeyCheck.UNREADABLE ->
                throw IdentityKeyStoredEntryUnresolvedException(
                    "the key type $keyType key $pubkeyHex was not derived at slot " +
                        "$identityIndex/$keyIndex (${deriveFailure.message}), and the private " +
                        "key stored for it cannot be read now (device locked, authentication " +
                        "needed, or its Keystore key is gone); the stored entry is left as it is, " +
                        "marked unverified",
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

    /**
     * [SignerNative.identityPrivateKeyMatch], read with
     * [IdentityPrivateKeyMatch.fromCode]: whether [privateKey] is the private
     * key of the identity key of [keyType] whose data is [publicKey]. Signs
     * nothing and throws nothing.
     */
    fun identityPrivateKeyMatch(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        networkOrd: Int,
    ): IdentityPrivateKeyMatch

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

        override fun identityPrivateKeyMatch(
            keyType: Int,
            publicKey: ByteArray,
            privateKey: ByteArray,
            networkOrd: Int,
        ): IdentityPrivateKeyMatch = IdentityPrivateKeyMatch.fromCode(
            SignerNative.identityPrivateKeyMatch(keyType, publicKey, privateKey, networkOrd),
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
 *
 * [cause] carries Rust's error when there is one. The one-argument
 * constructor stays an explicit JVM constructor, so code compiled against
 * the earlier `IdentityKeyDerivationMismatchException(String)` keeps linking.
 */
class IdentityKeyDerivationMismatchException(
    message: String,
    cause: Throwable?,
) : RuntimeException(message, cause) {
    constructor(message: String) : this(message, null)
}

/**
 * The store path derived no key for an identity key (Rust derives another key
 * at its slot, or the derive failed), and the entry already stored for it is
 * not shown usable: Rust refuses its private key for the key's type and data
 * (the entry is then marked rejected for that type, see
 * [WalletStorage.StoredPrivateKeyCheck.REFUSED]), Rust cannot check it, or it
 * cannot be read now (a locked device, a closed authentication window, a lost
 * Keystore key; the entry is then marked unverified for that type, see
 * [WalletStorage.StoredPrivateKeyCheck.UNCHECKED] and
 * [WalletStorage.StoredPrivateKeyCheck.UNREADABLE]). The entry is neither
 * reported usable nor replaced nor deleted; the persistence callback records
 * the key with a pending repair entry naming this, as for any failed derive,
 * and the marker keeps it pending after a restart.
 */
internal class IdentityKeyStoredEntryUnresolvedException(
    message: String,
    cause: Throwable? = null,
) : RuntimeException(message, cause)
