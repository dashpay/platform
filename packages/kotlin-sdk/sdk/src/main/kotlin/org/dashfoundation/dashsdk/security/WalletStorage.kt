package org.dashfoundation.dashsdk.security

import android.app.KeyguardManager
import android.content.Context
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import android.util.Log
import androidx.annotation.VisibleForTesting
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.MutablePreferences
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.stringSetPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch
import java.security.GeneralSecurityException
import java.util.Base64
import javax.crypto.AEADBadTagException
import kotlin.coroutines.cancellation.CancellationException

private val Context.secretsStore: DataStore<Preferences> by preferencesDataStore(
    name = "org.dashfoundation.wallet.secrets",
)

/**
 * Encrypted-at-rest secret storage — the Android counterpart of
 * `WalletStorage.swift` (iOS Keychain items under service
 * `org.dashfoundation.wallet`).
 *
 * Values are ciphertext under [KeystoreManager]'s non-exportable Keystore
 * keys, stored base64 in a dedicated Preferences DataStore.
 * Key layout mirrors the iOS account naming:
 * - `mnemonic.<walletIdHex>` — wallet mnemonics, unless the host holds the
 *   wallet's mnemonic itself (see [holdsMnemonic]: then nothing is stored
 *   and the phrase lives in this object's memory) (master alias, AES-GCM;
 *   the producing alias is recorded per blob in
 *   `mnemonicalias.<walletIdHex>` once the false-locked degradation has
 *   moved writes to [KeystoreManager.MASTER_ALIAS_UNBOUND] — see
 *   [storeMnemonic])
 * - `metadata.<walletIdHex>` — the wallet's [WalletMetadata] (name,
 *   description, networks, birth height) as JSON, not encrypted ([setMetadata])
 * - `privkey.<pubkeyHex>` — identity private keys (the [keystore]'s
 *   [KeystoreManager.keysAlias]: RSA public-key encrypt / private-key
 *   decrypt that is auth-gated or not per the keystore's
 *   [KeySecurityPolicy])
 * - `privkeyrejectedtypes.<pubkeyHex>`: the key types (a set of key type
 *   numbers) for which Rust refused to sign with the stored private key as
 *   the key's of that type and data ([recordSignTimeRefusal]); the
 *   ciphertext is kept, but no usability probe asking for one of those types
 *   reports it usable. Written only after the refusal records of the
 *   identity keys of that type and data are, so it never stands alone. Keys of different
 *   types can hold the same data (an EdDSA and an `ECDSA_HASH160` key with
 *   the same 20 bytes) and so share the entry; a verdict for one type says
 *   nothing about another.
 *
 * Everything recorded here is a fact about a stored copy, keyed by public-key
 * hex (and key type for a verdict), and a write of a new entry for the copy
 * (for whichever key holds that data) clears the rejected marker. Whether an
 * identity key asks for a repair is not: that is the identity key's own
 * repair record, kept by `PlatformWalletPersistenceHandler` on the key's row,
 * which records the outcome [checkStoredPrivateKey] returns, and the
 * refusals [recordSignTimeRefusal] keeps, on that row and never looks at
 * another. The restart reconstruction reads that record and asks this
 * storage only whether the copy is there and readable
 * ([isStoredCopyDecryptable]), never the marker.
 *
 * Consuming apps should exclude this DataStore from Android's default app-data
 * backup — Keystore keys are device-bound and never restored, so a backed-up
 * blob can never be decrypted on the new device. See
 * `res/xml/dash_sdk_backup_rules.xml` and `res/xml/dash_sdk_data_extraction_rules.xml`
 * for ready-made exclusion rules and the manifest snippet to reference them.
 *
 * The identity-key security policy is fixed by the [keystore] this storage
 * wraps; use the policy-taking constructor to opt into
 * [KeySecurityPolicy.DEVICE_BOUND] (see [KeySecurityPolicy] for the
 * semantics and the stability requirement). The default is the historical
 * [KeySecurityPolicy.AUTH_GATED] behavior, unchanged.
 */
class WalletStorage(
    context: Context,
    private val keystore: KeystoreManager =
        KeystoreManager(
            deviceSecureProbe = deviceSecureProbe(context),
            deviceLockStateProbe = deviceLockStateProbe(context),
        ),
) {
    /**
     * Construct with an explicit identity-key [keySecurityPolicy] —
     * convenience for host apps that don't otherwise need to touch
     * [KeystoreManager]. `WalletStorage(context)` keeps the
     * [KeySecurityPolicy.AUTH_GATED] default.
     */
    constructor(context: Context, keySecurityPolicy: KeySecurityPolicy) :
        this(
            context,
            KeystoreManager(
                keySecurityPolicy,
                deviceSecureProbe(context),
                deviceLockStateProbe = deviceLockStateProbe(context),
            ),
        )

    private val store = context.secretsStore

    /** The identity-key security policy this storage was constructed with. */
    val keySecurityPolicy: KeySecurityPolicy get() = keystore.keySecurityPolicy

    /**
     * The [KeySecurityPolicy] identity keys are EFFECTIVELY protected with
     * right now — [KeySecurityPolicy.DEVICE_BOUND] while a requested
     * [KeySecurityPolicy.AUTH_GATED] key cannot be (or was not) provisioned
     * with its authentication gate, i.e. on a device with no secure lock
     * screen. See [KeystoreManager.effectiveKeySecurityPolicy]
     * (dashpay/platform#4060).
     *
     * Does NOT reflect the MO-972 lock-gate degradation: on a device with
     * the false-locked defect on record, DEVICE_BOUND identity keys are
     * written without `setUnlockedDeviceRequired` and this still returns
     * [KeySecurityPolicy.DEVICE_BOUND]. Pair it with
     * [isMasterKeyLockBindingDefectObserved] when logging or auditing the
     * protection level (see [KeySecurityPolicy], "Lock-gate degradation").
     */
    fun effectiveKeySecurityPolicy(): KeySecurityPolicy =
        keystore.effectiveKeySecurityPolicy()

    /**
     * Serializes every `privkey.*` alias mutation. A single DataStore
     * `edit` is already atomic, but compound sequences (wallet deletion's
     * enumerate → refcount → batch-delete) must not interleave with a
     * concurrent [storePrivateKey] — an alias written after the snapshot
     * would survive deletion and lose its discoverable Room row to the
     * cascade. Writers take this internally; compound readers-then-writers
     * use [withPrivateKeyExclusion]. The mutex is NOT reentrant: code
     * running inside [withPrivateKeyExclusion] must use the scope's own
     * operations, never the public locking entry points.
     */
    private val privateKeyMutex = Mutex()

    /**
     * Deleted-wallet ids rejected by [storePrivateKey] / [storeVerifiedPrivateKey]
     * until [clearTombstone] un-marks them — guarded by [privateKeyMutex]
     * like every other mutation here. Process-lifetime only: NOT persisted
     * across process restart, and deliberately cleared on (re-)creation
     * rather than kept forever, because wallet ids are deterministic
     * functions of seed+network — deleting a wallet and re-importing the
     * same recovery phrase later in the same process reuses the same id,
     * and that is a real, supported recovery flow, not a resurrection bug.
     */
    private val tombstonedWalletIds = mutableSetOf<String>()

    /** Operations available while the private-key exclusion is held. */
    interface PrivateKeyExclusion {
        /** [WalletStorage.deletePrivateKeys], lock already held. */
        suspend fun deletePrivateKeys(pubkeyHexes: Collection<String>)

        /**
         * Drop a wallet's owner-index entry after its aliases were swept.
         * Aliases retained by the sweep (shared with another wallet) stay
         * discoverable through the OTHER wallet's index / Room rows.
         */
        suspend fun deleteOwnerIndex(walletId: ByteArray)

        /**
         * True if any wallet OTHER than [excludingWalletId] still claims
         * [pubkeyHex] in its durable owner index — i.e. a sibling wallet
         * pre-stored this alias but hasn't (yet) committed a `public_keys`
         * row for it, so a committed-row-only reference check would miss
         * it and delete a sibling's key out from under it.
         */
        suspend fun isOwnedByAnotherWallet(pubkeyHex: String, excludingWalletId: ByteArray): Boolean

        /**
         * Mark [walletId] as deleted. Subsequent [storePrivateKey] /
         * [storeVerifiedPrivateKey] / [checkStoredPrivateKey] calls for it
         * are rejected (thrown as
         * [WalletTombstonedException]) until [clearTombstone] un-marks it —
         * closes the window where an app-level coroutine that started
         * before deletion (e.g. an in-flight identity-key preview/derive)
         * completes its store AFTER deletion finished, resurrecting the
         * wallet's owner-index entry with fresh ciphertext.
         */
        suspend fun tombstoneWallet(walletId: ByteArray)

        /**
         * The identity-key deletes recorded and not settled yet (see
         * [recordPendingIdentityKeyDeletes]).
         */
        suspend fun pendingIdentityKeyDeletes(): List<PendingIdentityKeyDelete>

        /**
         * Durably record [deletes]: identity-key aliases whose identity rows
         * are being removed, each with the wallet that owned the identity.
         * Written BEFORE the rows go (an identity removal, a persisted
         * identity removal, a repair that outlived its identity), so a
         * cleanup interrupted after them can be finished by the next one.
         */
        suspend fun recordPendingIdentityKeyDeletes(deletes: Collection<PendingIdentityKeyDelete>)

        /**
         * In ONE atomic commit: delete the aliases [delete] as
         * [deletePrivateKeys] does (owner indexes included) and drop the
         * entries [settled] from the pending identity-key deletes.
         */
        suspend fun settlePendingIdentityKeyDeletes(
            delete: Collection<String>,
            settled: Collection<PendingIdentityKeyDelete>,
        )

        /**
         * Drop [walletId]'s owner-index claim on [pubkeyHexes] without
         * deleting their ciphertext: the identity that needed them under that
         * wallet is gone, while another wallet's identity still uses them.
         */
        suspend fun releaseOwnerClaims(walletId: ByteArray, pubkeyHexes: Collection<String>)

        /**
         * The aliases stored for an identity ([storePrivateKey] with
         * `forIdentityId`), each with its owning wallet, by the lowercase hex
         * of the identity id. An entry stays until its key is deleted, so an
         * identity named here may no longer be on this device.
         */
        suspend fun keysStoredForIdentities(): Map<String, Set<PendingIdentityKeyDelete>>
    }

    private val privateKeyExclusionScope = object : PrivateKeyExclusion {
        override suspend fun deletePrivateKeys(pubkeyHexes: Collection<String>) =
            deletePrivateKeysLocked(pubkeyHexes)

        override suspend fun deleteOwnerIndex(walletId: ByteArray) {
            store.edit { it.remove(ownerIndexKey(walletId.toHex())) }
        }

        override suspend fun isOwnedByAnotherWallet(
            pubkeyHex: String,
            excludingWalletId: ByteArray,
        ): Boolean {
            val excludingHex = excludingWalletId.toHex()
            val normalized = pubkeyHex.lowercase()
            return store.data.first().asMap().any { (key, value) ->
                key.name.startsWith(PRIVKEY_OWNERS_PREFIX) &&
                    key.name.removePrefix(PRIVKEY_OWNERS_PREFIX) != excludingHex &&
                    (value as? Set<*>)?.contains(normalized) == true
            }
        }

        override suspend fun tombstoneWallet(walletId: ByteArray) {
            tombstonedWalletIds += walletId.toHex()
        }

        override suspend fun pendingIdentityKeyDeletes(): List<PendingIdentityKeyDelete> =
            (store.data.first()[PENDING_IDENTITY_KEY_DELETES] ?: emptySet())
                .map(PendingIdentityKeyDelete::decode)

        override suspend fun recordPendingIdentityKeyDeletes(
            deletes: Collection<PendingIdentityKeyDelete>,
        ) {
            if (deletes.isEmpty()) return
            store.edit { prefs ->
                prefs[PENDING_IDENTITY_KEY_DELETES] =
                    (prefs[PENDING_IDENTITY_KEY_DELETES] ?: emptySet()) + deletes.map { it.encode() }
            }
        }

        override suspend fun settlePendingIdentityKeyDeletes(
            delete: Collection<String>,
            settled: Collection<PendingIdentityKeyDelete>,
        ) {
            val settledEntries = settled.map { it.encode() }.toSet()
            deletePrivateKeysLocked(delete) { prefs ->
                val current = prefs[PENDING_IDENTITY_KEY_DELETES] ?: return@deletePrivateKeysLocked
                val next = current - settledEntries
                if (next.isEmpty()) prefs.remove(PENDING_IDENTITY_KEY_DELETES)
                else prefs[PENDING_IDENTITY_KEY_DELETES] = next
            }
        }

        override suspend fun releaseOwnerClaims(walletId: ByteArray, pubkeyHexes: Collection<String>) =
            removeFromOwnerIndexLocked(walletId, pubkeyHexes)

        override suspend fun keysStoredForIdentities(): Map<String, Set<PendingIdentityKeyDelete>> =
            store.data.first().asMap()
                .filterKeys { it.name.startsWith(PRIVKEY_STORED_FOR_PREFIX) }
                .map { (key, value) ->
                    key.name.removePrefix(PRIVKEY_STORED_FOR_PREFIX) to
                        (value as Set<*>).map { PendingIdentityKeyDelete.decode(it as String) }.toSet()
                }
                .toMap()
    }

    /**
     * Run [block] with the private-key mutation lock held, so no
     * [storePrivateKey] / [deletePrivateKey] can interleave with a
     * compound snapshot-then-delete sequence. The block must not call
     * the public locking entry points (non-reentrant); it must also never
     * call into native code (a persistence callback parked on this lock
     * inside [storePrivateKey] can be holding native locks).
     */
    suspend fun <T> withPrivateKeyExclusion(
        block: suspend PrivateKeyExclusion.() -> T,
    ): T = privateKeyMutex.withLock { privateKeyExclusionScope.block() }

    /**
     * Clear a deletion tombstone for [walletId] — called when a wallet with
     * that (deterministic, seed-derived) id is (re-)created, so a prior
     * delete-then-reimport doesn't permanently reject its stores. A no-op
     * if [walletId] was never tombstoned.
     */
    suspend fun clearTombstone(walletId: ByteArray) {
        privateKeyMutex.withLock { tombstonedWalletIds -= walletId.toHex() }
    }

    private fun rejectIfTombstonedLocked(ownerWalletId: ByteArray) {
        if (ownerWalletId.toHex() in tombstonedWalletIds) {
            throw WalletTombstonedException(ownerWalletId)
        }
    }

    // ── Device lock state ─────────────────────────────────────────────

    /**
     * Fail fast with [KeystoreDeviceLockedException] if the CURRENT device
     * lock state would deny [MASTER_ALIAS][KeystoreManager.MASTER_ALIAS]
     * Keystore operations. Callers about to do irreversible orchestration
     * around such an operation — `PlatformWalletManager.createWallet`, whose
     * native create precedes [storeMnemonic] — call this FIRST and fail with
     * nothing created and nothing to roll back.
     *
     * `KeyguardManager.isDeviceLocked` alone cannot decide this: an
     * existing master key is not necessarily lock-bound.
     * [KeystoreManager]'s `generateWithLockScreenDegradation` deliberately
     * generates it WITHOUT `setUnlockedDeviceRequired` when no secure lock
     * screen exists, and existing keys are never regenerated — so a user
     * who enrolls a PIN later keeps the unbound key, and master-alias
     * crypto keeps succeeding on the locked device. When the sampled state
     * says locked, the verdict is therefore delegated to the Keystore
     * itself: ONE preflight master-alias encrypt of a non-secret probe byte
     * (the same operation [storeMnemonic] performs; the ciphertext is
     * discarded, nothing is persisted). A denial classified as
     * device-locked (see `KeystoreManager.rethrowClassifyingDeviceLockedDenial`)
     * proves the key IS lock-bound and rethrows as the typed exception,
     * re-labeled with the caller's [operation]; a successful probe proves
     * the key is unbound and the caller proceeds. Any OTHER probe failure
     * neither proves nor disproves the binding — this pre-check is
     * best-effort, so it logs and proceeds, leaving the verdict to the real
     * operation (which fails with the pre-existing rollback path).
     *
     * Never prompts (the master alias carries no
     * `setUserAuthenticationRequired` gate) and never rotates, re-keys, or
     * re-parameterizes anything — on a fresh install the probe provisions
     * the master key exactly as the first [storeMnemonic] would have. A
     * no-op — no Keystore access at all — when the device is unlocked
     * (including keyguard-showing-but-not-secured states), and likewise
     * once the false-locked defect is on record for this device
     * ([isMasterKeyLockBindingDefectObserved]): from then on
     * [storeMnemonic] writes under the never-lock-bound
     * [MASTER_ALIAS_UNBOUND][KeystoreManager.MASTER_ALIAS_UNBOUND], which
     * no lock state can deny, so there is nothing to preflight.
     */
    internal suspend fun ensureMasterKeyNotLockBlocked(operation: String) {
        val state = keystore.sampleDeviceLockState()
        if (!state.isDeviceLocked) return
        if (isMasterKeyLockBindingDefectObserved()) {
            Log.i(
                TAG,
                "$operation: device is locked but this device's false-locked defect is on " +
                    "record — mnemonic writes target the never-lock-bound master alias, " +
                    "which no lock state can deny; proceeding",
            )
            return
        }
        try {
            keystore.encrypt(ByteArray(1))
            Log.i(
                TAG,
                "$operation: device is locked but the master key is not lock-bound " +
                    "(generated without setUnlockedDeviceRequired on a then-lockless " +
                    "device) — proceeding",
            )
        } catch (e: KeystoreDeviceLockedException) {
            throw KeystoreDeviceLockedException(
                alias = e.alias,
                operation = operation,
                lockState = e.lockState,
                cause = e,
            )
        } catch (e: Exception) {
            Log.w(
                TAG,
                "$operation: master-key lock-binding preflight failed unclassified — " +
                    "proceeding and leaving the verdict to the real operation",
                e,
            )
        }
    }

    // ── Mnemonics ─────────────────────────────────────────────────────

    /**
     * Encrypt and persist the mnemonic under the
     * [MASTER_ALIAS][KeystoreManager.MASTER_ALIAS] AES key — or under the
     * never-lock-bound
     * [MASTER_ALIAS_UNBOUND][KeystoreManager.MASTER_ALIAS_UNBOUND] once
     * this device has demonstrated the PERSISTENT false-locked Keystore
     * defect (see below); the producing alias is recorded per blob
     * (`mnemonicalias.<walletIdHex>`, same atomic edit) so reads decrypt
     * under whichever alias actually wrote it.
     *
     * Device-locked denial handling, in escalation order:
     *  - A GENUINELY locked device ([KeystoreDeviceLockedException] with
     *    `deviceReportsLocked == true`) fails fast with no retry — waiting
     *    2s cannot unlock a phone; the caller retries after unlock.
     *  - A FALSE-LOCKED denial (Keystore denies as device-locked while the
     *    sampled `KeyguardManager` state says unlocked) is retried up to 3
     *    times over ~2s ([DEVICE_FALSE_LOCKED_RETRY_DELAYS_MS]) — enough
     *    for the transient Keystore2 misreporting first seen on two QA
     *    devices.
     *  - When the schedule exhausts still false-locked, the defect is
     *    persistent, not transient — an OEM unlock class that never
     *    satisfies `UNLOCKED_DEVICE_REQUIRED`, so no in-session retry can
     *    ever succeed (observed on HONOR/MagicOS Android 16; same
     *    mechanism as Google Issue Tracker 506989112). The store then
     *    DEGRADES instead of failing: the blob is encrypted under
     *    [MASTER_ALIAS_UNBOUND][KeystoreManager.MASTER_ALIAS_UNBOUND] and
     *    the defect durably recorded ([MASTER_LOCK_DEFECT_KEY], in the
     *    same atomic edit), after which every mnemonic write on this
     *    device goes straight to the unbound alias and
     *    [ensureMasterKeyNotLockBlocked] stops preflighting. This is the
     *    dashpay/platform#4060 no-lock-screen downgrade — hardware-backed
     *    AES, no lock binding — triggered by operational evidence instead
     *    of a missing lock screen, and only ever on the defective device.
     *    Nothing is deleted or re-keyed: existing [MASTER_ALIAS] blobs
     *    stay decryptable under their recorded alias and are re-wrapped
     *    opportunistically on their next successful read (see
     *    [retrieveMnemonicUtf8]). If the unbound encrypt itself fails, the
     *    original typed denial propagates with the heal failure attached
     *    as suppressed, and nothing is recorded.
     *
     * [passphrase] is the wallet's BIP-39 passphrase (the "25th word"), for a
     * wallet created with one: the wallet id `Mnemonic.walletId` gives for
     * the phrase and the passphrase. It is stored as typed (BIP-39's
     * normalization is applied in Rust while deriving), encrypted under the
     * same alias as the phrase, and written in the same DataStore edit, so the
     * two are always a pair: no stop between two writes can leave a phrase
     * beside another wallet's passphrase. `null` or empty is no passphrase,
     * and a passphrase stored earlier under [walletId] is removed in that
     * edit. Which passphrases a wallet may have is Rust's rule, applied where
     * the wallet is created; nothing is judged here. Text that is not
     * well-formed UTF-16 (an unpaired surrogate) is refused with
     * [IllegalArgumentException] before anything is written, as the JNI read
     * of the same text refuses it. Port of Swift
     * `WalletStorage.storeMnemonic(_:passphrase:for:)`.
     */
    suspend fun storeMnemonic(walletId: ByteArray, mnemonic: String, passphrase: String? = null) {
        // The plaintext copies live across the whole backoff schedule, so
        // scrub them on EVERY exit — success, the final denial propagating,
        // and cancellation during a backoff delay — matching this class's
        // handling of its other raw secret arrays.
        val (plaintext, passphraseUtf8) = strictSeedSecretsUtf8(mnemonic, passphrase)
        try {
            if (isMasterKeyLockBindingDefectObserved()) {
                storeMnemonicUnbound(walletId, plaintext, passphraseUtf8)
                return
            }
            retryingFalseLockedDenial(
                operation = "storeMnemonic",
                denied = "encrypt",
                attempt = {
                    val blob = keystore.encrypt(plaintext)
                    val passphraseBlob = passphraseUtf8?.let { keystore.encrypt(it) }
                    store.edit {
                        // A MASTER_ALIAS blob is the untagged default.
                        it.putSeedSecrets(walletId, blob, passphraseBlob, alias = null)
                    }
                },
                onExhausted = { denial ->
                    healFalseLockedMnemonicStore(walletId, plaintext, passphraseUtf8, denial)
                },
            )
        } finally {
            plaintext.fill(0)
            passphraseUtf8?.fill(0)
        }
    }

    /**
     * Write a wallet's seed secrets in one edit: the mnemonic blob and, when
     * there is one, the passphrase blob, both tagged with [alias] (`null`, the
     * untagged default, for [KeystoreManager.MASTER_ALIAS]). Without a
     * passphrase blob the passphrase entries are removed, so a passphrase
     * stored earlier under [walletId] is never paired with this mnemonic.
     */
    private fun MutablePreferences.putSeedSecrets(
        walletId: ByteArray,
        mnemonicBlob: KeystoreManager.EncryptedBlob,
        passphraseBlob: KeystoreManager.EncryptedBlob?,
        alias: String?,
    ) {
        this[mnemonicKey(walletId)] = encode(mnemonicBlob)
        if (alias == null) remove(mnemonicAliasKey(walletId)) else this[mnemonicAliasKey(walletId)] = alias
        if (passphraseBlob == null) {
            remove(passphraseKey(walletId))
            remove(passphraseAliasKey(walletId))
        } else {
            this[passphraseKey(walletId)] = encode(passphraseBlob)
            if (alias == null) {
                remove(passphraseAliasKey(walletId))
            } else {
                this[passphraseAliasKey(walletId)] = alias
            }
        }
    }

    /**
     * Whether THIS device has demonstrated the persistent false-locked
     * Keystore defect — a lock-bound master-alias operation denied as
     * device-locked past the full bounded retry
     * ([retryingFalseLockedDenial]) while `KeyguardManager` reported the
     * device unlocked.
     *
     * Recorded durably from EITHER side of the alias, since either can be
     * the first to meet the defect:
     *  - a denied WRITE, atomically with the first unbound-alias blob
     *    ([healFalseLockedMnemonicStore]);
     *  - a denied READ, which cannot heal itself but must still register
     *    the device ([recordLockBindingDefectFromDeniedRead]) — the only
     *    route on a wallet whose blob predates the degradation.
     *
     * Two-part evidence, and BOTH halves are required. The durable flag says
     * the defect was seen; [KeystoreManager.hasUnboundMasterKey] says it was
     * seen *on this device*. The flag is an ordinary DataStore boolean, so a
     * host app that permits Android backup or device-to-device transfer could
     * carry it to a different handset — where, trusted alone, it would
     * authorize the lock-gate downgrade on a healthy phone that never
     * demonstrated anything. Keystore keys are non-exportable and never
     * restored, so requiring the unbound alias to exist locally pins the
     * decision to the device that earned it. A flag arriving without its key
     * is simply not believed; it is deliberately NOT cleared here, because
     * this is a read and writing from a read path is what the re-wrap races
     * taught us to avoid — an inert flag costs nothing.
     *
     * Never cleared by any targeted mutator — the defect is a property of
     * the device's OS build, not of any wallet, and a healed device
     * staying healed costs nothing on a healthy one, which never sets it.
     * A full [deleteAll] IS a reset, though: it drops the record with
     * everything else, and the next mnemonic write simply re-derives it
     * through the ladder. Host-legible so apps can surface the degraded
     * protection level in telemetry/support flows, the
     * [KeystoreManager.effectiveKeySecurityPolicy] discipline.
     */
    suspend fun isMasterKeyLockBindingDefectObserved(): Boolean =
        store.data.first()[MASTER_LOCK_DEFECT_KEY] == true &&
            keystore.hasUnboundMasterKey()

    /**
     * Write [plaintext]'s blob under the never-lock-bound
     * [MASTER_ALIAS_UNBOUND][KeystoreManager.MASTER_ALIAS_UNBOUND], tagging
     * the blob with its producing alias in the same atomic edit. The write
     * path once the defect is on record. Does not scrub [plaintext] or
     * [passphraseUtf8] — the caller owns the buffers.
     */
    private suspend fun storeMnemonicUnbound(
        walletId: ByteArray,
        plaintext: ByteArray,
        passphraseUtf8: ByteArray?,
    ) {
        val blob = keystore.encrypt(plaintext, KeystoreManager.MASTER_ALIAS_UNBOUND)
        val passphraseBlob =
            passphraseUtf8?.let { keystore.encrypt(it, KeystoreManager.MASTER_ALIAS_UNBOUND) }
        store.edit {
            it.putSeedSecrets(walletId, blob, passphraseBlob, KeystoreManager.MASTER_ALIAS_UNBOUND)
        }
    }

    /**
     * [storeMnemonic]'s last rung: the false-locked retry schedule
     * exhausted, so the device's `UNLOCKED_DEVICE_REQUIRED` implementation
     * is treated as defective — store under the never-lock-bound alias and
     * record the defect ([MASTER_LOCK_DEFECT_KEY]) atomically with the
     * blob, so a crash between them cannot record a defect with no healed
     * blob or vice versa. A failure of the unbound encrypt itself rethrows
     * the original typed [denial] (still the truthful signal — retryable
     * after a credential unlock) with the heal failure suppressed, and
     * records nothing.
     */
    private suspend fun healFalseLockedMnemonicStore(
        walletId: ByteArray,
        plaintext: ByteArray,
        passphraseUtf8: ByteArray?,
        denial: KeystoreDeviceLockedException,
    ) {
        Log.w(
            TAG,
            "storeMnemonic: Keystore still denied the lock-bound master-alias encrypt as " +
                "device-locked after the full false-locked retry schedule, with " +
                "KeyguardManager reporting UNLOCKED (${denial.lockState}) — treating this " +
                "device's UNLOCKED_DEVICE_REQUIRED implementation as defective and " +
                "degrading mnemonic storage to the never-lock-bound " +
                "'${KeystoreManager.MASTER_ALIAS_UNBOUND}' (the dashpay/platform#4060 " +
                "downgrade, driven by operational evidence; cf. Google Issue Tracker " +
                "506989112)",
            denial,
        )
        val (blob, passphraseBlob) = try {
            keystore.encrypt(plaintext, KeystoreManager.MASTER_ALIAS_UNBOUND) to
                passphraseUtf8?.let { keystore.encrypt(it, KeystoreManager.MASTER_ALIAS_UNBOUND) }
        } catch (healError: Exception) {
            denial.addSuppressed(healError)
            throw denial
        }
        store.edit {
            it.putSeedSecrets(walletId, blob, passphraseBlob, KeystoreManager.MASTER_ALIAS_UNBOUND)
            it[MASTER_LOCK_DEFECT_KEY] = true
        }
    }

    /**
     * Run [attempt] under the bounded false-locked retry schedule shared by
     * every lock-bound master-alias operation.
     *
     * The three outcomes, in the order they are decided:
     *  - **Success** (first try or any retry) — returned as-is. A retry that
     *    succeeds is evidence of the TRANSIENT Keystore2 blip, so nothing is
     *    recorded: the device is not defective, it merely blipped.
     *  - **Genuinely locked** ([KeystoreDeviceLockedException.deviceReportsLocked])
     *    — rethrown immediately with no retry. Waiting cannot unlock a phone.
     *  - **False-locked past the whole schedule** — handed to [onExhausted],
     *    the caller's degradation rung. Keystore denied a lock-bound
     *    operation for ~2s while `KeyguardManager` insisted the device was
     *    unlocked, which is the persistent OEM defect rather than a blip.
     *
     * [operation] and [denied] only shape the retry log line (`"storeMnemonic"`
     * / `"encrypt"`).
     */
    private suspend fun <T> retryingFalseLockedDenial(
        operation: String,
        denied: String,
        attempt: suspend () -> T,
        onExhausted: suspend (KeystoreDeviceLockedException) -> T,
    ): T {
        var retries = 0
        while (true) {
            try {
                return attempt()
            } catch (e: KeystoreDeviceLockedException) {
                if (e.deviceReportsLocked) throw e
                if (retries >= DEVICE_FALSE_LOCKED_RETRY_DELAYS_MS.size) return onExhausted(e)
                val delayMs = DEVICE_FALSE_LOCKED_RETRY_DELAYS_MS[retries]
                retries++
                Log.w(
                    TAG,
                    "$operation: Keystore denied $denied as device-locked but " +
                        "KeyguardManager reports UNLOCKED (${e.lockState}) — the " +
                        "false-locked Keystore2 defect; retry $retries/" +
                        "${DEVICE_FALSE_LOCKED_RETRY_DELAYS_MS.size} in ${delayMs}ms",
                    e,
                )
                delay(delayMs)
            }
        }
    }

    /**
     * Record the false-locked defect observed on a READ, then let the
     * original denial propagate.
     *
     * A denied read cannot heal itself the way [storeMnemonic] can: the heal
     * is a re-encrypt under the never-lock-bound alias, and a read that was
     * refused never obtained the plaintext to re-encrypt. What it CAN do is
     * put the defect on record, which is load-bearing for two later paths
     * that are otherwise unreachable on a wallet created before the defect
     * appeared (the field case — the blob predates the degradation, so no
     * mnemonic is ever written again and the write ladder never runs):
     *
     *  - [retrieveMnemonicUtf8]'s opportunistic [rewrapSecretUnbound] is
     *    gated on the record, so the first read that DOES get through (the
     *    Keystore denies lock-bound operations only for stretches of a
     *    session) finally moves the blob off the defective gate. Without a
     *    read-side record that re-wrap can never fire.
     *  - [storeMnemonic] and [ensureMasterKeyNotLockBlocked] stop betting on
     *    the lock-bound alias for everything they do afterwards.
     *
     * Best-effort: a DataStore failure here must not replace the truthful,
     * retryable denial the caller needs to see, so it is attached as
     * suppressed and the denial still wins.
     */
    private suspend fun recordLockBindingDefectFromDeniedRead(
        operation: String,
        denial: KeystoreDeviceLockedException,
    ): Nothing {
        Log.w(
            TAG,
            "$operation: Keystore still denied the lock-bound '${denial.alias}' decrypt as " +
                "device-locked after the full false-locked retry schedule, with " +
                "KeyguardManager reporting UNLOCKED (${denial.lockState}) — recording this " +
                "device's UNLOCKED_DEVICE_REQUIRED implementation as defective so the next " +
                "read that gets through re-wraps the blob under the matching " +
                "never-lock-bound alias (cf. Google Issue Tracker 506989112). This read " +
                "still fails — a refused decrypt has no plaintext to re-encrypt.",
            denial,
        )
        recordLockBindingDefect(denial)
        throw denial
    }

    /**
     * Put the false-locked defect [denial] demonstrated on record. Throws
     * [denial] when it cannot, with the reason attached as suppressed.
     */
    private suspend fun recordLockBindingDefect(denial: KeystoreDeviceLockedException) {
        try {
            // Provision the device-local witness in the same breath as the
            // flag. [isMasterKeyLockBindingDefectObserved] requires BOTH, so a
            // flag without this Keystore key is inert — and unlike the
            // write-heal path this one holds no plaintext to encrypt, so the
            // key has to be created explicitly (the
            // ensureMasterKeyNotLockBlocked probe-encrypt idiom). If it cannot
            // be created, nothing is recorded and the next read retries.
            keystore.encrypt(ByteArray(1), KeystoreManager.MASTER_ALIAS_UNBOUND)
            store.edit { it[MASTER_LOCK_DEFECT_KEY] = true }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            denial.addSuppressed(e)
            throw denial
        }
    }

    /**
     * Decrypt the mnemonic as a display `String`. For explicit
     * user-facing reveal flows ONLY (seed backup, biometric reveal) —
     * a String cannot be scrubbed afterwards. Programmatic consumers
     * (the FFI resolver, signers) must use [retrieveMnemonicUtf8].
     */
    suspend fun retrieveMnemonic(walletId: ByteArray): String? {
        val plain = retrieveMnemonicUtf8(walletId) ?: return null
        val phrase = plain.decodeToString()
        plain.fill(0)
        return phrase
    }

    /**
     * Decrypt the mnemonic as raw UTF-8 bytes, never materializing a JVM
     * `String` (the iOS `retrieveMnemonicUTF8Bytes` discipline). The
     * caller OWNS the returned array and MUST `fill(0)` it as soon as the
     * bytes are consumed — unlike a String, a ByteArray can actually be
     * scrubbed, so the plaintext exposure window is bounded by the call
     * instead of by the garbage collector.
     *
     * Decrypts under the blob's RECORDED alias — the lock-bound
     * [MASTER_ALIAS][KeystoreManager.MASTER_ALIAS] default, or
     * [MASTER_ALIAS_UNBOUND][KeystoreManager.MASTER_ALIAS_UNBOUND] for a
     * blob written after this device's false-locked degradation (see
     * [storeMnemonic]). On a device with the defect on record, a
     * successful read of a still-lock-bound blob also re-wraps it under
     * the unbound alias (best-effort, see [rewrapSecretUnbound]) so it
     * stops being hostage to the defective `UNLOCKED_DEVICE_REQUIRED`
     * gate.
     *
     * A lock-bound decrypt runs the SAME bounded false-locked ladder as
     * [storeMnemonic] ([retryingFalseLockedDenial]): a genuinely-locked
     * denial fails fast, a transient one is retried, and one that outlasts
     * the schedule puts the defect on record before the denial propagates
     * ([recordLockBindingDefectFromDeniedRead]). The read itself still
     * fails — there is no plaintext to re-encrypt — but recording it is
     * what ARMS the re-wrap above on a wallet whose blob predates the
     * degradation, where no mnemonic is ever written again and the write
     * ladder therefore never runs.
     */
    suspend fun retrieveMnemonicUtf8(walletId: ByteArray): ByteArray? {
        // A mnemonic the host holds is read from memory: no DataStore read, no
        // Keystore, so no device-lock state can deny it. It comes first, so a
        // wallet that has both reads the held one.
        heldSecrets(walletId)?.let { held ->
            held.passphraseUtf8?.fill(0)
            return held.mnemonicUtf8
        }
        val prefs = store.data.first()
        val encoded = prefs[mnemonicKey(walletId)] ?: return null
        return decryptStoredSecret(
            prefs,
            encoded,
            prefs[mnemonicAliasKey(walletId)],
            mnemonicKey(walletId),
            mnemonicAliasKey(walletId),
            operation = "retrieveMnemonicUtf8",
        )
    }

    /**
     * The mnemonic of [walletId] and its BIP-39 passphrase, read together from
     * one snapshot, or `null` when no mnemonic is here (the [retrieveMnemonicUtf8]
     * answer). The caller OWNS the result and MUST [wipe][SeedSecretsUtf8.wipe]
     * it.
     *
     * A caller that needs both reads them here, not with [retrieveMnemonicUtf8]
     * then [retrievePassphraseUtf8]: between two reads a held wallet can be
     * locked ([forgetHeldMnemonic]), and the second read would then fail a call
     * that had already read the phrase. A held mnemonic answers with the
     * passphrase held with it; a stored one decrypts both blobs read from the
     * same DataStore snapshot, with the failures of [retrievePassphraseUtf8]:
     * a passphrase that cannot be read throws, it is never reported absent.
     */
    suspend fun retrieveSeedSecretsUtf8(walletId: ByteArray): SeedSecretsUtf8? {
        heldSecrets(walletId)?.let { return it }
        val prefs = store.data.first()
        val encoded = prefs[mnemonicKey(walletId)] ?: return null
        val mnemonicUtf8 = decryptStoredSecret(
            prefs,
            encoded,
            prefs[mnemonicAliasKey(walletId)],
            mnemonicKey(walletId),
            mnemonicAliasKey(walletId),
            operation = "retrieveSeedSecretsUtf8",
        )
        val passphraseUtf8 = try {
            prefs[passphraseKey(walletId)]?.let { encodedPassphrase ->
                decryptStoredSecret(
                    prefs,
                    encodedPassphrase,
                    prefs[passphraseAliasKey(walletId)],
                    passphraseKey(walletId),
                    passphraseAliasKey(walletId),
                    operation = "retrieveSeedSecretsUtf8",
                ).also {
                    if (it.isEmpty()) {
                        throw IllegalStateException("the stored passphrase is empty, which no store writes")
                    }
                }
            }
        } catch (t: Throwable) {
            mnemonicUtf8.fill(0)
            throw t
        }
        return SeedSecretsUtf8(mnemonicUtf8, passphraseUtf8)
    }

    /**
     * The UTF-8 bytes of the BIP-39 passphrase of [walletId], or `null` when
     * the wallet has none. The caller OWNS the returned array and MUST
     * `fill(0)` it, as for [retrieveMnemonicUtf8].
     *
     * `null` is an answer, not a failure: the wallet's mnemonic is here and
     * no passphrase was stored with it, which is also the state of every
     * wallet stored before passphrases existed. Everything else that is not
     * "here are the bytes" throws, because deriving without a passphrase the
     * wallet has yields the keys of another wallet:
     * - no mnemonic for [walletId] (a passphrase belongs to the mnemonic it
     *   was stored with): [IllegalStateException];
     * - a decrypt failure (a locked device, an invalidated key), with the
     *   same false-locked ladder and opportunistic re-wrap as
     *   [retrieveMnemonicUtf8];
     * - an empty stored passphrase, which this class never writes:
     *   [IllegalStateException].
     *
     * For a held mnemonic the answer is the held entry's alone: its
     * passphrase when one was held with it, otherwise `null`. A stored
     * passphrase is never read then, so a held phrase is never paired with a
     * stored passphrase. Port of Swift
     * `WalletStorage.retrievePassphraseUTF8Bytes(for:)`.
     */
    suspend fun retrievePassphraseUtf8(walletId: ByteArray): ByteArray? {
        heldSecrets(walletId)?.let { held ->
            held.mnemonicUtf8.fill(0)
            return held.passphraseUtf8
        }
        // One snapshot for both questions: whether the mnemonic is here, and
        // whether a passphrase was stored with it.
        val prefs = store.data.first()
        check(prefs.contains(mnemonicKey(walletId))) {
            "no mnemonic is stored for the wallet, so it has no passphrase to read"
        }
        val encoded = prefs[passphraseKey(walletId)] ?: return null
        val plain = decryptStoredSecret(
            prefs,
            encoded,
            prefs[passphraseAliasKey(walletId)],
            passphraseKey(walletId),
            passphraseAliasKey(walletId),
            operation = "retrievePassphraseUtf8",
        )
        if (plain.isEmpty()) {
            throw IllegalStateException("the stored passphrase is empty, which no store writes")
        }
        return plain
    }

    /**
     * Decrypt one stored seed secret, the blob [encoded] read from [prefs]
     * under [blobKey], tagged [recordedAlias] ([aliasKey]'s value; `null` is
     * the lock-bound [KeystoreManager.MASTER_ALIAS]). The body of
     * [retrieveMnemonicUtf8] and [retrievePassphraseUtf8]; the caller owns the
     * returned array.
     */
    private suspend fun decryptStoredSecret(
        prefs: Preferences,
        encoded: String,
        recordedAlias: String?,
        blobKey: Preferences.Key<String>,
        aliasKey: Preferences.Key<String>,
        operation: String,
    ): ByteArray {
        val alias = recordedAlias ?: KeystoreManager.MASTER_ALIAS
        val blob = decode(encoded)
        val plain = retryingFalseLockedDenial(
            operation = operation,
            denied = "decrypt",
            attempt = { keystore.decrypt(blob, alias) },
            onExhausted = { denial ->
                recordLockBindingDefectFromDeniedRead(operation, denial)
            },
        )
        // Deliberately the PRE-decrypt snapshot for the flag: this is the hot
        // resolver path (Rust calls it synchronously for every derivation), so
        // it must not pay a second DataStore read. The only writer that could
        // have set the flag during the decrypt is the exhausted-ladder recorder
        // above, and that path throws instead of reaching here.
        //
        // The witness is checked HERE rather than inherited from the flag: the
        // re-wrap encrypts under MASTER_ALIAS_UNBOUND, which PROVISIONS that
        // alias, so a restored flag reaching this line would mint its own
        // evidence and the device-local gate would authorize itself. Requiring
        // the witness first makes that impossible. hasUnboundMasterKey is a
        // non-suspending Keystore presence check, so the hot path still pays
        // no second DataStore read.
        // The decrypt has SUCCEEDED; everything from here to the return is
        // advisory. Two rules govern it, and they pull in opposite directions
        // for the two kinds of failure:
        //  - The caller owns [plain] but only ever receives it by RETURN, so a
        //    CancellationException anywhere below must zero the buffer before
        //    it propagates (never swallow structured concurrency).
        //  - An ORDINARY failure in the re-wrap decision must not fail a read
        //    that already has the plaintext in hand. hasUnboundMasterKey is
        //    cheap and non-suspending, but it still talks to a Keystore
        //    provider that can throw; treating that as a read failure would
        //    turn "could not decide whether to re-wrap" into "no mnemonic".
        //    Skip the re-wrap and hand the caller its key — the next read
        //    decides again. rewrapSecretUnbound already applies the same
        //    best-effort rule to its own body.
        val shouldRewrap = try {
            alias == KeystoreManager.MASTER_ALIAS &&
                prefs[MASTER_LOCK_DEFECT_KEY] == true &&
                keystore.hasUnboundMasterKey()
        } catch (cancellation: CancellationException) {
            plain.fill(0)
            throw cancellation
        } catch (e: Exception) {
            Log.w(
                TAG,
                "$operation: could not evaluate the re-wrap decision " +
                    "(defect-record witness probe failed); returning the decrypted " +
                    "secret without re-wrapping — the next read will retry",
                e,
            )
            false
        }
        if (shouldRewrap) {
            try {
                rewrapSecretUnbound(blobKey, aliasKey, plain, encoded)
            } catch (t: Throwable) {
                plain.fill(0)
                throw t
            }
        }
        return plain
    }

    /**
     * Opportunistic re-wrap for wallets that predate the false-locked
     * degradation on a defective device: their blobs still live under the
     * lock-bound [MASTER_ALIAS][KeystoreManager.MASTER_ALIAS], which this
     * device's Keystore denies for stretches of every unlock session, so
     * the first read that DOES get through (e.g. after a credential
     * unlock) moves the blob to the never-lock-bound alias — after which
     * it is always readable. Best-effort by design: any failure leaves the
     * original blob and its key fully intact (decryptable exactly as often
     * as before) and the next successful read simply tries again. Never
     * scrubs [plain] — the caller owns that buffer. The mnemonic and the
     * passphrase blob ([blobKey], tagged under [aliasKey]) are each re-wrapped
     * by their own read.
     */
    private suspend fun rewrapSecretUnbound(
        blobKey: Preferences.Key<String>,
        aliasKey: Preferences.Key<String>,
        plain: ByteArray,
        sourceEncoded: String,
    ) {
        try {
            rewrapSecretUnboundIfUnchanged(blobKey, aliasKey, plain, sourceEncoded)
            Log.i(
                TAG,
                "re-wrapped a lock-bound master-alias ${blobKey.name.substringBefore('.')} blob under the " +
                    "never-lock-bound '${KeystoreManager.MASTER_ALIAS_UNBOUND}' (this " +
                    "device's false-locked defect is on record) — future reads no longer " +
                    "depend on the defective UNLOCKED_DEVICE_REQUIRED gate",
            )
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w(
                TAG,
                "best-effort re-wrap under '${KeystoreManager.MASTER_ALIAS_UNBOUND}' " +
                    "failed; the blob remains under the lock-bound master alias and the " +
                    "next successful read will retry",
                e,
            )
        }
    }

    /**
     * Compare-and-set half of [rewrapSecretUnbound]: replace the blob ONLY
     * while the entry still holds exactly what the read observed.
     *
     * [retrieveMnemonicUtf8] runs without any mnemonic lock, so between its
     * DataStore snapshot and this edit another coroutine can legitimately
     * [deleteMnemonic] the wallet or [storeMnemonic] a new phrase over it. An
     * unconditional write would then RESURRECT a just-deleted mnemonic, or
     * clobber a newer one with the stale ciphertext this read happened to
     * decrypt — the atomicity of the edit itself does not cover the
     * read-to-write interval. Guarding on the exact encoded blob AND on the
     * alias tag still being absent (an untagged entry is the lock-bound
     * [KeystoreManager.MASTER_ALIAS] default — see [storeMnemonic]) makes the
     * re-wrap a no-op in both races, which is the correct outcome: the winner
     * already wrote the state the user asked for.
     *
     * The migrateToPolicyAlias discipline, applied to mnemonics.
     */
    private suspend fun rewrapSecretUnboundIfUnchanged(
        blobKey: Preferences.Key<String>,
        aliasKey: Preferences.Key<String>,
        plain: ByteArray,
        sourceEncoded: String,
    ) {
        val blob = keystore.encrypt(plain, KeystoreManager.MASTER_ALIAS_UNBOUND)
        store.edit { prefs ->
            val stillOriginal = prefs[blobKey] == sourceEncoded && prefs[aliasKey] == null
            if (stillOriginal) {
                prefs[blobKey] = encode(blob)
                prefs[aliasKey] = KeystoreManager.MASTER_ALIAS_UNBOUND
            }
        }
    }

    /**
     * Whether a mnemonic can be read for [walletId]: one is stored, or the
     * host holds one ([holdsMnemonic]). Existence-only — never decrypts, never
     * materializes plaintext (Swift `hasMnemonic(for:)`).
     */
    suspend fun hasMnemonic(walletId: ByteArray): Boolean =
        holdsMnemonic(walletId) || store.data.first().contains(mnemonicKey(walletId))

    // ── Host-held mnemonics ───────────────────────────────────────────
    //
    // A host wallet that keeps the mnemonic in its own encrypted store can
    // leave it out of this one: the phrase is then held here in memory, for
    // this process only, and handed over again after each start
    // (`PlatformWalletManager.unlockWalletWithMnemonic`). Nothing in this
    // section touches the DataStore or the Keystore. Port of the held
    // mnemonics of `WalletStorage.swift`.

    /** The held mnemonics, by wallet id hex. Guarded by [heldMnemonicsLock]. */
    private val heldMnemonics = HashMap<String, SeedSecretsUtf8>()
    private val heldMnemonicsLock = Any()

    /**
     * Hold [mnemonic] in memory as the mnemonic of [walletId], with its BIP-39
     * [passphrase] (`null` or empty for none), replacing one already held.
     * Not public: a mnemonic is held only once Rust has shown it is this
     * wallet's, which `PlatformWalletManager.createWallet` (the id was derived
     * from it) and `unlockWalletWithMnemonic` (the binding check) do.
     */
    internal fun holdMnemonic(walletId: ByteArray, mnemonic: String, passphrase: String? = null) {
        val (mnemonicUtf8, passphraseUtf8) = strictSeedSecretsUtf8(mnemonic, passphrase)
        holdMnemonicUtf8(walletId, mnemonicUtf8, passphraseUtf8)
    }

    /**
     * [holdMnemonic] for UTF-8 bytes. Takes ownership of [mnemonicUtf8] and
     * [passphraseUtf8]: they are wiped when replaced or forgotten. An empty
     * [passphraseUtf8] is no passphrase.
     */
    internal fun holdMnemonicUtf8(
        walletId: ByteArray,
        mnemonicUtf8: ByteArray,
        passphraseUtf8: ByteArray? = null,
    ) {
        require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }
        require(mnemonicUtf8.isNotEmpty()) { "mnemonic is empty" }
        val held = SeedSecretsUtf8(mnemonicUtf8, passphraseUtf8?.takeIf { it.isNotEmpty() })
        synchronized(heldMnemonicsLock) {
            heldMnemonics.put(walletId.toHex(), held)?.wipe()
        }
    }

    /**
     * Wipe and drop the mnemonic held for [walletId], and the passphrase held
     * with it. A stored mnemonic is untouched. Returns whether one was held.
     */
    fun forgetHeldMnemonic(walletId: ByteArray): Boolean =
        synchronized(heldMnemonicsLock) {
            val held = heldMnemonics.remove(walletId.toHex())
            held?.wipe()
            held != null
        }

    /** Whether the host holds the mnemonic of [walletId] in memory. */
    fun holdsMnemonic(walletId: ByteArray): Boolean =
        synchronized(heldMnemonicsLock) { heldMnemonics.containsKey(walletId.toHex()) }

    /**
     * Copies of the held mnemonic of [walletId] and its passphrase, which the
     * caller owns and wipes, or `null`. Copied under the lock, so a concurrent
     * [forgetHeldMnemonic] never hands out a half-wiped phrase.
     */
    private fun heldSecrets(walletId: ByteArray): SeedSecretsUtf8? =
        synchronized(heldMnemonicsLock) { heldMnemonics[walletId.toHex()]?.copy() }

    private fun forgetAllHeldMnemonics() {
        synchronized(heldMnemonicsLock) {
            heldMnemonics.values.forEach { it.wipe() }
            heldMnemonics.clear()
        }
    }

    /**
     * Remove every copy of the mnemonic of [walletId], the stored one and a
     * held one, with the passphrase stored or held with it.
     */
    suspend fun deleteMnemonic(walletId: ByteArray) {
        forgetHeldMnemonic(walletId)
        store.edit {
            it.remove(mnemonicKey(walletId))
            it.remove(mnemonicAliasKey(walletId))
            it.remove(passphraseKey(walletId))
            it.remove(passphraseAliasKey(walletId))
        }
    }

    // ── Key exchange wrapping keys ────────────────────────────────────

    /**
     * The key the secrets of [walletId]'s key exchanges are wrapped under
     * (32 random bytes Rust made), or null when none is stored. The caller
     * zeroes it. Read by Rust through [WalletStorageWrappingKeys], never
     * derived from the mnemonic.
     *
     * Kept as the mnemonic is, under the alias its entry records, with the
     * same retry of a false-locked denial ([retryingFalseLockedDenial]).
     *
     * An entry that can never be read here is removed and answered as none, so
     * Rust makes a new key: one this device's Keystore did not encrypt (a
     * backup restored to another device brings the entry but never the
     * Keystore key), and one the false-locked defect keeps shut
     * ([recordLockBindingDefect]; the new key goes under the alias no lock
     * state can deny). No exchange is lost with it: Rust reads the exchange's
     * entry again and opens it with the seed.
     * @throws KeystoreDeviceLockedException while the device is locked; the
     *   same read succeeds after an unlock.
     */
    internal suspend fun keyExchangeWrappingKey(walletId: ByteArray): ByteArray? {
        val prefs = store.data.first()
        val encoded = prefs[wrappingKeyKey(walletId)] ?: return null
        val alias = prefs[wrappingKeyAliasKey(walletId)] ?: KeystoreManager.MASTER_ALIAS
        val key = try {
            retryingFalseLockedDenial<ByteArray?>(
                operation = "keyExchangeWrappingKey",
                denied = "decrypt",
                attempt = { keystore.decrypt(decode(encoded), alias) },
                onExhausted = { denial ->
                    recordLockBindingDefect(denial)
                    null
                },
            )
        } catch (_: AEADBadTagException) {
            null
        }
        if (key == null) {
            store.edit {
                // Only the entry that was read: one written since is good
                if (it[wrappingKeyKey(walletId)] == encoded) {
                    it.remove(wrappingKeyKey(walletId))
                    it.remove(wrappingKeyAliasKey(walletId))
                }
            }
        }
        return key
    }

    /**
     * Keep [key] as the wrapping key of [walletId]. Never replaces one: Rust
     * asks for a new key to be kept only after a read found none, so one
     * already there was written since, and replacing it would lose the
     * exchanges wrapped under it until they are read again. Refused for a
     * wallet that was removed, whose entry nothing would delete.
     *
     * Written under the never-lock-bound alias on a device with the
     * false-locked defect, as a mnemonic is: on record already
     * ([isMasterKeyLockBindingDefectObserved]), or demonstrated by this write.
     * @throws KeystoreDeviceLockedException while the device is locked;
     *   nothing is stored then.
     */
    internal suspend fun storeKeyExchangeWrappingKey(walletId: ByteArray, key: ByteArray) {
        var alias = if (isMasterKeyLockBindingDefectObserved()) {
            KeystoreManager.MASTER_ALIAS_UNBOUND
        } else {
            KeystoreManager.MASTER_ALIAS
        }
        val blob = retryingFalseLockedDenial(
            operation = "storeKeyExchangeWrappingKey",
            denied = "encrypt",
            attempt = { keystore.encrypt(key, alias) },
            onExhausted = { denial ->
                recordLockBindingDefect(denial)
                alias = KeystoreManager.MASTER_ALIAS_UNBOUND
                keystore.encrypt(key, alias)
            },
        )
        privateKeyMutex.withLock {
            rejectIfTombstonedLocked(walletId)
            store.edit {
                check(!it.contains(wrappingKeyKey(walletId))) {
                    "the wallet already has a key exchange wrapping key"
                }
                it[wrappingKeyKey(walletId)] = encode(blob)
                it[wrappingKeyAliasKey(walletId)] = alias
            }
        }
    }

    /** Remove the wrapping key of [walletId]; a no-op when it has none. */
    internal suspend fun deleteKeyExchangeWrappingKey(walletId: ByteArray) {
        store.edit {
            it.remove(wrappingKeyKey(walletId))
            it.remove(wrappingKeyAliasKey(walletId))
        }
    }

    /**
     * Wallet ids (hex) that have a stored mnemonic — drives orphan detection.
     * A mnemonic the host only holds is not listed: it is not in this store.
     */
    suspend fun listWalletIdsWithMnemonic(): List<String> =
        store.data.first().asMap().keys
            .map { it.name }
            .filter { it.startsWith(MNEMONIC_PREFIX) }
            .map { it.removePrefix(MNEMONIC_PREFIX) }

    // ── Wallet metadata ───────────────────────────────────────────────

    /**
     * Write (or replace) the metadata of [walletId] (`metadata.<walletIdHex>`):
     * port of Swift `WalletStorage.setMetadata(_:for:)`. Kept beside the
     * mnemonic so orphan-mnemonic recovery can restore the wallet's name,
     * networks and birth height after the database is gone. Stored as JSON,
     * not encrypted: it holds only what the user typed and a block height,
     * and a recovery must read it without a device unlock.
     */
    suspend fun setMetadata(metadata: WalletMetadata, walletId: ByteArray) {
        val text = WalletMetadata.encode(metadata)
        store.edit { it[metadataKey(walletId)] = text }
    }

    /**
     * The metadata of [walletId], or null when none is stored or the stored
     * blob does not decode (read as "no metadata", as the Swift SDK does):
     * port of Swift `WalletStorage.metadata(for:)`.
     */
    suspend fun metadata(walletId: ByteArray): WalletMetadata? =
        store.data.first()[metadataKey(walletId)]?.let(WalletMetadata::decodeOrNull)

    /** Delete the metadata of [walletId]. Idempotent. Port of Swift `WalletStorage.deleteMetadata(for:)`. */
    suspend fun deleteMetadata(walletId: ByteArray) {
        store.edit { it.remove(metadataKey(walletId)) }
    }

    // ── Identity private keys ─────────────────────────────────────────

    /**
     * Store raw private-key bytes for [pubkeyHex], encrypted with the
     * [KeystoreManager.keysAlias] RSA public key. Public-key encrypt is
     * never auth-gated (under either [KeySecurityPolicy]), so this never
     * prompts and never throws `UserNotAuthenticatedException` — matching
     * iOS's silent identity-key write, and letting the persistence callback
     * (which runs on a Rust Tokio thread under the wallet-manager write
     * lock, where a prompt is impossible) store keys. Per the CLAUDE.md
     * doctrine this is the one allowed Kotlin-side persistence of key
     * material: Rust derives, we encrypt. Reads ([retrievePrivateKey])
     * require auth only under [KeySecurityPolicy.AUTH_GATED].
     */
    /**
     * @param ownerWalletId when given, the alias is also recorded in the
     *   wallet's DURABLE owner index (`privkeyowners.<walletIdHex>` — a
     *   string-set entry written in the SAME atomic edit). The index is
     *   what makes the alias discoverable by wallet deletion when no
     *   committed `public_keys` row references it yet: app-prestored keys
     *   for an in-flight registration, and deriver writes orphaned by
     *   process death (the in-memory pending-alias fence does not survive
     *   termination). Pass it whenever the owning wallet is known.
     * @param forIdentityId the existing identity an update is about to add the
     *   key to. Recorded in the same atomic edit. Until the update lands no
     *   `public_keys` row names the key, and it may never land, so this record
     *   is how removing the identity from the device finds the key. Pass it for
     *   every key stored before such an update; it needs [ownerWalletId].
     */
    suspend fun storePrivateKey(
        pubkeyHex: String,
        privateKey: ByteArray,
        ownerWalletId: ByteArray? = null,
        forIdentityId: ByteArray? = null,
    ) {
        storePrivateKeyReturningBlob(pubkeyHex, privateKey, ownerWalletId, forIdentityId)
    }

    /**
     * [storePrivateKey], returning the encoded blob this write committed, so
     * a caller that recorded Rust's verdict on [privateKey] can later ask
     * [holdsStoredBlob] whether the entry still holds exactly that blob (no
     * other write replaced it in between), as the signer does.
     */
    internal suspend fun storePrivateKeyReturningBlob(
        pubkeyHex: String,
        privateKey: ByteArray,
        ownerWalletId: ByteArray? = null,
        forIdentityId: ByteArray? = null,
    ): String = privateKeyMutex.withLock {
        require(forIdentityId == null || ownerWalletId != null) {
            "a key stored for an identity needs its owning wallet"
        }
        // No tombstone check when ownerWalletId is null: a null owner
        // was never recorded in any owner index either, so it can't be
        // resurrecting a deleted wallet's discoverable state the way a
        // durable-owner write could. No caller on the derive/register
        // path passes null today.
        if (ownerWalletId != null) rejectIfTombstonedLocked(ownerWalletId)
        storePrivateKeyEntryLocked(pubkeyHex, privateKey, ownerWalletId, forIdentityId)
    }

    /**
     * Delete each of [pubkeyHexes] that no wallet OTHER than
     * [excludingWalletId] durably owns, ATOMICALLY with that ownership
     * check — a rolled-back changeset round's cleanup needs this, not two
     * separate calls (a check via [PrivateKeyExclusion.isOwnedByAnotherWallet]
     * then a delete via [deletePrivateKeys]): a sibling wallet's
     * [storeVerifiedPrivateKey] or [checkStoredPrivateKey] could adopt one
     * of these aliases in the window
     * between two separately-locked calls and lose its just-adopted key
     * to this delete anyway. Returns the hexes actually deleted (a subset
     * of [pubkeyHexes] — the rest are retained because another wallet
     * owns them, not because anything failed).
     *
     * A retained alias (owned elsewhere) still gets [excludingWalletId]
     * removed from ITS OWN owner-index entry for that alias — this is a
     * rollback: [excludingWalletId]'s round that created the alias failed,
     * so it never legitimately owned it, only the OTHER wallet that
     * adopted it via [storeVerifiedPrivateKey] / [checkStoredPrivateKey]
     * does. Leaving [excludingWalletId]'s
     * claim in place would strand a phantom owner: a later delete of the
     * real owner would see [excludingWalletId] still listed, wrongly
     * retain the ciphertext, and never clean up either index.
     */
    suspend fun deleteUnownedPrivateKeys(
        pubkeyHexes: Collection<String>,
        excludingWalletId: ByteArray,
    ): Set<String> {
        if (pubkeyHexes.isEmpty()) return emptySet()
        return privateKeyMutex.withLock {
            val toDelete = pubkeyHexes.filterTo(mutableSetOf()) { hex ->
                !privateKeyExclusionScope.isOwnedByAnotherWallet(hex, excludingWalletId)
            }
            if (toDelete.isNotEmpty()) deletePrivateKeysLocked(toDelete)
            val retained = pubkeyHexes.toSet() - toDelete
            if (retained.isNotEmpty()) removeFromOwnerIndexLocked(excludingWalletId, retained)
            toDelete
        }
    }

    /**
     * Drop just [pubkeyHexes] from [walletId]'s owner-index entry, leaving
     * any other aliases it owns intact (unlike [deleteOwnerIndex], which
     * drops the whole entry). Lock must already be held.
     */
    private suspend fun removeFromOwnerIndexLocked(walletId: ByteArray, pubkeyHexes: Collection<String>) {
        if (pubkeyHexes.isEmpty()) return
        val normalized = pubkeyHexes.map { it.lowercase() }.toSet()
        val indexKey = ownerIndexKey(walletId.toHex())
        store.edit { prefs ->
            val current = prefs[indexKey] ?: return@edit
            val next = current - normalized
            if (next.size != current.size) {
                if (next.isEmpty()) prefs.remove(indexKey) else prefs[indexKey] = next
            }
        }
    }

    /**
     * Store [privateKey], which Rust derived and checked to be the private key
     * of the identity key [pubkeyHex] names (its typed derive, given the key's
     * data as the expected data, hands a key back only when it is that key),
     * REPLACING whatever entry is stored for it, and record [ownerWalletId]'s
     * ownership in the same atomic edit. Returns whether an entry was stored
     * for [pubkeyHex] before this write, read under the private-key lock in
     * the same critical section as the write: the "existed before" signal a
     * changeset round needs so that its rollback deletes only an entry it
     * created, never one it replaced.
     *
     * Replacing is safe because the bytes are the key's: a stale entry (one
     * an older, unchecked derive wrote for another key) is overwritten with
     * the right one, and a correct entry with the same key. The write is a
     * public-key encrypt, which is never auth-gated under either
     * [KeySecurityPolicy] (see [storePrivateKey]), so it never prompts.
     *
     * This function does NOT scrub [privateKey]; the caller owns it.
     *
     * Throws [WalletTombstonedException] if [ownerWalletId] was deleted.
     */
    suspend fun storeVerifiedPrivateKey(
        pubkeyHex: String,
        ownerWalletId: ByteArray,
        privateKey: ByteArray,
    ): Boolean = privateKeyMutex.withLock {
        rejectIfTombstonedLocked(ownerWalletId)
        val existed = store.data.first().contains(privateKeyKey(pubkeyHex))
        storePrivateKeyEntryLocked(pubkeyHex, privateKey, ownerWalletId)
        existed
    }

    /** Outcome of [checkStoredPrivateKey]. */
    enum class StoredPrivateKeyCheck {
        /** No entry is stored for the key. */
        ABSENT,

        /**
         * The stored private key is the key's: Rust matched it, the owner's
         * claim on it is recorded, and the checked key type's rejected marker
         * is cleared.
         */
        USABLE,

        /**
         * The stored entry decrypts, but Rust answered it is not the key's
         * private key. The ciphertext is kept and nothing is recorded next to
         * it: the persist path records the refusal on the key's own row, which
         * commits or rolls back with its round, and a marker written here
         * would outlive a rolled-back round (see [checkStoredPrivateKey]). The
         * one verdict on which the persist path asks for a repair of a key
         * whose stored copy it found.
         */
        REFUSED,

        /**
         * The stored entry decrypts, but Rust cannot check whether it is the
         * key's private key (a key type it cannot check, an argument it could
         * not read). Never a mismatch: the entry is left as it is and any
         * rejected marker stays. The persist path leaves the key as it was.
         */
        UNCHECKED,

        /**
         * The stored entry could not be read for a passing reason: the device
         * is locked, or a user authentication is needed (a closed
         * authentication window). A read after an unlock or an authentication
         * can check it. Left as it is, and any rejected marker stays. The
         * persist path leaves the key as it was.
         */
        LOCKED,

        /**
         * The stored entry could not be read, and waiting does not change
         * that: its Keystore key was invalidated or replaced, no present key
         * opens its blob, or it was rewritten while it was checked. Left as it
         * is, and any rejected marker stays. The persist path leaves the key
         * as it was.
         */
        UNREADABLE,
    }

    /**
     * Whether the entry stored for [pubkeyHex] is usable as the private key
     * of the identity key of [keyType] whose data [pubkeyHex] names, as Rust's
     * [match] decides it for the decrypted private key (the private key
     * checked against the key's type and data, without signing):
     *  - [IdentityPrivateKeyMatch.MATCHES]: [StoredPrivateKeyCheck.USABLE];
     *    [ownerWalletId]'s ownership is recorded and [keyType] leaves the
     *    entry's rejected marker.
     *  - [IdentityPrivateKeyMatch.DOES_NOT_MATCH]:
     *    [StoredPrivateKeyCheck.REFUSED]; nothing is recorded. The identity
     *    key's own refusal record, which the restart reconstruction reads, is
     *    the caller's to write, with its round. No rejected marker is written
     *    here: a marker must never exist without the refusal records of the
     *    rows of its key type and data, and this check's caller writes one
     *    row, with a round that may still roll back. The signer keeps
     *    offering the key until a sign Rust refuses records both
     *    ([recordSignTimeRefusal]).
     *  - [IdentityPrivateKeyMatch.CANNOT_CHECK]:
     *    [StoredPrivateKeyCheck.UNCHECKED]; nothing is recorded.
     *
     * An entry that cannot be decrypted now is [StoredPrivateKeyCheck.LOCKED]
     * when the decrypt was refused for a passing reason (a closed
     * authentication window, a locked device), and
     * [StoredPrivateKeyCheck.UNREADABLE] otherwise (an invalidated Keystore
     * key, a blob no present key opens). Neither records anything, and
     * neither touches the rejected marker, so a key already refused stays
     * refused.
     *
     * Every outcome is a fact about the stored copy for [keyType], not about
     * an identity key: what the identity key's repair record makes of it
     * (pending, left as it was) is the caller's, who keeps that record per
     * identity key. Keys of different types can hold the same data and so
     * share the entry, and a refusal or a match for one type neither records
     * nor clears anything for another.
     *
     * The ciphertext is never replaced or deleted, so a valid key the
     * recovery phrase cannot recreate (an imported one) is kept, and an entry
     * that cannot be read now is left for a later check.
     *
     * The entry is decrypted with the same ladder [retrievePrivateKey] uses,
     * but WITHOUT migrating or re-encrypting it: a legacy blob stays byte for
     * byte as it is while Rust checks it, whatever the verdict. The read never
     * prompts: under [KeySecurityPolicy.AUTH_GATED] a closed auth window
     * throws there, which is [StoredPrivateKeyCheck.LOCKED] here, as is a
     * device-locked denial; an invalidated key or a blob no present key opens
     * is [StoredPrivateKeyCheck.UNREADABLE]. [match] runs OUTSIDE the
     * private-key lock (it is a native call; see [withPrivateKeyExclusion]),
     * and the plaintext is zeroed once it returns. Ownership and the marker
     * are recorded only while the entry
     * still holds the blob that was checked, in one DataStore edit. The check
     * itself never rewrites the entry, but a concurrent writer can (a store
     * of a new key, or a signing read migrating a legacy blob forward); an
     * entry rewritten in between is checked once more, then reported
     * [StoredPrivateKeyCheck.UNREADABLE] with nothing recorded.
     *
     * Throws [WalletTombstonedException] if [ownerWalletId] was deleted, and
     * whatever [match] throws.
     */
    suspend fun checkStoredPrivateKey(
        pubkeyHex: String,
        keyType: Int,
        ownerWalletId: ByteArray,
        match: suspend (privateKey: ByteArray) -> IdentityPrivateKeyMatch,
    ): StoredPrivateKeyCheck {
        val rejectedKey = privateKeyRejectedTypesKey(pubkeyHex)
        repeat(STORED_KEY_CHECK_ATTEMPTS) {
            val prefs = privateKeyMutex.withLock {
                rejectIfTombstonedLocked(ownerWalletId)
                store.data.first()
            }
            val checked = prefs[privateKeyKey(pubkeyHex)] ?: return StoredPrivateKeyCheck.ABSENT
            var readRefusedForNow = false
            val plain = try {
                decryptPrivateKeyEntry(pubkeyHex, prefs, checked, migrate = false)?.privateKey
            } catch (cancellation: CancellationException) {
                throw cancellation
            } catch (e: Exception) {
                Log.i(TAG, "checkStoredPrivateKey: the stored key cannot be read now", e)
                readRefusedForNow =
                    e is UserNotAuthenticatedException || e is KeystoreDeviceLockedException
                null
            }
            if (plain == null) {
                // Not retried: the same blob reads the same way.
                return if (readRefusedForNow) {
                    StoredPrivateKeyCheck.LOCKED
                } else {
                    StoredPrivateKeyCheck.UNREADABLE
                }
            }
            val verdict = try {
                match(plain)
            } finally {
                plain.fill(0)
            }
            // Only the ownership claim resurrects wallet state, so only a
            // match is refused for a deleted wallet. A match clears the
            // marker of the checked type, a fact about the blob, only while
            // that blob is still stored.
            val recorded = when (verdict) {
                IdentityPrivateKeyMatch.MATCHES ->
                    recordForCheckedBlob(pubkeyHex, checked, ownerWalletId) { current ->
                        val indexKey = ownerIndexKey(ownerWalletId.toHex())
                        current[indexKey] = (current[indexKey] ?: emptySet()) + pubkeyHex.lowercase()
                        current.removeKeyType(rejectedKey, keyType)
                    }
                // Nothing to record (see REFUSED), and nothing to record when
                // Rust cannot check; either outcome stands only for the blob
                // that was checked: an entry rewritten in between is checked
                // again.
                IdentityPrivateKeyMatch.DOES_NOT_MATCH,
                IdentityPrivateKeyMatch.CANNOT_CHECK,
                ->
                    recordForCheckedBlob(pubkeyHex, checked) { }
            }
            if (recorded) {
                return when (verdict) {
                    IdentityPrivateKeyMatch.MATCHES -> StoredPrivateKeyCheck.USABLE
                    IdentityPrivateKeyMatch.DOES_NOT_MATCH -> StoredPrivateKeyCheck.REFUSED
                    IdentityPrivateKeyMatch.CANNOT_CHECK -> StoredPrivateKeyCheck.UNCHECKED
                }
            }
        }
        return StoredPrivateKeyCheck.UNREADABLE
    }

    /**
     * A private key decrypted from an entry: the plaintext, which the caller
     * zeroes, and the encoded blob the entry held once the read was done,
     * the one [recordSignTimeRefusal] may mark. That is the blob the key was
     * decrypted from, or, when the read migrated it forward
     * ([migrateToPolicyAlias]), the re-encryption of the same private key the
     * read wrote in its place.
     */
    internal class PrivateKeyForSigning(val privateKey: ByteArray, val storedBlob: String)

    /**
     * [retrievePrivateKey], with the encoded blob the entry holds after this
     * read ([PrivateKeyForSigning.storedBlob]), so a refusal at sign time can
     * be recorded against exactly that blob ([recordSignTimeRefusal]), also
     * when the read migrated a legacy blob forward. Throws what
     * [retrievePrivateKey] throws. The caller zeroes the private key.
     */
    internal suspend fun retrievePrivateKeyForSigning(pubkeyHex: String): PrivateKeyForSigning? {
        val prefs = store.data.first()
        val encoded = prefs[privateKeyKey(pubkeyHex)] ?: return null
        return decryptPrivateKeyEntry(pubkeyHex, prefs, encoded, migrate = true)
    }

    /**
     * Records that Rust refused to sign with the private key read from the
     * entry holding [storedBlob] as the private key of the key of [keyType]
     * whose data [pubkeyHex] names (the stored-key sign answered `NotFound`),
     * when the entry still holds [storedBlob] ([PrivateKeyForSigning.storedBlob],
     * which is the migrated blob when the read itself migrated a legacy blob
     * forward); returns whether it did. An entry rewritten since the read (a
     * new key stored for it) records nothing: the next check or sign reads it
     * again.
     *
     * Under one hold of the private-key lock, so no new entry for the key
     * lands in between: the blob is checked, then [whileRecorded] runs (the
     * identity keys' own refusal records, on their rows), then [keyType]
     * joins the entry's rejected marker, so [isPrivateKeyDecryptable] for that
     * type (the signer's capability probe) reports the entry unusable until a
     * new entry is written. A marker never exists without those records: when
     * [whileRecorded] throws, no marker is written and the throw propagates,
     * so the key stays offered and the next refused sign records both. A
     * marker the edit could not write (the entry migrated forward meanwhile,
     * the same private key re-encrypted) leaves the rows recorded and the key
     * offered, which the next refused sign settles too.
     *
     * [whileRecorded] must not call this storage's locking entry points or
     * native code. Only the signer of a wallet's identity keys, which records
     * the rows, and a bound signer for its own entry, which no identity key's
     * row names, call this.
     */
    internal suspend fun recordSignTimeRefusal(
        pubkeyHex: String,
        keyType: Int,
        storedBlob: String,
        whileRecorded: (suspend () -> Unit)? = null,
    ): Boolean = privateKeyMutex.withLock {
        if (store.data.first()[privateKeyKey(pubkeyHex)] != storedBlob) return@withLock false
        whileRecorded?.invoke()
        store.edit { current ->
            if (current[privateKeyKey(pubkeyHex)] == storedBlob) {
                current.addKeyType(privateKeyRejectedTypesKey(pubkeyHex), keyType)
            }
        }
        true
    }

    /**
     * Whether [pubkeyHex]'s entry holds [storedBlob]
     * ([PrivateKeyForSigning.storedBlob]) now: no new entry was written for
     * the key since the read that returned it, so Rust's verdict on the
     * private key that read decrypted is still a verdict on what is stored.
     * The signer asks it after Rust signed with that private key, before the
     * identity keys' own records take the signature as Rust verifying their
     * copy. A read: nothing is recorded here.
     */
    internal suspend fun holdsStoredBlob(pubkeyHex: String, storedBlob: String): Boolean =
        store.data.first()[privateKeyKey(pubkeyHex)] == storedBlob

    /**
     * Applies [record] in one DataStore edit, under the private-key lock, only
     * while [pubkeyHex]'s entry still holds [checked] (the encoded blob a
     * check read); returns whether it did. With [claimingWalletId] the lock
     * hold first refuses a deleted wallet ([WalletTombstonedException]).
     */
    private suspend fun recordForCheckedBlob(
        pubkeyHex: String,
        checked: String,
        claimingWalletId: ByteArray? = null,
        record: (MutablePreferences) -> Unit,
    ): Boolean {
        var recorded = false
        privateKeyMutex.withLock {
            if (claimingWalletId != null) rejectIfTombstonedLocked(claimingWalletId)
            store.edit { current ->
                if (current[privateKeyKey(pubkeyHex)] == checked) {
                    record(current)
                    recorded = true
                }
            }
        }
        return recorded
    }

    /** Adds [keyType] to the key type set at [key]. */
    private fun MutablePreferences.addKeyType(key: Preferences.Key<Set<String>>, keyType: Int) {
        this[key] = (this[key] ?: emptySet()) + keyType.toString()
    }

    /** Removes [keyType] from the key type set at [key], and the set once empty. */
    private fun MutablePreferences.removeKeyType(key: Preferences.Key<Set<String>>, keyType: Int) {
        val current = this[key] ?: return
        val next = current - keyType.toString()
        if (next.isEmpty()) remove(key) else this[key] = next
    }

    /** Removes the verdict marker of [pubkeyHex]'s entry, for every key type. */
    private fun MutablePreferences.removeVerdictMarkers(pubkeyHex: String) {
        remove(privateKeyRejectedTypesKey(pubkeyHex))
    }

    /**
     * Whether [pubkeyHex]'s entry carries the rejected marker for [keyType]:
     * Rust refused to sign with its stored private key as the private key of
     * the key of that type ([recordSignTimeRefusal]), and no entry has been
     * written for the key since.
     */
    internal suspend fun isPrivateKeyRejected(pubkeyHex: String, keyType: Int): Boolean =
        store.data.first()[privateKeyRejectedTypesKey(pubkeyHex)].namesKeyType(keyType)

    /**
     * The stored values of [pubkeyHex]'s entry exactly as written: the
     * encoded blob, its fingerprint, its alias tag, and its rejected marker
     * (a key type set). Tests only, to show an operation left an entry byte
     * for byte as it was.
     */
    @VisibleForTesting
    internal suspend fun privateKeyEntryForTesting(pubkeyHex: String): List<Any?> {
        val prefs = store.data.first()
        return listOf(
            prefs[privateKeyKey(pubkeyHex)],
            prefs[privateKeyFingerprintKey(pubkeyHex)],
            prefs[privateKeyAliasKey(pubkeyHex)],
            prefs[privateKeyRejectedTypesKey(pubkeyHex)],
        )
    }

    /**
     * The repair path's store (dashpay/platform#4060 finding 6): derive and
     * store [pubkeyHex]'s private key UNCONDITIONALLY, replacing whatever
     * entry exists, with no check of the stored entry first. Blob,
     * fingerprint, and alias tag are replaced in ONE atomic edit; ownership is
     * recorded like any store.
     *
     * [derive] is a native FFI call, so it runs outside [privateKeyMutex]
     * (see [withPrivateKeyExclusion]). This function does NOT zero the bytes
     * [derive] returns; the caller owns that on every path. The tombstone
     * check runs both before the derive (fail fast) and again under the
     * write lock (a deletion can win the race while deriving).
     *
     * Throws [WalletTombstonedException] if [ownerWalletId] was deleted.
     */
    suspend fun replacePrivateKey(
        pubkeyHex: String,
        ownerWalletId: ByteArray,
        derive: suspend () -> ByteArray,
    ) {
        privateKeyMutex.withLock { rejectIfTombstonedLocked(ownerWalletId) }
        val derived = derive()
        privateKeyMutex.withLock {
            rejectIfTombstonedLocked(ownerWalletId)
            storePrivateKeyEntryLocked(pubkeyHex, derived, ownerWalletId)
        }
    }

    /**
     * Encrypt-and-write [privateKey] for [pubkeyHex]; lock must already be
     * held. The encrypt resolves the EFFECTIVE write alias (the policy alias,
     * or its lockless DEVICE_BOUND degradation — see
     * [KeystoreManager.encryptForIdentityKeys]); blob, write-time key
     * fingerprint, and the producing-alias tag land in ONE atomic edit so
     * reads can route the decrypt to the exact alias that wrote the blob.
     * The same edit clears the entry's rejected marker, for every key type: a
     * verdict on the private key it replaces says nothing about this one.
     * Every write of a new entry comes here ([storePrivateKey],
     * [storeVerifiedPrivateKey], [replacePrivateKey], the last being the
     * repair's store); a re-encrypt of the same private key
     * ([migrateToPolicyAlias]) does not, and keeps the marker.
     */
    private suspend fun storePrivateKeyEntryLocked(
        pubkeyHex: String,
        privateKey: ByteArray,
        ownerWalletId: ByteArray?,
        forIdentityId: ByteArray? = null,
    ): String {
        val encrypted = encryptIdentityKeyOffDefectiveGate(privateKey)
        val blob = encrypted.blob
        val fingerprint = encrypted.keyFingerprint
        val alias = encrypted.alias
        val encoded = encode(blob)
        store.edit {
            it[privateKeyKey(pubkeyHex)] = encoded
            it[privateKeyFingerprintKey(pubkeyHex)] = fingerprint
            it[privateKeyAliasKey(pubkeyHex)] = alias
            it.removeVerdictMarkers(pubkeyHex)
            if (ownerWalletId != null) {
                val indexKey = ownerIndexKey(ownerWalletId.toHex())
                it[indexKey] = (it[indexKey] ?: emptySet()) + pubkeyHex.lowercase()
            }
            if (forIdentityId != null) {
                val storedFor = stringSetPreferencesKey(PRIVKEY_STORED_FOR_PREFIX + forIdentityId.toHex())
                it[storedFor] = (it[storedFor] ?: emptySet()) +
                    PendingIdentityKeyDelete(pubkeyHex, ownerWalletId).encode()
            }
        }
        return encoded
    }

    /**
     * Encrypt identity-key material, routing AROUND the lock-bound alias on a
     * device that has demonstrated the false-locked Keystore defect.
     *
     * Normally this is just [KeystoreManager.encryptForIdentityKeys] — the
     * policy alias, chosen by [KeySecurityPolicy]. Once the defect is on
     * record, a [KeySecurityPolicy.DEVICE_BOUND] write goes to
     * [KeystoreManager.KEYS_ALIAS_DEVICE_BOUND_UNBOUND] instead, because the
     * policy alias carries `setUnlockedDeviceRequired` and this device's
     * Keystore denies that gate for stretches of every unlock session —
     * which at signing time surfaces as MO-972 ("User not authenticated" on
     * a key with no auth window). The unbound alias keeps everything
     * DEVICE_BOUND actually promises: hardware-backed where the device
     * provides it, non-exportable, and never auth-gated.
     *
     * [KeySecurityPolicy.AUTH_GATED] is deliberately NOT redirected — see
     * [KeystoreManager.KEYS_ALIAS_DEVICE_BOUND_UNBOUND]. Its authentication
     * gate is the real control, and there is no evidence of a defective
     * device on that alias; it keeps failing honestly instead of quietly
     * shedding a gate.
     *
     * The producing alias rides back on the blob and is persisted per entry
     * (`privkeyalias.<pubkeyHex>`), so reads route to whichever alias
     * actually wrote each one and nothing already stored is invalidated.
     */
    private suspend fun encryptIdentityKeyOffDefectiveGate(
        privateKey: ByteArray,
    ): KeystoreManager.KeysAliasEncryptedBlob =
        if (keystore.keySecurityPolicy == KeySecurityPolicy.DEVICE_BOUND &&
            isMasterKeyLockBindingDefectObserved()
        ) {
            keystore.encryptForIdentityKeysAlias(
                KeystoreManager.KEYS_ALIAS_DEVICE_BOUND_UNBOUND,
                privateKey,
            )
        } else {
            keystore.encryptForIdentityKeys(privateKey)
        }

    /**
     * The RSA identity-keys alias recorded as having written [pubkeyHex]'s
     * blob (`privkeyalias.<pubkeyHex>`), falling back to the current policy
     * alias when the tag is missing (blobs written before the tag existed —
     * backward compatible) or names something that is not a policy alias
     * (never trusted: only the two RSA policy aliases are ever accepted as
     * decrypt targets).
     */
    private fun recordedKeysAliasFor(pubkeyHex: String, prefs: Preferences): String {
        val tagged = prefs[privateKeyAliasKey(pubkeyHex)]
        return if (tagged != null && KeystoreManager.isIdentityKeysAlias(tagged)) {
            tagged
        } else {
            keystore.keysAlias
        }
    }

    /**
     * Whether the stored blob for [pubkeyHex] is both structurally an RSA
     * blob and was encrypted under the [KeystoreManager.keysAlias] keypair
     * currently in the Keystore — see [KeystoreManager.keysAliasFingerprint].
     * A missing fingerprint (written before this check existed) is treated
     * as unusable rather than trusted, since a stale RSA-shaped blob is
     * indistinguishable from a current one by shape alone. Read-only: it uses
     * the non-generating [KeystoreManager.keysAliasFingerprintOrNull], so an
     * absent alias (e.g. just deleted by invalidation cleanup) returns `false`
     * without regenerating a keypair — a capability probe on the Rust signer
     * callback must never block that thread or mutate Keystore state.
     */
    private fun isCurrentKeysBlob(
        pubkeyHex: String,
        encoded: String,
        prefs: Preferences,
    ): Boolean {
        if (!keystore.isKeysBlobDecryptable(decode(encoded))) return false
        val fingerprint = prefs[privateKeyFingerprintKey(pubkeyHex)] ?: return false
        val alias = recordedKeysAliasFor(pubkeyHex, prefs)
        val current = keystore.keysAliasFingerprintOrNull(alias) ?: return false
        return fingerprint == current
    }

    /**
     * The wallet's durable owner-index entries — pubkey hexes of aliases
     * stored on its behalf (see [storePrivateKey]). Read-only snapshot;
     * call inside [withPrivateKeyExclusion] when it must be consistent
     * with a following delete.
     */
    suspend fun ownedPrivateKeyAliases(walletId: ByteArray): Set<String> =
        store.data.first()[ownerIndexKey(walletId.toHex())] ?: emptySet()

    /**
     * Decrypt the private key for [pubkeyHex] — the LAYERED retrieve ladder
     * (dashpay/platform#4060). Under [KeySecurityPolicy.AUTH_GATED] this
     * throws `UserNotAuthenticatedException` when the auth window expired —
     * the caller (KeystoreSigner) routes through [BiometricGate] and
     * retries; under [KeySecurityPolicy.DEVICE_BOUND] it never auth-gates.
     * Callers must zero the returned array after use.
     *
     * Ladder, in order:
     *  1. **Legacy AES-GCM** blob (non-empty IV) — shape-dispatch FIRST: the
     *     write-time fingerprint gate is NEVER applied to legacy blobs (they
     *     predate it, or carry a superseded key's fingerprint); the retained
     *     [KeystoreManager.KEYS_ALIAS] AES key recovers the value
     *     ([KeystoreManager.decryptLegacyKeysBlob]) and the entry is migrated
     *     to the policy alias. An absent legacy key → `null` (unrecoverable,
     *     the key-health/repair path takes over).
     *  2. **Empty-IV RSA, fingerprint fast path** — when the stored
     *     fingerprint matches the RECORDED alias's current key (a
     *     non-generating read; a blob written during a lockless
     *     AUTH_GATED→DEVICE_BOUND degradation carries its producing alias in
     *     the `privkeyalias.` tag), decrypt under that alias. A
     *     `KeyPermanentlyInvalidatedException` there has already run the
     *     generation-checked alias cleanup inside [KeystoreManager.decrypt]
     *     and RETHROWS — after the deletion the stored fingerprint can no
     *     longer match, so subsequent reads and the repair path re-DERIVE
     *     instead of trusting a stale certificate (the brick-loop fix). Any
     *     other unexpected crypto failure falls to the recovery ladder
     *     (defense in depth).
     *  3. **Recovery ladder** — a mismatching or missing fingerprint (or an
     *     absent/unprovisioned recorded alias) is a ROUTING signal, not an
     *     immediate `null`: pre-alias-split blobs carry the FORMER
     *     [KeystoreManager.KEYS_ALIAS] RSA key's fingerprint and must reach
     *     [KeystoreManager.decryptLegacyRsaKeysBlob]. The policy alias is
     *     never touched here (no OAEP attempt with an unrelated key, no
     *     keypair generation on a read). A wrong-key crypto failure is "not
     *     this key"; nothing opening the blob → `null` (re-derive signal).
     *
     * Recovered legacy values are re-encrypted under the current policy
     * alias and rewritten (see [migrateToPolicyAlias]), so subsequent reads
     * take the fast path. `UserNotAuthenticatedException` propagates from
     * every rung — a closed auth window is never a wrong-key signal.
     */
    suspend fun retrievePrivateKey(pubkeyHex: String): ByteArray? {
        val prefs = store.data.first()
        val encoded = prefs[privateKeyKey(pubkeyHex)] ?: return null
        return decryptPrivateKeyEntry(pubkeyHex, prefs, encoded, migrate = true)?.privateKey
    }

    /**
     * The [retrievePrivateKey] ladder over [encoded], the entry's blob as
     * read in [prefs] (whose fingerprint and alias tag route the decrypt).
     * With [migrate] a recovered legacy value, and a key kept behind a
     * defective lock gate, is re-encrypted and rewritten
     * ([migrateToPolicyAlias]); without it the entry is never rewritten, so
     * [checkStoredPrivateKey] reads a blob byte for byte as stored while Rust
     * checks it. The device-scoped false-locked record a denied read makes
     * ([recordLockBindingDefectFromDeniedRead]) is no rewrite of the entry
     * and is kept either way. Returns the private key with the blob the entry
     * holds after this read: [encoded], or the blob this read's rewrite
     * committed in its place.
     */
    private suspend fun decryptPrivateKeyEntry(
        pubkeyHex: String,
        prefs: Preferences,
        encoded: String,
        migrate: Boolean,
    ): PrivateKeyForSigning? {
        val blob = decode(encoded)
        if (keystore.isLegacyKeysBlob(blob)) {
            // Rung 1 — legacy AES-GCM blob: recover with the retained legacy
            // AES key (may throw UserNotAuthenticatedException — the legacy
            // key was auth-gated — which the signer handles exactly as the
            // RSA path), or null if that key is already gone (unrecoverable).
            val plain = keystore.decryptLegacyKeysBlob(blob) ?: return null
            val stored = if (migrate) migrateToPolicyAlias(pubkeyHex, plain, encoded) else null
            return PrivateKeyForSigning(plain, stored ?: encoded)
        }
        if (!keystore.isKeysBlobDecryptable(blob)) return null
        val recordedAlias = recordedKeysAliasFor(pubkeyHex, prefs)
        val storedFingerprint = prefs[privateKeyFingerprintKey(pubkeyHex)]
        val currentFingerprint = keystore.keysAliasFingerprintOrNull(recordedAlias)
        if (storedFingerprint != null && currentFingerprint != null &&
            storedFingerprint == currentFingerprint &&
            keystore.hasIdentityKeysKey(recordedAlias)
        ) {
            // Rung 2 — the blob is CURRENT under the recorded alias.
            //
            // TOCTOU window (pre-existing #4172 parity, accepted): the alias
            // can rotate between the fingerprint read above and this
            // decrypt. The stale decrypt then fails as a wrong-key crypto
            // error and falls to the recovery ladder below (→ null when no
            // former key opens it — a re-derive signal) — never stale
            // plaintext, and never an uncaught crypto exception.
            return try {
                val plain = retryingFalseLockedDenial(
                    operation = "retrievePrivateKey",
                    denied = "decrypt",
                    attempt = { keystore.decrypt(blob, alias = recordedAlias) },
                    onExhausted = { denial ->
                        recordLockBindingDefectFromDeniedRead("retrievePrivateKey", denial)
                    },
                )
                // A device that just proved its lock gate is defective must
                // stop keeping THIS key behind it. Re-encrypting under the
                // effective write alias (now the never-lock-bound one) is the
                // same best-effort, conditional rewrite the legacy migration
                // uses, so a failure simply retries on the next read.
                //
                // The decrypt has SUCCEEDED; the re-wrap decision below is
                // advisory, and it sits INSIDE an enclosing try whose
                // GeneralSecurityException arm is the wrong-key recovery
                // ladder. That arm exists to answer "did this alias write this
                // blob?" — a question already settled, in the affirmative, by
                // the decrypt that just returned [plain]. So a failure in the
                // decision must never reach it: isMasterKeyLockBindingDefectObserved
                // suspends on store.data.first() and probes the Keystore, and a
                // provider fault there is a GeneralSecurityException. Letting it
                // fall through routed an INTACT, successfully decrypted key into
                // recoverEmptyIvRsaBlob, which returns null when the legacy key
                // is absent — reported to the signer as "key unavailable".
                //
                //  - CancellationException: the caller only receives [plain] by
                //    RETURN, so scrub before propagating (never swallow it).
                //  - Any other failure of the decision: log, skip the re-wrap,
                //    return the key. The next read decides again.
                val shouldRewrap = try {
                    migrate &&
                        recordedAlias == KeystoreManager.KEYS_ALIAS_DEVICE_BOUND &&
                        isMasterKeyLockBindingDefectObserved()
                } catch (cancellation: CancellationException) {
                    plain.fill(0)
                    throw cancellation
                } catch (e: Exception) {
                    Log.w(
                        TAG,
                        "retrievePrivateKey: could not evaluate the re-wrap decision " +
                            "(defect-record lookup failed); returning the decrypted " +
                            "identity key without re-wrapping — the next read will retry",
                        e,
                    )
                    false
                }
                val rewrapped = if (shouldRewrap) {
                    // migrateToPolicyAlias scrubs on cancellation itself and keeps
                    // ordinary rewrite failures best-effort; this outer scrub is
                    // belt-and-braces for the ownership boundary.
                    try {
                        migrateToPolicyAlias(pubkeyHex, plain, encoded)
                    } catch (t: Throwable) {
                        plain.fill(0)
                        throw t
                    }
                } else {
                    null
                }
                PrivateKeyForSigning(plain, rewrapped ?: encoded)
            } catch (e: KeystoreDeviceLockedException) {
                // Retryable lock denial, NOT a wrong-key signal. It is a
                // GeneralSecurityException, so without this clause it would
                // fall into the recovery ladder below and end as `null` — a
                // spurious "re-derive this key" for a key that is perfectly
                // intact and readable as soon as the gate lets go.
                throw e
            } catch (e: UserNotAuthenticatedException) {
                throw e // closed auth window — prompt and retry, never recovery
            } catch (e: KeyPermanentlyInvalidatedException) {
                // KeystoreManager.decrypt already ran the generation-checked
                // alias deletion; the typed signal must escape so the signer
                // suppresses the biometric retry and the next write/repair
                // regenerates the alias.
                throw e
            } catch (e: GeneralSecurityException) {
                // Rotation race / provider quirk: fall through to the
                // recovery ladder rather than failing the read outright.
                recoverEmptyIvRsaBlob(pubkeyHex, blob, encoded, migrate)
            }
        }
        // Rung 3 — fingerprint mismatch/missing, or the recorded alias is
        // absent (e.g. just deleted by invalidation cleanup): do NOT touch
        // the policy alias; try the retained former KEYS_ALIAS RSA keypair.
        return recoverEmptyIvRsaBlob(pubkeyHex, blob, encoded, migrate)
    }

    /**
     * Rung-3 recovery of an empty-IV RSA blob: the retained former
     * pre-alias-split RSA keypair at [KeystoreManager.KEYS_ALIAS] either
     * opens it (→ migrate forward when [migrate], + return it with the blob
     * the entry then holds) or the blob is unrecoverable here (→ null, the
     * key-health/repair path takes over).
     */
    private suspend fun recoverEmptyIvRsaBlob(
        pubkeyHex: String,
        blob: KeystoreManager.EncryptedBlob,
        sourceEncoded: String,
        migrate: Boolean,
    ): PrivateKeyForSigning? {
        val recovered = tryFormerRsaRecovery(blob) ?: return null
        val stored = if (migrate) migrateToPolicyAlias(pubkeyHex, recovered, sourceEncoded) else null
        return PrivateKeyForSigning(recovered, stored ?: sourceEncoded)
    }

    /**
     * Attempt recovery of an empty-IV RSA blob with the retained former
     * pre-alias-split RSA keypair at [KeystoreManager.KEYS_ALIAS], converting a
     * wrong-key crypto failure to `null` ("not this key",
     * dashpay/platform#4060). [KeystoreManager.decryptLegacyRsaKeysBlob] returns
     * `null` when that key is absent and throws a JCE `BadPaddingException` when
     * the key is present but did not write the blob — presence alone is not proof
     * of origin, so that throw must be absorbed here rather than escaping
     * uncaught. `UserNotAuthenticatedException` is a closed-auth-window signal,
     * never a wrong key, so it propagates unchanged —
     * and `KeyPermanentlyInvalidatedException` must propagate too: it means the
     * retained former-RSA key EXISTS but was invalidated (lock-screen /
     * biometric change), which is not "not this key" — swallowing it to `null`
     * would hide the invalidation from the signer's classifier and the durable
     * repair seeding (the finding-3 hook) for pre-alias-split blobs.
     */
    private fun tryFormerRsaRecovery(blob: KeystoreManager.EncryptedBlob): ByteArray? =
        try {
            keystore.decryptLegacyRsaKeysBlob(blob)
        } catch (e: KeystoreDeviceLockedException) {
            // "The device is locked", never "not this key" — absorbing it to
            // null would report an intact blob unrecoverable.
            throw e
        } catch (e: UserNotAuthenticatedException) {
            throw e
        } catch (e: KeyPermanentlyInvalidatedException) {
            throw e
        } catch (e: GeneralSecurityException) {
            null
        }

    /**
     * Best-effort re-encrypt [plain] under the current effective policy
     * alias (a never-auth-gated public-key encrypt) and rewrite the stored
     * blob + fingerprint + alias tag, migrating a recovered legacy value
     * forward so subsequent reads take the fingerprint fast path. A rewrite
     * failure must not lose the value the caller just recovered, so this
     * stays best-effort (migration retries on the next read).
     *
     * The rewrite is CONDITIONAL on the entry still holding [sourceEncoded] —
     * the exact encoded blob the caller read and recovered. [retrievePrivateKey]
     * runs without [privateKeyMutex], so between its read and this rewrite a
     * wallet deletion can win [withPrivateKeyExclusion], sweep the alias plus
     * its owner-index entry, and cascade the Room rows; an unconditional edit
     * would then RESURRECT `privkey.<pubkeyHex>` as undiscoverable ciphertext
     * with no owner-index or database reference, violating removeWallet's
     * no-surviving-ciphertext guarantee (dashpay/platform#4060, finding
     * 1049be675782). DataStore serializes edits, so the still-present check and
     * the write commit atomically against the deletion's edit: if the deletion
     * (or any concurrent overwrite — e.g. a [storePrivateKey] racing in a newer
     * value) got there first, the migration is skipped; the caller still
     * returns the plaintext it legitimately recovered.
     *
     * The entry's rejected marker is deliberately left as it is: the rewrite
     * re-encrypts the same private key, so Rust's verdicts on it still hold.
     *
     * Returns the encoded blob the rewrite committed, or null when it wrote
     * nothing (the entry changed, or the rewrite failed), in which case the
     * entry still holds [sourceEncoded] unless another writer replaced it. A
     * signing read hands that blob on ([PrivateKeyForSigning.storedBlob]), so
     * a refusal of the key it decrypted is recorded against the entry the
     * read left ([recordSignTimeRefusal]).
     */
    private suspend fun migrateToPolicyAlias(
        pubkeyHex: String,
        plain: ByteArray,
        sourceEncoded: String,
    ): String? {
        try {
            // The EFFECTIVE write alias, not blindly the policy alias: on a
            // device with the false-locked defect on record that is the
            // never-lock-bound alias, which is what makes this the re-wrap
            // that gets a stranded key off the defective gate as well as the
            // forward-migration for a recovered legacy blob.
            val migrated = encryptIdentityKeyOffDefectiveGate(plain)
            val migratedEncoded = encode(migrated.blob)
            var rewritten = false
            store.edit {
                val key = privateKeyKey(pubkeyHex)
                rewritten = it[key] == sourceEncoded
                if (rewritten) {
                    it[key] = migratedEncoded
                    // Keep the write-time fingerprint + alias tag coherent
                    // with the re-encrypted blob, so [isCurrentKeysBlob] (the
                    // cheap capability check) and the read fast path
                    // recognize the migrated entry instead of re-deriving it.
                    it[privateKeyFingerprintKey(pubkeyHex)] = migrated.keyFingerprint
                    it[privateKeyAliasKey(pubkeyHex)] = migrated.alias
                }
            }
            // Only once the edit has committed: a failed commit throws above.
            return if (rewritten) migratedEncoded else null
        } catch (cancellation: CancellationException) {
            // NEVER swallow structured-concurrency cancellation: if the caller's
            // coroutine was cancelled during the encrypt / store.edit suspend
            // points, rethrow so the cancellation propagates. Only genuine
            // rewrite failures below stay best-effort (retry on the next read).
            //
            // Scrub first. Every caller hands us the plaintext it is about to
            // RETURN, and a cancellation here unwinds past that return, so the
            // owner never gets the chance to zero it — stranding a decrypted
            // identity key on the heap. The mnemonic re-wrap takes the same
            // precaution; doing it inside this helper covers all three callers
            // (legacy migration, recovery ladder, and the defective-gate
            // re-wrap) at once.
            plain.fill(0)
            throw cancellation
        } catch (_: Throwable) {
            // Best-effort: a rewrite failure must not lose the value the caller
            // just recovered — migration retries on the next read.
            return null
        }
    }

    suspend fun deletePrivateKey(pubkeyHex: String) {
        privateKeyMutex.withLock {
            store.edit {
                it.remove(privateKeyKey(pubkeyHex))
                it.remove(privateKeyFingerprintKey(pubkeyHex))
                it.remove(privateKeyAliasKey(pubkeyHex))
                it.removeVerdictMarkers(pubkeyHex)
            }
        }
    }

    /**
     * Remove every `privkey.<pubkeyHex>` entry in [pubkeyHexes] in ONE
     * DataStore `edit` — a single atomic commit, so either every alias is
     * removed or none are. The wallet-deletion sweep depends on this:
     * per-key deletes commit independently, and a failure between them
     * would leave a live wallet missing some of its signing keys.
     */
    suspend fun deletePrivateKeys(pubkeyHexes: Collection<String>) {
        privateKeyMutex.withLock { deletePrivateKeysLocked(pubkeyHexes) }
    }

    private suspend fun deletePrivateKeysLocked(
        pubkeyHexes: Collection<String>,
        alsoInSameCommit: ((MutablePreferences) -> Unit)? = null,
    ) {
        if (pubkeyHexes.isEmpty() && alsoInSameCommit == null) return
        val normalized = pubkeyHexes.map { it.lowercase() }.toSet()
        store.edit { prefs ->
            alsoInSameCommit?.invoke(prefs)
            for (pubkeyHex in normalized) {
                prefs.remove(privateKeyKey(pubkeyHex))
                prefs.remove(privateKeyFingerprintKey(pubkeyHex))
                prefs.remove(privateKeyAliasKey(pubkeyHex))
                prefs.removeVerdictMarkers(pubkeyHex)
            }
            // Keep every owner index, and every identity's record of the keys
            // stored for it, accurate in the same atomic commit: a deleted
            // alias must leave all their sets, or a later wallet deletion or
            // identity removal would "discover" a ghost.
            prefs.asMap().keys
                .filter {
                    it.name.startsWith(PRIVKEY_OWNERS_PREFIX) ||
                        it.name.startsWith(PRIVKEY_STORED_FOR_PREFIX)
                }
                .forEach { prefKey ->
                    val setKey = stringSetPreferencesKey(prefKey.name)
                    val current = prefs[setKey] ?: return@forEach
                    val next = current.filterTo(mutableSetOf()) {
                        PendingIdentityKeyDelete.decode(it).aliasHex !in normalized
                    }
                    if (next.size != current.size) {
                        if (next.isEmpty()) prefs.remove(setKey) else prefs[setKey] = next
                    }
                }
        }
    }

    suspend fun hasPrivateKey(pubkeyHex: String): Boolean =
        store.data.first().contains(privateKeyKey(pubkeyHex))

    /**
     * CHEAP signing-capability check: whether the blob stored for
     * [pubkeyHex] is plausibly recoverable by [retrievePrivateKey]. It never
     * decrypts, prompts, or generates a keypair (an absent alias just
     * returns `false`) — [KeystoreSigner.canSignWith] runs this under
     * `runBlocking` on a Rust callback thread, which must not block on
     * Keystore crypto or mutate Keystore state.
     *
     * Structure mirrors the retrieve ladder with PRESENCE checks in place of
     * decrypts: a legacy AES blob is signable iff the retained legacy AES
     * key still exists; a current-fingerprint RSA blob (under its recorded
     * alias) is signable; any other RSA-shaped blob is signable iff the
     * former [KeystoreManager.KEYS_ALIAS] RSA key survives (the recovery
     * ladder can then still open it — optimistic, disproved only by the
     * real-decrypt [probeIdentityKeyRecoverability], which is deliberately
     * NOT reachable from here).
     *
     * This form names no key type, so an entry carrying the rejected marker
     * for ANY key type is never decryptable here, whatever its shape. A
     * caller that knows the key's type asks
     * [isPrivateKeyDecryptable] with it instead, as the signer does.
     */
    suspend fun isPrivateKeyDecryptable(pubkeyHex: String): Boolean =
        isPrivateKeyDecryptableIn(store.data.first(), pubkeyHex, keyType = null)

    /**
     * [isPrivateKeyDecryptable] for the key of [keyType] whose data
     * [pubkeyHex] names: an entry carrying the rejected marker for [keyType]
     * is never decryptable here, whatever its shape. Rust answered its
     * private key is not the private key of that type's key when signing
     * with it ([recordSignTimeRefusal]), and signing with it fails, so the
     * signer ([KeystoreSigner.canSignWith]) must not claim it can sign. A refusal recorded for another key type with the same data
     * does not count: the entry may well hold this type's private key. An
     * entry the persist path could not check is still offered for signing,
     * where Rust checks it. The restart reconstruction does not ask this; it
     * reads each identity key's own refusal record and asks
     * [isStoredCopyDecryptable].
     */
    suspend fun isPrivateKeyDecryptable(pubkeyHex: String, keyType: Int): Boolean =
        isPrivateKeyDecryptableIn(store.data.first(), pubkeyHex, keyType)

    /**
     * The same CHEAP capability check as [isPrivateKeyDecryptable] (no
     * decrypt, no prompt, no key generation), asking only about the stored
     * copy itself: whether an entry is stored for [pubkeyHex] and is
     * plausibly recoverable by [retrievePrivateKey], not stranded by a
     * replaced Keystore key. It does NOT consult the rejected marker
     * (`privkeyrejectedtypes.<pubkeyHex>`) for any key type.
     *
     * The restart reconstruction of pending repairs
     * (`PlatformWalletPersistenceHandler.reconstructPendingIdentityKeysFromPersistence`)
     * asks this: whether Rust refused a stored copy as an identity key's
     * private key is that key's own record on its `public_keys` row, which
     * outlives a write of the shared copy for another key with the same data
     * (a write that clears this storage's marker). The signer asks
     * [isPrivateKeyDecryptable] for the type it signs as, which does honor
     * the marker.
     */
    internal suspend fun isStoredCopyDecryptable(pubkeyHex: String): Boolean =
        isStoredCopyDecryptableIn(store.data.first(), pubkeyHex)

    /**
     * The body of [isPrivateKeyDecryptable] over [prefs]; a null [keyType]
     * counts every key type's rejected marker.
     */
    private fun isPrivateKeyDecryptableIn(prefs: Preferences, pubkeyHex: String, keyType: Int?): Boolean {
        if (prefs[privateKeyRejectedTypesKey(pubkeyHex)].namesKeyType(keyType)) return false
        return isStoredCopyDecryptableIn(prefs, pubkeyHex)
    }

    /** The body of [isStoredCopyDecryptable] over [prefs]: the copy's shape and Keystore key only. */
    private fun isStoredCopyDecryptableIn(prefs: Preferences, pubkeyHex: String): Boolean {
        val encoded = prefs[privateKeyKey(pubkeyHex)] ?: return false
        val blob = decode(encoded)
        return when {
            keystore.isLegacyKeysBlob(blob) -> keystore.hasLegacyKeysKey()
            !keystore.isKeysBlobDecryptable(blob) -> false
            isCurrentKeysBlob(pubkeyHex, encoded, prefs) -> true
            // Former-RSA blobs are recoverable via the retrieve ladder as
            // long as the retained legacy RSA key survives — presence only.
            else -> keystore.hasLegacyRsaKeysKey()
        }
    }

    /**
     * PROBING key-health check: whether the blob stored for [pubkeyHex] can
     * ACTUALLY be recovered. This probes the same candidate keys
     * [retrievePrivateKey] would use and returns true only when a present key
     * really opens the blob — NOT a bare key-presence check, which reported a
     * stranded/sibling-alias blob "healthy" merely because an unrelated key of
     * the right shape existed (dashpay/platform#4060, finding e17e265dc680),
     * so `WalletKeyHealthSheet` never offered the re-derive/repair path this
     * check exists to drive. Deliberately SEPARATE from the cheap
     * [isPrivateKeyDecryptable]: real decrypts are far too heavy for the
     * signer's synchronous `canSignWith` callback thread — callers are the
     * key-health UI and the repair verification, never a signing path.
     *
     * The probe never prompts: [KeystoreManager.decrypt] /
     * [KeystoreManager.decryptLegacyRsaKeysBlob] / [KeystoreManager.decryptLegacyKeysBlob]
     * are bare Cipher operations — the biometric prompt is driven only by
     * `KeystoreSigner`/`BiometricGate`, never here. An auth-gated key whose auth
     * window is closed therefore throws `UserNotAuthenticatedException` (rather
     * than showing UI), which counts as RECOVERABLE: the key is present and the
     * value would recover after the user authenticates, so a health check must
     * not report it strandable. Only a wrong-key crypto failure (BadPadding /
     * AEAD tag) or an absent key yields "not recoverable". Recovered plaintext
     * is scrubbed immediately — a health check must not leave key bytes on the
     * heap.
     *
     *  - **Legacy AES-GCM** blob (non-empty IV): probe [KeystoreManager.decryptLegacyKeysBlob].
     *  - **Empty-IV RSA** blob: first let a prompt-free DEVICE_BOUND sibling
     *    DISPROVE ownership (see below — skipped when the blob's recorded
     *    alias IS the DEVICE_BOUND alias, where the sibling legitimately owns
     *    it), then probe the recorded alias (only if provisioned — an
     *    unprovisioned alias can't have written it), then the retained former
     *    KEYS_ALIAS RSA keypair. A structurally non-RSA blob is not
     *    recoverable.
     *
     * **AUTH_GATED residual (dashpay/platform#4060, finding b80a15c93339).** A
     * locked auth-gated alias throws `UserNotAuthenticatedException` at
     * `cipher.init` — before the ciphertext is examined — so a bare catch cannot
     * tell a locked *legitimate owner* from a locked *wrong* alias, and would
     * mis-report a sibling-written blob as recoverable. The prompt-free
     * DEVICE_BOUND sibling ([KeystoreManager.opensUnderNonGatedDeviceBoundSibling])
     * resolves the common case: if that non-gated sibling opens an
     * un-tagged blob, the current (auth-gated) policy alias does NOT own it,
     * and since [retrievePrivateKey] never falls back to an un-tagged sibling
     * the blob is genuinely strandable → `false` (drives the re-derive/repair
     * path). The irreducible residual is the symmetric one — a locked
     * auth-gated FORMER RSA key at KEYS_ALIAS whose ownership can't be
     * disproved prompt-free: it is still reported recoverable until the first
     * real unlock surfaces the BadPadding, at which point
     * [retrievePrivateKey]'s fallback→null drives the same repair.
     *
     * An entry carrying the rejected marker is not recoverable, however well
     * it decrypts: what it holds is not the key's private key
     * ([recordSignTimeRefusal]), so the key-health sheet offers the repair,
     * whose forced store writes a new entry and clears the marker. This form
     * names no key type, so a refusal recorded for ANY key type counts; a
     * caller that knows the key's type asks [probeIdentityKeyRecoverability]
     * with it instead.
     */
    suspend fun probeIdentityKeyRecoverability(pubkeyHex: String): Boolean =
        probeIdentityKeyRecoverabilityFor(pubkeyHex, keyType = null)

    /**
     * [probeIdentityKeyRecoverability] for the key of [keyType] whose data
     * [pubkeyHex] names: only a refusal recorded for [keyType] makes the
     * entry unrecoverable, not one recorded for another key type with the
     * same data.
     */
    suspend fun probeIdentityKeyRecoverability(pubkeyHex: String, keyType: Int): Boolean =
        probeIdentityKeyRecoverabilityFor(pubkeyHex, keyType)

    private suspend fun probeIdentityKeyRecoverabilityFor(pubkeyHex: String, keyType: Int?): Boolean {
        val prefs = store.data.first()
        val encoded = prefs[privateKeyKey(pubkeyHex)] ?: return false
        if (prefs[privateKeyRejectedTypesKey(pubkeyHex)].namesKeyType(keyType)) return false
        val blob = decode(encoded)
        if (keystore.isLegacyKeysBlob(blob)) {
            return probeOpensBlob { keystore.decryptLegacyKeysBlob(blob) }
        }
        if (!keystore.isKeysBlobDecryptable(blob)) return false
        val recordedAlias = recordedKeysAliasFor(pubkeyHex, prefs)
        // A prompt-free sibling proves an un-tagged blob belongs to the
        // non-gated DEVICE_BOUND alias, not the (possibly locked) auth-gated
        // alias the retrieve ladder would target — and retrieve never tries
        // the sibling for such a blob — so it is unrecoverable here (finding
        // b80a15c93339). When the blob is TAGGED as DEVICE_BOUND the sibling
        // is its recorded owner and the normal probe below covers it.
        if (recordedAlias != KeystoreManager.KEYS_ALIAS_DEVICE_BOUND &&
            keystore.opensUnderNonGatedDeviceBoundSibling(blob)
        ) {
            return false
        }
        // A closed auth window (UserNotAuthenticatedException, thrown at
        // cipher.init BEFORE the ciphertext is examined) proves nothing
        // about ownership. Count it as recoverable ONLY while the stored
        // write-time fingerprint still matches the recorded alias's CURRENT
        // key — a prompt-free disproof of the replaced-alias case: after a
        // Keystore loss + regeneration, the fresh auth-gated key's window is
        // closed almost always (it is only ever open ~AUTH_VALIDITY_SECONDS
        // after an auth), so without the fingerprint gate the probe would
        // report a blob that key can never open as "healthy" and the
        // key-health sheet would offer no repair while pendingIdentityKeys
        // simultaneously lists the same key (#4060 round-2 finding).
        val storedFingerprint = prefs[privateKeyFingerprintKey(pubkeyHex)]
        val unaeProvesRecoverable = storedFingerprint != null &&
            storedFingerprint == keystore.keysAliasFingerprintOrNull(recordedAlias)
        // The legacy rung needs its OWN ownership evidence, for the same reason
        // the policy rung above does. The retained former keypair at
        // [KeystoreManager.KEYS_ALIAS] is auth-gated, so a closed window throws
        // `UserNotAuthenticatedException` at cipher.init — before the ciphertext
        // is examined — and a bare default of `true` would vouch for a blob that
        // key does not own. After the alias has been regenerated, that reported a
        // stale blob as healthy and suppressed the re-derive the key-health sheet
        // exists to offer. Pre-alias-split blobs carry the FORMER key's
        // fingerprint (see [retrievePrivateKey]'s rung 3), so comparing against
        // that alias's current certificate is exactly the ownership test; a blob
        // predating fingerprint recording has no evidence and is treated as
        // strandable, which errs toward offering a repair for a key that is
        // deterministically re-derivable anyway.
        val legacyRsaProvesRecoverable = storedFingerprint != null &&
            storedFingerprint == keystore.keysAliasFingerprintOrNull(KeystoreManager.KEYS_ALIAS)
        return (
            keystore.hasIdentityKeysKey(recordedAlias) &&
                probeOpensBlob(unaeProvesRecoverable) { keystore.decrypt(blob, recordedAlias) }
            ) ||
            (
                keystore.hasLegacyRsaKeysKey() &&
                    probeOpensBlob(legacyRsaProvesRecoverable) {
                        keystore.decryptLegacyRsaKeysBlob(blob)
                    }
                )
    }

    /**
     * True iff [decrypt] recovers the blob with a PRESENT key (plaintext
     * scrubbed immediately), or the key is auth-gated with a closed window
     * (`UserNotAuthenticatedException`) AND [unaeProvesRecoverable] — the
     * caller's prompt-free evidence that the gated key actually owns the
     * blob (the stored write-time fingerprint matches the alias's current
     * key). UNAE is thrown at `cipher.init`, before the ciphertext is
     * examined, so without that evidence a locked REPLACEMENT key would be
     * indistinguishable from a locked legitimate owner. A wrong-key crypto
     * failure or an absent key (`null`) is false. Prompt-free by
     * construction — see [probeIdentityKeyRecoverability]. Used only by the
     * non-prompting key-health probe, never on a signing path.
     */
    private fun probeOpensBlob(
        unaeProvesRecoverable: Boolean = true,
        decrypt: () -> ByteArray?,
    ): Boolean =
        try {
            val plain = decrypt()
            if (plain != null) {
                plain.fill(0)
                true
            } else {
                false
            }
        } catch (_: KeystoreDeviceLockedException) {
            // Same epistemic status as UNAE, so it obeys the same flag. A
            // device-locked denial is thrown at `cipher.init`, BEFORE the
            // ciphertext is examined, so it says the gate is shut and nothing
            // about whether this alias actually wrote the blob. When the
            // caller has independent proof of ownership (the stored
            // fingerprint matches the recorded alias) the key really is intact
            // behind a shut gate — recoverable. When it does not, returning
            // true would report a blob belonging to a REPLACED key as healthy
            // and suppress the re-derive the key-health sheet must offer.
            unaeProvesRecoverable
        } catch (_: UserNotAuthenticatedException) {
            unaeProvesRecoverable
        } catch (e: GeneralSecurityException) {
            false
        }

    /** All entry names (masked listing for the Keystore Explorer screen). */
    suspend fun listEntryNames(): List<String> =
        store.data.first().asMap().keys.map { it.name }.sorted()

    suspend fun deleteAll() {
        // Clears privkey.* entries too — take the same exclusion as the
        // targeted mutators so it can't interleave with a compound sweep.
        // [MASTER_LOCK_DEFECT_KEY] goes with it: the record is scoped to
        // THIS store, and re-deriving it costs one false-locked retry
        // schedule (~2s) on the next mnemonic write, which a wiped store
        // always has ahead of it. Carving it out instead would make a full
        // wipe unable to restore a clean slate — including between tests.
        privateKeyMutex.withLock {
            store.edit { it.clear() }
        }
        forgetAllHeldMnemonics()
    }

    private fun mnemonicKey(walletId: ByteArray) =
        stringPreferencesKey(MNEMONIC_PREFIX + walletId.toHex())

    private fun passphraseKey(walletId: ByteArray) =
        stringPreferencesKey(PASSPHRASE_PREFIX + walletId.toHex())

    private fun passphraseAliasKey(walletId: ByteArray) =
        stringPreferencesKey(PASSPHRASE_ALIAS_PREFIX + walletId.toHex())

    private fun metadataKey(walletId: ByteArray) =
        stringPreferencesKey(METADATA_PREFIX + walletId.toHex())

    private fun mnemonicAliasKey(walletId: ByteArray) =
        stringPreferencesKey(MNEMONIC_ALIAS_PREFIX + walletId.toHex())

    private fun wrappingKeyKey(walletId: ByteArray) =
        stringPreferencesKey(WRAPPING_KEY_PREFIX + walletId.toHex())

    private fun wrappingKeyAliasKey(walletId: ByteArray) =
        stringPreferencesKey(WRAPPING_KEY_ALIAS_PREFIX + walletId.toHex())

    private fun privateKeyKey(pubkeyHex: String) =
        stringPreferencesKey(PRIVKEY_PREFIX + pubkeyHex.lowercase())

    private fun privateKeyFingerprintKey(pubkeyHex: String) =
        stringPreferencesKey(PRIVKEY_FINGERPRINT_PREFIX + pubkeyHex.lowercase())

    private fun privateKeyAliasKey(pubkeyHex: String) =
        stringPreferencesKey(PRIVKEY_ALIAS_PREFIX + pubkeyHex.lowercase())

    private fun privateKeyRejectedTypesKey(pubkeyHex: String) =
        stringSetPreferencesKey(PRIVKEY_REJECTED_TYPES_PREFIX + pubkeyHex.lowercase())

    /**
     * Whether this key type set (a verdict marker's value) names [keyType],
     * or any key type when [keyType] is null.
     */
    private fun Set<String>?.namesKeyType(keyType: Int?): Boolean = when {
        this == null -> false
        keyType == null -> isNotEmpty()
        else -> keyType.toString() in this
    }

    private fun ownerIndexKey(walletIdHex: String) =
        stringSetPreferencesKey(PRIVKEY_OWNERS_PREFIX + walletIdHex.lowercase())

    private fun encode(blob: KeystoreManager.EncryptedBlob): String =
        Base64.getEncoder().encodeToString(blob.encode())

    private fun decode(value: String): KeystoreManager.EncryptedBlob =
        KeystoreManager.EncryptedBlob.decode(Base64.getDecoder().decode(value))

    private companion object {
        const val MNEMONIC_PREFIX = "mnemonic."

        /**
         * Per-wallet record of the AES alias that produced the mnemonic
         * blob (`mnemonicalias.<walletIdHex>`), written atomically with the
         * blob. Routes reads to the exact producing alias after the
         * false-locked degradation moves writes to
         * [KeystoreManager.MASTER_ALIAS_UNBOUND]; a missing tag means the
         * lock-bound [KeystoreManager.MASTER_ALIAS] (every blob written
         * before the tag existed). The `privkeyalias.` discipline, applied
         * to mnemonics.
         */
        const val MNEMONIC_ALIAS_PREFIX = "mnemonicalias."

        /**
         * Per-wallet BIP-39 passphrase blob (`passphrase.<walletIdHex>`), for
         * a wallet stored with one, written and removed in the same edit as
         * the mnemonic blob (see [storeMnemonic]). The Swift
         * `wallet.passphrase.` item.
         */
        const val PASSPHRASE_PREFIX = "passphrase."

        /**
         * The producing alias of the passphrase blob
         * (`passphrasealias.<walletIdHex>`), as [MNEMONIC_ALIAS_PREFIX] is the
         * mnemonic blob's: the same alias when they are written, and each
         * moved to the unbound alias by its own re-wrap.
         */
        const val PASSPHRASE_ALIAS_PREFIX = "passphrasealias."

        /**
         * Per-wallet key exchange wrapping key (`keyexchangekey.<walletIdHex>`)
         * and the AES alias that encrypted it (`keyexchangekeyalias.`), written
         * in one edit.
         */
        const val WRAPPING_KEY_PREFIX = "keyexchangekey."
        const val WRAPPING_KEY_ALIAS_PREFIX = "keyexchangekeyalias."

        /** Per-wallet [WalletMetadata] JSON (`metadata.<walletIdHex>`), the Swift `wallet.metadata.` item. */
        const val METADATA_PREFIX = "metadata."
        const val PRIVKEY_PREFIX = "privkey."

        /** Per-alias [KeystoreManager.keysAliasFingerprint] snapshot, taken at write time. */
        const val PRIVKEY_FINGERPRINT_PREFIX = "privkeyfp."

        /**
         * Per-blob record of the RSA identity-keys alias that produced the
         * ciphertext (`privkeyalias.<pubkeyHex>`), written atomically with the
         * blob. Routes reads to the exact producing alias after a lockless
         * AUTH_GATED→DEVICE_BOUND write degradation (dashpay/platform#4060);
         * a missing tag means "the current policy alias" (blobs written
         * before the tag existed).
         */
        const val PRIVKEY_ALIAS_PREFIX = "privkeyalias."

        /** Durable wallet → alias-hex-set owner index (string-set entries). */
        const val PRIVKEY_OWNERS_PREFIX = "privkeyowners."

        /**
         * Per-identity index of the keys stored for an update of that identity
         * (`privkeystoredfor.<identityIdHex>`): a set of
         * [PendingIdentityKeyDelete] entries, the alias with its owning wallet.
         * See [storePrivateKey].
         */
        const val PRIVKEY_STORED_FOR_PREFIX = "privkeystoredfor."

        /**
         * Per-entry record of the key types for which Rust answered the
         * stored private key is not the key's
         * (`privkeyrejectedtypes.<pubkeyHex>`, a set of key type numbers),
         * added to by [checkStoredPrivateKey] and [recordSignTimeRefusal] and
         * cleared by every write of a new entry and every delete. Kept apart from the blob so the
         * ciphertext stays while every usability probe asking for one of
         * those types refuses it. Scoped by key type because keys of
         * different types can hold the same data, and so share the entry.
         */
        const val PRIVKEY_REJECTED_TYPES_PREFIX = "privkeyrejectedtypes."

        /**
         * How often [checkStoredPrivateKey] checks an entry: once, and once
         * more when the entry was rewritten while it was checked. The check
         * never rewrites the entry itself; a concurrent writer can (a store
         * of a new key, or a signing read migrating a legacy blob forward),
         * and the verdict is recorded only for the blob that was checked.
         */
        const val STORED_KEY_CHECK_ATTEMPTS = 2

        /** Identity-key aliases an identity removal has yet to delete. */
        private val PENDING_IDENTITY_KEY_DELETES =
            stringSetPreferencesKey("pendingidentitykeydeletes")

        fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }

        /**
         * A prompt-free probe of whether the device currently has a secure lock
         * screen (`KeyguardManager.isDeviceSecure`), captured against the
         * application context so it re-reads live state at each key generation
         * (a lock can be added/removed at any time). Handed to [KeystoreManager]
         * so it can degrade the lock-screen-bound key-gen parameters when no
         * lock is configured — the wallet must work without a screen lock
         * (dashpay/platform#4060).
         */
        fun deviceSecureProbe(context: Context): () -> Boolean {
            val appContext = context.applicationContext
            return {
                (appContext.getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager)
                    ?.isDeviceSecure == true
            }
        }

        /**
         * A prompt-free sampler of `KeyguardManager`'s CURRENT lock state
         * (`isDeviceLocked` / `isKeyguardLocked`), captured against the
         * application context like [deviceSecureProbe] so each call reads
         * live state. Handed to [KeystoreManager] so a device-locked
         * Keystore denial can record — at throw time — whether the OS
         * agreed the device was locked, separating a genuine lock from the
         * false-locked Keystore2 defect (see
         * [KeystoreDeviceLockedException]). A missing KeyguardManager
         * samples as unlocked.
         */
        fun deviceLockStateProbe(context: Context): () -> DeviceLockState {
            val appContext = context.applicationContext
            return {
                val keyguard =
                    appContext.getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
                DeviceLockState(
                    isDeviceLocked = keyguard?.isDeviceLocked == true,
                    isKeyguardLocked = keyguard?.isKeyguardLocked == true,
                )
            }
        }

        /**
         * Backoff schedule for [storeMnemonic]'s FALSE-LOCKED retry (the
         * Keystore denied the master-alias encrypt as device-locked while
         * `KeyguardManager` reported the device unlocked): 3 retries,
         * ~2s total. Genuinely-locked denials never retry.
         */
        private val DEVICE_FALSE_LOCKED_RETRY_DELAYS_MS = longArrayOf(250, 750, 1000)

        /**
         * Durable device-scoped record that the false-locked Keystore
         * defect was demonstrated here — a lock-bound master-alias denial
         * that outlasted the full [DEVICE_FALSE_LOCKED_RETRY_DELAYS_MS]
         * schedule while `KeyguardManager` reported the device unlocked.
         * Set by [storeMnemonic]'s heal path atomically with the first
         * [KeystoreManager.MASTER_ALIAS_UNBOUND] blob; never cleared. Read
         * via [isMasterKeyLockBindingDefectObserved].
         */
        private val MASTER_LOCK_DEFECT_KEY = booleanPreferencesKey("masterkeylockdefect")

        private const val TAG = "WalletStorage"
    }
}

/**
 * One identity-key alias to delete once nothing needs it, with the wallet that
 * owned the removed identity (null for an identity with no wallet link). See
 * [WalletStorage.PrivateKeyExclusion.recordPendingIdentityKeyDeletes].
 */
class PendingIdentityKeyDelete(aliasHex: String, val walletId: ByteArray?) {
    /** Lowercase hex of the alias (public key or HASH160). */
    val aliasHex: String = aliasHex.lowercase()

    internal fun encode(): String =
        if (walletId == null) aliasHex else "$aliasHex@${walletId.joinToString("") { "%02x".format(it) }}"

    override fun equals(other: Any?): Boolean =
        other is PendingIdentityKeyDelete && other.encode() == encode()

    override fun hashCode(): Int = encode().hashCode()

    override fun toString(): String = "PendingIdentityKeyDelete(${encode()})"

    internal companion object {
        fun decode(entry: String): PendingIdentityKeyDelete {
            val at = entry.indexOf('@')
            if (at < 0) return PendingIdentityKeyDelete(entry, null)
            val walletHex = entry.substring(at + 1)
            return PendingIdentityKeyDelete(
                entry.substring(0, at),
                ByteArray(walletHex.length / 2) { walletHex.substring(it * 2, it * 2 + 2).toInt(16).toByte() },
            )
        }
    }
}

/**
 * A wallet's mnemonic and BIP-39 passphrase (`null` for none) as UTF-8 bytes,
 * from [WalletStorage.retrieveSeedSecretsUtf8]. Whoever owns it wipes both
 * with [wipe].
 */
class SeedSecretsUtf8 internal constructor(
    val mnemonicUtf8: ByteArray,
    val passphraseUtf8: ByteArray?,
) {
    internal fun copy() = SeedSecretsUtf8(mnemonicUtf8.copyOf(), passphraseUtf8?.copyOf())

    /** Zero both arrays. */
    fun wipe() {
        mnemonicUtf8.fill(0)
        passphraseUtf8?.fill(0)
    }
}

/**
 * The UTF-8 bytes of [text], refusing malformed UTF-16 (an unpaired surrogate)
 * with [IllegalArgumentException] instead of substituting replacement bytes:
 * the bytes of another secret than the one typed. The JNI read of a `String`
 * secret refuses the same input, so every API answers it alike.
 */
internal fun strictUtf8(text: String, what: String): ByteArray = try {
    text.encodeToByteArray(throwOnInvalidSequence = true)
} catch (e: CharacterCodingException) {
    throw IllegalArgumentException("$what is not well-formed UTF-16 text", e)
}

/**
 * [strictUtf8] of a mnemonic and its passphrase (`null` or empty for none).
 * The caller owns both arrays; when the passphrase is refused, the mnemonic's
 * bytes are wiped before the error propagates.
 */
internal fun strictSeedSecretsUtf8(mnemonic: String, passphrase: String?): Pair<ByteArray, ByteArray?> {
    val mnemonicUtf8 = strictUtf8(mnemonic, "mnemonic")
    val passphraseUtf8 = try {
        passphrase?.takeIf { it.isNotEmpty() }?.let { strictUtf8(it, "passphrase") }
    } catch (e: IllegalArgumentException) {
        mnemonicUtf8.fill(0)
        throw e
    }
    return mnemonicUtf8 to passphraseUtf8
}
