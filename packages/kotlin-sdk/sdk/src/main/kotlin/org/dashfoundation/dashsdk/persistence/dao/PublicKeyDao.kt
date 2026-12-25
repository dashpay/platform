package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Insert
import androidx.room.Query
import androidx.room.Update
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity

/**
 * Queries over [PublicKeyEntity], mirroring the Swift call sites:
 * `KeychainSigner`'s lookup by raw key bytes
 * (`row.publicKeyData == publicKey`) and the persister's upsert / delete
 * by `(keyId, identityId-base58)`.
 */
@Dao
interface PublicKeyDao {

    /** All keys of one identity (base58 id — the Swift storage shape). */
    @Query("SELECT * FROM public_keys WHERE identityId = :identityId ORDER BY keyId")
    fun observeByIdentityId(identityId: String): Flow<List<PublicKeyEntity>>

    /**
     * One-shot list of an identity's keys (base58 id). Used by the
     * wallet-deletion keystore sweep to enumerate the `publicKeyData`
     * hexes whose Keystore private halves must be purged BEFORE the
     * `public_keys` rows are cascade-deleted.
     */
    @Query("SELECT * FROM public_keys WHERE identityId = :identityId ORDER BY keyId")
    suspend fun getByIdentityId(identityId: String): List<PublicKeyEntity>

    /** Persister upsert / removal key. */
    @Query("SELECT * FROM public_keys WHERE identityId = :identityId AND keyId = :keyId")
    suspend fun getByIdentityAndKeyId(identityId: String, keyId: Int): PublicKeyEntity?

    /** KeychainSigner: resolve a row from raw public key bytes. */
    @Query("SELECT * FROM public_keys WHERE publicKeyData = :publicKeyData")
    suspend fun getByPublicKeyData(publicKeyData: ByteArray): List<PublicKeyEntity>

    /**
     * How many `public_keys` rows carry [publicKeyData] but belong to an
     * identity OUTSIDE [ownedIdentityIds] (base58, the removed wallet's
     * identities). Keystore private keys are aliased globally by pubkey
     * hex, so the wallet-deletion sweep must retain any alias still
     * referenced by another wallet's identity — deleting it would break
     * signing for the surviving wallet. Identities not attributable to
     * the removed wallet (including standalone loaded identities) count
     * as external references, conservatively keeping the secret.
     */
    @Query(
        "SELECT COUNT(*) FROM public_keys WHERE publicKeyData = :publicKeyData " +
            "AND identityId NOT IN (:ownedIdentityIds)",
    )
    suspend fun countReferencesOutsideIdentities(
        publicKeyData: ByteArray,
        ownedIdentityIds: List<String>,
    ): Int

    /** How many `public_keys` rows hold [publicKeyData], over every identity. */
    @Query("SELECT COUNT(*) FROM public_keys WHERE publicKeyData = :publicKeyData")
    suspend fun countReferences(publicKeyData: ByteArray): Int

    /**
     * How many `public_keys` rows with [publicKeyData] are derived at a slot of
     * the wallet [walletId] ([PublicKeyEntity.derivationWalletId]), belong to
     * an identity of that wallet, or belong to an identity with no wallet link
     * (counted for every wallet, so a claim it may rely on is kept): whether
     * that wallet still needs its owner-index claim on the key.
     */
    @Query(
        "SELECT COUNT(*) FROM public_keys pk JOIN identities i " +
            "ON pk.identityIdData = i.identityId " +
            "WHERE pk.publicKeyData = :publicKeyData " +
            "AND (pk.derivationWalletId = :walletId OR i.walletId = :walletId " +
            "OR i.walletId IS NULL)",
    )
    suspend fun countReferencesForWallet(publicKeyData: ByteArray, walletId: ByteArray): Int

    /**
     * Rows carrying a derivation breadcrumb (dashpay/platform#4060 finding
     * 5) — the candidate set for reconstructing the pending-repair state
     * after a restart. Kotlin-side filtering decides which of these are
     * actually unrecoverable (null keychain identifier, or a stored blob the
     * cheap capability check rejects).
     */
    @Query(
        "SELECT * FROM public_keys WHERE derivationIdentityIndex IS NOT NULL " +
            "AND derivationKeyIndex IS NOT NULL",
    )
    suspend fun getWithDerivationBreadcrumbs(): List<PublicKeyEntity>

    /**
     * The durable write of an identity-key repair: key [keyId] of the
     * identity [identityId] (base58) names [storageIdentifier], and its
     * repair record is cleared ([PublicKeyEntity.privateKeyLeftUnchecked],
     * [PublicKeyEntity.privateKeyRefused]). Only while the row is still the
     * key that was repaired: of [keyType] (the stored text), holding
     * [publicKeyData], and derived at a slot of the wallet [walletId]
     * ([PublicKeyEntity.derivationWalletId]; for a row that names no such
     * wallet, on an identity of [walletId]).
     *
     * Sets these three columns and no other, so a write of the row's other
     * columns that commits while the repair runs (a usage limits update
     * raising `totalBudget` or `expiresAt`) is kept. Returns the number of
     * rows updated: 0 when the row was removed, or replaced by another key,
     * since the repair read it.
     */
    @Query(
        "UPDATE public_keys SET privateKeyKeychainIdentifier = :storageIdentifier, " +
            "privateKeyLeftUnchecked = 0, privateKeyRefused = 0 " +
            "WHERE identityId = :identityId AND keyId = :keyId AND keyType = :keyType " +
            "AND publicKeyData = :publicKeyData " +
            "AND (derivationWalletId = :walletId OR (derivationWalletId IS NULL " +
            "AND identityIdData IN (SELECT identityId FROM identities WHERE walletId = :walletId)))",
    )
    suspend fun recordRepairedPrivateKey(
        identityId: String,
        keyId: Int,
        keyType: String,
        publicKeyData: ByteArray,
        walletId: ByteArray,
        storageIdentifier: String,
    ): Int

    /**
     * The durable bookkeeping of a stored copy that can no longer be
     * decrypted (a sign-time `KeyPermanentlyInvalidatedException`): every row
     * holding [publicKeyData] names no stored copy any more, and drops its
     * "left unchecked" record ([PublicKeyEntity.privateKeyLeftUnchecked]).
     * [PublicKeyEntity.privateKeyRefused] is not touched: a refusal is a
     * verdict on the key, and a row naming no copy asks for a repair anyway.
     * Sets these two columns and no other. Returns the number of rows
     * changed; 0 is a legal answer (no row named the copy, or none had
     * anything to drop).
     */
    @Query(
        "UPDATE public_keys SET privateKeyKeychainIdentifier = NULL, privateKeyLeftUnchecked = 0 " +
            "WHERE publicKeyData = :publicKeyData " +
            "AND (privateKeyKeychainIdentifier IS NOT NULL OR privateKeyLeftUnchecked != 0)",
    )
    suspend fun clearInvalidatedPrivateKey(publicKeyData: ByteArray): Int

    /**
     * Every key of [keyType] (the stored text) whose data is [publicKeyData]:
     * the identity keys a verdict on the stored copy of that data, for that
     * key type, is about. A row of another key type with the same data is not
     * one of them.
     */
    @Query("SELECT * FROM public_keys WHERE publicKeyData = :publicKeyData AND keyType = :keyType")
    suspend fun getByPublicKeyDataAndKeyType(publicKeyData: ByteArray, keyType: String): List<PublicKeyEntity>

    /**
     * The row ids of the keys of [keyType] (the stored text) whose data is
     * [publicKeyData] and whose record a private key Rust verified for them
     * would change: their own record says Rust refused their stored copy
     * ([PublicKeyEntity.privateKeyRefused]) or left it unchecked
     * ([PublicKeyEntity.privateKeyLeftUnchecked]), or the row names no stored
     * copy. Empty when every such key already names its copy with no record.
     */
    @Query(
        "SELECT id FROM public_keys WHERE publicKeyData = :publicKeyData AND keyType = :keyType " +
            "AND (privateKeyRefused != 0 OR privateKeyLeftUnchecked != 0 " +
            "OR privateKeyKeychainIdentifier IS NULL)",
    )
    suspend fun getIdsAwaitingVerification(publicKeyData: ByteArray, keyType: String): List<Long>

    /** The rows with the ids [ids], those still stored. */
    @Query("SELECT * FROM public_keys WHERE id IN (:ids)")
    suspend fun getByIds(ids: List<Long>): List<PublicKeyEntity>

    /**
     * Records Rust's refusal of a stored copy on the rows [ids] (the keys
     * [getByPublicKeyDataAndKeyType] found for the refused key type and
     * data): [PublicKeyEntity.privateKeyRefused] is set and
     * [PublicKeyEntity.privateKeyLeftUnchecked] cleared. Rust's verdict
     * depends only on the key type, the public key data and the private key,
     * and every such row shares the one stored copy, so it holds for each of
     * them. Sets these two columns and no other. Returns the number of rows
     * updated.
     */
    @Query(
        "UPDATE public_keys SET privateKeyRefused = 1, privateKeyLeftUnchecked = 0 " +
            "WHERE id IN (:ids)",
    )
    suspend fun markPrivateKeyRefused(ids: List<Long>): Int

    /**
     * Records on the rows [ids] (those [getIdsAwaitingVerification] found)
     * that Rust signed with their stored copy, so the private key it holds is
     * theirs: [PublicKeyEntity.privateKeyRefused] and
     * [PublicKeyEntity.privateKeyLeftUnchecked] are cleared, and a row that
     * names no stored copy names [storageIdentifier], the copy Rust just
     * verified (a row naming one keeps it). A row that no longer awaits a
     * verification is not touched. Sets these three columns and no other.
     * Returns the number of rows updated.
     */
    @Query(
        "UPDATE public_keys SET privateKeyRefused = 0, privateKeyLeftUnchecked = 0, " +
            "privateKeyKeychainIdentifier = COALESCE(privateKeyKeychainIdentifier, :storageIdentifier) " +
            "WHERE id IN (:ids) AND (privateKeyRefused != 0 OR privateKeyLeftUnchecked != 0 " +
            "OR privateKeyKeychainIdentifier IS NULL)",
    )
    suspend fun recordVerifiedAtSigning(ids: List<Long>, storageIdentifier: String): Int

    @Insert
    suspend fun insert(publicKey: PublicKeyEntity): Long

    @Update
    suspend fun update(publicKey: PublicKeyEntity)

    @Delete
    suspend fun delete(publicKey: PublicKeyEntity)

    /** Mirror of the persister's removed-key pass. */
    @Query("DELETE FROM public_keys WHERE identityId = :identityId AND keyId = :keyId")
    suspend fun deleteByIdentityAndKeyId(identityId: String, keyId: Int)

    @Query("DELETE FROM public_keys")
    suspend fun deleteAll()

    /** StorageExplorer row count. */
    @Query("SELECT COUNT(*) FROM public_keys")
    fun count(): Flow<Long>
}
