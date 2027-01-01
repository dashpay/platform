package org.dashfoundation.dashsdk.identity

import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.IdentityKeyLimitsNative
import org.dashfoundation.dashsdk.ffi.TransactionsNative

/**
 * DPP identity public-key type — Kotlin mirror of the Swift `KeyType`
 * (`SwiftDashSDK/DPP/DPPIdentity.swift`). [ffiValue] discriminants match the
 * rs-dpp `KeyType` enum.
 */
enum class KeyType(val ffiValue: Int) {
    ECDSA_SECP256K1(0),
    BLS12_381(1),
    ECDSA_HASH160(2),
    BIP13_SCRIPT_HASH(3),
    EDDSA_25519_HASH160(4),

    /**
     * Post-quantum ML-DSA-65 signing key (FIPS 204), from protocol version 16.
     * Its private key is a 32-byte seed. The wallet derives it from its seed
     * (Rust's hardened tree) and signs with the stored private key, through
     * Rust.
     */
    ML_DSA_65(5),

    /**
     * Post-quantum ML-KEM-768 key to encrypt to (FIPS 203), from protocol
     * version 16. Its data is the 1,184-byte encapsulation key and its
     * private key the 64-byte seed. It signs nothing and is registered for
     * ENCRYPTION or DECRYPTION only. The wallet derives it from its seed
     * (Rust's hardened tree) and stores its private key.
     */
    ML_KEM_768(6),

    /**
     * Post-quantum ML-KEM-1024 key to encrypt to (FIPS 203), from protocol
     * version 16. Its data is the 1,568-byte encapsulation key and its
     * private key the 64-byte seed. Same rules as [ML_KEM_768].
     */
    ML_KEM_1024(7),

    /**
     * Post-quantum SLH-DSA-SHA2-128s signing key (FIPS 205, hash-based), from
     * protocol version 16. Its data is the 32-byte public key and each of its
     * signatures is 7,856 bytes. The wallet derives it from its seed (Rust's
     * hardened tree) and signs with the stored private key (its 32-byte
     * seed), through Rust.
     */
    SLH_DSA_SHA2_128S(8),

    /**
     * The hashed form of [ML_DSA_65], from protocol version 16. Its data is
     * the 32-byte SHA-256 of the 1,952-byte ML-DSA-65 public key, and a
     * signature carries the public key in front of the signature, 5,261 bytes.
     * The wallet derives it from its seed (Rust's hardened tree) and signs
     * with the stored private key (the seed of the ML-DSA-65 key pair),
     * through Rust.
     */
    ML_DSA_65_HASH256(9),

    /**
     * ECDSA on NIST P-384 with SHA-384, from protocol version 16, an
     * AUTHENTICATION key only. Its data is the 49-byte compressed public key,
     * its private key the 48-byte scalar, and each of its signatures is
     * 96 bytes (`r || s`). The wallet derives it from its seed (Rust's P-384
     * tree) and signs with the stored private key, through Rust. The key
     * that signs an identity's key exchanges is of this type.
     */
    ECDSA_P384(10),

    /**
     * Post-quantum composite of [ML_DSA_65] and [ECDSA_P384] (RFC 10073), from
     * protocol version 16; a signature is valid only when both halves verify.
     * Allowed for every signing purpose at the security levels Platform gives
     * that purpose (TRANSFER at CRITICAL only), never ENCRYPTION or
     * DECRYPTION; the type of a new identity's MASTER key. Its data is the
     * 2,001-byte public key (the 1,952-byte ML-DSA-65 key, then the 49-byte
     * compressed P-384 point), its private key 80 bytes (the 32-byte ML-DSA-65
     * seed, then the 48-byte P-384 scalar), and each of its signatures is
     * 3,405 bytes. The wallet derives it from its seed and signs with the
     * stored private key, through Rust.
     */
    ML_DSA_65_ECDSA_P384(11),

    /**
     * Post-quantum ML-DSA-44 signing key (FIPS 204), the smaller parameter set
     * beside [ML_DSA_65], from protocol version 16. Allowed wherever
     * [ML_DSA_65] is. Its data is the 1,312-byte public key, its private key
     * a 32-byte seed, and each of its signatures is 2,420 bytes. The wallet
     * derives it from its seed (Rust's hardened tree) and signs with the
     * stored private key, through Rust.
     */
    ML_DSA_44(12),

    /**
     * Post-quantum composite key to encrypt to, of ML-KEM-768 and a P-384 key
     * exchange (`id-MLKEM768-ECDH-P384-SHA3-256` of the IETF Composite ML-KEM
     * specification), from protocol version 16; the secret it shares stays
     * hidden while either scheme holds. Its data is 1,233 bytes (the
     * 1,184-byte ML-KEM-768 encapsulation key, then the 49-byte compressed
     * P-384 point) and its private key 112 bytes (the 64-byte ML-KEM seed,
     * then the 48-byte P-384 scalar). Same rules as [ML_KEM_768]: it signs
     * nothing and is registered for ENCRYPTION or DECRYPTION only. The wallet
     * derives it from its seed (Rust's hardened tree) and stores its private
     * key.
     */
    ML_KEM_768_ECDH_P384(13),

    /**
     * The hashed form of [ML_DSA_65_ECDSA_P384], from protocol version 16. Its
     * data is the 32-byte SHA-256 of the 2,001-byte composite public key, and
     * a signature carries the public key in front of the signature, 5,406
     * bytes. Its private key is 80 bytes in the form of
     * [ML_DSA_65_ECDSA_P384]'s. The wallet derives it from its seed, in a
     * branch of its own, and signs with the stored private key, through Rust.
     */
    ML_DSA_65_ECDSA_P384_HASH256(14),
}

/**
 * DPP identity key purpose — Kotlin mirror of the Swift `KeyPurpose`.
 * [ffiValue] discriminants match the rs-dpp `Purpose` enum.
 */
enum class KeyPurpose(val ffiValue: Int) {
    AUTHENTICATION(0),
    ENCRYPTION(1),
    DECRYPTION(2),
    TRANSFER(3),
    SYSTEM(4),
    VOTING(5),
    OWNER(6),
}

/**
 * DPP identity key security level — Kotlin mirror of the Swift
 * `SecurityLevel`. [ffiValue] discriminants match the rs-dpp `SecurityLevel`
 * enum.
 */
enum class SecurityLevel(val ffiValue: Int) {
    MASTER(0),
    CRITICAL(1),
    HIGH(2),
    MEDIUM(3),
}

/**
 * Contract bounds of an identity public key: Kotlin mirror of the rs-dpp
 * `ContractBounds` enum (and of Swift's `ManagedPlatformWallet.ContractBounds`).
 * Drive requires them on ENCRYPTION / DECRYPTION keys. AUTHENTICATION keys
 * may carry them since protocol version 14, where they limit what the key
 * can sign. Null means unbounded.
 */
sealed class ContractBounds {
    /** Bind the key to a single contract (any of its document types). */
    data class SingleContract(val contractId: ByteArray) : ContractBounds() {
        init {
            require(contractId.size == 32) {
                "contractId must be 32 bytes, got ${contractId.size}"
            }
        }

        override fun equals(other: Any?): Boolean =
            other is SingleContract && contractId.contentEquals(other.contractId)

        override fun hashCode(): Int = contractId.contentHashCode()
    }

    /** Bind the key to a single contract + a specific document type. */
    data class SingleContractDocumentType(
        val contractId: ByteArray,
        val documentTypeName: String,
    ) : ContractBounds() {
        init {
            require(contractId.size == 32) {
                "contractId must be 32 bytes, got ${contractId.size}"
            }
        }

        override fun equals(other: Any?): Boolean =
            other is SingleContractDocumentType &&
                contractId.contentEquals(other.contractId) &&
                documentTypeName == other.documentTypeName

        override fun hashCode(): Int =
            31 * contractId.contentHashCode() + documentTypeName.hashCode()
    }

    /**
     * Bind an AUTHENTICATION key to a contract group: the key signs only
     * within the group's members. [contractGroupId] is the 32-byte contract
     * group id; there is never a document type.
     */
    data class ContractGroup(val contractGroupId: ByteArray) : ContractBounds() {
        init {
            require(contractGroupId.size == 32) {
                "contractGroupId must be 32 bytes, got ${contractGroupId.size}"
            }
        }

        override fun equals(other: Any?): Boolean =
            other is ContractGroup && contractGroupId.contentEquals(other.contractGroupId)

        override fun hashCode(): Int = contractGroupId.contentHashCode()
    }
}

/**
 * One public key to add to an identity — Kotlin mirror of Swift's
 * `ManagedPlatformWallet.IdentityPubkey` (built by
 * `AddIdentityKeyView.submit` / `IdentityKeyAddition.prepareKeys`).
 *
 * A key of a type that signs, such as [KeyType.ECDSA_SECP256K1], signs the
 * update too, to prove who holds it. Its private half must already be
 * persisted to the Keystore BEFORE the update is submitted, also when
 * `externalKeyIds` names it. A key of a hash type, such as the
 * [KeyType.ECDSA_HASH160] login key of a browser, or of an encryption type
 * proves nothing: store its private half only if this wallet is to use the
 * key later.
 *
 * @property pubkeyBytes the on-chain public payload — the 33-byte compressed
 *   pubkey, or the 20-byte HASH160 for an [KeyType.ECDSA_HASH160] key.
 * @property totalBudget usage limit (protocol version 14): the credits the key may
 *   take from the identity over its lifetime. Only AUTHENTICATION keys below
 *   MASTER may carry limits; either limit registers a version 1 key.
 * @property expiresAt usage limit (protocol version 14): the block time in
 *   milliseconds from which the key can no longer sign.
 */
data class IdentityPubkey(
    val keyId: Int,
    val keyType: KeyType,
    val purpose: KeyPurpose,
    val securityLevel: SecurityLevel,
    val pubkeyBytes: ByteArray,
    val readOnly: Boolean = false,
    val contractBounds: ContractBounds? = null,
    val totalBudget: Long? = null,
    val expiresAt: Long? = null,
) {
    init {
        require(keyId >= 0) { "keyId must be non-negative, got $keyId" }
        require(totalBudget == null || totalBudget >= 0) {
            "totalBudget must be non-negative, got $totalBudget"
        }
        require(expiresAt == null || expiresAt >= 0) {
            "expiresAt must be non-negative, got $expiresAt"
        }
    }

    /** Whether the key carries a budget or an expiry (a version 1 key). */
    val hasLimits: Boolean get() = totalBudget != null || expiresAt != null

    override fun equals(other: Any?): Boolean =
        other is IdentityPubkey &&
            keyId == other.keyId &&
            keyType == other.keyType &&
            purpose == other.purpose &&
            securityLevel == other.securityLevel &&
            pubkeyBytes.contentEquals(other.pubkeyBytes) &&
            readOnly == other.readOnly &&
            contractBounds == other.contractBounds &&
            totalBudget == other.totalBudget &&
            expiresAt == other.expiresAt

    override fun hashCode(): Int {
        var result = keyId
        result = 31 * result + keyType.hashCode()
        result = 31 * result + purpose.hashCode()
        result = 31 * result + securityLevel.hashCode()
        result = 31 * result + pubkeyBytes.contentHashCode()
        result = 31 * result + readOnly.hashCode()
        result = 31 * result + (contractBounds?.hashCode() ?: 0)
        result = 31 * result + (totalBudget?.hashCode() ?: 0)
        result = 31 * result + (expiresAt?.hashCode() ?: 0)
        return result
    }
}

/**
 * Seam over [TransactionsNative.updateIdentity], so a test can capture the call. Returns the
 * write's evidence text when [wantWaitResult] is set and the wallet wrote it, null otherwise.
 */
internal fun interface UpdateIdentityNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        addPubkeysBlob: ByteArray,
        disablePublicKeyIds: IntArray,
        signerHandle: Long,
        externalKeyIds: IntArray,
        mnemonicResolverHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}

/**
 * Seam over [IdentityKeyLimitsNative.updateKeyLimitsAsReviewed], so a test can capture the call.
 * Returns the evidence text as [UpdateIdentityNativeCall] does.
 */
internal fun interface UpdateKeyLimitsAsReviewedNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        reviewed: LongArray,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}

/** Seam over [TransactionsNative.updateIdentityKeyLimits], so a test can capture the call. */
internal fun interface UpdateKeyLimitsNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        hasAddBudget: Boolean,
        addBudget: Long,
        hasExpiresAt: Boolean,
        expiresAt: Long,
        signerHandle: Long,
    )
}

/** Seam over [IdentityKeyLimitsNative.refreshIdentity], so a test can capture the call. */
internal fun interface RefreshIdentityNativeCall {
    fun call(walletHandle: Long, identityId: ByteArray, mnemonicResolverHandle: Long)
}

/**
 * Identity add/disable-keys bridge — port of the identity-update slice of
 * `ManagedPlatformWallet.swift` (`updateIdentity(addPublicKeys:...)`, driven
 * by `AddIdentityKeyView`). Thin wrapper over [TransactionsNative]; no
 * orchestration lives here (see `packages/kotlin-sdk/CLAUDE.md`). Handles are
 * supplied by the caller — `PlatformWalletManager` owns the [signerHandle],
 * `ManagedPlatformWallet` owns the wallet handle.
 *
 * [update] and [updateKeyLimitsAsReviewed] have a `...WithWaitResult` twin, as Swift's
 * `ManagedPlatformWallet` has: the same call, refusing, failing and succeeding exactly as the
 * plain form does, that also hands back the evidence of its wait, or why the call handed out
 * none ([WalletWriteEvidenceResult]). The plain form asks for none and reads none. Each has one
 * step ([WriteStep.IdentityUpdate][org.dashfoundation.dashsdk.batch.WriteStep.IdentityUpdate],
 * [WriteStep.IdentityKeyLimitsUpdate][org.dashfoundation.dashsdk.batch.WriteStep.IdentityKeyLimitsUpdate]),
 * which always holds what the wait established: these writes give no absent reason.
 *
 * - A returned result means the write succeeded. A thrown error is the plain form's, and does
 *   not by itself mean that nothing was sent: read its payment class
 *   ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 *   [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) and resolve the
 *   wallet's pending operation
 *   ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations]) before running
 *   the write again. A panic in the native call is such an error, classed as possibly sent.
 * - An evidence with no steps means this call holds no result of a wait. It never means that
 *   nothing was sent.
 *
 * [updateKeyLimits], the direct form, has no twin: its evidence form waits on the bridging rule
 * (the reference app calls only the reviewed form).
 */
class IdentityUpdates internal constructor(
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    private val updateIdentityNative: UpdateIdentityNativeCall =
        UpdateIdentityNativeCall(TransactionsNative::updateIdentity),
    /**
     * The owning manager's signer handle, read inside [gate] by the key limits calls: the
     * manager closes that signer only after the gate has drained, so a call holding the gate
     * can never borrow a freed signer. Null for a facade without a manager.
     */
    private val managerSignerHandle: (() -> Long)? = null,
    /**
     * The owning manager's mnemonic resolver handle, read inside [gate] as
     * [managerSignerHandle] is. Null for a facade without a manager.
     */
    private val managerMnemonicResolverHandle: (() -> Long)? = null,
    private val refreshIdentityNative: RefreshIdentityNativeCall =
        RefreshIdentityNativeCall(IdentityKeyLimitsNative::refreshIdentity),
    private val updateKeyLimitsAsReviewedNative: UpdateKeyLimitsAsReviewedNativeCall =
        UpdateKeyLimitsAsReviewedNativeCall(IdentityKeyLimitsNative::updateKeyLimitsAsReviewed),
    private val updateKeyLimitsNative: UpdateKeyLimitsNativeCall =
        UpdateKeyLimitsNativeCall(TransactionsNative::updateIdentityKeyLimits),
) {

    /**
     * Add a single public key to [identityId], signed via [signerHandle].
     * Convenience over [update] for the single-key `AddIdentityKeyView` flow,
     * whose key the wallet derived; add any other key with [update], naming it
     * in `externalKeyIds`.
     */
    suspend fun addKey(
        walletHandle: Long,
        identityId: ByteArray,
        key: IdentityPubkey,
        signerHandle: Long,
    ) = update(walletHandle, identityId, listOf(key), emptyList(), signerHandle)

    /**
     * Disable existing key ids on [identityId], signed via [signerHandle].
     */
    suspend fun disableKeys(
        walletHandle: Long,
        identityId: ByteArray,
        keyIds: List<Int>,
        signerHandle: Long,
    ) = update(walletHandle, identityId, emptyList(), keyIds, signerHandle)

    /**
     * Why the wallet does not let key [keyId] of [identityId] be disabled on its own, or null
     * when it may be: port of Swift's
     * `ManagedPlatformWallet.identityKeyDisableRefusal(identityId:keyId:)`, bridging
     * `platform_wallet_identity_key_disable_refusal`. Every rule is Rust's, judged on the
     * identity as the wallet holds it; [update] refreshes the identity and checks again before
     * anything is signed. Throws when the wallet or the identity is unknown.
     */
    suspend fun keyDisableRefusal(walletHandle: Long, identityId: ByteArray, keyId: Int): String? {
        val id = identityId.copyOf()
        require(id.size == 32) { "identityId must be 32 bytes, got ${id.size}" }
        require(keyId >= 0) { "keyId must be non-negative, got $keyId" }
        return gate.op {
            mapNativeErrors { TransactionsNative.identityKeyDisableRefusal(walletHandle, id, keyId) }
        }
    }

    /**
     * Add [addPublicKeys] and/or disable [disablePublicKeyIds] on
     * [identityId] in a single `IdentityUpdateTransition`, signed via
     * [signerHandle]. At least one of add / disable must be non-empty.
     *
     * [externalKeyIds] names the added keys that are not the key the wallet
     * derives at the identity's index and the key's id: a key generated or
     * received outside the wallet, or derived at another path, such as an
     * app's session key. They are stored without derivation coordinates. Name
     * every such key: any other added key of type [KeyType.ECDSA_SECP256K1],
     * [KeyType.ECDSA_HASH160] or [KeyType.EDDSA_25519_HASH160] is stored with
     * the coordinates of its slot unchecked. A key of another type the wallet
     * derives, such as [KeyType.ML_DSA_65], gets them only when Rust, reading
     * the wallet's seed once Platform accepted, derives that very key there. An
     * id that names no added key is refused before anything is signed. Port of
     * the `externalKeyIds` argument of Swift `ManagedPlatformWallet.updateIdentity`.
     *
     * An update that completed is returned even when the caller is cancelled while it runs
     * (`opReturningCompletedResult`), so a landed update is not mistaken for one that never
     * happened and retried; the caller is still cancelled at its next suspension point.
     */
    suspend fun update(
        walletHandle: Long,
        identityId: ByteArray,
        addPublicKeys: List<IdentityPubkey> = emptyList(),
        disablePublicKeyIds: List<Int> = emptyList(),
        signerHandle: Long,
        externalKeyIds: List<Int> = emptyList(),
    ): Unit = gate.opReturningCompletedResult {
        sendUpdate(walletHandle, identityId, addPublicKeys, disablePublicKeyIds, signerHandle, externalKeyIds, false)
    }

    /**
     * [update] with the evidence of its wait, or why the call handed out none. Its one step is
     * [WriteStep.IdentityUpdate][org.dashfoundation.dashsdk.batch.WriteStep.IdentityUpdate].
     * Port of Swift's `ManagedPlatformWallet.updateIdentityWithWaitResult`. See
     * [IdentityUpdates] for what a returned result, a thrown error and an evidence with no
     * steps mean.
     */
    suspend fun updateWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        addPublicKeys: List<IdentityPubkey> = emptyList(),
        disablePublicKeyIds: List<Int> = emptyList(),
        signerHandle: Long,
        externalKeyIds: List<Int> = emptyList(),
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendUpdate(walletHandle, identityId, addPublicKeys, disablePublicKeyIds, signerHandle, externalKeyIds, true),
        )
    }

    /** The body [update] and its twin share. */
    @Suppress("LongParameterList")
    private fun sendUpdate(
        walletHandle: Long,
        identityId: ByteArray,
        addPublicKeys: List<IdentityPubkey>,
        disablePublicKeyIds: List<Int>,
        signerHandle: Long,
        externalKeyIds: List<Int>,
        wantWaitResult: Boolean,
    ): String? {
        require(identityId.size == 32) {
            "identityId must be 32 bytes, got ${identityId.size}"
        }
        require(addPublicKeys.isNotEmpty() || disablePublicKeyIds.isNotEmpty()) {
            "updateIdentity needs at least one key to add or disable"
        }
        require(disablePublicKeyIds.all { it >= 0 }) {
            "every disabled key id must be non-negative, got $disablePublicKeyIds"
        }
        return mapNativeErrors {
            updateIdentityNative.call(
                walletHandle,
                identityId,
                IdentityPubkeyCodec.encode(addPublicKeys),
                disablePublicKeyIds.toIntArray(),
                signerHandle,
                externalKeyIds.toIntArray(),
                managerMnemonicResolverHandle?.invoke() ?: 0L,
                wantWaitResult,
            )
        }
    }

    /**
     * Raise the limits of key [keyId] of [identityId] (protocol version 14):
     * add [addBudget] credits to its total budget (and to what is left of
     * it), and/or move its expiry to [expiresAt] (block time in
     * milliseconds). At least one must be given. Bridges
     * `platform_wallet_update_identity_key_limits_with_signer`, signed via
     * [signerHandle] with the identity's MASTER key or a CRITICAL
     * authentication key without limits and without contract bounds. A
     * limit the key does not have, a zero top-up and an expiry that is not
     * later are refused before anything is signed. Room learns of the raised
     * limits through the persistence changeset, as it does for an added key.
     *
     * Cancellation: an update that completed after its caller was cancelled still
     * returns normally ([opReturningCompletedResult]): running it again would add
     * [addBudget] a second time.
     */
    suspend fun updateKeyLimits(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        addBudget: Long? = null,
        expiresAt: Long? = null,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        require(identityId.size == 32) {
            "identityId must be 32 bytes, got ${identityId.size}"
        }
        require(keyId >= 0) { "keyId must be non-negative, got $keyId" }
        require(addBudget != null || expiresAt != null) {
            "updateKeyLimits needs a budget to add or a new expiry"
        }
        require(addBudget == null || addBudget > 0) {
            "addBudget must be positive, got $addBudget"
        }
        require(expiresAt == null || expiresAt >= 0) {
            "expiresAt must be non-negative, got $expiresAt"
        }
        mapNativeErrors {
            updateKeyLimitsNative.call(
                walletHandle,
                identityId,
                keyId,
                addBudget != null,
                addBudget ?: 0L,
                expiresAt != null,
                expiresAt ?: 0L,
                signerHandle,
            )
        }
    }

    /**
     * What raising key [keyId] of [identityId] would do, signing and sending nothing: port
     * of Swift's `ManagedPlatformWallet.previewIdentityKeyLimitsUpdate(identityId:keyId:
     * addBudget:expiresAt:signer:)`, bridging
     * `platform_wallet_preview_identity_key_limits_update`.
     *
     * With neither [addBudget] (credits) nor [expiresAt] (block time in milliseconds), Rust
     * answers whether the key can be raised at all and by which key; with a change it also
     * returns the absolute limits the update would set. Every rule is Rust's: a missing,
     * disabled or unlimited key, a change that is not a raise (a zero top-up, an expiry that
     * is not later), a key the change would leave expired, and a manager signer holding no
     * MASTER key and no CRITICAL authentication key without limits or contract bounds are
     * refused with Rust's reason as a [org.dashfoundation.dashsdk.errors.DashSdkError].
     * The answer comes from the identity as the wallet at [walletHandle] holds it; call
     * [refreshIdentity] first to start from Platform.
     *
     * Signed by the owning manager's signer, borrowed inside the teardown gate (not a handle
     * the caller passes, which another owner could close mid-call). [identityId] is copied
     * once before the call, so the returned preview names exactly the identity Rust answered
     * for even if the caller reuses its buffer.
     */
    suspend fun previewKeyLimitsUpdate(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        addBudget: ULong? = null,
        expiresAt: ULong? = null,
    ): IdentityKeyLimitsUpdatePreview {
        val id = identityId.copyOf()
        require(id.size == 32) { "identityId must be 32 bytes, got ${id.size}" }
        return gate.op {
            val slots = mapNativeErrors {
                IdentityKeyLimitsNative.previewKeyLimitsUpdate(
                    walletHandle,
                    id,
                    keyId,
                    addBudget != null,
                    (addBudget ?: 0uL).toLong(),
                    expiresAt != null,
                    (expiresAt ?: 0uL).toLong(),
                    ownSignerHandle(),
                )
            }
            IdentityKeyLimitsUpdatePreview.fromSlots(id, keyId, slots)
        }
    }

    /**
     * Raise the limits of the key [reviewed] names to exactly what it shows: port of Swift's
     * `ManagedPlatformWallet.updateIdentityKeyLimits(asReviewed:signer:)`, bridging
     * `platform_wallet_update_identity_key_limits_as_reviewed_with_signer`.
     *
     * Rust signs the reviewed total, expiry and signing key, or refuses before a nonce is
     * taken when the wallet's copy moved since the review. A
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]
     * means the update may have landed; do not send it again. Room learns of the raised
     * limits through the persistence changeset.
     *
     * Signed by the owning manager's signer, borrowed inside the teardown gate. If the caller
     * is cancelled after the native call completed, the call still returns normally instead
     * of throwing (see `opReturningCompletedResult`), so a landed update is never reported as
     * a cancellation that a caller might send again.
     */
    suspend fun updateKeyLimitsAsReviewed(
        walletHandle: Long,
        reviewed: IdentityKeyLimitsUpdatePreview,
    ) {
        val identityId = reviewed.identityId
        val slots = reviewed.toSlots()
        return gate.opReturningCompletedResult {
            sendKeyLimitsAsReviewed(walletHandle, identityId, reviewed.keyId, slots, wantWaitResult = false)
        }
    }

    /**
     * [updateKeyLimitsAsReviewed] with the evidence of its wait, or why the call handed out
     * none. Its one step is
     * [WriteStep.IdentityKeyLimitsUpdate][org.dashfoundation.dashsdk.batch.WriteStep.IdentityKeyLimitsUpdate].
     * Port of Swift's `ManagedPlatformWallet.updateIdentityKeyLimitsWithWaitResult(asReviewed:signer:)`.
     */
    suspend fun updateKeyLimitsAsReviewedWithWaitResult(
        walletHandle: Long,
        reviewed: IdentityKeyLimitsUpdatePreview,
    ): WalletWriteEvidenceResult {
        val identityId = reviewed.identityId
        val slots = reviewed.toSlots()
        return gate.opReturningCompletedResult {
            walletWriteEvidenceResult(
                sendKeyLimitsAsReviewed(walletHandle, identityId, reviewed.keyId, slots, wantWaitResult = true),
            )
        }
    }

    /** The body [updateKeyLimitsAsReviewed] and its twin share, run inside the gate. */
    private fun sendKeyLimitsAsReviewed(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        slots: LongArray,
        wantWaitResult: Boolean,
    ): String? = mapNativeErrors {
        updateKeyLimitsAsReviewedNative.call(walletHandle, identityId, keyId, slots, ownSignerHandle(), wantWaitResult)
    }

    /**
     * Fetch [identityId] from Platform with a proof and fold it into the wallet at
     * [walletHandle]: port of Swift's `ManagedPlatformWallet.refreshIdentity(identityId:)`,
     * bridging `platform_wallet_refresh_identity`. Keys added or raised on another client
     * are taken in, and a node behind the wallet's copy cannot roll it back. Changed key rows
     * reach Room through the persister. A failed store of those rows is thrown and leaves the
     * wallet's copy as it was, so a retry still includes those keys: success means the wallet's
     * copy is current and the rows were stored.
     *
     * Rust reads the wallet's seed through the manager's resolver when the identity holds a key
     * no refresh has checked since the wallet was loaded. A key added on another device with the
     * same recovery phrase is then stored with its derivation coordinates, and this device can
     * sign with it. The seed is read without a prompt; when it cannot be read, the refresh still
     * succeeds and the next one tries again. A failed store of these coordinates is thrown after
     * the wallet took the refresh in, and the next refresh checks the keys again.
     *
     * The key's private half is derived and stored in the same step. When only that fails, the
     * refresh still succeeds and the key is a pending identity key, as after a load. Repair it: a
     * further refresh checks the key again, and stores it, only once the wallet was loaded anew.
     */
    suspend fun refreshIdentity(walletHandle: Long, identityId: ByteArray) {
        val id = identityId.copyOf()
        require(id.size == 32) { "identityId must be 32 bytes, got ${id.size}" }
        gate.op {
            mapNativeErrors {
                refreshIdentityNative.call(walletHandle, id, managerMnemonicResolverHandle?.invoke() ?: 0L)
            }
        }
    }

    /**
     * The latest expiry a key limits update may give key [keyId] of [identityId] now, block
     * time in milliseconds, for a form to start its date picker from; null when the network
     * does not bound the expiry of such a key: port of Swift's
     * `ManagedPlatformWallet.latestKeyExpiry(identityId:keyId:)`, bridging
     * `platform_wallet_latest_key_expiry`.
     *
     * Which keys are bounded, by how much and from when is Rust's answer. It bounds the expiry
     * alone: [previewKeyLimitsUpdate] still judges the change. Asks the network nothing;
     * [refreshIdentity] moves the time it counts from. Throws when the wallet, the identity or
     * the key is unknown, or no block time was proved for the identity yet.
     */
    suspend fun latestKeyExpiry(walletHandle: Long, identityId: ByteArray, keyId: Int): ULong? {
        val id = identityId.copyOf()
        require(id.size == 32) { "identityId must be 32 bytes, got ${id.size}" }
        return gate.op {
            mapNativeErrors { IdentityKeyLimitsNative.latestKeyExpiry(walletHandle, id, keyId) }
        }.firstOrNull()?.toULong()
    }

    /** The manager's signer handle; call only inside [gate]. */
    private fun ownSignerHandle(): Long =
        checkNotNull(managerSignerHandle) { "this IdentityUpdates has no manager signer" }()
}
