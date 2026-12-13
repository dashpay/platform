package org.dashfoundation.dashsdk.security

import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import java.util.concurrent.ConcurrentHashMap
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeSignerBridge
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.persistence.dao.PlatformAddressDao

/**
 * Keystore-backed signer — port of `KeychainSigner.swift` (~774 LOC).
 *
 * Rust invokes [signAsync] whenever a state transition needs a signature.
 * The private key for the requested public key is decrypted from
 * [WalletStorage] (Keystore-wrapped, auth-gated alias), the signature is
 * produced by the one-shot Rust helper
 * ([SignerNative.signWithIdentityPrivateKey]; no crypto in Kotlin, per
 * doctrine), the key buffer is zeroed, and the completion fires exactly once.
 *
 * When the Keystore auth window has expired, the [biometricGate] (an
 * Activity-bound BiometricPrompt supplied by the app) is invoked and the
 * decrypt retried — the Rust side tolerates the latency (5-minute bound).
 *
 * Identity keys (a DPP `KeyType` value) are looked up directly from [storage] by
 * public-key hex. Rust signs the stored key in the scheme of the key's type
 * (ECDSA secp256k1, ML-DSA-65, ML-DSA-44 or SLH-DSA-SHA2-128s), given the key type and
 * the requested public-key bytes, and first checks the private key is that
 * key's: a stored key that is not completes as key unavailable, and what is
 * recorded about it depends on how the signer was built (below). A key of a
 * type Rust does not sign with a stored private key (BLS, EdDSA, BIP13 script
 * hash, ML-KEM, ECDSA P-384, ML-DSA-65 ECDSA P-384) is refused in
 * [canSignWith] and in signing, on Rust's verdict
 * ([SignerNative.identityPrivateKeySignsKeyType]) and before anything is
 * decrypted. Counterpart of `KeychainSigner` on iOS, which asks Rust the
 * same questions.
 *
 * ## What a signer records
 *
 * A rejected marker next to an entry ([WalletStorage.recordSignTimeRefusal]),
 * which makes [canSignWith] stop offering it as that key type, is written only
 * once the refusal is recorded on the rows of the identity keys it is about,
 * so no marker hides a key no row lists. What a signer records depends on how
 * it was built:
 *  - The public constructor: nothing. Neither a marker nor the identity keys'
 *    own repair records (their `public_keys` rows and the pending repair
 *    state of `PlatformWalletPersistenceHandler`); its optional
 *    `onSigningKeyInvalidated` callback is the host's own hook.
 *  - [forIdentityKeys], the only way the SDK builds a signer of a wallet's
 *    identity keys (`PlatformWalletManager` builds each of them, its own and
 *    those it makes for one call, through one factory): what signing learns
 *    about the entry stored under the requested bytes themselves goes to its
 *    [IdentityKeySignBookkeeping], for the identity keys' own records: an
 *    entry that can no longer be decrypted, Rust's refusal of it (the rows,
 *    then the marker), and Rust signing with it, which ends an earlier
 *    refusal of the key.
 *  - [forBoundKey]: the marker of its own entry only; see there.
 *
 * Platform-payment addresses (`keyType == 0xFF`,
 * `Signer<PlatformAddress>`) are handled separately: their private keys are
 * NEVER persisted (the production wallet is external-signable and holds only
 * account XPUBs), so they are derived on demand from `(mnemonic,
 * derivationPath)` — the `derivationPath` + `walletId` are resolved from the
 * `PlatformAddressEntity` row via [platformAddressDao], the mnemonic from
 * [storage], and the derive-and-sign happens entirely inside Rust
 * ([SignerNative.signWithMnemonicAndPathInto]). Direct port of
 * `KeychainSigner.signPlatformAddressOnDemand` on iOS.
 */
class KeystoreSigner private constructor(
    private val storage: WalletStorage,
    private val network: Network,
    private val biometricGate: BiometricGate?,
    private val platformAddressDao: PlatformAddressDao,
    /**
     * Invoked (on the signer's IO scope, best-effort) when a sign attempt
     * classifies a [KeyPermanentlyInvalidatedException] for the given
     * storage-key pubkey hex: the host's hook, given to the public
     * constructor. A signer built by [forIdentityKeys] reports the
     * invalidation to its [bookkeeping] instead, which records it on the
     * identity keys' rows and re-seeds their pending repairs. Load-bearing for
     * LEGACY-alias-backed keys (dashpay/platform#4060): the legacy aliases
     * are read-only (there is no deletion boundary), so the cheap capability
     * check (`hasLegacyKeysKey`) keeps reporting an invalidated legacy key
     * signable forever and the restart reconstruction never seeds it; this
     * signal is what makes the repair path reachable outside the health
     * sheet.
     */
    private val onSigningKeyInvalidated: (suspend (pubkeyHex: String) -> Unit)?,
    /**
     * Where a signer of a wallet's identity keys reports what signing learns
     * about the entry stored under the requested bytes (see
     * [IdentityKeySignBookkeeping]). Set only by [forIdentityKeys]; null for
     * a signer of the public constructor and for a bound signer.
     */
    private val bookkeeping: IdentityKeySignBookkeeping?,
    /** The one key a bound signer serves; set only by [forBoundKey]. */
    private val boundKey: BoundKey?,
    private val native: KeystoreSignerNative,
) : NativeSignerBridge(), AutoCloseable {

    /**
     * A signer over [storage] that records nothing about what signing learns:
     * Rust's refusal of a stored entry is not kept, neither next to the entry
     * (no rejected marker, so [canSignWith] keeps offering it, and each sign
     * is refused again) nor on any identity key's `public_keys` row (it is not
     * listed as pending repair, now or after a restart), and a signature Rust
     * accepts ends no earlier refusal. A rejected marker is written only by a
     * signer that records the refusal on the rows of the keys it is about
     * first ([forIdentityKeys]), so no marker hides a key that no row lists.
     * A host that signs a wallet's identity keys outside a
     * `PlatformWalletManager` keeps such records itself; the manager's own
     * signers keep them.
     *
     * @param onSigningKeyInvalidated invoked (on the signer's IO scope,
     *   best-effort) with the storage-key pubkey hex when the entry read for
     *   a sign can no longer be decrypted (`KeyPermanentlyInvalidatedException`).
     */
    constructor(
        storage: WalletStorage,
        network: Network,
        biometricGate: BiometricGate?,
        platformAddressDao: PlatformAddressDao,
        onSigningKeyInvalidated: (suspend (pubkeyHex: String) -> Unit)? = null,
    ) : this(
        storage = storage,
        network = network,
        biometricGate = biometricGate,
        platformAddressDao = platformAddressDao,
        onSigningKeyInvalidated = onSigningKeyInvalidated,
        bookkeeping = null,
        boundKey = null,
        native = KeystoreSignerNative.Jni,
    )

    private val handleRef =
        java.util.concurrent.atomic.AtomicLong(native.createSigner(this))

    val nativeHandle: Long
        get() = handleRef.get().also { check(it != 0L) { "KeystoreSigner has been closed" } }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /**
     * pubkeyHex → alternate storage key (e.g. platform-address-hash rows).
     * Direct pubkey lookups need no registration.
     */
    private val aliases = ConcurrentHashMap<String, String>()

    /** Register an alternate lookup (address-hash → storage pubkeyHex). */
    fun registerAlias(lookupHex: String, storageKeyHex: String) {
        aliases[lookupHex.lowercase()] = storageKeyHex.lowercase()
    }

    /**
     * A private key [withAdditionalSigningKeys] holds for one scope: a copy, zeroed when the
     * scope ends or the signer closes.
     */
    private class ScopedKey(publicKey: ByteArray, privateKey: ByteArray) {
        val publicKeyHex: String = publicKey.joinToString("") { "%02x".format(it) }
        val privateKey: ByteArray = privateKey.copyOf()

        fun zero() = privateKey.fill(0)
    }

    /**
     * The keys [withAdditionalSigningKeys] holds, by the exact public-key bytes a request
     * names; the innermost scope's key last. Read and changed only under [scopedKeysLock],
     * which also covers a signature with one of them, so a scope ending on another thread
     * cannot zero a key mid-signature.
     */
    private val scopedKeys = HashMap<String, ArrayList<ScopedKey>>()
    private val scopedKeysLock = Any()

    /**
     * Set by [close] under [scopedKeysLock]: a scope starting after it is refused before any
     * key is copied, so no copy is registered once [close] has wiped [scopedKeys].
     */
    private var scopedKeysClosed = false

    /**
     * Runs [block] with each of [keys] signable by this signer, for requests whose public-key
     * bytes are exactly its [AdditionalSigningKey.publicKey] (the key's data as the identity
     * holds it, for example a 20-byte HASH160) — port of Swift
     * `KeychainSigner.withAdditionalSigningKeys(_:isolation:perform:)` (`FFI/KeychainSigner.swift`).
     *
     * A request for such a key is signed through [SignerNative.signWithIdentityPrivateKey] in
     * the scheme of the key type Rust asks with, and Rust first checks the private key is that
     * key's: one that is not completes as key unavailable. Nothing is recorded about a scoped
     * key, neither next to a stored entry nor on any identity key's row. A key of a type Rust
     * does not sign with a private key is refused as before, scoped or not. A platform-address
     * request (key type `0xFF`) for a scoped key's bytes (an address hash) is signed ECDSA with
     * that key, unchecked, as Swift's is (`RawKeySigner.sign`); any other platform-address
     * request is derived from the wallet's mnemonic as before.
     *
     * The keys are copied when the scope starts: [keys]' arrays are not kept, and zeroing them
     * is the caller's. The copies are zeroed when [block] returns or throws, and when the signer
     * closes. While a scope holds a key it is offered by [canSignWith] and signs before any
     * stored entry with the same bytes; scopes nest, the innermost key for the same bytes
     * winning until its scope ends.
     *
     * Internal: the keys are offered to every request this signer serves while [block] runs,
     * so only a signer serving one operation may hold them. Apps reach this through
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.withAdditionalSigningKeys],
     * which runs it on a signer made for that call only.
     *
     * @throws IllegalStateException on a signer of one bound key ([forBoundKey]), which serves
     *   no other key; on a closed signer; and whatever [block] throws.
     */
    internal suspend fun <T> withAdditionalSigningKeys(
        keys: List<AdditionalSigningKey>,
        block: suspend () -> T,
    ): T {
        check(boundKey == null) { "a signer of one bound key cannot hold additional signing keys" }
        val entries = synchronized(scopedKeysLock) {
            check(!scopedKeysClosed) { "KeystoreSigner has been closed" }
            keys.map { ScopedKey(it.publicKey, it.privateKey) }.also { copies ->
                for (entry in copies) scopedKeys.getOrPut(entry.publicKeyHex) { ArrayList() }.add(entry)
            }
        }
        try {
            return block()
        } finally {
            synchronized(scopedKeysLock) {
                for (entry in entries.asReversed()) {
                    val stack = scopedKeys[entry.publicKeyHex]
                    if (stack != null) {
                        stack.removeAll { it === entry }
                        if (stack.isEmpty()) scopedKeys.remove(entry.publicKeyHex)
                    }
                    entry.zero()
                }
            }
        }
    }

    private fun holdsScopedKey(pubkeyBytes: ByteArray): Boolean = synchronized(scopedKeysLock) {
        scopedKeys.containsKey(pubkeyBytes.toLowerHex())
    }

    /**
     * Sign [data] with the innermost scoped key held for [pubkeyBytes], as the key of
     * [keyType], and return what the request completes with; null when no scope holds one.
     * Looks the key up and signs inside one critical section (see [scopedKeys]).
     */
    private fun signWithScopedKey(pubkeyBytes: ByteArray, keyType: Int, data: ByteArray): SignCompletion? =
        synchronized(scopedKeysLock) {
            val entry = scopedKeys[pubkeyBytes.toLowerHex()]?.lastOrNull() ?: return null
            if (keyType == PLATFORM_ADDRESS_HASH_KEY_TYPE) return signPlatformAddressWithScopedKey(entry, data)
            try {
                val signature = native.signWithIdentityPrivateKey(
                    keyType,
                    pubkeyBytes,
                    entry.privateKey,
                    network.ffiValue,
                    data,
                )
                if (signature != null) {
                    SignCompletion(signature, SignerNative.SIGNER_ERROR_CODE_GENERIC, null)
                } else {
                    SignCompletion(null, SignerNative.SIGNER_ERROR_CODE_GENERIC, "signing returned no data")
                }
            } catch (e: DashSDKException) {
                // As for a stored entry: a private key that is not this key's is Rust's
                // `NotFound`, a key this signer cannot use; anything else stays generic.
                val code = storedKeySignErrorCodeFor(e)
                SignCompletion(
                    null,
                    code,
                    if (code == SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE) {
                        "${DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER} " +
                            "${entry.publicKeyHex.take(16)}… held for this operation (${e.message})"
                    } else {
                        e.message ?: "signing failed"
                    },
                )
            }
        }

    /**
     * A platform-address request (`0xFF`) a scoped key answers: an ECDSA signature with the
     * key, unchecked, as Swift's scoped entry makes it (`RawKeySigner.sign`): the platform
     * address tag is no identity key type, so Rust's identity-key check does not apply. Called
     * under [scopedKeysLock]. Any failure completes generic, as Swift's `ffiSignerCreationFailed`
     * and `ffiSignFailed` do.
     */
    private fun signPlatformAddressWithScopedKey(entry: ScopedKey, data: ByteArray): SignCompletion = try {
        val signature = native.signWithRawPrivateKey(entry.privateKey, network.ffiValue, data)
        if (signature != null) {
            SignCompletion(signature, SignerNative.SIGNER_ERROR_CODE_GENERIC, null)
        } else {
            SignCompletion(null, SignerNative.SIGNER_ERROR_CODE_GENERIC, "signing returned no data")
        }
    } catch (e: DashSDKException) {
        SignCompletion(null, SignerNative.SIGNER_ERROR_CODE_GENERIC, e.message ?: "signing failed")
    }

    /**
     * The one key a bound signer serves: requests for exactly [pubkeyBytes] with
     * [keyType] read the `WalletStorage` entry [storageKey]. Every other request, a wallet
     * identity key or a platform address included, is refused as key unavailable.
     */
    internal class BoundKey(pubkeyBytes: ByteArray, val keyType: Int, val storageKey: String) {
        private val bytes = pubkeyBytes.copyOf()

        fun matches(pubkeyBytes: ByteArray, keyType: Int): Boolean =
            keyType == this.keyType && pubkeyBytes.contentEquals(bytes)
    }

    /** Whether this signer may serve ([pubkeyBytes], [keyType]): always, unless bound. */
    private fun serves(pubkeyBytes: ByteArray, keyType: Int): Boolean =
        boundKey?.matches(pubkeyBytes, keyType) ?: true

    /** The refusal a bound signer completes with for a key it does not hold. */
    private fun completeNotServed(complete: (ByteArray?, Int, String?) -> Unit) {
        complete(
            null,
            SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
            "${DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER} " +
                "(this signer holds only the key it was made for)",
        )
    }

    override fun signAsync(
        pubkeyBytes: ByteArray,
        keyType: Int,
        data: ByteArray,
        completionToken: Long,
    ) {
        // Return immediately (vtable contract); work on IO.
        scope.launch {
            // Idempotent completion guard. The native completeSign reclaims the
            // PendingSign box via `Box::from_raw(token)` (rs-unified-sdk-jni),
            // so a SECOND call with the same token is a double-free (undefined
            // behavior) — the ABI requires EXACTLY one completion per token.
            // Routing every completion through this guard makes each path fire
            // at most once, including the cancellation path below that can race
            // with an already-fired typed completion on the invalidation route.
            val completed = java.util.concurrent.atomic.AtomicBoolean(false)
            val complete: (ByteArray?, Int, String?) -> Unit = { sig, code, msg ->
                if (completed.compareAndSet(false, true)) {
                    native.completeSign(completionToken, sig, code, msg)
                }
            }
            try {
                dispatchSign(pubkeyBytes, keyType, data, complete)
            } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
                // Structured-concurrency cancellation: a teardown of the signer's
                // IO scope, or cancellation surfaced by the suspend invalidation
                // callback. The `scope.launch` job is INDEPENDENT of the Rust
                // request, so rethrowing alone does NOT cancel the native
                // receiver — the JNI PendingSign token would leak until the
                // five-minute SIGN_ASYNC_COMPLETION_TIMEOUT. Release it NOW,
                // exactly once: if a typed key-unavailable completion already
                // fired on the invalidation path this is a no-op (guard),
                // otherwise it completes with the generic cancellation result.
                // Then rethrow so the coroutine still unwinds — NEVER swallow
                // cancellation (dashpay/platform#4183 review).
                complete(null, SignerNative.SIGNER_ERROR_CODE_GENERIC, "signing cancelled")
                throw cancellation
            } catch (e: Exception) {
                // Classify before completing: a KeyPermanentlyInvalidatedException
                // anywhere in the sign path means the key is unavailable until
                // re-derived, and must surface as the typed code on the FIRST
                // attempt — not as an opaque generic failure (#4060 round-2
                // finding 2).
                complete(null, completionErrorCodeFor(e), e.message ?: "signing failed")
            }
        }
    }

    /**
     * Route one sign request: a bound signer refuses any key but its own FIRST, then the
     * platform-address or the stored-key path runs. [signAsync] and the test seam both come
     * through here, so the seam exercises the native callback's own checks.
     */
    private suspend fun dispatchSign(
        pubkeyBytes: ByteArray,
        keyType: Int,
        data: ByteArray,
        complete: (ByteArray?, Int, String?) -> Unit,
    ) {
        if (!serves(pubkeyBytes, keyType)) {
            completeNotServed(complete)
            return
        }
        // Platform-payment addresses (0xFF) have no stored private
        // key: derive on demand from (mnemonic, derivationPath).
        if (keyType == PLATFORM_ADDRESS_HASH_KEY_TYPE) {
            // A scoped key held under the address hash answers first, as in Swift.
            signWithScopedKey(pubkeyBytes, keyType, data)?.let { completion ->
                complete(completion.signature, completion.code, completion.message)
                return
            }
            signPlatformAddressOnDemand(pubkeyBytes, data, complete)
            return
        }
        // A key of a type Rust does not sign with a stored private key must
        // fail here, before its entry is decrypted. Rust decides which types.
        if (!native.identityPrivateKeySignsKeyType(keyType)) {
            complete(
                null,
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                "this signer cannot sign with an identity key of type $keyType",
            )
            return
        }
        // A key a [withAdditionalSigningKeys] scope holds signs before any stored entry.
        signWithScopedKey(pubkeyBytes, keyType, data)?.let { completion ->
            complete(completion.signature, completion.code, completion.message)
            return
        }
        signWithStoredKey(pubkeyBytes, keyType, data, complete)
    }

    /**
     * Identity-key path: decrypt the stored private key and have Rust sign
     * with it for the key of [keyType] whose data is [pubkeyBytes], the bytes
     * Rust asked for (not the storage key an alias maps them to).
     */
    private suspend fun signWithStoredKey(
        pubkeyBytes: ByteArray,
        keyType: Int,
        data: ByteArray,
        complete: (ByteArray?, Int, String?) -> Unit,
    ) {
        var decrypted: WalletStorage.PrivateKeyForSigning? = null
        try {
            val storageKey = storageKeyFor(pubkeyBytes)
            decrypted = try {
                retrieveKeyWithAuth(storageKey)
            } catch (e: KeyPermanentlyInvalidatedException) {
                // The Keystore key that wraps this blob was permanently
                // invalidated (biometric/credential re-enrollment; the
                // generation-checked alias cleanup already ran inside
                // KeystoreManager.decrypt for policy aliases). The key is
                // unavailable until re-derived — complete with the TYPED
                // code on this first attempt instead of letting the generic
                // catch-all label it an opaque signing failure (#4060
                // round-2 finding 2).
                val keyUnavailableMessage =
                    "${DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER} " +
                        "${storageKey.take(16)}… (key permanently invalidated: " +
                        "${e.message ?: "re-enrollment"})"
                // Record the invalidation durably first (finding 3) —
                // best-effort: bookkeeping failure must not eat the typed
                // completion. The bookkeeping also drops the "left
                // unchecked" record of every row naming this stored copy:
                // a check left for later is moot once the copy is gone.
                try {
                    val keeper = bookkeeping
                    if (keeper != null) {
                        keeper.signingKeyInvalidated(storageKey)
                    } else {
                        onSigningKeyInvalidated?.invoke(storageKey)
                    }
                } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
                    // The invalidation callback is suspend; runCatching would
                    // have swallowed its cancellation one layer too low and let
                    // the sign continue. The key-unavailable result is ALREADY
                    // known here, so complete the native token with the TYPED
                    // code before unwinding — otherwise the cancellation would
                    // skip the completion below and strand the PendingSign token
                    // until the five-minute timeout. Then rethrow so
                    // structured-concurrency cancellation still propagates. The
                    // outer cancellation catch's completion is a no-op (the
                    // idempotent guard) — no double-free
                    // (dashpay/platform#4183 review).
                    complete(
                        null,
                        SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                        keyUnavailableMessage,
                    )
                    throw cancellation
                } catch (_: Throwable) {
                    // Best-effort bookkeeping: a non-cancellation failure must
                    // not eat the typed completion below.
                }
                complete(
                    null,
                    SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                    keyUnavailableMessage,
                )
                return
            }
            if (decrypted == null) {
                // The typed SIGNER_ERROR_CODE_KEY_UNAVAILABLE rides the
                // completion ABI and comes back as platform-wallet code 31 →
                // DashSdkError.PlatformWallet.SigningKeyUnavailable
                // (dashpay/platform#4060 finding 7). The MESSAGE_MARKER text
                // is ALSO kept for the #4191 merge-order transition (its
                // marker-based classification predates the typed code) and
                // as defense in depth for any conversion path that loses the
                // machine prefix — NOT for mixed old-native/new-Kotlin
                // builds, which the completion JNI arity change makes
                // unsupported outright.
                complete(
                    null,
                    SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                    "${DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER} " +
                        "${storageKey.take(16)}…",
                )
                return
            }
            val storedBlob = decrypted.storedBlob
            var refusal: DashSDKException? = null
            val signature = try {
                native.signWithIdentityPrivateKey(
                    keyType,
                    pubkeyBytes,
                    decrypted.privateKey,
                    network.ffiValue,
                    data,
                )
            } catch (e: DashSDKException) {
                refusal = e
                null
            } finally {
                // Rust has answered: the private key is not needed for what
                // follows, which may wait on storage and Room.
                decrypted.privateKey.fill(0)
            }
            if (refusal != null) {
                // Rust refused to sign: a private key that is not this key's
                // (or not of its type's size) is Rust's `NotFound`, a key this
                // signer cannot use, so it completes as key unavailable and key
                // selection moves on; a failed signature (`CryptoError`) and
                // anything else stay a generic failure. The refusal is kept
                // next to the entry only when the entry is the requested key's
                // own (see [isRequestedKeysOwnEntry]).
                val code = storedKeySignErrorCodeFor(refusal)
                if (code == SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE &&
                    isRequestedKeysOwnEntry(pubkeyBytes, storageKey)
                ) {
                    recordRefusal(pubkeyBytes, storageKey, keyType, storedBlob, complete, refusal)
                }
                complete(
                    null,
                    code,
                    if (code == SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE) {
                        "${DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER} " +
                            "${storageKey.take(16)}… that signs for it (${refusal.message})"
                    } else {
                        refusal.message ?: "signing failed"
                    },
                )
                return
            }
            if (signature != null) {
                complete(
                    signature,
                    SignerNative.SIGNER_ERROR_CODE_GENERIC,
                    null,
                )
                // After the completion, so the caller never waits on it.
                recordAcceptance(pubkeyBytes, storageKey, keyType, storedBlob)
            } else {
                complete(
                    null,
                    SignerNative.SIGNER_ERROR_CODE_GENERIC,
                    "signing returned no data",
                )
            }
        } finally {
            decrypted?.privateKey?.fill(0)
        }
    }

    /**
     * Whether [storageKey], the entry a request for [pubkeyBytes] read, is
     * that key's own entry, so Rust's verdict on it for the requested key
     * type is a verdict on the entry: the entry named by the requested bytes
     * themselves, or a bound signer's entry, which serves exactly its one key
     * and type ([BoundKey]). An entry reached through [registerAlias] is named
     * for another key; Rust compared its private key with the requested
     * bytes, not with that key's, so its refusal says nothing about the entry
     * and is not kept ([WalletStorage]'s rejected marker would hide that key
     * from every signer). The request still completes as key unavailable.
     */
    private fun isRequestedKeysOwnEntry(pubkeyBytes: ByteArray, storageKey: String): Boolean =
        boundKey != null || storageKey == pubkeyBytes.toLowerHex()

    /**
     * Whether [storageKey], the entry a request for [pubkeyBytes] read, is the
     * copy every identity key with those bytes as its data uses: the entry
     * stored under the requested bytes themselves, read by a signer that is
     * not bound. An entry a [registerAlias] mapping leads to is named for
     * another key, and a bound signer's entry ([BoundKey]) is no identity
     * key's stored copy, so what Rust answers for either says nothing about
     * the requested identity key's own copy.
     */
    private fun isIdentityKeysOwnCopy(pubkeyBytes: ByteArray, storageKey: String): Boolean =
        boundKey == null && storageKey == pubkeyBytes.toLowerHex()

    /**
     * Records Rust's refusal [refusal] of the private key read from the entry
     * [storageKey], then holding [storedBlob], as the private key of the key
     * of [keyType], only while the entry still holds that blob, and only
     * where every rejected marker has the refusal records of its rows next to
     * it:
     *  - the identity keys' own copy ([isIdentityKeysOwnCopy]) read by a
     *    signer that keeps their records ([bookkeeping]):
     *    [IdentityKeySignBookkeeping.signingKeyRefused] records the refusal on
     *    the rows of every identity key of [keyType] with that data, then the
     *    marker next to the entry ([WalletStorage.recordSignTimeRefusal]). When
     *    that bookkeeping fails, no marker is written: the key stays offered,
     *    and the next sign Rust refuses records both;
     *  - a bound signer's own entry: the marker only. That entry
     *    ([BoundKey.storageKey]) is named for one masternode voting key, no
     *    identity key's copy, and no row records a verdict on it; writing a
     *    new voting key for it clears the marker;
     *  - anything else (a signer of the public constructor, which keeps no
     *    identity key's records): nothing.
     *
     * Best-effort: a failed record or bookkeeping must not eat the
     * key-unavailable completion. A cancellation completes the sign with that
     * result first, then propagates.
     */
    private suspend fun recordRefusal(
        pubkeyBytes: ByteArray,
        storageKey: String,
        keyType: Int,
        storedBlob: String,
        complete: (ByteArray?, Int, String?) -> Unit,
        refusal: DashSDKException,
    ) {
        try {
            val keeper = bookkeeping
            if (keeper != null && isIdentityKeysOwnCopy(pubkeyBytes, storageKey)) {
                keeper.signingKeyRefused(storageKey, keyType) { whileRecorded ->
                    storage.recordSignTimeRefusal(storageKey, keyType, storedBlob, whileRecorded)
                }
            } else if (boundKey != null) {
                storage.recordSignTimeRefusal(storageKey, keyType, storedBlob)
            }
        } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
            complete(
                null,
                SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                "${DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER} " +
                    "${storageKey.take(16)}… that signs for it (${refusal.message})",
            )
            throw cancellation
        } catch (_: Throwable) {
            // Best-effort: the next sign or check reads the entry again.
        }
    }

    /**
     * Rust signed as the key of [keyType] whose data is [pubkeyBytes] with
     * the private key read from [storageKey], the entry then holding
     * [storedBlob]: that private key is the key's. When [storageKey] is the
     * identity keys' own copy ([isIdentityKeysOwnCopy]) and this signer keeps
     * their records, [IdentityKeySignBookkeeping.signingKeyAccepted] ends an
     * earlier refusal of the identity keys of [keyType] with that data, while
     * the entry still holds [storedBlob] ([WalletStorage.holdsStoredBlob]).
     *
     * Called after the signature was completed. Best-effort: a failure is
     * dropped (the refusal stays recorded, which asks for a repair the key
     * does not need), and a cancellation propagates.
     */
    private suspend fun recordAcceptance(
        pubkeyBytes: ByteArray,
        storageKey: String,
        keyType: Int,
        storedBlob: String,
    ) {
        val keeper = bookkeeping ?: return
        if (!isIdentityKeysOwnCopy(pubkeyBytes, storageKey)) return
        try {
            keeper.signingKeyAccepted(storageKey, keyType) {
                storage.holdsStoredBlob(storageKey, storedBlob)
            }
        } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
            throw cancellation
        } catch (_: Throwable) {
            // Best-effort: the refusal record stays, asking for a repair.
        }
    }

    /** Lowercase hex of these bytes, the form storage keys take. */
    private fun ByteArray.toLowerHex(): String = joinToString("") { "%02x".format(it) }

    /** What one sign attempt completed with: the signature, or the error code and message. */
    internal class SignCompletion(val signature: ByteArray?, val code: Int, val message: String?)

    /**
     * Test seam: run the sign request for [pubkeyBytes] with [keyType] over [data] through
     * the same dispatcher as [signAsync] (the bound-key check, then lookup, decrypt, Rust
     * signature, zeroing), and return what it completed with instead of handing it to a
     * native completion token. A failure completes as [signAsync] would complete it.
     */
    internal suspend fun signWithStoredKeyForTesting(
        pubkeyBytes: ByteArray,
        keyType: Int,
        data: ByteArray,
    ): SignCompletion {
        var completion: SignCompletion? = null
        val complete: (ByteArray?, Int, String?) -> Unit = { signature, code, message ->
            if (completion == null) completion = SignCompletion(signature, code, message)
        }
        try {
            dispatchSign(pubkeyBytes, keyType, data, complete)
        } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
            throw cancellation
        } catch (e: Exception) {
            complete(null, completionErrorCodeFor(e), e.message ?: "signing failed")
        }
        return completion
            ?: SignCompletion(null, SignerNative.SIGNER_ERROR_CODE_GENERIC, "no completion")
    }

    /**
     * Platform-address (`keyType == 0xFF`) path — port of
     * `KeychainSigner.signPlatformAddressOnDemand`. Resolves the
     * `(walletId, derivationPath)` from the `PlatformAddressEntity` row keyed
     * by the 20-byte [addressHash], retrieves the wallet mnemonic, and hands
     * both to the Rust derive-and-sign FFI. The derived key never crosses JNI.
     */
    private suspend fun signPlatformAddressOnDemand(
        addressHash: ByteArray,
        data: ByteArray,
        complete: (ByteArray?, Int, String?) -> Unit,
    ) {
        val hashHex = addressHash.joinToString("") { "%02x".format(it) }
        // The hash may live in several wallets' rows (per-wallet
        // uniqueness); any row with a derivation path and a stored
        // mnemonic derives the same private key — the hash pins the key —
        // so scan for the first signable candidate.
        val rows = platformAddressDao.getAllByAddressHash(addressHash)
        if (rows.isEmpty()) {
            complete(
                null,
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                "no platform address row for $hashHex",
            )
            return
        }
        val row = rows.firstOrNull {
            it.derivationPath.isNotEmpty() && storage.hasMnemonic(it.walletId)
        }
        if (row == null) {
            complete(
                null,
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                "no signable platform address row for $hashHex " +
                    "(no candidate has both a derivation path and a stored mnemonic)",
            )
            return
        }
        // The phrase crosses JNI as raw UTF-8 bytes the caller scrubs after the
        // call — never an un-scrubbable JVM String (the resolveMnemonicInto
        // discipline, applied here to the signing path).
        val mnemonicUtf8 = storage.retrieveMnemonicUtf8(row.walletId)
        if (mnemonicUtf8 == null) {
            complete(
                null,
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                "no mnemonic stored for wallet of platform address $hashHex",
            )
            return
        }
        val signature = signWithScrubbedMnemonic(
            mnemonicUtf8,
            row.derivationPath,
            network.ffiValue,
            data,
        ) { m, path, net, payload ->
            SignerNative.signWithMnemonicAndPathInto(m, path, net, payload)
        }
        if (signature != null) {
            complete(
                signature,
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                null,
            )
        } else {
            complete(
                null,
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                "signing returned no data",
            )
        }
    }

    override fun canSignWith(pubkeyBytes: ByteArray, keyType: Int): Boolean = try {
        if (!serves(pubkeyBytes, keyType)) {
            false
        } else if (keyType == PLATFORM_ADDRESS_HASH_KEY_TYPE && holdsScopedKey(pubkeyBytes)) {
            // A scoped key held under the address hash signs it (see [signWithScopedKey]).
            true
        } else if (keyType == PLATFORM_ADDRESS_HASH_KEY_TYPE) {
            // Prerequisites for the derive-and-sign path: a row with a
            // non-empty derivation path plus a stored wallet mnemonic.
            // Existence-only — hasMnemonic never decrypts, so no plaintext
            // is materialized for a mere capability check.
            runBlocking {
                platformAddressDao.getAllByAddressHash(pubkeyBytes).any { row ->
                    row.derivationPath.isNotEmpty() && storage.hasMnemonic(row.walletId)
                }
            }
        } else if (!native.identityPrivateKeySignsKeyType(keyType)) {
            // An entry can sit under a key of a type Rust does not sign with
            // a stored private key (a scalar re-derived for a disabled key
            // another client added, an imported seed). Matches [dispatchSign].
            false
        } else if (holdsScopedKey(pubkeyBytes)) {
            // Held by a [withAdditionalSigningKeys] scope; Rust checks it at sign time.
            true
        } else {
            // Ciphertext presence is not signing capability after Android
            // replaces KEYS_ALIAS: the stale blob remains in DataStore but
            // can never be decrypted by the replacement private key. Nor
            // after Rust refused to sign with the stored private key as the
            // private key of a key of this type and the refusal was recorded
            // on its rows: the probe honors WalletStorage's rejected marker
            // for [keyType], so a key signing would refuse is not offered. A refusal recorded for another key type with the same
            // data (an EdDSA key sharing an ECDSA_HASH160 key's 20 bytes)
            // does not hide this one, and an entry the persist path could not
            // read or check is still offered: Rust checks it at sign time.
            runBlocking { storage.isPrivateKeyDecryptable(storageKeyFor(pubkeyBytes), keyType) }
        }
    } catch (_: Exception) {
        false
    }

    private fun storageKeyFor(pubkeyBytes: ByteArray): String {
        // A bound signer reaches this only for its own key.
        boundKey?.let { return it.storageKey }
        val hex = pubkeyBytes.joinToString("") { "%02x".format(it) }
        return aliases[hex] ?: hex
    }

    /**
     * Decrypt the key; on an expired auth window, run the biometric gate
     * once and retry — mirroring KeychainSigner's LAContext flow.
     *
     * A [KeystoreDeviceLockedException] deliberately does NOT come here.
     * It is the typed "the Keystore refused a lock-bound key" signal, which
     * `WalletStorage` now raises for the non-auth-gated identity alias too
     * (MO-972). Android reports that denial with the very same
     * `UserNotAuthenticatedException` as a closed auth window, and treating
     * the two alike is what made the field failure unreadable: signing on a
     * `DEVICE_BOUND` install — a policy with no auth window at all — was
     * reported as "Keystore auth window expired" one second after a
     * successful biometric. Prompting cannot help either: the gate tracks
     * the device's lock state, not recency of authentication, so a prompt
     * would burn a user interaction and fail identically. Letting the typed
     * exception escape completes the sign with its own explicit message
     * (which alias, and what `KeyguardManager` said at the time) instead.
     */
    private suspend fun retrieveKeyWithAuth(storageKey: String): WalletStorage.PrivateKeyForSigning? =
        try {
            storage.retrievePrivateKeyForSigning(storageKey)
        } catch (e: UserNotAuthenticatedException) {
            val gate = biometricGate ?: throw e
            when (gate.authenticate(title = "Authorize signing")) {
                BiometricGate.AuthOutcome.AUTHORIZED -> storage.retrievePrivateKeyForSigning(storageKey)
                else -> throw e
            }
        }

    override fun close() {
        val h = handleRef.getAndSet(0)
        if (h != 0L) native.destroySigner(h)
        synchronized(scopedKeysLock) {
            scopedKeysClosed = true
            for (stack in scopedKeys.values) stack.forEach { it.zero() }
            scopedKeys.clear()
        }
    }

    companion object {
        /** DPP `KeyType::ECDSA_HASH160`, the type a masternode voting key is asked for. */
        internal const val KEY_TYPE_ECDSA_HASH160: Int = 2

        /**
         * A signer of a wallet's identity keys that keeps their own repair
         * records: what signing learns about the entry stored under the
         * requested bytes themselves goes to [bookkeeping] (see
         * [IdentityKeySignBookkeeping]). [bookkeeping] is required, so a
         * signer built here cannot drop a refusal; `PlatformWalletManager`
         * builds every identity signer it signs with through one factory that
         * calls this. Each call creates its own native handle, closed with the
         * signer. Synthetic, so Java source cannot call it.
         *
         * @param native the Rust calls; JVM tests stand in for the library.
         */
        @JvmSynthetic
        internal fun forIdentityKeys(
            storage: WalletStorage,
            network: Network,
            biometricGate: BiometricGate?,
            platformAddressDao: PlatformAddressDao,
            bookkeeping: IdentityKeySignBookkeeping,
            native: KeystoreSignerNative = KeystoreSignerNative.Jni,
        ): KeystoreSigner = KeystoreSigner(
            storage = storage,
            network = network,
            biometricGate = biometricGate,
            platformAddressDao = platformAddressDao,
            onSigningKeyInvalidated = null,
            bookkeeping = bookkeeping,
            boundKey = null,
            native = native,
        )

        /**
         * A signer that serves only [onlyKey], such as the signer of one masternode vote
         * (`PlatformWalletManager.withStoredMasternodeVotingKey`): it never falls back to the
         * wallet's identity keys or derives platform address keys, so it holds no credential
         * beyond the one it was made for. Synthetic, so Java source cannot call it.
         *
         * It records nothing on any identity key's row, and takes no invalidation hook: the
         * entry it reads ([BoundKey.storageKey], a `mnvoting.*` entry
         * [MasternodeVotingKeyStore] names for one identity's voting key) is no identity key's
         * stored copy, so neither an invalidation of it nor Rust's verdict on it says anything
         * about a wallet identity key's repair state. Rust's refusal of it is recorded next to
         * that entry ([WalletStorage.recordSignTimeRefusal]), where no row records a verdict:
         * [MasternodeVotingKeyStore.isStored] then reports it unreadable, until a voting key
         * is stored for it again, which clears the marker.
         *
         * @param native the Rust calls; JVM tests stand in for the library.
         */
        @JvmSynthetic
        internal fun forBoundKey(
            storage: WalletStorage,
            network: Network,
            biometricGate: BiometricGate?,
            platformAddressDao: PlatformAddressDao,
            onlyKey: BoundKey,
            native: KeystoreSignerNative = KeystoreSignerNative.Jni,
        ): KeystoreSigner = KeystoreSigner(
            storage = storage,
            network = network,
            biometricGate = biometricGate,
            platformAddressDao = platformAddressDao,
            onSigningKeyInvalidated = null,
            bookkeeping = null,
            boundKey = onlyKey,
            native = native,
        )

        /**
         * FFI dispatch tag the Rust `Signer<PlatformAddress>` vtable ships
         * instead of a `KeyType` discriminant when the "pubkey bytes" are a
         * 20-byte platform-address hash. Mirrors
         * `SIGNER_KEY_TYPE_PLATFORM_ADDRESS_HASH` (0xFF) in
         * `rs-sdk-ffi/src/signer.rs`; arrives here as the unsigned value 255.
         */
        private const val PLATFORM_ADDRESS_HASH_KEY_TYPE: Int = 0xFF

        /**
         * Structured completion code for a sign-path failure [t]:
         * [KeyPermanentlyInvalidatedException] is a "key unavailable until
         * re-derived" signal and maps to
         * [SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE] (→ platform-wallet
         * code 31 → `DashSdkError.PlatformWallet.SigningKeyUnavailable`);
         * everything else stays [SignerNative.SIGNER_ERROR_CODE_GENERIC].
         * Note `UserNotAuthenticatedException` never reaches this — the
         * biometric-gate retry handles it, and an unhandled one is a generic
         * failure, not a missing key. Factored pure so the classification is
         * unit-testable without the native signer handle (#4060 round-2
         * finding 2).
         */
        internal fun completionErrorCodeFor(t: Throwable): Int =
            if (t is KeyPermanentlyInvalidatedException) {
                SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE
            } else {
                SignerNative.SIGNER_ERROR_CODE_GENERIC
            }

        /**
         * Structured completion code for a failed
         * [SignerNative.signWithIdentityPrivateKey] call [e]: Rust's
         * `NotFound` ([DashSDKException.CODE_NOT_FOUND]: the stored private
         * key is not the key's, or not of the size its type takes) means this
         * signer has no usable private key for the key and maps to
         * [SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE]; every other code,
         * `CryptoError` (a failed signature) included, stays
         * [SignerNative.SIGNER_ERROR_CODE_GENERIC]. Pure, so the
         * classification is unit-testable without the native signer handle.
         * Counterpart of `keychainSignerCompletionErrorCode(for:)` mapping
         * `storedPrivateKeyUnusable` on iOS.
         */
        internal fun storedKeySignErrorCodeFor(e: DashSDKException): Int =
            if (e.code == DashSDKException.CODE_NOT_FOUND) {
                SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE
            } else {
                SignerNative.SIGNER_ERROR_CODE_GENERIC
            }
    }
}

/**
 * A key for [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.withAdditionalSigningKeys]: the key's data as the identity holds
 * it, [publicKey] (the exact bytes a sign request names, for example a 33-byte compressed
 * secp256k1 key or a 20-byte HASH160), and its [privateKey]. Neither array is copied here:
 * the scope copies both when it starts, and zeroing these is the caller's.
 */
class AdditionalSigningKey(val publicKey: ByteArray, val privateKey: ByteArray) {
    override fun toString(): String = "AdditionalSigningKey(${publicKey.size}-byte public key)"
}

/**
 * Where a signer of a wallet's identity keys ([KeystoreSigner.forIdentityKeys])
 * reports what signing learned about the entry stored under the requested
 * bytes themselves, the copy every identity key with those bytes as its data
 * uses, so the identity keys' own repair records (their `public_keys` rows and
 * `PlatformWalletPersistenceHandler`'s pending repairs) follow it. Never called
 * for an entry a [KeystoreSigner.registerAlias] mapping leads to, nor by a
 * bound signer ([KeystoreSigner.forBoundKey]). Called on the signer's IO
 * scope.
 */
internal interface IdentityKeySignBookkeeping {
    /**
     * The entry stored under [pubkeyHex] can no longer be decrypted (a
     * `KeyPermanentlyInvalidatedException`): every identity key with that data
     * loses its stored copy. The sign completes after this returns.
     */
    suspend fun signingKeyInvalidated(pubkeyHex: String)

    /**
     * Rust refused to sign as the key of [keyType] whose data [pubkeyHex]
     * names with the private key read from the entry stored under
     * [pubkeyHex]. [recordInStorage] records the refusal next to the entry
     * ([WalletStorage.recordSignTimeRefusal]) only while the entry still
     * holds the blob that was refused, and returns whether it did; only a
     * refusal it recorded is a verdict on the copy those keys use, to be
     * recorded on their rows. Once it found the entry still holding the
     * refused blob it runs the block it is given (the keys' own records),
     * before any new entry for the key can be written and before it writes
     * the rejected marker: when the block throws, no marker is written.
     * Implementations call it once. Returns what it returned. The sign
     * completes after this returns.
     */
    suspend fun signingKeyRefused(
        pubkeyHex: String,
        keyType: Int,
        recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
    ): Boolean

    /**
     * Rust signed as the key of [keyType] whose data [pubkeyHex] names with
     * the private key read from the entry stored under [pubkeyHex], so that
     * private key is the key's. [isStillStored] answers whether the entry
     * still holds the blob that signed (no other private key was written for
     * the key since). Called after the signature was completed, so the
     * signer's caller never waits on it.
     */
    suspend fun signingKeyAccepted(
        pubkeyHex: String,
        keyType: Int,
        isStillStored: suspend () -> Boolean,
    )
}

/**
 * The Rust calls [KeystoreSigner] makes for an identity key's stored private
 * key, and the native handle it owns, as a seam: JVM tests stand in for the
 * native library, which they never load. [Jni] is the production binding.
 */
internal interface KeystoreSignerNative {
    /** [SignerNative.createSigner]. */
    fun createSigner(bridge: NativeSignerBridge): Long

    /** [SignerNative.destroySigner]. */
    fun destroySigner(handle: Long)

    /** [SignerNative.completeSign]: exactly once per [token]. */
    fun completeSign(token: Long, signature: ByteArray?, errorCode: Int, errorMessage: String?)

    /** [SignerNative.identityPrivateKeySignsKeyType]. */
    fun identityPrivateKeySignsKeyType(keyType: Int): Boolean

    /** [SignerNative.signWithIdentityPrivateKey]; the caller zeroes [privateKey]. */
    fun signWithIdentityPrivateKey(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        network: Int,
        data: ByteArray,
    ): ByteArray?

    /**
     * An unchecked ECDSA signature of [data] with the raw secp256k1 [privateKey], for a
     * platform-address request a scoped key answers; the caller zeroes [privateKey].
     */
    fun signWithRawPrivateKey(privateKey: ByteArray, network: Int, data: ByteArray): ByteArray?

    /** The JNI bindings. */
    object Jni : KeystoreSignerNative {
        override fun createSigner(bridge: NativeSignerBridge): Long = SignerNative.createSigner(bridge)

        override fun destroySigner(handle: Long) = SignerNative.destroySigner(handle)

        override fun completeSign(token: Long, signature: ByteArray?, errorCode: Int, errorMessage: String?) =
            SignerNative.completeSign(token, signature, errorCode, errorMessage)

        override fun identityPrivateKeySignsKeyType(keyType: Int): Boolean =
            SignerNative.identityPrivateKeySignsKeyType(keyType)

        override fun signWithIdentityPrivateKey(
            keyType: Int,
            publicKey: ByteArray,
            privateKey: ByteArray,
            network: Int,
            data: ByteArray,
        ): ByteArray? = SignerNative.signWithIdentityPrivateKey(keyType, publicKey, privateKey, network, data)

        /**
         * Port of Swift `RawKeySigner.sign` (`KeyWallet/KeyManager.swift`): make a signer of
         * the one key, sign, and free the signer on every exit.
         */
        override fun signWithRawPrivateKey(privateKey: ByteArray, network: Int, data: ByteArray): ByteArray? {
            val handle = SignerNative.signerCreateFromPrivateKey(privateKey, network)
            try {
                return SignerNative.signerSign(handle, data)
            } finally {
                SignerNative.destroySigner(handle)
            }
        }
    }
}

/**
 * Runs [sign] with the caller-owned mnemonic bytes and scrubs them on every
 * exit path (success, null, or throw). The phrase is passed as a [ByteArray]
 * precisely so it can be zeroed — this helper owns that discipline, so the
 * platform-address signing path never leaves the plaintext on the JVM heap
 * past the call. [sign] must consume the bytes synchronously (it does: the JNI
 * call copies them into a Rust-owned scrubbed buffer before returning).
 */
internal fun signWithScrubbedMnemonic(
    mnemonicUtf8: ByteArray,
    derivationPath: String,
    network: Int,
    data: ByteArray,
    sign: (ByteArray, String, Int, ByteArray) -> ByteArray?,
): ByteArray? = try {
    sign(mnemonicUtf8, derivationPath, network, data)
} finally {
    mnemonicUtf8.fill(0)
}
