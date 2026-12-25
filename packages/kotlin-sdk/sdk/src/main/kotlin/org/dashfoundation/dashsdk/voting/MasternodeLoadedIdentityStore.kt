package org.dashfoundation.dashsdk.voting

import kotlinx.coroutines.CancellationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.longOrNull
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.security.MasternodeKeyStoreOutcome
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore

/** The kind of identity a masternode load stores. `IdentityType` in Swift; its [rawValue] is stored. */
enum class MasternodeIdentityType(val rawValue: String) {
    MASTERNODE("Masternode"),
    EVONODE("Evonode"),
}

/** What [storeLoadedIdentity] did. */
sealed interface MasternodeLoadedIdentityStore {
    /**
     * The identity's row is stored on the network, and [key] says what became of its voting
     * key ([MasternodeVotingKeyStore.storeIfAbsent]). [checkRecorded] is true when the load
     * checked no key, or when its check was recorded as Rust says on the row naming the entered
     * key and on the masternode's other rows. It is false when the load checked the key and that
     * did not happen: the key was not stored ([key] is conflicting or failed), the row named
     * another key by the time the record was written, or the write failed. A later load or check
     * of the stored key writes it.
     */
    data class Saved(val key: MasternodeKeyStoreOutcome, val checkRecorded: Boolean = true) :
        MasternodeLoadedIdentityStore

    /**
     * Rust's rules refused the voting key the load checked ([message] is the check's reason):
     * nothing entered was stored, and neither was the identity's row. What Rust says to record
     * for a key already stored is recorded.
     */
    data class KeyRefused(val message: String) : MasternodeLoadedIdentityStore
}

/**
 * Store a masternode or evonode identity that `Voting.loadMasternodeForVoting` loaded, with
 * its voting key, so a host that writes no rows of its own can vote with the stored key
 * (`PlatformWalletManager.withStoredMasternodeVotingKey`) and list it among the stored voters.
 * The Android counterpart of what Swift's `LoadIdentityView` writes after a masternode load:
 * the `PersistentIdentity` row and the voting key slot (`KeychainManager.storeSpecialKeyIfAbsent`).
 *
 * In order:
 * 1. When the load checked the key ([MasternodeVotingLoadedIdentity.votingKeyCheck]), Rust's
 *    rules decide from that check and what the row on [networkRaw] holds whether the key is
 *    stored ([MasternodeVotingKeyRules.outcome]). A refusal stores nothing and returns
 *    [MasternodeLoadedIdentityStore.KeyRefused]; what Rust says to record for the same key
 *    already stored is recorded.
 * 2. The row is inserted when absent, or the fields a load owns are updated
 *    (`IdentityDao.updateLoadedFields`: balance of a row no wallet owns, alias when given,
 *    [identityType], the wire-order [proTxHash] and the load's role). Its key identifiers are
 *    not touched here.
 * 3. The key is stored only into an empty slot ([MasternodeVotingKeyStore.storeIfAbsent]):
 *    a different stored key is kept and reported as conflicting.
 * 4. When the slot holds the entered key, the load's check is recorded on the row
 *    ([MasternodeVotingKeyRecords.record]) and, for the other rows of the same masternode,
 *    what Rust says for theirs ([MasternodeVotingKeyRecords.recordSiblings]).
 *
 * Call it outside any Room transaction. [votingPrivateKey] stays the caller's to zero.
 *
 * @param loaded the identity Rust loaded ([MasternodeVotingLoad.Loaded.identity]).
 * @param proTxHash the masternode's 32-byte pro_tx_hash in wire order, the one the load was
 *   asked for; recorded on the row (a shared masternode's row id is its voter identity's).
 * @param networkRaw the manager's `Network.ffiValue`.
 * @param alias the row's alias; null keeps the stored one.
 * @throws IllegalArgumentException when the load checked a key and [votingPrivateKey] is not
 *   that key (its voting address is not [MasternodeVotingLoadedIdentity.checkedVotingAddress]):
 *   the verdict is on another key, so nothing is written; load again with this key.
 * @throws IllegalStateException when the identity is stored for another network, or the row
 *   changed while it was written (load it again); cancellation propagates.
 * @throws DashSdkError.SerializationError when [MasternodeVotingLoadedIdentity.identityJson]
 *   or its balance cannot be read; it is read before anything is written, so nothing is.
 */
suspend fun MasternodeVotingKeyStore.storeLoadedIdentity(
    database: DashDatabase,
    loaded: MasternodeVotingLoadedIdentity,
    proTxHash: ByteArray,
    identityType: MasternodeIdentityType,
    networkRaw: Int,
    votingPrivateKey: ByteArray,
    alias: String? = null,
    rules: MasternodeVotingKeyRules = MasternodeVotingKeyRules.Native,
    nowMillis: Long = System.currentTimeMillis(),
): MasternodeLoadedIdentityStore {
    require(proTxHash.size == 32) { "proTxHash must be exactly 32 bytes, got ${proTxHash.size}" }
    // Read first, so an identity that cannot be read writes nothing at all.
    val balance = balanceOf(loaded.identityJson)
    val identityId = loaded.identityId
    val existing = database.identityDao().getByIdentityId(identityId)
    check(existing == null || existing.networkRaw == networkRaw) {
        "This identity is already stored for another network."
    }
    val entered = identifierOfKey(identityId, votingPrivateKey)
    val check = loaded.votingKeyCheck
    require(check == null || loaded.checkedVotingAddress == MasternodeVotingKeyAddress.ofIdentifier(entered)) {
        "The voting key is not the one the load checked; load the masternode again with this key."
    }

    if (check != null) {
        val stored = existing?.votingPrivateKeyIdentifier
        val slot = when {
            stored == null -> MasternodeVotingKeySlot.Empty
            stored.equals(entered, ignoreCase = true) -> MasternodeVotingKeySlot.SameKey(existing?.recordedVotingKey)
            else -> MasternodeVotingKeySlot.DifferentKey
        }
        val outcome = rules.outcome(check, MasternodeVotingKeyAddress.ofIdentifier(entered), slot)
        if (!outcome.storeKey) {
            if (outcome.record != null && stored != null && slot is MasternodeVotingKeySlot.SameKey) {
                MasternodeVotingKeyRecords.record(database, identityId, networkRaw, stored, check, rules)
            }
            return MasternodeLoadedIdentityStore.KeyRefused(reasonOf(check))
        }
    }

    writeLoadedRow(database, loaded, existing, balance, proTxHash, identityType, networkRaw, alias, nowMillis)
    revisionOf(loaded.identityJson)?.let {
        database.identityDao().raiseRevision(identityId, networkRaw, it, nowMillis)
    }

    val key = storeIfAbsent(database, identityId, networkRaw, votingPrivateKey, nowMillis)
    val identifier = when (key) {
        is MasternodeKeyStoreOutcome.Stored -> key.identifier
        is MasternodeKeyStoreOutcome.AlreadyStored -> key.identifier
        else -> null
    }
    if (check == null) return MasternodeLoadedIdentityStore.Saved(key)
    // The key was not stored: the load's check is not recorded on anything.
    if (identifier == null) return MasternodeLoadedIdentityStore.Saved(key, checkRecorded = false)
    val recorded = try {
        // Null when the row no longer names the entered key, so nothing was written.
        val written = MasternodeVotingKeyRecords.record(database, identityId, networkRaw, identifier, check, rules) != null
        if (written) {
            MasternodeVotingKeyRecords.recordSiblings(database, networkRaw, proTxHash, identityId, identifier, check, rules)
        }
        written
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        false
    }
    return MasternodeLoadedIdentityStore.Saved(key, checkRecorded = recorded)
}

/**
 * Record a voting key that `Voting.loadMasternodeForVoting` refused
 * ([MasternodeVotingLoad.Refused.votingKeyRefusedFor] names the voter identity it was refused
 * for) on the row this device stores for that identity on [networkRaw], when that row holds
 * the same key: Rust's rules say what to record for the refusal
 * ([MasternodeVotingKeyRecords.record] with [MasternodeVotingKeyCheck.Invalid] and the
 * refusal's message), so a key Platform no longer accepts is not left recorded as valid. No
 * row is created or replaced, and no key is stored. The Android counterpart of what Swift's
 * `KeychainManager.recordRefusedLoad` and the reference apps' Load Identity do with a refused
 * load. [votingPrivateKey] stays the caller's to zero.
 *
 * @return true when a record was written; false when the refusal names no voter identity, no
 *   row of it is stored on [networkRaw], the row holds another key, or Rust records nothing.
 * @throws Exception when the row cannot be read or written; cancellation propagates.
 */
suspend fun MasternodeVotingKeyStore.recordRefusedLoad(
    database: DashDatabase,
    refused: MasternodeVotingLoad.Refused,
    networkRaw: Int,
    votingPrivateKey: ByteArray,
    rules: MasternodeVotingKeyRules = MasternodeVotingKeyRules.Native,
): Boolean {
    val identityId = refused.votingKeyRefusedFor ?: return false
    val entered = identifierOfKey(identityId, votingPrivateKey)
    val outcome = MasternodeVotingKeyRecords.record(
        database, identityId, networkRaw, entered, MasternodeVotingKeyCheck.Invalid(refused.message), rules,
    )
    return outcome?.record != null
}

/** Insert the loaded identity's row, or update the fields a load owns on the current one. */
private suspend fun writeLoadedRow(
    database: DashDatabase,
    loaded: MasternodeVotingLoadedIdentity,
    existing: IdentityEntity?,
    balance: Long,
    proTxHash: ByteArray,
    identityType: MasternodeIdentityType,
    networkRaw: Int,
    alias: String?,
    nowMillis: Long,
) {
    val dao = database.identityDao()
    val identityId = loaded.identityId
    val inserted = existing == null && dao.insertIfAbsent(
        IdentityEntity(
            identityId = identityId,
            balance = balance,
            // A loaded identity is tracked on this device, as Load Identity stores it.
            isLocal = true,
            alias = alias,
            identityType = identityType.rawValue,
            networkRaw = networkRaw,
            masternodeProTxHash = proTxHash,
            masternodeRoleRaw = loaded.role.raw,
        ),
    ) != -1L
    if (inserted) return
    val changed = database.identityDao().updateLoadedFields(
        identityId = identityId,
        networkRaw = networkRaw,
        balance = balance,
        alias = alias,
        isLocal = true,
        identityType = identityType.rawValue,
        nowMillis = nowMillis,
        masternodeProTxHash = proTxHash,
        masternodeRoleRaw = loaded.role.raw,
    )
    check(changed != 0) { "The identity changed while it was stored. Load it again." }
}

/**
 * The identity JSON's `balance` (the shape `Identities.fetch` returns): a whole number of
 * credits from 0 to `Long.MAX_VALUE`, which is what the row stores.
 *
 * @throws DashSdkError.SerializationError when the JSON cannot be read or its balance is
 *   missing, not a whole number, negative or too large: an unreadable balance is never
 *   stored as 0.
 */
private fun balanceOf(identityJson: String): Long {
    val balance = try {
        val primitive = Json.parseToJsonElement(identityJson).jsonObject["balance"] as? JsonPrimitive
        primitive?.takeUnless { it is JsonNull || it.booleanOrNull != null }?.longOrNull
    } catch (_: IllegalArgumentException) {
        null
    }
    if (balance == null || balance < 0) {
        throw DashSdkError.SerializationError("The loaded identity's balance could not be read, so nothing was stored.")
    }
    return balance
}

/** The identity JSON's `revision`, null when it cannot be read: the row then keeps its own. */
private fun revisionOf(identityJson: String): Long? = try {
    (Json.parseToJsonElement(identityJson).jsonObject["revision"] as? JsonPrimitive)?.longOrNull
} catch (_: IllegalArgumentException) {
    null
}

/** The reason a check carries; empty for a valid one. */
private fun reasonOf(check: MasternodeVotingKeyCheck): String = when (check) {
    MasternodeVotingKeyCheck.Valid -> ""
    is MasternodeVotingKeyCheck.Invalid -> check.message
    is MasternodeVotingKeyCheck.Undetermined -> check.message
}
