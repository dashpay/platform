package org.dashfoundation.dashsdk.persistence

import androidx.room.withTransaction
import java.util.Date
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.ContractSaveNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.KeywordEntity
import org.dashfoundation.dashsdk.persistence.tokens.TokenMaterializer
import org.dashfoundation.dashsdk.queries.ContractWithSerialization
import org.dashfoundation.dashsdk.tokens.base58Identifier

/** What a save did to the stored contract. Rust decides it (`plan_contract_save`). */
enum class DataContractSaveChange(
    /** The name Rust and the React Native package know the change by. */
    val wireName: String,
) {
    /** The contract was not stored; it is now. */
    ADDED("added"),

    /** A newer version replaced the stored one. */
    UPDATED("updated"),

    /** The stored version is the fetched one; its rows were written again. */
    UNCHANGED("unchanged"),

    /** The stored version is newer than the fetched one (the node is behind) and was kept. */
    KEPT_NEWER("keptNewer"),
}

/** The row a save left in the store, and what the save did to it. */
data class SavedDataContract(
    val contract: DataContractEntity,
    val change: DataContractSaveChange,
)

/**
 * Fetch the data contract [contractId] (base58) and save it in [database] with
 * its token rows, for this SDK's network. `TokenDao.getTokensByNetwork` and the
 * capability queries then serve its tokens. Port of Swift
 * `SDK.saveDataContract(id:name:minimumVersion:in:)`.
 *
 * Saving a contract that is already stored brings it up to date and adds no
 * second row. The stored row keeps its name and creation date, and its tokens
 * keep their paused status, creation date, balances and history. A stored
 * version newer than the fetched one is kept ([DataContractSaveChange.KEPT_NEWER]).
 *
 * The contract, its keywords and its token rows are written in one
 * transaction, after the contract is put in the SDK's context
 * ([org.dashfoundation.dashsdk.queries.Contracts.loadKnownContracts]), so a
 * failure of either stores nothing. A failure to store leaves the contract in
 * the SDK's context: it is the one Platform proved, stored or not. When the
 * stored version is kept, that one is put in the context, unless its row holds
 * no serialization ([DataContractEntity.binarySerialization] is null): then
 * nothing is put in the context, and a save that fetches that version or a
 * newer one stores it.
 *
 * @param name the name to store a new contract under; null or blank for one
 *   made from its token, its first document type or its id.
 * @param minimumVersion the version the caller knows Platform holds, such as
 *   that of an update just confirmed: an older answer is refused.
 * @throws DashSdkError.NotFound when Platform holds no such contract.
 * @throws DashSdkError when the fetch fails, the answer is older than
 *   [minimumVersion], or the contract is stored for another network (the store
 *   keeps one row per contract id).
 */
suspend fun Sdk.saveDataContract(
    database: DashDatabase,
    contractId: String,
    name: String? = null,
    minimumVersion: UInt = 0u,
): SavedDataContract {
    val id = base58Identifier(contractId)
        ?: throw DashSdkError.InvalidParameter("contractId is not a base58 32-byte identifier")
    val fetched = contracts.fetchWithSerialization(contractId)
        ?: throw DashSdkError.NotFound("Data contract not found")
    return database.storeDataContract(
        contractId = id,
        fetched = fetched,
        network = network,
        name = name,
        plan = { stored -> planContractSave(fetched.json, id, stored, network, minimumVersion) },
        register = { contracts.loadKnownContracts(listOf(contractId to it)) },
    )
}

/**
 * [saveDataContract] for a contract the caller already holds, such as the one
 * a confirmed token configuration update returns
 * ([org.dashfoundation.dashsdk.tokens.TokenConfigUpdateOutcome.Applied]).
 * Writes the store only: no network call, and nothing is put in an SDK's
 * context. Port of Swift `DataContractStore.save`.
 *
 * @param contractId the 32-byte id [fetched] must have.
 * @param network the network [fetched] came from.
 */
suspend fun DashDatabase.storeDataContract(
    contractId: ByteArray,
    fetched: ContractWithSerialization,
    network: Network,
    name: String? = null,
): SavedDataContract = storeDataContract(
    contractId = contractId,
    fetched = fetched,
    network = network,
    name = name,
    plan = { stored -> planContractSave(fetched.json, contractId, stored, network, 0u) },
    register = {},
)

/** What Rust says to do with a fetched contract. */
internal data class ContractSavePlan(
    val change: DataContractSaveChange,
    val defaultName: String,
) {
    companion object {
        /** Decode the JSON `platform_wallet_plan_contract_save` writes. */
        fun fromJson(json: String): ContractSavePlan {
            val root = Json.parseToJsonElement(json).jsonObject
            val change = root.text("change")
            return ContractSavePlan(
                change = DataContractSaveChange.entries.firstOrNull { it.wireName == change }
                    ?: throw DashSdkError.InternalError("Unknown contract save change $change"),
                defaultName = root.text("defaultName")
                    ?: throw DashSdkError.InternalError("The contract save plan names no default"),
            )
        }
    }
}

private fun planContractSave(
    contractJson: String,
    contractId: ByteArray,
    stored: DataContractEntity?,
    network: Network,
    minimumVersion: UInt,
): ContractSavePlan {
    NativeLoader.ensureLoaded()
    return ContractSavePlan.fromJson(
        mapNativeErrors {
            ContractSaveNative.planContractSave(
                contractJson = contractJson,
                contractId = contractId,
                hasStored = stored != null,
                storedVersion = (stored?.version ?: 0).toLong(),
                storedOnThisNetwork = stored?.networkRaw == network.ffiValue,
                minimumVersion = minimumVersion.toLong(),
            )
        },
    )
}

/**
 * The transaction of a save: read the stored row, ask [plan] what to do, put
 * the serialization of the contract the store ends up with in the SDK's context
 * with [register], write. A throw from either leaves the store as it was.
 */
internal suspend fun DashDatabase.storeDataContract(
    contractId: ByteArray,
    fetched: ContractWithSerialization,
    network: Network,
    name: String?,
    plan: (stored: DataContractEntity?) -> ContractSavePlan,
    register: suspend (serialization: ByteArray) -> Unit,
): SavedDataContract = withTransaction {
    val contracts = dataContractDao()
    val stored = contracts.getById(contractId)
    val (change, defaultName) = plan(stored)
    if (stored != null && change == DataContractSaveChange.KEPT_NEWER) {
        // The SDK's context gets the version this device goes on using, not
        // the older one the node answered with. Its token rows are written
        // again, which repairs a row an older build stored without them.
        stored.binarySerialization?.let { register(it) }
        val touched = stored.copy(lastAccessedAt = Date())
        contracts.upsert(touched)
        TokenMaterializer.materialize(touched, this)
        return@withTransaction SavedDataContract(touched, change)
    }

    fetched.binarySerialization?.let { register(it) }

    val root = Json.parseToJsonElement(fetched.json).jsonObject
    val fresh = contractRow(contractId, root, fetched, network, name?.trim()?.ifEmpty { null } ?: defaultName)
    val row = fresh.copy(
        name = stored?.name ?: fresh.name,
        createdAt = stored?.createdAt ?: fresh.createdAt,
        ownerIdentityId = fresh.ownerId?.takeIf { identityDao().getByIdentityId(it) != null },
    )
    contracts.upsert(row)
    documentDao().deleteKeywordsOfContract(contractId)
    val idBase58 = contractId.toBase58String()
    for (keyword in (root["keywords"] as? JsonArray).orEmpty()) {
        val text = (keyword as? JsonPrimitive)?.contentOrNull ?: continue
        documentDao().upsertKeyword(KeywordEntity("${idBase58}_$text", text, idBase58, contractId))
    }
    TokenMaterializer.materialize(row, this)
    SavedDataContract(row, change)
}

/** The row of a contract as the contract fetch returns it. */
private fun contractRow(
    contractId: ByteArray,
    root: JsonObject,
    fetched: ContractWithSerialization,
    network: Network,
    name: String,
): DataContractEntity {
    val documents = root.section("documentSchemas") ?: root.section("documents") ?: JsonObject(emptyMap())
    val tokens = root.section("tokens")?.takeIf { it.isNotEmpty() }
    val config = root.section("config") ?: root
    val now = Date()
    return DataContractEntity(
        id = contractId,
        name = name,
        serializedContract = fetched.json.toByteArray(),
        binarySerialization = fetched.binarySerialization,
        version = root.text("version")?.toIntOrNull(),
        ownerId = root.text("ownerId")?.let(::base58Identifier),
        contractDescription = root.text("description"),
        schemaData = documents.toString().toByteArray(),
        documentTypesData = JsonArray(documents.keys.map(::JsonPrimitive)).toString().toByteArray(),
        groupsData = root.section("groups")?.takeIf { it.isNotEmpty() }?.toString()?.toByteArray(),
        networkRaw = network.ffiValue,
        createdAt = now,
        lastAccessedAt = now,
        lastUpdated = now,
        lastSyncedAt = now,
        canBeDeleted = config.flag("canBeDeleted") ?: false,
        readonly = config.flag("readonly") ?: false,
        keepsHistory = config.flag("keepsHistory") ?: false,
        documentsKeepHistoryContractDefault = config.flag("documentsKeepHistoryContractDefault") ?: false,
        documentsMutableContractDefault = config.flag("documentsMutableContractDefault") ?: true,
        documentsCanBeDeletedContractDefault = config.flag("documentsCanBeDeletedContractDefault") ?: true,
        hasTokens = tokens != null,
        tokensData = tokens?.toString()?.toByteArray(),
    )
}

private fun JsonObject.section(key: String): JsonObject? = this[key] as? JsonObject

private fun JsonObject.text(key: String): String? = (this[key] as? JsonPrimitive)?.contentOrNull

private fun JsonObject.flag(key: String): Boolean? = text(key)?.toBooleanStrictOrNull()
