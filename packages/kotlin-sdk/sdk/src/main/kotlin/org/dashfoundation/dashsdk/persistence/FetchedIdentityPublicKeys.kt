package org.dashfoundation.dashsdk.persistence

import androidx.room.withTransaction
import java.util.Base64
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.tokens.base58Identifier

/**
 * The public keys of an identity fetched from Platform, as rows that are not
 * stored yet, ordered by key id. [identityJson] is what
 * [org.dashfoundation.dashsdk.queries.Identities.fetch] returns. Port of Swift
 * `PersistentPublicKey.fromFetchedIdentity(_:identityId:)`. Store them with
 * [mergeFetchedPublicKeys].
 *
 * All or nothing: a merge writes each fetched key over the stored one, so a
 * list with a key that could be read only in part (an unknown key type, bounds
 * of an unknown kind) is refused whole. An empty list is a complete one.
 *
 * @param identityId the identity's 32-byte id.
 * @throws DashSdkError.SerializationError naming the key and the field that
 *   could not be read, in words for the person.
 */
fun fetchedIdentityPublicKeys(identityJson: String, identityId: ByteArray): List<PublicKeyEntity> {
    val root = try {
        Json.parseToJsonElement(identityJson) as? JsonObject
    } catch (_: IllegalArgumentException) {
        null
    }
    val entries = root?.get("publicKeys") as? JsonArray ?: unreadable("the answer holds no key list")
    val rows = entries.map { fetchedKey(it, identityId) }
    rows.groupBy { it.keyId }.values.firstOrNull { it.size > 1 }?.let {
        unreadable("key ${it.first().keyId.toUInt()} is listed twice")
    }
    return rows.sortedBy { it.keyId.toUInt() }
}

/**
 * Bring the stored keys of the identity [identityId] in line with [fetched],
 * the complete list [fetchedIdentityPublicKeys] read from a Platform fetch of
 * it on [networkRaw] (`Network.ffiValue`), in one transaction. Port of Swift
 * `PersistentIdentity.mergeFetchedPublicKeys(_:)`.
 *
 * Only for an identity no wallet holds: a wallet's persister is the only
 * writer of its identities' keys. Nothing is written when a wallet holds the
 * identity by the time this runs, or when it is not stored on [networkRaw].
 *
 * - A stored key with the same id, type and data takes the fetched purpose,
 *   security level, read-only flag, disabled time, limits and bounds. Every
 *   other column is this device's own (the stored private key, its repair
 *   records, the derivation slot, the dates) and is kept.
 * - A stored key the answer does not list is kept: Platform never removes a
 *   key, so the answer is from before the key was added.
 * - A stored key with the id of a fetched key but another type or data, which
 *   the protocol does not produce, is replaced and passes nothing on.
 * - A fetched key that is not stored is added.
 *
 * A node can answer from one block behind, so the disabled time and limits of
 * a key can go back until the next fetch. The rule that weighs an answer
 * against the stored state is platform-wallet's (dashpay/platform#6100).
 *
 * Stored private keys are not touched.
 */
suspend fun DashDatabase.mergeFetchedPublicKeys(
    identityId: ByteArray,
    networkRaw: Int,
    fetched: List<PublicKeyEntity>,
) = withTransaction {
    val identity = identityDao().getByIdentityId(identityId)
    if (identity == null || identity.walletId != null || identity.networkRaw != networkRaw) return@withTransaction
    val dao = publicKeyDao()
    val stored = dao.getByIdentityId(identityId.toBase58String()).groupBy { it.keyId }
    for (key in fetched) {
        val sameId = stored[key.keyId].orEmpty()
        val current = sameId.firstOrNull {
            it.keyType == key.keyType && it.publicKeyData.contentEquals(key.publicKeyData)
        }
        for (stale in sameId) if (stale !== current) dao.delete(stale)
        if (current == null) {
            dao.insert(key)
        } else {
            dao.update(
                current.copy(
                    purpose = key.purpose,
                    securityLevel = key.securityLevel,
                    readOnly = key.readOnly,
                    disabledAt = key.disabledAt,
                    totalBudget = key.totalBudget,
                    expiresAt = key.expiresAt,
                    contractBoundsData = key.contractBoundsData,
                    contractBoundsDocumentTypeName = key.contractBoundsDocumentTypeName,
                    contractBoundsKind = key.contractBoundsKind,
                    identityIdData = identityId,
                ),
            )
        }
    }
}

/**
 * What the stored key is bound to, null for a key without bounds. A key stored
 * before its kind of bound was recorded ([PublicKeyEntity.contractBoundsKind]
 * is null) is bound to a document type when it names one, else to a contract.
 * Bounds of a kind this build does not know, or whose id does not read, are
 * null too: no other bound is claimed for the key.
 */
val PublicKeyEntity.contractBounds: ContractBounds?
    get() {
        val id = contractBoundsData?.let(::contractBoundsJsonToId) ?: return null
        val documentType = contractBoundsDocumentTypeName
        return when (contractBoundsKind) {
            1 -> ContractBounds.SingleContract(id)
            2, null ->
                if (documentType.isNullOrEmpty()) {
                    ContractBounds.SingleContract(id)
                } else {
                    ContractBounds.SingleContractDocumentType(id, documentType)
                }
            3 -> ContractBounds.ContractGroup(id)
            else -> null
        }
    }

/** One entry of a fetched identity's `publicKeys` (rs-dpp's JSON of an `IdentityPublicKey`). */
private fun fetchedKey(entry: JsonElement, identityId: ByteArray): PublicKeyEntity {
    val key = entry as? JsonObject ?: unreadable("an entry is not a key")
    val keyId = key.number("id")?.toUIntOrNull() ?: unreadable("a key has no readable id")
    fun bad(what: String): Nothing = unreadable("key $keyId has $what")

    fun <T> known(field: String, name: String, cases: List<T>, ffiValue: (T) -> Int): String {
        val raw = key.number(field) ?: bad("no readable $name")
        if (cases.none { ffiValue(it).toString() == raw }) bad("the unknown $name $raw")
        return raw
    }

    /** An optional `u64` as its bits; absent or null is none. Above 2^53 - 1 it is written as text. */
    fun optionalU64(field: String): Long? {
        val value = key[field]
        if (value == null || value is JsonNull) return null
        return (value as? JsonPrimitive)?.content?.toULongOrNull()?.toLong() ?: bad("no readable $field")
    }

    val bounds = fetchedBounds(key["contractBounds"]) { bad(it) }
    return PublicKeyEntity(
        keyId = keyId.toInt(),
        purpose = known("purpose", "purpose", KeyPurpose.entries) { it.ffiValue },
        securityLevel = known("securityLevel", "security level", SecurityLevel.entries) { it.ffiValue },
        keyType = known("type", "type", KeyType.entries) { it.ffiValue },
        readOnly = (key["readOnly"] as? JsonPrimitive)?.takeUnless { it.isString }
            ?.content?.toBooleanStrictOrNull() ?: bad("no readable readOnly flag"),
        disabledAt = optionalU64("disabledAt"),
        totalBudget = optionalU64("totalBudget"),
        expiresAt = optionalU64("expiresAt"),
        publicKeyData = key.text("data")?.let(::base64OrNull) ?: bad("no readable data"),
        contractBoundsData = bounds.id?.let(::contractBoundsIdToJson),
        contractBoundsDocumentTypeName = bounds.documentTypeName,
        contractBoundsKind = bounds.kind,
        identityId = identityId.toBase58String(),
        identityIdData = identityId,
    )
}

/** The three bounds columns of a fetched key. */
private class FetchedBounds(val kind: Int, val id: ByteArray? = null, val documentTypeName: String? = null)

/** A fetched key's `contractBounds`, which rs-dpp always writes: null for a key without bounds. */
private fun fetchedBounds(value: JsonElement?, bad: (String) -> Nothing): FetchedBounds {
    if (value is JsonNull) return FetchedBounds(0)
    val bounds = value as? JsonObject ?: bad("no readable bounds")
    val type = bounds.text("\$type") ?: bad("no readable bounds")
    val id = bounds.text("id")?.let(::base58Identifier) ?: bad("no readable bounds")
    return when (type) {
        "singleContract" -> FetchedBounds(1, id)
        "documentType" -> {
            val name = bounds.text("documentTypeName")
            if (name.isNullOrEmpty()) bad("no readable bounds")
            FetchedBounds(2, id, name)
        }
        "contractGroup" -> FetchedBounds(3, id)
        else -> bad("bounds of the unknown kind $type")
    }
}

/** The digits of a JSON number; null for text, a boolean, null or a missing field. */
private fun JsonObject.number(field: String): String? =
    (this[field] as? JsonPrimitive)?.takeUnless { it.isString || it.content.toULongOrNull() == null }?.content

private fun JsonObject.text(field: String): String? =
    (this[field] as? JsonPrimitive)?.takeIf { it.isString }?.content

private fun base64OrNull(text: String): ByteArray? = try {
    Base64.getDecoder().decode(text)
} catch (_: IllegalArgumentException) {
    null
}

private fun unreadable(reason: String): Nothing =
    throw DashSdkError.SerializationError("This identity's keys could not be read, so nothing was stored: $reason.")
