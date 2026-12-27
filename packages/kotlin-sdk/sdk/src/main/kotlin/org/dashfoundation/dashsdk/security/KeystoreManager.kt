package org.dashfoundation.dashsdk.security

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import android.util.Log
import java.security.GeneralSecurityException
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.ProviderException
import java.security.PublicKey
import java.security.spec.MGF1ParameterSpec
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

/**
 * Android Keystore wrapper — the Keystore counterpart of
 * `KeychainManager.swift`.
 *
 * Android Keystore cannot export key material and does not support
 * secp256k1, so (mirroring iOS, where the Keychain stores raw bytes) the
 * secrets themselves — mnemonics, derived identity private keys — are data
 * encrypted under non-exportable Keystore keys created here:
 *
 * - [MASTER_ALIAS] `org.dashfoundation.wallet.master` — mnemonics and
 *   general wallet secrets, under a non-auth AES-256-GCM key (name parity
 *   with the iOS keychain service `org.dashfoundation.wallet`).
 * - [MASTER_ALIAS_UNBOUND] `org.dashfoundation.wallet.master.unbound` —
 *   the same non-auth AES-256-GCM parameters as [MASTER_ALIAS] but
 *   guaranteed to NEVER carry `setUnlockedDeviceRequired`. The degradation
 *   target [WalletStorage] moves mnemonic blobs to on devices whose
 *   Keystore denies lock-bound operations while `KeyguardManager` reports
 *   the device unlocked (the persistent false-locked defect — an OEM
 *   unlock that never satisfies `UNLOCKED_DEVICE_REQUIRED`; see
 *   [KeystoreDeviceLockedException]). Provisioned lazily on first use,
 *   only ever on a device that demonstrated the defect.
 * - [KEYS_ALIAS_AUTH_GATED] `org.dashfoundation.wallet.keys.authgated` —
 *   identity private keys under the default [KeySecurityPolicy.AUTH_GATED],
 *   wrapped by an RSA-2048 OAEP(SHA-256) keypair. The PUBLIC key encrypts and
 *   is never auth-gated, so **storing** a key never prompts (parity with iOS,
 *   which stores identity keys with no access control) — crucially the
 *   persistence callback stores from a Rust Tokio thread holding the
 *   wallet-manager write lock, where a prompt is impossible. The PRIVATE key
 *   decrypts under user authentication (strong biometric or device
 *   credential) within [AUTH_VALIDITY_SECONDS] of use, so **signing**
 *   requires auth (the read-with-auth hardening mirrors the iOS seed
 *   policy). A symmetric auth-required key would gate encrypt too and break
 *   those unprompted write paths.
 * - [KEYS_ALIAS_DEVICE_BOUND] `org.dashfoundation.wallet.keys.devicebound` —
 *   the [KeySecurityPolicy.DEVICE_BOUND] variant of the identity-keys
 *   alias: the same RSA-2048 OAEP wrapping pair, but withOUT the
 *   user-authentication gate on the private key, for host apps that gate
 *   signing behind their own auth model (see [KeySecurityPolicy]). Still
 *   carries `setUnlockedDeviceRequired` on lock-screen devices.
 * - [KEYS_ALIAS_DEVICE_BOUND_UNBOUND]
 *   `org.dashfoundation.wallet.keys.devicebound.unbound` — the identity-key
 *   counterpart of [MASTER_ALIAS_UNBOUND]: [KEYS_ALIAS_DEVICE_BOUND]'s
 *   parameters with `setUnlockedDeviceRequired` never applied. The
 *   degradation target for DEVICE_BOUND identity keys on a device that has
 *   demonstrated the false-locked defect (MO-972). Provisioned lazily, only
 *   on such a device; there is deliberately no auth-gated counterpart.
 * - [KEYS_ALIAS] `org.dashfoundation.wallet.keys` — the **legacy** alias that
 *   previously wrapped identity keys (first under an auth-gated AES-256-GCM
 *   key, later under a single RSA keypair — see the [KEYS_ALIAS] KDoc).
 *   Retained read-only so existing installs' blobs stay recoverable:
 *   [WalletStorage.retrievePrivateKey] decrypts a legacy blob with whichever
 *   legacy key is present and migrates the value to the policy alias. Never
 *   written by new keys.
 *
 * Which identity-keys alias a manager instance writes/reads is selected by
 * the [keySecurityPolicy] constructor parameter (default: the historical
 * [KeySecurityPolicy.AUTH_GATED]) and exposed as [keysAlias].
 *
 * StrongBox is preferred. When it cannot generate the key, whatever the
 * reason, the same key is generated without it, in the device's default
 * Keystore (normally the TEE); see [generatePreferringStrongBox].
 *
 * @param keySecurityPolicy security policy for the identity-keys alias.
 *   Defaults to [KeySecurityPolicy.AUTH_GATED], which preserves the
 *   historical behavior exactly.
 */
// `open` purely so unit tests can substitute a fake that simulates Keystore
// crypto: AndroidKeyStore has no Robolectric provider, so the real encrypt/
// decrypt cannot run on the JVM (see KeySecurityPolicyTest). The seam lets
// WalletStorage's upgrade-recovery ROUTING be exercised across the full blob
// matrix without a device. Production always uses this concrete implementation.
open class KeystoreManager(
    val keySecurityPolicy: KeySecurityPolicy = KeySecurityPolicy.AUTH_GATED,
    /**
     * Whether the device currently has a secure lock screen configured
     * (`KeyguardManager.isDeviceSecure`). Supplied by [WalletStorage] (which
     * holds a `Context`); defaults to `true` for the no-`Context` /
     * unit-test construction path. Consulted at key GENERATION only, to decide
     * whether the lock-screen-bound Keystore parameters are enforceable — see
     * [effectiveKeySecurityPolicy] and [generateWithLockScreenDegradation]
     * (dashpay/platform#4060, no-secure-lock-screen key-gen failure).
     */
    private val deviceSecureProbe: () -> Boolean = { true },
    /**
     * Strict mode for hosts that must never degrade below
     * [KeySecurityPolicy.AUTH_GATED]: when true and the auth-gated alias
     * cannot be provisioned with its authentication gate (no secure lock
     * screen), identity-key writes throw
     * [KeySecurityPolicyUnavailableException] instead of selecting the
     * [KEYS_ALIAS_DEVICE_BOUND] fallback. Default false — the wallet must
     * work without a screen lock (product decision, dashpay/platform#4060),
     * with the degradation surfaced via [effectiveKeySecurityPolicy].
     */
    private val requireAuthGated: Boolean = false,
    /**
     * Prompt-free sampler of `KeyguardManager`'s CURRENT lock state
     * (`isDeviceLocked` / `isKeyguardLocked`). Supplied by [WalletStorage]
     * (which holds a `Context`); defaults to "unlocked" for the
     * no-`Context` / unit-test construction path. Sampled AT THROW TIME
     * when a lock-bound Keystore operation is denied as device-locked, so
     * [KeystoreDeviceLockedException] can distinguish a genuinely-locked
     * device from the false-locked Keystore2 defect (device demonstrably
     * unlocked, Keystore still denying — observed in the field on two QA
     * devices during wallet creation).
     */
    private val deviceLockStateProbe: () -> DeviceLockState =
        { DeviceLockState(isDeviceLocked = false, isKeyguardLocked = false) },
) {

    /**
     * The identity-keys alias this manager targets, per
     * [keySecurityPolicy]: [KEYS_ALIAS_AUTH_GATED] (auth-gated decrypt) or
     * [KEYS_ALIAS_DEVICE_BOUND] (non-gated decrypt). [WalletStorage] passes
     * this to [decrypt] / [encryptForIdentityKeysAlias] for identity-key
     * material.
     */
    open val keysAlias: String
        get() = when (keySecurityPolicy) {
            KeySecurityPolicy.AUTH_GATED -> KEYS_ALIAS_AUTH_GATED
            KeySecurityPolicy.DEVICE_BOUND -> KEYS_ALIAS_DEVICE_BOUND
        }

    /**
     * `KeyguardManager`'s CURRENT lock state via [deviceLockStateProbe] —
     * one prompt-free sample, no Keystore access. Used at throw time by the
     * device-locked denial mapping (so [KeystoreDeviceLockedException]
     * records whether the OS agreed the device was locked) and by
     * [WalletStorage.ensureMasterKeyNotLockBlocked]'s createWallet pre-check.
     * `open` purely as a unit-test seam, like the rest of this class.
     */
    open fun sampleDeviceLockState(): DeviceLockState = deviceLockStateProbe()

    /**
     * The [KeySecurityPolicy] identity keys are EFFECTIVELY protected with
     * right now — [KeySecurityPolicy.DEVICE_BOUND] while a requested
     * [KeySecurityPolicy.AUTH_GATED] cannot be (or was not) provisioned with
     * its authentication gate, i.e. on a device with no secure lock screen
     * (dashpay/platform#4060). The manager never silently generates a
     * gate-less key under the auth-gated alias: on a lockless device new
     * identity keys are written under [KEYS_ALIAS_DEVICE_BOUND] instead (see
     * [encryptForIdentityKeys]), and this surface reports that honestly so
     * hosts can display / log the actual protection level.
     *
     * Non-mutating: presence checks and the lock-screen probe only — never
     * generates a key. The lock-screen probe runs BEFORE the auth-gated
     * alias-presence check (dashpay/platform#4183 review): removing the secure
     * lock screen PERMANENTLY invalidates the auth-gated key's private half
     * (`KeyPermanentlyInvalidatedException`) even though Android retains its
     * public half and certificate — so a provisioned alias on a now-lockless
     * device is unusable for signing, and this surface must report
     * [KeySecurityPolicy.DEVICE_BOUND] for that state rather than lying
     * AUTH_GATED. Ordering matches [resolveIdentityKeysWriteAlias] so the
     * write path and this report never disagree.
     *
     * What this surface CANNOT report: the MO-972 lock-gate degradation. On a
     * device that has demonstrated the false-locked Keystore defect,
     * [KeySecurityPolicy.DEVICE_BOUND] writes go to
     * [KEYS_ALIAS_DEVICE_BOUND_UNBOUND], which has no `setUnlockedDeviceRequired`
     * — still DEVICE_BOUND by that policy's contract, so DEVICE_BOUND is what
     * this returns, but hosts auditing the protection level must also read
     * [WalletStorage.isMasterKeyLockBindingDefectObserved]. That record lives
     * in [WalletStorage]'s DataStore and is device-scoped, which is why it is
     * not folded in here (see [KeySecurityPolicy], "Lock-gate degradation").
     */
    open fun effectiveKeySecurityPolicy(): KeySecurityPolicy = when {
        keySecurityPolicy == KeySecurityPolicy.DEVICE_BOUND -> KeySecurityPolicy.DEVICE_BOUND
        !deviceSecureProbe() -> KeySecurityPolicy.DEVICE_BOUND
        hasIdentityKeysKey(KEYS_ALIAS_AUTH_GATED) -> KeySecurityPolicy.AUTH_GATED
        else -> KeySecurityPolicy.AUTH_GATED
    }

    /**
     * Encrypt identity-key material under the EFFECTIVE write alias — the
     * policy alias ([keysAlias]) normally, or [KEYS_ALIAS_DEVICE_BOUND] when
     * the requested [KeySecurityPolicy.AUTH_GATED] key cannot be provisioned
     * with its authentication gate (no secure lock screen — the KeyMint
     * `generate_key` rejection, dashpay/platform#4060). The returned
     * [KeysAliasEncryptedBlob.alias] records which alias actually produced
     * the blob, so [WalletStorage] persists it and later reads decrypt under
     * the recorded alias — an AUTH_GATED-degraded blob stays readable after
     * a lock screen is enrolled and new writes move to the gated alias.
     *
     * With `requireAuthGated = true` the degradation throws
     * [KeySecurityPolicyUnavailableException] instead.
     */
    internal open fun encryptForIdentityKeys(plaintext: ByteArray): KeysAliasEncryptedBlob =
        encryptForIdentityKeysAlias(resolveIdentityKeysWriteAlias(), plaintext)

    /**
     * Resolve the alias a new identity-key write must target, provisioning
     * the auth-gated keypair when needed. The auth-gated alias is NEVER
     * generated without its gate — on a lockless device (probe, or the
     * KeyMint safety-net rejection during generation) the write is
     * redirected to [KEYS_ALIAS_DEVICE_BOUND], whose gate-less parameters
     * are inherent rather than a silent downgrade. The redirect is decided
     * at most once per call and only when the requested spec actually
     * carried the lock-bound parameters (the auth-gated alias always does).
     */
    private fun resolveIdentityKeysWriteAlias(): String {
        if (keySecurityPolicy == KeySecurityPolicy.DEVICE_BOUND) return KEYS_ALIAS_DEVICE_BOUND
        // Probe the CURRENT lock-screen state BEFORE accepting an existing
        // auth-gated alias (dashpay/platform#4183 review). Android keeps the
        // auth-gated keypair's public half + certificate after the private
        // half has been permanently invalidated by a lock-screen / credential
        // removal, so a write would encrypt "successfully" (encryption uses
        // only the retained public key) under an alias whose private half will
        // always throw KeyPermanentlyInvalidatedException at sign time. On a
        // now-lockless device the alias is unusable — degrade to DEVICE_BOUND
        // (or throw under requireAuthGated) instead of reusing it. This also
        // stops requireAuthGated from being silently bypassed by a stale alias.
        if (!deviceSecureProbe()) {
            return degradeAuthGatedWrite(
                "no secure lock screen (KeyguardManager.isDeviceSecure=false)",
                cause = null,
            )
        }
        if (hasIdentityKeysKey(KEYS_ALIAS_AUTH_GATED)) return KEYS_ALIAS_AUTH_GATED
        return try {
            // Provision the gated keypair up front so a mid-generation
            // KeyMint rejection (lock removed after the probe, or an OEM
            // quirk) is observed HERE and redirected, instead of surfacing
            // as an unclassified write failure.
            ensureKeysKeyPair(KEYS_ALIAS_AUTH_GATED)
            KEYS_ALIAS_AUTH_GATED
        } catch (e: ProviderException) {
            if (!isNoSecureLockScreenKeyGenFailure(e)) throw e
            degradeAuthGatedWrite(
                "generation was rejected for requiring a secure lock screen even though " +
                    "the device reported secure (lock removed mid-flight, or an OEM quirk)",
                cause = e,
            )
        }
    }

    private fun degradeAuthGatedWrite(reason: String, cause: Exception?): String {
        if (requireAuthGated) {
            throw KeySecurityPolicyUnavailableException(
                "KeySecurityPolicy.AUTH_GATED is unavailable: $reason " +
                    "(requireAuthGated=true refuses the DEVICE_BOUND fallback)",
                cause,
            )
        }
        Log.w(
            TAG,
            "AUTH_GATED identity-key alias cannot carry its authentication gate — $reason; " +
                "writing under '$KEYS_ALIAS_DEVICE_BOUND' instead so the wallet works without " +
                "a screen lock (dashpay/platform#4060). effectiveKeySecurityPolicy() reports " +
                "the degradation.",
            cause,
        )
        return KEYS_ALIAS_DEVICE_BOUND
    }

    /**
     * Encrypt [plaintext] under [alias]; returns (iv, ciphertext).
     * [MASTER_ALIAS] uses AES-256-GCM (iv is the GCM nonce). The RSA
     * identity-keys aliases ([KEYS_ALIAS_AUTH_GATED] / [KEYS_ALIAS_DEVICE_BOUND])
     * use the RSA public key (no iv — the blob's iv is empty) and never
     * require authentication, so identity-key writes never prompt; use
     * [encryptForIdentityKeysAlias] instead when the write-time key
     * fingerprint must be captured. The legacy [KEYS_ALIAS] is read-only by
     * contract and never an encrypt target.
     */
    open fun encrypt(plaintext: ByteArray, alias: String = MASTER_ALIAS): EncryptedBlob {
        if (isIdentityKeysAlias(alias)) {
            return encryptForIdentityKeysAlias(alias, plaintext).blob
        }
        require(alias != KEYS_ALIAS) {
            "the legacy identity-keys alias is read-only (migration fallback only)"
        }
        return try {
            val cipher = Cipher.getInstance(AES_TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, secretKey(alias))
            EncryptedBlob(iv = cipher.iv, ciphertext = cipher.doFinal(plaintext))
        } catch (e: Exception) {
            rethrowClassifyingDeviceLockedDenial(e, alias, operation = "encrypt")
        }
    }

    /**
     * Encrypt identity-key material under the RSA identity-keys [alias] and
     * bind its metadata (key fingerprint + producing alias) to the captured
     * public key. Looking the alias up again after encryption could observe
     * a concurrent rotation and label old-key ciphertext as though the
     * replacement key encrypted it.
     *
     * Kept separate from [EncryptedBlob] so adding write-time metadata does
     * not change that public value type's Java constructor or JVM ABI.
     */
    internal open fun encryptForIdentityKeysAlias(
        alias: String,
        plaintext: ByteArray,
    ): KeysAliasEncryptedBlob {
        require(isIdentityKeysAlias(alias)) {
            "not an RSA identity-keys alias: $alias"
        }
        val publicKey = keysPublicKey(alias)
        val cipher = Cipher.getInstance(RSA_TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, publicKey, oaepSpec())
        return KeysAliasEncryptedBlob(
            blob = EncryptedBlob(
                iv = ByteArray(0),
                ciphertext = cipher.doFinal(plaintext),
            ),
            keyFingerprint = fingerprint(publicKey),
            alias = alias,
        )
    }

    /**
     * Decrypt a blob produced under the same [alias]. The
     * [KEYS_ALIAS_AUTH_GATED] RSA private-key decrypt throws
     * `UserNotAuthenticatedException` when the [AUTH_VALIDITY_SECONDS] auth
     * window is closed — the caller (`KeystoreSigner`) prompts via the
     * `BiometricGate` and retries. The [KEYS_ALIAS_DEVICE_BOUND] decrypt is
     * never auth-gated (see [KeySecurityPolicy.DEVICE_BOUND]). Legacy blobs
     * are NOT handled here — [WalletStorage.retrievePrivateKey] detects them
     * and routes them through [decryptLegacyKeysBlob] /
     * [decryptLegacyRsaKeysBlob].
     */
    open fun decrypt(blob: EncryptedBlob, alias: String = MASTER_ALIAS): ByteArray {
        if (isIdentityKeysAlias(alias)) {
            val cipher = Cipher.getInstance(RSA_TRANSFORMATION)
            val generation = keysPrivateKeyGeneration(alias)
            try {
                cipher.init(Cipher.DECRYPT_MODE, generation.privateKey, oaepSpec())
            } catch (e: KeyPermanentlyInvalidatedException) {
                // An invalidated private-key handle remains present in
                // AndroidKeyStore, so ensureKeysKeyPair would otherwise keep
                // returning it forever. Deletion is the re-derive boundary:
                // the original exception still escapes, while a later use can
                // create a replacement (an auth-gated key is invalidated by
                // biometric/credential re-enrollment; some OEMs invalidate a
                // device-bound key on secure-lock removal too — the recovery
                // is harmless there). A stale decryptor must not delete a
                // replacement generated by another thread while it waited for
                // the alias lock.
                try {
                    deleteIdentityKeysAliasIfCurrentGeneration(alias, generation.fingerprint)
                } catch (deleteError: Exception) {
                    // Preserve the typed signal that suppresses the biometric
                    // retry; deletion failure remains available for diagnosis.
                    e.addSuppressed(deleteError)
                }
                throw e
            } catch (e: Exception) {
                // A lock-bound identity alias denies exactly like the master
                // AES key does, and Android reports it with the SAME
                // `UserNotAuthenticatedException` it uses for a closed auth
                // window. Left unclassified this arrives at `KeystoreSigner`
                // looking like an expired auth window on a key that has no
                // window at all (MO-972: DEVICE_BOUND signing died with
                // "User not authenticated" one second after a successful
                // biometric). The mapping is alias-gated — see
                // [UNAMBIGUOUS_LOCK_BOUND_ALIASES] — so the auth-gated alias
                // still reaches the BiometricGate untouched.
                rethrowClassifyingDeviceLockedDenial(e, alias, operation = "decrypt")
            }
            return cipher.doFinal(blob.ciphertext)
        }
        require(alias != KEYS_ALIAS) {
            "the legacy identity-keys alias is decrypted only via decryptLegacyKeysBlob / " +
                "decryptLegacyRsaKeysBlob"
        }
        return try {
            val cipher = Cipher.getInstance(AES_TRANSFORMATION)
            cipher.init(
                Cipher.DECRYPT_MODE,
                secretKey(alias),
                GCMParameterSpec(GCM_TAG_BITS, blob.iv),
            )
            cipher.doFinal(blob.ciphertext)
        } catch (e: Exception) {
            rethrowClassifyingDeviceLockedDenial(e, alias, operation = "decrypt")
        }
    }

    /**
     * Map a Keystore device-locked denial on a lock-bound NON-auth-gated
     * alias — [MASTER_ALIAS] (AES) or [KEYS_ALIAS_DEVICE_BOUND] (the RSA
     * identity keypair), both carrying `setUnlockedDeviceRequired(true)` on
     * lock-screen devices and NO `setUserAuthenticationRequired` — to the
     * typed, retryable [KeystoreDeviceLockedException]; every other
     * exception is rethrown unchanged. The `KeyguardManager` lock state is
     * sampled HERE, at throw time, so the exception records whether the OS
     * agreed the device was locked (genuinely locked) or not (the
     * false-locked Keystore2 defect — device demonstrably unlocked, its
     * lock-state tracking stuck; hit on two QA devices during wallet
     * creation).
     *
     * ONLY the [UNAMBIGUOUS_LOCK_BOUND_ALIASES] classify — their contracts
     * guarantee no `setUserAuthenticationRequired` gate, which is what makes
     * a `UserNotAuthenticatedException` from them unambiguous. Every other
     * alias rethrows unchanged, enforced HERE and not just at the call
     * sites, and the exclusions are deliberate in both directions:
     *
     *  - [KEYS_ALIAS_AUTH_GATED] carries BOTH gates, so the same exception
     *    may equally mean "auth window closed" — and only that reading is
     *    fixable by prompting. Classifying it would strand the
     *    `BiometricGate` prompt-and-retry contract it depends on (that path
     *    returns before reaching this mapping, see [decrypt]).
     *  - The `*_UNBOUND` aliases carry NEITHER gate, so a denial there is
     *    not a lock denial at all and must not promise a retry that no
     *    unlock can satisfy.
     *  - The generic AES branches of [encrypt]/[decrypt] accept arbitrary
     *    caller aliases, and a host-provisioned auth-gated AES alias throws
     *    the same exception to mean "auth window closed".
     */
    internal fun rethrowClassifyingDeviceLockedDenial(
        e: Exception,
        alias: String,
        operation: String,
    ): Nothing {
        if (alias in UNAMBIGUOUS_LOCK_BOUND_ALIASES && isDeviceLockedKeystoreDenial(e)) {
            throw KeystoreDeviceLockedException(
                alias = alias,
                operation = operation,
                lockState = sampleDeviceLockState(),
                cause = e,
            )
        }
        throw e
    }

    /**
     * Whether [blob] is structurally an RSA identity-keys blob the current
     * scheme can decrypt: no iv (RSA blobs never carry one) and exactly one
     * RSA block of ciphertext. Legacy pre-RSA AES-GCM blobs carry a GCM nonce
     * in `iv` (see [isLegacyKeysBlob]) and are handled by the migration
     * fallback instead. Never decrypts, so it never prompts for authentication.
     */
    open fun isKeysBlobDecryptable(blob: EncryptedBlob): Boolean =
        blob.iv.isEmpty() && blob.ciphertext.size == RSA_KEY_SIZE / 8

    /**
     * Whether [blob] is a legacy pre-RSA identity-key blob — one written by the
     * old scheme that wrapped identity keys under the auth-gated AES-256-GCM key
     * at [KEYS_ALIAS]. Such blobs carry a GCM nonce in `iv`; the RSA scheme
     * never does. Structural check only — never decrypts, never prompts.
     * Decrypt these via [decryptLegacyKeysBlob].
     */
    open fun isLegacyKeysBlob(blob: EncryptedBlob): Boolean = blob.iv.isNotEmpty()

    /**
     * SHA-256 of the current RSA public key at [alias], hex-encoded. Callers
     * persist this alongside each RSA-encrypted blob and compare it back on
     * read: [isKeysBlobDecryptable]'s shape check alone cannot tell a blob
     * encrypted under the current keypair from one encrypted under a prior
     * keypair of the same size (e.g. after Keystore data is lost and
     * [ensureKeysKeyPair] regenerates the alias, or a DataStore-only backup
     * restore reintroduces an old blob onto a device with a fresh key) — a
     * fingerprint mismatch means the blob needs to be re-derived, not read.
     * GENERATING: provisions the keypair on first use; never call this on a
     * read/probe path — use [keysAliasFingerprintOrNull] there.
     */
    open fun keysAliasFingerprint(alias: String = keysAlias): String =
        fingerprint(keysPublicKey(alias))

    /**
     * Like [keysAliasFingerprint] but read-only: returns `null` when [alias]
     * is absent instead of generating a keypair. Capability probes
     * (`canSignWith`) run this on a Rust callback thread and must not block
     * or mutate Keystore state — an absent alias means any blob stored under
     * it is already unrecoverable, so the caller treats it as not current.
     */
    open fun keysAliasFingerprintOrNull(alias: String = keysAlias): String? =
        androidKeyStore().getCertificate(alias)?.publicKey?.let { fingerprint(it) }

    /**
     * Whether the legacy AES key at [KEYS_ALIAS] still exists, so a legacy
     * AES-GCM identity-key blob is recoverable via [decryptLegacyKeysBlob] (and
     * can be migrated to the RSA scheme). A Keystore presence check only — no
     * decrypt, no prompt. False once an older build already deleted the key, in
     * which case any surviving legacy AES blob is unrecoverable and needs a
     * re-derive. Note [KEYS_ALIAS] is single-typed: it holds EITHER this AES key
     * OR the former RSA keypair ([hasLegacyRsaKeysKey]) OR nothing — never both.
     */
    open fun hasLegacyKeysKey(): Boolean =
        (androidKeyStore().getKey(KEYS_ALIAS, null) as? SecretKey) != null

    /**
     * Whether the never-lock-bound [MASTER_ALIAS_UNBOUND] AES key exists in
     * THIS device's Keystore.
     *
     * Device-local evidence that the false-locked defect was demonstrated
     * HERE. Keystore keys are non-exportable and never restored by Android
     * backup or device-to-device transfer, so unlike the DataStore flag that
     * records the defect this cannot travel to another handset — which is
     * exactly what [WalletStorage.isMasterKeyLockBindingDefectObserved]
     * needs to avoid authorizing the lock-gate downgrade on a healthy device
     * that merely inherited a restored preference. Presence check only: no
     * crypto, no prompt, and it never generates the key.
     */
    open fun hasUnboundMasterKey(): Boolean =
        (androidKeyStore().getKey(MASTER_ALIAS_UNBOUND, null) as? SecretKey) != null

    /**
     * Whether [KEYS_ALIAS] currently holds the **former RSA identity-keys
     * keypair** from the pre-alias-split scheme (dashpay/platform#4060) — the
     * intermediate scheme that wrapped identity keys as empty-IV RSA/OAEP blobs
     * under [KEYS_ALIAS] before the AUTH_GATED/DEVICE_BOUND alias split moved new
     * keys to dedicated aliases. Only this key can open those blobs, so
     * [WalletStorage.retrievePrivateKey] uses it as the recovery fallback and
     * migrates the value to the current policy alias. Keystore presence check
     * only — never decrypts, never prompts.
     */
    open fun hasLegacyRsaKeysKey(): Boolean =
        (androidKeyStore().getKey(KEYS_ALIAS, null) as? PrivateKey) != null

    /**
     * Whether the RSA identity-keys [alias] already holds an RSA private
     * key — a NON-generating presence check, unlike [decrypt] which
     * provisions the keypair on first use. Lets
     * [WalletStorage.isPrivateKeyDecryptable] report an empty-IV RSA blob's
     * recoverability, and [WalletStorage.retrievePrivateKey] route the upgrade
     * fast path, without ever creating a key. Never decrypts, never prompts.
     */
    open fun hasIdentityKeysKey(alias: String): Boolean =
        (androidKeyStore().getKey(alias, null) as? PrivateKey) != null

    /**
     * Decrypt a legacy pre-RSA identity-key [blob] with the retained AES-GCM key
     * at [KEYS_ALIAS], or return `null` if that key is gone (the blob is then
     * unrecoverable). Deliberately fetches the existing key WITHOUT generating a
     * fresh one — a new key could never open an old blob. The legacy key was
     * auth-gated, so this throws `UserNotAuthenticatedException` when the auth
     * window is closed, exactly as the RSA auth-gated decrypt does; the caller
     * ([KeystoreSigner]) prompts and retries.
     */
    open fun decryptLegacyKeysBlob(blob: EncryptedBlob): ByteArray? {
        val legacyKey = androidKeyStore().getKey(KEYS_ALIAS, null) as? SecretKey ?: return null
        val cipher = Cipher.getInstance(AES_TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, legacyKey, GCMParameterSpec(GCM_TAG_BITS, blob.iv))
        return cipher.doFinal(blob.ciphertext)
    }

    /**
     * Decrypt an empty-IV RSA identity-key [blob] with the retained **former RSA
     * keypair** at [KEYS_ALIAS] (the pre-alias-split scheme,
     * dashpay/platform#4060), or return `null` if [KEYS_ALIAS] no longer holds an
     * RSA private key. Deliberately fetches the existing key WITHOUT generating a
     * fresh one. Like the current-scheme RSA decrypt this key was auth-gated, so
     * it throws `UserNotAuthenticatedException` when the auth window is closed —
     * the caller ([KeystoreSigner]) prompts and retries. A blob that this key
     * cannot open (e.g. it actually belongs to a policy alias) surfaces as a JCE
     * `BadPaddingException`, which [WalletStorage.retrievePrivateKey] treats as
     * "not this key".
     */
    open fun decryptLegacyRsaKeysBlob(blob: EncryptedBlob): ByteArray? {
        val legacyRsaPrivate =
            androidKeyStore().getKey(KEYS_ALIAS, null) as? PrivateKey ?: return null
        val cipher = Cipher.getInstance(RSA_TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, legacyRsaPrivate, oaepSpec())
        return cipher.doFinal(blob.ciphertext)
    }

    /**
     * Whether [blob] opens under the non-auth-gated [KEYS_ALIAS_DEVICE_BOUND]
     * sibling — probed PROMPT-FREE and WITHOUT generating a key (guarded on
     * [hasIdentityKeysKey] presence; recovered plaintext is scrubbed
     * immediately). "Prompt-free" means it never shows a biometric prompt: the
     * DEVICE_BOUND alias carries no `setUserAuthenticationRequired` gate, so a
     * positive result never blocks on user authentication. It is NOT
     * unconditional, though — a lock-bound DEVICE_BOUND key still has
     * `setUnlockedDeviceRequired`, so if this probe runs while the device is
     * CURRENTLY LOCKED the decrypt throws `UserNotAuthenticatedException` (a
     * [GeneralSecurityException] subclass), which the catch below treats as
     * "cannot disprove" and returns false. That is the conservative direction:
     * the caller ([WalletStorage.probeIdentityKeyRecoverability]) then reports
     * the blob recoverable rather than falsely offering repair, and the
     * disproof simply defers to the next unlock (the same residual as the
     * locked FORMER-RSA case documented below). In practice the key-health
     * sheet runs in-app on an unlocked device, where the probe is live.
     *
     * An RSA-OAEP ciphertext opens under exactly one keypair, so a positive
     * result PROVES the blob belongs to the DEVICE_BOUND sibling rather than to
     * the current (auth-gated) policy alias. The key-health probe
     * ([WalletStorage.probeIdentityKeyRecoverability]) uses this to DISPROVE a
     * locked auth-gated policy alias's ownership of a sibling-written blob:
     * without it, that alias's `UserNotAuthenticatedException` (thrown at
     * `cipher.init` before the ciphertext is ever examined) is
     * indistinguishable from a locked but legitimate owner and would be
     * mis-reported as "decryptable" (dashpay/platform#4060, finding
     * b80a15c93339). Because [WalletStorage.retrievePrivateKey] under the
     * current policy never falls back to an un-tagged sibling alias, such a
     * blob is genuinely unrecoverable and must drive the re-derive/repair path.
     *
     * Returns false when the current policy already IS
     * [KeySecurityPolicy.DEVICE_BOUND] (the sibling would be the policy alias
     * itself, already probed on the normal path) or when no DEVICE_BOUND key is
     * present. Residual: the symmetric case — a locked auth-gated FORMER RSA key
     * at [KEYS_ALIAS] whose ownership can't be disproved without a prompt — is
     * still reported recoverable until the first real unlock surfaces the
     * BadPadding (documented in [WalletStorage.probeIdentityKeyRecoverability]).
     */
    open fun opensUnderNonGatedDeviceBoundSibling(blob: EncryptedBlob): Boolean {
        if (keySecurityPolicy == KeySecurityPolicy.DEVICE_BOUND) return false
        if (!hasIdentityKeysKey(KEYS_ALIAS_DEVICE_BOUND)) return false
        return try {
            decrypt(blob, KEYS_ALIAS_DEVICE_BOUND).fill(0)
            true
        } catch (e: GeneralSecurityException) {
            false
        }
    }

    /** IV + ciphertext pair, serialized as `iv.size || iv || ciphertext`. */
    data class EncryptedBlob(
        val iv: ByteArray,
        val ciphertext: ByteArray,
    ) {
        fun encode(): ByteArray =
            byteArrayOf(iv.size.toByte()) + iv + ciphertext

        override fun equals(other: Any?): Boolean =
            other is EncryptedBlob && iv.contentEquals(other.iv) &&
                ciphertext.contentEquals(other.ciphertext)

        override fun hashCode(): Int = 31 * iv.contentHashCode() + ciphertext.contentHashCode()

        companion object {
            fun decode(encoded: ByteArray): EncryptedBlob {
                val ivLen = encoded[0].toInt() and 0xFF
                return EncryptedBlob(
                    iv = encoded.copyOfRange(1, 1 + ivLen),
                    ciphertext = encoded.copyOfRange(1 + ivLen, encoded.size),
                )
            }
        }
    }

    /**
     * Write-time metadata of one identity-key encrypt: the blob plus the
     * fingerprint of the exact public key that produced it and the alias it
     * lives under — all captured in ONE alias lookup, so a concurrent
     * rotation can never mislabel old-key ciphertext with a new key's
     * fingerprint.
     */
    internal data class KeysAliasEncryptedBlob(
        val blob: EncryptedBlob,
        val keyFingerprint: String,
        val alias: String,
    )

    private data class KeysAliasPrivateKeyGeneration(
        val privateKey: PrivateKey,
        val fingerprint: String,
    )

    private fun androidKeyStore(): KeyStore =
        KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }

    // ── MASTER_ALIAS: non-auth AES-256-GCM (mnemonics / general secrets) ──

    /**
     * Return the AES key at [alias], creating it on first use.
     *
     * Lookup-then-generate is serialized on a process-wide lock and
     * double-checked under it, exactly like [ensureKeysKeyPair] for the RSA
     * aliases: the AndroidKeyStore alias is process-global while this manager
     * is instantiated per [WalletStorage], so two callers — a mnemonic write
     * healing onto [MASTER_ALIAS_UNBOUND] and a denied-read recorder
     * provisioning the same alias as defect evidence, possibly from different
     * `WalletStorage` instances — can both observe the alias absent. Unlocked,
     * both would generate, and the second `generateKey` silently replaces the
     * key the first already encrypted and persisted a mnemonic under, leaving
     * that ciphertext permanently unopenable. DataStore's atomic edits and the
     * ciphertext compare-and-set cannot see the Keystore key lifecycle, so the
     * lock lives here at the provisioning boundary.
     */
    private fun secretKey(alias: String): SecretKey =
        provisionAliasOnce(
            lock = MASTER_ALIAS_LOCK,
            lookup = { androidKeyStore().getKey(alias, null) as? SecretKey },
            generate = { generateAesKey(alias) },
        )

    private fun generateAesKey(alias: String): SecretKey {
        fun spec(strongBox: Boolean, lockBound: Boolean): KeyGenParameterSpec {
            val builder = KeyGenParameterSpec.Builder(
                alias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
            // `setUnlockedDeviceRequired(true)` binds the key to a screen-lock
            // (an "unlocked device" is only meaningful when a secure lock screen
            // exists); KeyMint rejects generate_key for it on a lockless device.
            // Dropped when no secure lock screen is configured (see
            // [generateWithLockScreenDegradation]).
            if (lockBound) builder.setUnlockedDeviceRequired(true)
            if (strongBox) builder.setIsStrongBoxBacked(true)
            return builder.build()
        }

        val generator = KeyGenerator.getInstance(
            KeyProperties.KEY_ALGORITHM_AES,
            ANDROID_KEYSTORE,
        )
        // MASTER_ALIAS_UNBOUND's whole contract is the ABSENCE of lock
        // binding — it exists only as the false-locked degradation target —
        // so it never enters the lock-screen ladder: the params are dropped
        // unconditionally, not probed. StrongBox→TEE fallback still applies.
        if (alias == MASTER_ALIAS_UNBOUND) {
            return generatePreferringStrongBox(alias) { strongBox ->
                generator.init(spec(strongBox, lockBound = false))
                generator.generateKey()
            }
        }
        return generateWithLockScreenDegradation(alias) { strongBox, lockBound ->
            generator.init(spec(strongBox, lockBound))
            generator.generateKey()
        }
    }

    /**
     * Run [generate] — which builds+initializes the spec for `(strongBox,
     * lockBound)` and produces the key — degrading gracefully when the device
     * has no secure lock screen. Used for [MASTER_ALIAS] (AES) and
     * [KEYS_ALIAS_DEVICE_BOUND] (RSA) only: dropping `setUnlockedDeviceRequired`
     * on a lockless device is inherent (there is no lock to bind to) and does
     * not change the key's authentication semantics. The AUTH_GATED alias is
     * NEVER routed through here — dropping its `setUserAuthenticationRequired`
     * gate would silently lie about the policy, so lockless AUTH_GATED writes
     * are redirected to the DEVICE_BOUND alias instead (see
     * [resolveIdentityKeysWriteAlias], dashpay/platform#4060).
     *
     * THE APP MUST WORK WITHOUT A SCREEN LOCK (product decision,
     * dashpay/platform#4060). Strategy:
     *   1. If [deviceSecureProbe] reports NO secure lock screen, build the key
     *      WITHOUT the lock-bound params up front and log the downgrade.
     *   2. Otherwise attempt with the lock-bound params; if generation still
     *      fails with the no-secure-lock-screen signature (a race — the lock was
     *      removed after the probe — or an OEM that rejects it despite a probe
     *      saying secure), retry ONCE without them and log the downgrade. The
     *      retry fires only when the failed spec actually carried lock-bound
     *      params.
     * Each attempt keeps the StrongBox→TEE fallback, which passes a
     * lock-screen rejection through ([generatePreferringStrongBox]).
     *
     * Existing keys are never regenerated (callers check presence first), so this
     * only affects FIRST-USE creation on a lockless device; a key already
     * provisioned with the lock-bound params is untouched.
     */
    private fun <T> generateWithLockScreenDegradation(
        alias: String,
        generate: (strongBox: Boolean, lockBound: Boolean) -> T,
    ): T {
        fun withStrongBoxFallback(lockBound: Boolean): T =
            generatePreferringStrongBox(alias) { strongBox -> generate(strongBox, lockBound) }

        val lockBoundSupported = lockBoundKeyParamsSupported(deviceSecureProbe())
        if (!lockBoundSupported) {
            Log.w(
                TAG,
                "No secure lock screen (KeyguardManager.isDeviceSecure=false); generating " +
                    "'$alias' WITHOUT lock-screen binding so the wallet works without a " +
                    "screen lock (dashpay/platform#4060).",
            )
            return withStrongBoxFallback(lockBound = false)
        }
        return try {
            withStrongBoxFallback(lockBound = true)
        } catch (e: ProviderException) {
            if (!isNoSecureLockScreenKeyGenFailure(e)) throw e
            Log.w(
                TAG,
                "Key generation for '$alias' was rejected for requiring a secure lock " +
                    "screen even though the device reported secure (lock removed mid-flight, " +
                    "or an OEM quirk); retrying WITHOUT lock-screen binding " +
                    "(dashpay/platform#4060).",
                e,
            )
            withStrongBoxFallback(lockBound = false)
        }
    }

    // ── Identity-keys aliases: RSA-2048 OAEP keypair per alias ──
    // Public key encrypts (never auth-gated → unprompted writes); the
    // KEYS_ALIAS_AUTH_GATED private key decrypts under user auth within
    // AUTH_VALIDITY_SECONDS (signing prompts), while the
    // KEYS_ALIAS_DEVICE_BOUND private key decrypts without a gate
    // (KeySecurityPolicy.DEVICE_BOUND).

    private fun keysPublicKey(alias: String): PublicKey =
        androidKeyStore().getCertificate(alias)?.publicKey ?: ensureKeysKeyPair(alias).public

    private fun keysPrivateKeyGeneration(alias: String): KeysAliasPrivateKeyGeneration {
        val keyPair = ensureKeysKeyPair(alias)
        return KeysAliasPrivateKeyGeneration(
            privateKey = keyPair.private,
            fingerprint = fingerprint(keyPair.public),
        )
    }

    /**
     * Drop an invalidated generation of the RSA identity-keys [alias] only
     * while it is still the current one. A stale decryptor can reach cleanup
     * after another thread has already replaced the alias and encrypted data
     * under it; deleting by alias alone would orphan that newly written
     * ciphertext. Operates on the RSA policy aliases ONLY — the legacy
     * [KEYS_ALIAS] is read-only by contract and never deleted here.
     */
    internal open fun deleteIdentityKeysAliasIfCurrentGeneration(
        alias: String,
        expectedFingerprint: String,
    ): Boolean {
        require(isIdentityKeysAlias(alias)) {
            "refusing to delete non-policy alias: $alias"
        }
        return synchronized(KEYS_ALIAS_LOCK) {
            val keyStore = androidKeyStore()
            val currentPublicKey = keyStore.getCertificate(alias)?.publicKey
                ?: return@synchronized false
            if (fingerprint(currentPublicKey) != expectedFingerprint) {
                return@synchronized false
            }
            keyStore.deleteEntry(alias)
            true
        }
    }

    /**
     * Return the RSA identity-keys keypair for [alias], creating it on first
     * use. The user-authentication gate is applied only to
     * [KEYS_ALIAS_AUTH_GATED]; [KEYS_ALIAS_DEVICE_BOUND] is generated without
     * one.
     *
     * Serialized on a process-wide lock (the AndroidKeyStore alias is
     * process-global, and this manager is instantiated per [WalletStorage])
     * and double-checked under it: if a valid RSA pair is already present —
     * because another thread raced us to first use — it is reused, never
     * deleted. Only an absent or wrong-type (stale symmetric) entry is
     * dropped and regenerated. Without this, two concurrent first-use writes
     * could both regenerate, and the second's `deleteEntry` would orphan the
     * public key the first already encrypted with, leaving that stored
     * private key undecryptable by the surviving alias.
     */
    private fun ensureKeysKeyPair(alias: String): KeyPair = synchronized(KEYS_ALIAS_LOCK) {
        val authGated = alias == KEYS_ALIAS_AUTH_GATED
        val keyStore = androidKeyStore()
        val existingPrivate = keyStore.getKey(alias, null) as? PrivateKey
        val existingCert = keyStore.getCertificate(alias)
        if (existingPrivate != null && existingCert != null) {
            // A valid RSA pair already exists (possibly just created by a
            // thread that raced us) — reuse it, never delete it.
            return@synchronized KeyPair(existingCert.publicKey, existingPrivate)
        }
        // Absent, or a partial/wrong-type entry at THIS RSA alias — drop and
        // recreate. Note [alias] is one of the RSA aliases
        // ([KEYS_ALIAS_AUTH_GATED] / [KEYS_ALIAS_DEVICE_BOUND]), never the
        // legacy [KEYS_ALIAS], so the retained legacy key that still wraps
        // existing installs' identity-key blobs is never deleted here.
        runCatching { keyStore.deleteEntry(alias) }

        fun spec(strongBox: Boolean, lockBound: Boolean): KeyGenParameterSpec {
            val builder = KeyGenParameterSpec.Builder(
                alias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setKeySize(RSA_KEY_SIZE)
                // SHA-1 must be permitted alongside SHA-256: AndroidKeyStore's
                // OAEP MGF1 is always SHA-1, so the key has to allow SHA-1 as
                // the MGF1 digest even though the OAEP digest is SHA-256. See
                // [oaepSpec] — both encrypt and decrypt pin MGF1 = SHA-1.
                .setDigests(KeyProperties.DIGEST_SHA256, KeyProperties.DIGEST_SHA1)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_RSA_OAEP)
            // Both lock-screen-bound parameters — `setUnlockedDeviceRequired`
            // and (auth-gated only) `setUserAuthenticationRequired` — require a
            // secure lock screen to exist; KeyMint rejects generate_key for
            // them otherwise.
            if (lockBound) builder.setUnlockedDeviceRequired(true)
            if (authGated) {
                builder.setUserAuthenticationRequired(true)
                // setUserAuthenticationParameters is API 30+ (Android 11); on
                // the minSdk-29 (Android 10) floor fall back to the deprecated
                // pre-30 time-bound API. Pre-30 the key accepts any enrolled
                // authenticator for the window; the STRONG|DEVICE_CREDENTIAL
                // restriction (and the AuthPrompt that requests it) still
                // applies on 30+.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    builder.setUserAuthenticationParameters(
                        AUTH_VALIDITY_SECONDS,
                        KeyProperties.AUTH_BIOMETRIC_STRONG or
                            KeyProperties.AUTH_DEVICE_CREDENTIAL,
                    )
                } else {
                    @Suppress("DEPRECATION")
                    builder.setUserAuthenticationValidityDurationSeconds(AUTH_VALIDITY_SECONDS)
                }
            }
            if (strongBox) builder.setIsStrongBoxBacked(true)
            return builder.build()
        }

        val generator = KeyPairGenerator.getInstance(
            KeyProperties.KEY_ALGORITHM_RSA,
            ANDROID_KEYSTORE,
        )
        if (authGated) {
            // The authentication gate is NEVER dropped: a lockless device must
            // not receive a silently degraded key under the auth-gated alias.
            // A KeyMint no-secure-lock-screen rejection propagates to
            // [resolveIdentityKeysWriteAlias], which redirects the write to
            // the DEVICE_BOUND alias instead (dashpay/platform#4060).
            generatePreferringStrongBox(alias) { strongBox ->
                generator.initialize(spec(strongBox, lockBound = true))
                generator.generateKeyPair()
            }
        } else if (alias == KEYS_ALIAS_DEVICE_BOUND_UNBOUND) {
            // This alias's whole contract is the ABSENCE of lock binding — it
            // exists only as the false-locked degradation target — so it never
            // enters the lock-screen ladder: the parameter is dropped
            // unconditionally, not probed (the MASTER_ALIAS_UNBOUND rule).
            // StrongBox→TEE fallback still applies.
            generatePreferringStrongBox(alias) { strongBox ->
                generator.initialize(spec(strongBox, lockBound = false))
                generator.generateKeyPair()
            }
        } else {
            // DEVICE_BOUND: no auth gate exists to lie about — dropping the
            // (inherently lock-dependent) setUnlockedDeviceRequired bit on a
            // lockless device is the documented degradation.
            generateWithLockScreenDegradation(alias) { strongBox, lockBound ->
                generator.initialize(spec(strongBox, lockBound))
                generator.generateKeyPair()
            }
        }
    }

    private fun fingerprint(publicKey: PublicKey): String =
        MessageDigest.getInstance("SHA-256").digest(publicKey.encoded)
            .joinToString("") { "%02x".format(it) }

    // Pin MGF1 = SHA-1 to match AndroidKeyStore. The public-key encrypt runs
    // on the default JCE provider (the certificate's public key is a plain
    // RSAPublicKey), which would otherwise default MGF1 to SHA-256; the
    // keystore private-key decrypt uses MGF1 = SHA-1, so an unpinned encrypt
    // produces ciphertext the decrypt cannot open. Pinning SHA-1 on both keeps
    // them consistent.
    private fun oaepSpec(): OAEPParameterSpec =
        OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)

    companion object {
        const val MASTER_ALIAS = "org.dashfoundation.wallet.master"

        /**
         * Never-lock-bound variant of [MASTER_ALIAS]: identical non-auth
         * AES-256-GCM parameters, but `setUnlockedDeviceRequired` is never
         * applied at generation regardless of the lock-screen probe (see
         * [generateAesKey]). [WalletStorage] writes mnemonic blobs under
         * this alias INSTEAD of [MASTER_ALIAS] once a device has
         * demonstrated the persistent false-locked Keystore defect — the
         * Keystore denying a lock-bound operation while `KeyguardManager`
         * reports the device unlocked, past the bounded retry (an OEM
         * unlock class that never satisfies `UNLOCKED_DEVICE_REQUIRED`;
         * Google Issue Tracker 506989112). The same downgrade
         * [generateWithLockScreenDegradation] already performs for lockless
         * devices (dashpay/platform#4060), here triggered by operational
         * evidence instead of a missing lock screen. Healthy devices never
         * provision this alias.
         */
        const val MASTER_ALIAS_UNBOUND = "org.dashfoundation.wallet.master.unbound"

        /**
         * **Legacy** identity-keys alias. Across the SDK's history this single
         * alias has held, in turn, two now-superseded wrapping keys, so on an
         * upgraded install it may currently contain EITHER:
         *  - the original **auth-gated AES-256-GCM** key (the pre-RSA scheme —
         *    blobs carry a GCM nonce; recovered via [decryptLegacyKeysBlob],
         *    gated by [hasLegacyKeysKey]), OR
         *  - the **former RSA-2048 OAEP keypair** (the intermediate
         *    pre-alias-split scheme — empty-IV blobs; recovered via
         *    [decryptLegacyRsaKeysBlob], gated by [hasLegacyRsaKeysKey],
         *    dashpay/platform#4060).
         * It is single-typed (one key at a time) and retained (never deleted,
         * never regenerated) purely so existing installs' blobs stay decryptable
         * across the upgrade to the aliased RSA scheme:
         * [WalletStorage.retrievePrivateKey] falls back to whichever key is
         * present and migrates the recovered value to [keysAlias]. New identity
         * keys are NEVER written here — see [keysAlias].
         */
        const val KEYS_ALIAS = "org.dashfoundation.wallet.keys"

        /**
         * Auth-gated identity-keys alias: the RSA-2048 OAEP wrapping pair for
         * [KeySecurityPolicy.AUTH_GATED]. A **new** alias distinct from the
         * legacy [KEYS_ALIAS] so upgrading installs keep their old key (and
         * thus their old blobs) intact instead of having it deleted out from
         * under them. Fixed Keystore auth parameters also mean it can never
         * share an alias with [KEYS_ALIAS_DEVICE_BOUND].
         */
        const val KEYS_ALIAS_AUTH_GATED = "org.dashfoundation.wallet.keys.authgated"

        /**
         * Non-auth-gated identity-keys alias, selected by
         * [KeySecurityPolicy.DEVICE_BOUND]. Distinct from the other identity
         * aliases because Keystore auth parameters are fixed at generation — the
         * two policies can never share one alias.
         */
        const val KEYS_ALIAS_DEVICE_BOUND = "org.dashfoundation.wallet.keys.devicebound"

        /**
         * Never-lock-bound variant of [KEYS_ALIAS_DEVICE_BOUND]: the same
         * non-auth-gated RSA-2048 OAEP wrapping pair, but
         * `setUnlockedDeviceRequired` is never applied at generation
         * regardless of the lock-screen probe (see [ensureKeysKeyPair]).
         *
         * The identity-key counterpart of [MASTER_ALIAS_UNBOUND], and the
         * degradation target [WalletStorage] moves identity-key blobs to on a
         * device whose Keystore denies lock-bound operations while
         * `KeyguardManager` reports it unlocked. Dropping the lock binding
         * costs nothing this policy ever promised —
         * [KeySecurityPolicy.DEVICE_BOUND] guarantees hardware-backed,
         * non-exportable and NOT auth-gated, and both survive here; only the
         * incidental "device must be unlocked right now" hardening is given
         * up, on a device where that gate is broken anyway.
         *
         * There is deliberately NO auth-gated counterpart: dropping lock
         * binding under [KeySecurityPolicy.AUTH_GATED] would leave that
         * policy's real control (the authentication gate) as the only
         * protection while making its failures harder to tell apart, and no
         * field evidence puts a defective device on that alias. An auth-gated
         * install on a defective device keeps failing honestly instead.
         *
         * Provisioned lazily on first use, only ever on a device that
         * demonstrated the defect.
         */
        const val KEYS_ALIAS_DEVICE_BOUND_UNBOUND =
            "org.dashfoundation.wallet.keys.devicebound.unbound"

        /** Auth window for the auth-gated identity-keys alias, in seconds. */
        const val AUTH_VALIDITY_SECONDS = 30

        /**
         * Whether [alias] is one of the RSA-wrapped identity-keys aliases new
         * keys are written under. The legacy [KEYS_ALIAS] is deliberately
         * excluded — it is read-only, reached only via the migration fallback,
         * never through the RSA encrypt/decrypt path.
         */
        fun isIdentityKeysAlias(alias: String): Boolean =
            alias == KEYS_ALIAS_AUTH_GATED ||
                alias == KEYS_ALIAS_DEVICE_BOUND ||
                alias == KEYS_ALIAS_DEVICE_BOUND_UNBOUND

        /**
         * Aliases whose keys carry `setUnlockedDeviceRequired` but NO
         * `setUserAuthenticationRequired` — the only ones where a Keystore
         * `UserNotAuthenticatedException` is unambiguous. With no
         * authentication gate to be "not authenticated" against, Keystore
         * raises it solely for the unlocked-device requirement, so
         * [rethrowClassifyingDeviceLockedDenial] can safely map it to the
         * typed, retryable [KeystoreDeviceLockedException].
         *
         * [KEYS_ALIAS_AUTH_GATED] is excluded and must stay excluded: it
         * carries BOTH gates, so the same exception means either "the device
         * is locked" or "the auth window closed", and only the latter is
         * fixable by prompting. Classifying it would strand the
         * `BiometricGate` prompt-and-retry contract.
         *
         * The `*_UNBOUND` aliases are excluded for the opposite reason —
         * they carry neither gate, so a denial there is not a lock denial at
         * all and must surface raw rather than as a "retry after unlock"
         * that can never come good.
         */
        private val UNAMBIGUOUS_LOCK_BOUND_ALIASES =
            setOf(MASTER_ALIAS, KEYS_ALIAS_DEVICE_BOUND)

        /**
         * Whether the lock-screen-bound key-generation parameters
         * (`setUnlockedDeviceRequired`, and for the auth-gated alias
         * `setUserAuthenticationRequired`) may be applied. They require a secure
         * lock screen — KeyMint rejects `generate_key` for them otherwise — so
         * they are only usable when [deviceSecure]
         * (`KeyguardManager.isDeviceSecure`) is true. Pure so the
         * parameter-selection logic is unit-testable without an Android runtime
         * (dashpay/platform#4060).
         */
        internal fun lockBoundKeyParamsSupported(deviceSecure: Boolean): Boolean = deviceSecure

        /**
         * Whether [t]'s cause chain is the KeyMint "needs a secure lock screen"
         * rejection: an `android.security` `KeyStoreException` that either NAMES
         * the lock-screen requirement (message references a lock screen) or sits
         * in the cause chain OF a key-generation `ProviderException` (message
         * "Keystore key generation failed") AND carries the observed KeyMint
         * rejection's numeric code (KeyMint 10309, observed on-device after the
         * lock screen was removed — the generic internal-error code 4 is NOT a
         * lock-screen signal; see [LOCK_SCREEN_KEYGEN_REJECTION_CODES]).
         *
         * The classification is ONLY these two authoritative signals — the
         * lock-screen numeric code, or explicit lock-screen text. A bare
         * `generate_key` mention is deliberately NOT a signal
         * (dashpay/platform#4060 blocker 2): `generate_key` appears in the
         * message of every KeyMint generation failure, including transient ones
         * on a device that DOES have a lock screen. Matching it would silently
         * and permanently downgrade an AUTH_GATED key to DEVICE_BOUND on a
         * transient failure instead of retrying — so only the lock-screen code
         * or text is trusted.
         *
         * Deliberately narrow: a bare nested `KeyStoreException` with an
         * unrelated message (e.g. a signature failure, or a transient
         * generate_key failure, that happens to be wrapped by a key-gen
         * ProviderException) does NOT classify — the consideration window opens
         * only at the matched ProviderException and still requires a
         * lock-screen message or the rejection numeric code, so unrelated
         * Keystore failures never trigger the degraded retry. Used only as the
         * retry/redirect decision for [generateWithLockScreenDegradation] and
         * [resolveIdentityKeysWriteAlias]. Pure and JVM-testable — matches by
         * exception type name, message, and (reflectively read)
         * `getNumericErrorCode()`, so it needs no Android classes
         * (dashpay/platform#4060).
         */
        internal fun isNoSecureLockScreenKeyGenFailure(t: Throwable): Boolean {
            var cur: Throwable? = t
            while (cur != null) {
                val name = cur::class.java.name
                val msg = cur.message.orEmpty()
                if (name.endsWith("KeyStoreException") && keyStoreMessageNamesLockScreen(msg)) {
                    return true
                }
                if (name.endsWith("ProviderException") &&
                    msg.contains("key generation failed", ignoreCase = true)
                ) {
                    // Inspect ONLY this ProviderException's cause chain: a
                    // KeyStoreException here is a generation-time Keystore
                    // error, but still must carry the lock-screen signature
                    // (message or numeric code) to classify.
                    var nested: Throwable? = cur.cause
                    while (nested != null) {
                        if (nested::class.java.name.endsWith("KeyStoreException")) {
                            val nestedMsg = nested.message.orEmpty()
                            if (keyStoreMessageNamesLockScreen(nestedMsg) ||
                                keyStoreNumericCodeIsLockScreenRejection(nested)
                            ) {
                                return true
                            }
                        }
                        nested = nested.cause
                    }
                    return false
                }
                cur = cur.cause
            }
            return false
        }

        /**
         * Whether [t]'s cause chain is a Keystore "device is locked" denial
         * of an operation on a lock-bound key (`setUnlockedDeviceRequired`).
         * Two authoritative signals, mirroring the deliberately-narrow
         * [isNoSecureLockScreenKeyGenFailure] style:
         *
         *  - any `UserNotAuthenticatedException` in the chain. Correct ONLY
         *    for keys with no `setUserAuthenticationRequired` gate — the
         *    [MASTER_ALIAS] AES key and the [KEYS_ALIAS_DEVICE_BOUND] RSA
         *    keypair: with no auth gate to be "not authenticated" against,
         *    Keystore throws it solely for the unlocked-device requirement.
         *    [rethrowClassifyingDeviceLockedDenial] guarantees this — it
         *    classifies only [UNAMBIGUOUS_LOCK_BOUND_ALIASES], never an
         *    arbitrary caller alias (which may carry an auth gate) and never
         *    [KEYS_ALIAS_AUTH_GATED], where the same exception may mean
         *    "auth window closed".
         *  - a `KeyStoreException` / `InvalidKeyException` in the chain
         *    whose message explicitly names the locked device ("device
         *    locked" / "device is locked" / "unlocked device") — the
         *    Keystore2 wording of the same denial on API levels that wrap
         *    it differently.
         *
         * Anything else (BadPadding, transient internal errors, …) does NOT
         * classify and must surface unchanged. Pure and JVM-testable —
         * matches by type name and message, no Android classes
         * (the [isNoSecureLockScreenKeyGenFailure] discipline).
         */
        internal fun isDeviceLockedKeystoreDenial(t: Throwable): Boolean {
            var cur: Throwable? = t
            while (cur != null) {
                val name = cur::class.java.name
                if (name.endsWith("UserNotAuthenticatedException")) return true
                if ((name.endsWith("KeyStoreException") || name.endsWith("InvalidKeyException")) &&
                    keyStoreMessageNamesLockedDevice(cur.message.orEmpty())
                ) {
                    return true
                }
                cur = cur.cause
            }
            return false
        }

        private fun keyStoreMessageNamesLockedDevice(msg: String): Boolean =
            msg.contains("device locked", ignoreCase = true) ||
                msg.contains("device is locked", ignoreCase = true) ||
                msg.contains("unlocked device", ignoreCase = true)

        private fun keyStoreMessageNamesLockScreen(msg: String): Boolean =
            // Only the explicit lock-screen requirement is authoritative. A
            // bare "generate_key" is NOT matched (dashpay/platform#4060 blocker
            // 2) — it names the failing operation, not its cause, and a
            // transient generation failure on a locked device carries it too.
            // "lock screen" also covers "secure lock screen".
            msg.contains("lock screen", ignoreCase = true) ||
                msg.contains("lockscreen", ignoreCase = true)

        /**
         * Reflectively read `getNumericErrorCode()` (API 33+ on the real
         * `android.security.KeyStoreException`; any test double may declare
         * the same method) and compare against the observed KeyMint
         * no-secure-lock-screen rejection codes. Reflection keeps the helper
         * pure-JVM; absence of the method simply means "no numeric evidence".
         */
        private fun keyStoreNumericCodeIsLockScreenRejection(t: Throwable): Boolean = try {
            val code = t.javaClass.getMethod("getNumericErrorCode").invoke(t) as? Int
            code != null && code in LOCK_SCREEN_KEYGEN_REJECTION_CODES
        } catch (_: Exception) {
            false
        }

        /**
         * Numeric codes that authoritatively mean "generate_key was rejected
         * for want of a secure lock screen" — only the KeyMint-specific 10309
         * (observed on-device, dashpay/platform#4060).
         *
         * `android.security.KeyStoreException` code **4** is deliberately NOT
         * here (dashpay/platform#4183 review): 4 is `ERROR_INTERNAL_SYSTEM_ERROR`,
         * a GENERIC/transient Keystore fault, not the no-lock-screen signal
         * (which is code 3). Treating a transient internal error as
         * "no lock screen" silently and permanently downgraded an AUTH_GATED
         * identity key to the weaker DEVICE_BOUND alias. A genuine transient
         * internal error must instead surface as a write failure (rethrown by
         * [resolveIdentityKeysWriteAlias]) so it can be retried — never a
         * security downgrade. The explicit lock-screen *message* path
         * ([keyStoreMessageNamesLockScreen]) still classifies real no-LSKF
         * rejections regardless of numeric code.
         */
        private val LOCK_SCREEN_KEYGEN_REJECTION_CODES = setOf(10309)

        /**
         * Generate [alias]'s key in StrongBox, or without it when StrongBox
         * fails. [generate] must build the same spec for both values except
         * for `setIsStrongBoxBacked`: losing StrongBox never weakens the lock
         * binding or the authentication gate.
         *
         * StrongBox support is no promise that StrongBox can generate THIS
         * key. [StrongBoxUnavailableException] is only the documented way to
         * say no; codename `rothko` on Android 16 throws a plain
         * [ProviderException] caused by KeyMint `UNIMPLEMENTED` (-100). So
         * every [ProviderException] falls back: `generateKey` and
         * `generateKeyPair` report Keystore failures as that type, and it is
         * the parent of [StrongBoxUnavailableException]. Anything else is not
         * a Keystore verdict and propagates: cancellation, unrelated runtime
         * errors, and `InvalidAlgorithmParameterException`, which rejects the
         * spec before the Keystore is asked. The failure may have been a
         * passing one, but the key stays where it was generated: existing keys
         * are never regenerated.
         *
         * A no-secure-lock-screen rejection also propagates, without a second
         * attempt: it is about the lock-bound parameters, not StrongBox, and
         * the callers' own degradation handles it.
         *
         * When the second attempt fails too, its error is the one thrown, with
         * the StrongBox failure suppressed. Callers classify it by its cause
         * chain, which a suppressed error does not touch.
         */
        private fun <T> generatePreferringStrongBox(
            alias: String,
            generate: (strongBox: Boolean) -> T,
        ): T {
            val strongBoxFailure = try {
                return generate(true)
            } catch (e: ProviderException) {
                if (e !is StrongBoxUnavailableException && isNoSecureLockScreenKeyGenFailure(e)) {
                    throw e
                }
                e
            }
            Log.w(
                TAG,
                "StrongBox could not generate '$alias'; generating it without StrongBox, " +
                    "all other key parameters unchanged",
                strongBoxFailure,
            )
            return try {
                generate(false)
            } catch (e: Exception) {
                // A Throwable cannot suppress itself.
                if (e !== strongBoxFailure) e.addSuppressed(strongBoxFailure)
                throw e
            }
        }

        private const val TAG = "KeystoreManager"

        // Guards first-use creation/migration of the process-global
        // identity-keys entries across concurrent callers (and across the
        // per-WalletStorage KeystoreManager instances).
        private val KEYS_ALIAS_LOCK = Any()

        // Guards first-use creation of the process-global AES aliases
        // ([MASTER_ALIAS] / [MASTER_ALIAS_UNBOUND]) the same way; see
        // [secretKey]. Separate from [KEYS_ALIAS_LOCK] so a slow RSA-2048
        // generation never stalls an unrelated mnemonic read.
        private val MASTER_ALIAS_LOCK = Any()

        /**
         * First-use provisioning of a process-global Keystore alias:
         * [lookup] outside [lock] for the hot path, then — only when the
         * alias is absent — re-[lookup] under [lock] and [generate] solely
         * if it is STILL absent. Concurrent first-use callers therefore
         * produce exactly one key and all observe that same key; a caller
         * that lost the race reuses the winner's key instead of replacing
         * it. Factored out of [secretKey] so the boundary is unit-testable
         * without an AndroidKeyStore runtime (which has no JVM/Robolectric
         * provider): see `KeystoreAliasProvisioningTest`.
         */
        internal fun <K : Any> provisionAliasOnce(
            lock: Any,
            lookup: () -> K?,
            generate: () -> K,
        ): K {
            lookup()?.let { return it }
            return synchronized(lock) {
                lookup() ?: generate()
            }
        }

        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val AES_TRANSFORMATION = "AES/GCM/NoPadding"
        private const val RSA_TRANSFORMATION = "RSA/ECB/OAEPWithSHA-256AndMGF1Padding"
        private const val RSA_KEY_SIZE = 2048
        private const val GCM_TAG_BITS = 128
    }
}
