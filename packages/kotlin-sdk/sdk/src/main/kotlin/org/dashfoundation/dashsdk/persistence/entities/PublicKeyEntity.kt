package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.ColumnInfo
import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import androidx.room.PrimaryKey
import java.util.Date

/**
 * Port of `PersistentPublicKey.swift` — one identity public key.
 *
 * The Swift model declares no unique attribute; the persister upserts by
 * `(keyId, identityId)` (PlatformWalletPersistenceHandler.swift:1419) —
 * mirrored here as a surrogate rowid PK plus a `(identityId, keyId)` index
 * (non-unique, matching the Swift schema exactly).
 *
 * [identityIdData] materializes the optional `identity` relationship with
 * CASCADE (Swift `PersistentIdentity.publicKeys` declares `.cascade`).
 * The [identityId] scalar stays a base58 String — that's what Swift
 * stores and matches against (verbatim greppability).
 */
@Entity(
    tableName = "public_keys",
    indices = [
        Index(value = ["identityId", "keyId"]),
        Index(value = ["identityIdData"]),
        Index(value = ["publicKeyData"]),
    ],
    foreignKeys = [
        ForeignKey(
            entity = IdentityEntity::class,
            parentColumns = ["identityId"],
            childColumns = ["identityIdData"],
            onDelete = ForeignKey.CASCADE,
        ),
    ],
)
data class PublicKeyEntity(
    /** Surrogate rowid — Swift has no unique attribute on this model. */
    @PrimaryKey(autoGenerate = true) val id: Long = 0,
    /** Swift `Int32`. */
    val keyId: Int,
    /** `KeyPurpose.rawValue` stringified (Swift stores `String(purpose.rawValue)`). */
    val purpose: String,
    /** `SecurityLevel.rawValue` stringified. */
    val securityLevel: String,
    /** `KeyType.rawValue` stringified. */
    val keyType: String,
    val readOnly: Boolean = false,
    val disabledAt: Long? = null,
    /**
     * Usage limit (protocol version 14): the credits the key may take from the
     * identity over its lifetime, null for a key without a budget.
     */
    val totalBudget: Long? = null,
    /**
     * Usage limit (protocol version 14): the block time in milliseconds from which
     * the key can no longer sign, null for a key that does not expire.
     */
    val expiresAt: Long? = null,
    val publicKeyData: ByteArray,
    /**
     * JSON-encoded `[base64(contractId)]` blob — legacy shape kept verbatim
     * (Swift PersistentPublicKey.swift:27). Passthrough, never re-encoded.
     */
    val contractBoundsData: ByteArray? = null,
    /** Document-type qualifier for `.singleContractDocumentType` bounds. */
    val contractBoundsDocumentTypeName: String? = null,
    /**
     * Contract-bounds kind as the native row carried it: 0 none, 1
     * SingleContract, 2 SingleContractDocumentType, 3 ContractGroup (then
     * [contractBoundsData] holds the contract group id). Null on rows
     * written before schema 13, whose kind is inferred on restore.
     */
    val contractBoundsKind: Int? = null,
    /**
     * Where the key's private key ciphertext is stored
     * (`privkey.<pubkeyHex>`), or null when none was ever stored for this
     * row. A pointer, not a verdict: whether Rust refused the stored private
     * key as this key's is [privateKeyRefused], and whether the copy can be
     * read at all is the stored copy's own state in `WalletStorage`. An
     * update that could not read or check the stored copy (a locked device,
     * an authentication needed) keeps the identifier the row had, or none.
     */
    val privateKeyKeychainIdentifier: String? = null,
    /**
     * This identity key's own repair record, the part that outlives the
     * process: true when the persist path last left the key as it was
     * because its stored copy could not be checked (Rust cannot check it,
     * or the device was locked or wanted a user authentication) while the
     * key asked for no repair. It keeps the restart reconstruction
     * (`PlatformWalletPersistenceHandler.reconstructPendingIdentityKeysFromPersistence`)
     * from asking for a repair of a row with no identifier, as long as the
     * stored copy is still there and readable. Written with the row, so it
     * commits and rolls back with the persist round, and it is about this
     * row only: another identity key with the same data never reads or
     * writes it. Cleared by any verdict on this key (a stored or accepted
     * private key, a repair request, a refusal), by this key's repair, and by
     * a permanent invalidation of the stored copy at sign time.
     */
    @ColumnInfo(defaultValue = "0")
    val privateKeyLeftUnchecked: Boolean = false,
    /**
     * This identity key's own refusal record: true once Rust answered that
     * the stored copy is not the private key of this row's [keyType] and
     * [publicKeyData], when the persist path checked it or when signing with
     * it. The restart reconstruction reads it and asks for a repair of the
     * key, whatever happens to the stored copy since: another identity key
     * with the same data that stores a verified private key over the shared
     * copy does not make this key usable, because Rust never accepted a
     * private key for it.
     *
     * Set with [privateKeyLeftUnchecked] cleared (a refusal is a verdict).
     * Cleared only when Rust verifies a private key for this key (a persist
     * round whose derive stored or matched it, written with this row only)
     * or this key is repaired. An update that cannot read or check the copy
     * keeps it, and so does a permanent invalidation of the stored copy at
     * sign time. A row that becomes another key (another type or data under
     * the same key id) starts without it.
     */
    @ColumnInfo(defaultValue = "0")
    val privateKeyRefused: Boolean = false,
    /**
     * Derivation breadcrumb (identity index of the key's wallet slot)
     * captured from the persist-callback payload whenever Rust supplied
     * derivation indices, on SUCCESSFUL derives too, not just failures (the
     * breadcrumb is not a failure marker; a null [privateKeyKeychainIdentifier]
     * is). The slot names no derivation: the key is derived there by its
     * [keyType] (DIP-9's ECDSA identity path for an ECDSA key, the hardened
     * tree for a post-quantum one), through Rust's typed derive with
     * [publicKeyData] as the expected data. Registration and identity
     * updates give an ECDSA key the slot they added it at, by its type
     * alone; a post-quantum key gets one only from discovery and loading,
     * once Rust derived it there and found it is the key. Makes the "keys
     * pending repair" state reconstructible after process restart: a row
     * with breadcrumbs whose private half is missing or undecryptable
     * re-seeds `PlatformWalletPersistenceHandler.pendingIdentityKeys`
     * (dashpay/platform#4060 finding 5), unless the persist path left its
     * stored copy unchecked ([privateKeyLeftUnchecked]); a row whose stored
     * copy Rust refused ([privateKeyRefused]) always does. Null for rows
     * persisted without derivation indices (keys the wallet holds no slot
     * for).
     */
    val derivationIdentityIndex: Int? = null,
    /** Derivation breadcrumb (key index) — see [derivationIdentityIndex]. */
    val derivationKeyIndex: Int? = null,
    /**
     * Derivation breadcrumb: the wallet whose slot ([derivationIdentityIndex],
     * [derivationKeyIndex]) the key is derived at, the key's own wallet as
     * Rust names it with the breadcrumb (32 bytes). Written whenever Rust
     * supplies the breadcrumb and kept otherwise, like the indices. The key's
     * repair record names this wallet (`IdentityKeyRef.walletIdHex`), and a
     * repair writes the row only for it: an identity several wallets hold
     * names, in its own row, only the wallet that persisted it last, which
     * need not be the key's. Null for a row persisted without a breadcrumb,
     * or before this column existed; such a row falls back to its identity's
     * wallet.
     */
    val derivationWalletId: ByteArray? = null,
    /** Owning identity id as base58 String (Swift stores String here). */
    val identityId: String,
    val createdAt: Date = Date(),
    val lastAccessed: Date? = null,
    /** FK materialization of the Swift `identity` relationship (32 bytes). */
    val identityIdData: ByteArray? = null,
)
