package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.persistence.dao.StorageCountsDao
import org.dashfoundation.dashsdk.services.DataManager

/**
 * The platform area's module, `DashSdkPlatform`: the codegen spec of
 * `src/NativeDashSdkPlatform.ts` over the Kotlin SDK. Platform's system
 * queries, blocks and transition status on the manager's `Sdk`, the SDK's
 * quorum settings and version, and the diagnostics of the manager's stores
 * and loaded wallets.
 *
 * Each call reads every argument first, inside [ModuleCalls.run], then makes
 * one Kotlin SDK call. A call the Kotlin SDK cannot make rejects with
 * [Unavailable.onAndroid] once its arguments are read.
 */
class DashSdkPlatformModule(reactContext: ReactApplicationContext) : NativeDashSdkPlatformSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. It starts nothing per manager. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    /** A result the SDK returns as JSON text, parsed into React Native's values. */
    @Suppress("UNCHECKED_CAST")
    private fun ModuleCalls.json(text: String?): Any? = when (val value = PlatformResults.json(text)) {
        // PlatformResults.json builds every object with String keys.
        is Map<*, *> -> map(value as Map<String, Any?>)
        is List<*> -> array(value)
        else -> value
    }

    private fun unavailable(call: String, sdkCall: String): Nothing =
        throw BridgeException(Unavailable.onAndroid(call, sdkCall))

    /**
     * The boolean field [key] of the object argument [map], or `null` when it
     * is absent. [Args] reads strings and numbers; a boolean is read here, its
     * type checked first, as [Args] does for its own.
     */
    private fun optBoolean(map: ReadableMap, key: String, path: String): Boolean? {
        if (!map.hasKey(key) || map.isNull(key)) return null
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("$path.$key must be a boolean")
        return map.getBoolean(key)
    }

    private fun isGiven(map: ReadableMap, key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    /** Every element of [array], each a string. */
    private fun strings(array: ReadableArray?, name: String): List<String> {
        val elements = Marshal.present(array, name)
        return List(elements.size()) { index ->
            if (elements.isNull(index)) throw BridgeException("$name[$index] is missing")
            if (elements.getType(index) != ReadableType.String) throw BridgeException("$name[$index] must be a string")
            elements.getString(index) ?: throw BridgeException("$name[$index] is missing")
        }
    }

    // ── Protocol and version ───────────────────────────────────────────

    /** `Sdk.system.protocolVersionUpgradeState()`. */
    override fun getProtocolVersionUpgradeState(managerId: String?, promise: Promise) = calls.run(promise) {
        json(entry(managerId).sdk.system.protocolVersionUpgradeState())
    }

    /** `Sdk.system.protocolVersionUpgradeVoteStatus(startProTxHash[, count])`. */
    override fun getProtocolVersionUpgradeVoteStatus(
        managerId: String?,
        startProTxHash: String?,
        count: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val system = entry(managerId).sdk.system
        val pageSize = count?.let { Marshal.count(it, "count") }
        json(
            if (pageSize == null) {
                system.protocolVersionUpgradeVoteStatus(startProTxHash = startProTxHash)
            } else {
                system.protocolVersionUpgradeVoteStatus(startProTxHash = startProTxHash, count = pageSize)
            },
        )
    }

    /** Not available: the Kotlin SDK has no `protocolVersionInfo`. */
    override fun protocolVersionInfo(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("protocolVersionInfo", "protocolVersionInfo")
    }

    // ── Epochs and blocks ──────────────────────────────────────────────

    /** `Sdk.system.epochsInfo(startEpoch[, count], ascending)`, the start epoch as the decimal string it takes. */
    override fun getEpochsInfo(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = Args.of(args, "args")
        val startEpoch = given.optNumber("startEpoch")?.let { Marshal.uint(it, "args.startEpoch").toString() }
        val count = given.optCount("count")
        val ascending = optBoolean(Marshal.present(args, "args"), "ascending", "args")
            ?: throw BridgeException("args.ascending is missing")
        val system = entry(managerId).sdk.system
        json(
            if (count == null) {
                system.epochsInfo(startEpoch = startEpoch, ascending = ascending)
            } else {
                system.epochsInfo(startEpoch = startEpoch, count = count, ascending = ascending)
            },
        )
    }

    /** `Sdk.system.currentEpoch()`. */
    override fun getCurrentEpoch(managerId: String?, promise: Promise) = calls.run(promise) {
        json(entry(managerId).sdk.system.currentEpoch())
    }

    /** Not available: the Kotlin SDK has no finalized epoch query. The arguments are still read first. */
    override fun getFinalizedEpochInfos(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        val given = Args.of(args, "args")
        given.optNumber("startEpoch")?.let { Marshal.uint(it, "args.startEpoch") }
        given.optCount("count")
        optBoolean(Marshal.present(args, "args"), "ascending", "args")
            ?: throw BridgeException("args.ascending is missing")
        unavailable("getFinalizedEpochInfos", "finalized epoch query")
    }

    /** `Sdk.evonodes.proposedEpochBlocksByIds(epoch, idsJson)`, with [ids] written as a JSON array. */
    override fun getEvonodesProposedEpochBlocksByIds(
        managerId: String?,
        epoch: Double?,
        ids: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val epochNumber = Marshal.count(epoch, "epoch")
        val idsJson = PlatformResults.jsonArrayOf(strings(ids, "ids"))
        json(entry(managerId).sdk.evonodes.proposedEpochBlocksByIds(epochNumber, idsJson))
    }

    /** `Sdk.evonodes.proposedEpochBlocksByRange(epoch[, limit], startAfter, startAt)`. */
    override fun getEvonodesProposedEpochBlocksByRange(
        managerId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        if (isGiven(Marshal.present(args, "args"), "orderAscending")) {
            throw BridgeException(
                "args.orderAscending is not available on Android: the Kotlin SDK's " +
                    "proposedEpochBlocksByRange has no orderAscending",
            )
        }
        val epoch = given.count("epoch")
        val limit = given.optCount("limit")
        val startAfter = given.optString("startAfter")
        val startAt = given.optString("startAt")
        val evonodes = entry(managerId).sdk.evonodes
        json(
            if (limit == null) {
                evonodes.proposedEpochBlocksByRange(epoch, startAfter = startAfter, startAt = startAt)
            } else {
                evonodes.proposedEpochBlocksByRange(epoch, limit, startAfter, startAt)
            },
        )
    }

    /** `Sdk.blocks.getBlocks(startHeight, count)`. */
    override fun getBlocks(managerId: String?, startHeight: String?, count: Double?, promise: Promise) =
        calls.run(promise) {
            val height = Marshal.long(Marshal.present(startHeight, "startHeight"), "startHeight")
            val blockCount = Marshal.count(count, "count")
            map(PlatformResults.blocks(entry(managerId).sdk.blocks.getBlocks(height, blockCount)))
        }

    /** `Sdk.blocks.getOwnerTransactionsInBlock(height, ownerId)`. */
    override fun getOwnerTransactionsInBlock(
        managerId: String?,
        height: String?,
        ownerId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val blockHeight = Marshal.long(Marshal.present(height, "height"), "height")
        val owner = Marshal.present(ownerId, "ownerId")
        map(PlatformResults.ownerTransactions(entry(managerId).sdk.blocks.getOwnerTransactionsInBlock(blockHeight, owner)))
    }

    // ── System ─────────────────────────────────────────────────────────

    /** Not available: the Kotlin SDK has no Platform status query. */
    override fun getStatus(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("getStatus", "Platform status query")
    }

    /** `Sdk.system.totalCreditsInPlatform()`. */
    override fun getTotalCreditsInPlatform(managerId: String?, promise: Promise) = calls.run(promise) {
        entry(managerId).sdk.system.totalCreditsInPlatform()?.let(Marshal::decimal)
    }

    /** `Sdk.system.currentQuorumsInfo()`. */
    override fun getCurrentQuorumsInfo(managerId: String?, promise: Promise) = calls.run(promise) {
        json(entry(managerId).sdk.system.currentQuorumsInfo())
    }

    /** `Sdk.system.prefundedSpecializedBalance(id)`. */
    override fun getPrefundedSpecializedBalance(managerId: String?, id: String?, promise: Promise) =
        calls.run(promise) {
            val balanceId = Marshal.present(id, "id")
            json(entry(managerId).sdk.system.prefundedSpecializedBalance(balanceId))
        }

    /** `Sdk.blocks.getRecentStateTransitionStatus(transitionHash)`. */
    override fun getRecentStateTransitionStatus(managerId: String?, transitionHash: String?, promise: Promise) =
        calls.run(promise) {
            val hash = Marshal.present(transitionHash, "transitionHash")
            map(PlatformResults.nodeTransitionStatus(entry(managerId).sdk.blocks.getRecentStateTransitionStatus(hash)))
        }

    /** `Sdk.blocks.getStateTransitionStatusByHash(transitionHash)`. */
    override fun getStateTransitionStatusByHash(managerId: String?, transitionHash: String?, promise: Promise) =
        calls.run(promise) {
            val hash = Marshal.present(transitionHash, "transitionHash")
            map(PlatformResults.transitionStatusByHash(entry(managerId).sdk.blocks.getStateTransitionStatusByHash(hash)))
        }

    // ── The SDK ────────────────────────────────────────────────────────

    /** Not available: the Kotlin SDK has no SDK status. */
    override fun getSdkStatus(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("getSdkStatus", "SDK status")
    }

    /** `Sdk.quorumSource()`. */
    override fun quorumSource(managerId: String?, promise: Promise) = calls.run(promise) {
        PlatformResults.quorumSource(entry(managerId).sdk.quorumSource())
    }

    /** `Sdk.setQuorumMode(mode)`. */
    override fun setQuorumMode(managerId: String?, mode: String?, promise: Promise) = calls.run(promise) {
        val quorumMode = PlatformResults.quorumMode(Marshal.present(mode, "mode"), "mode")
        entry(managerId).sdk.setQuorumMode(quorumMode)
        null
    }

    /** `Sdk.version()`. */
    override fun sdkVersion(promise: Promise) = calls.run(promise) {
        Sdk.version()
    }

    /** `Sdk.hasShielded()`. */
    override fun hasShielded(promise: Promise) = calls.run(promise) {
        Sdk.hasShielded()
    }

    // ── Keychain and keystore ──────────────────────────────────────────

    /** Not available: the Kotlin SDK has no Keychain. */
    override fun keychainService(promise: Promise) = calls.run(promise) {
        unavailable("keychainService", "Keychain service")
    }

    /** Not available: the Kotlin SDK has no `KeychainInspector`. The argument is still read first. */
    override fun listKeychainItems(service: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(service, "service")
        unavailable("listKeychainItems", "KeychainInspector")
    }

    /** `WalletStorage.listEntryNames()`, of the manager's storage. */
    override fun listWalletStorageEntryNames(managerId: String?, promise: Promise) = calls.run(promise) {
        array(entry(managerId).walletStorage.listEntryNames())
    }

    // ── Local data ─────────────────────────────────────────────────────

    /** Not available: the Kotlin SDK has no `getDataStatistics`. */
    override fun getDataStatistics(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("getDataStatistics", "getDataStatistics")
    }

    /** `DataManager(database, walletStorage).count(category)`, its current value. */
    override fun countDataCategory(managerId: String?, category: String?, promise: Promise) = calls.run(promise) {
        val dataCategory = PlatformResults.dataCategory(Marshal.present(category, "category"), "category")
        val entry = entry(managerId)
        Marshal.decimal(DataManager(entry.database, entry.walletStorage).count(dataCategory).first())
    }

    /** `DataManager(database, walletStorage).clear(category)`. */
    override fun clearDataCategory(managerId: String?, category: String?, promise: Promise) = calls.run(promise) {
        val dataCategory = PlatformResults.dataCategory(Marshal.present(category, "category"), "category")
        val entry = entry(managerId)
        DataManager(entry.database, entry.walletStorage).clear(dataCategory)
        null
    }

    /** `DataManager(database, walletStorage).clearAll()`. */
    override fun clearAllData(managerId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        DataManager(entry.database, entry.walletStorage).clearAll()
        null
    }

    /** Each count of `DashDatabase.storageCountsDao()`, its current value, by table. */
    override fun storageCounts(managerId: String?, promise: Promise) = calls.run(promise) {
        val dao = entry(managerId).database.storageCountsDao()
        array(storageCountsOf(dao).map { (table, count) -> PlatformResults.storageCount(table, count.first()) })
    }

    /** Every count `StorageCountsDao` has, by the table it counts. */
    private fun storageCountsOf(dao: StorageCountsDao): List<Pair<String, Flow<Long>>> = listOf(
        "wallets" to dao.countWallets(),
        "accounts" to dao.countAccounts(),
        "transactions" to dao.countTransactions(),
        "transaction_account_involvements" to dao.countTransactionAccountInvolvements(),
        "txos" to dao.countTxos(),
        "core_addresses" to dao.countCoreAddresses(),
        "asset_locks" to dao.countAssetLocks(),
        "identities" to dao.countIdentities(),
        "public_keys" to dao.countPublicKeys(),
        "dpns_names" to dao.countDpnsNames(),
        "dashpay_profiles" to dao.countDashpayProfiles(),
        "dashpay_contact_requests" to dao.countDashpayContactRequests(),
        "data_contracts" to dao.countDataContracts(),
        "document_types" to dao.countDocumentTypes(),
        "documents" to dao.countDocuments(),
        "indices" to dao.countIndices(),
        "keywords" to dao.countKeywords(),
        "properties" to dao.countProperties(),
        "pending_inputs" to dao.countPendingInputs(),
        "tokens" to dao.countTokens(),
        "token_balances" to dao.countTokenBalances(),
        "token_history_events" to dao.countTokenHistoryEvents(),
        "platform_addresses" to dao.countPlatformAddresses(),
        "platform_addresses_sync_states" to dao.countPlatformAddressesSyncStates(),
        "shielded_notes" to dao.countShieldedNotes(),
        "shielded_outgoing_notes" to dao.countShieldedOutgoingNotes(),
        "shielded_activities" to dao.countShieldedActivities(),
        "shielded_sync_states" to dao.countShieldedSyncStates(),
        "shielded_viewing_keys" to dao.countShieldedViewingKeys(),
        "wallet_manager_metadata" to dao.countWalletManagerMetadata(),
    )

    // ── Wallets in memory ──────────────────────────────────────────────

    /** `ManagedPlatformWallet.inMemorySummary()`. */
    override fun inMemorySummary(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        map(PlatformResults.inMemorySummary(wallet(managerId, walletId).inMemorySummary()))
    }

    /** `ManagedPlatformWallet.inMemoryIdentityIds()`. */
    override fun inMemoryIdentityIds(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        array(wallet(managerId, walletId).inMemoryIdentityIds().map(Marshal::hex))
    }

    /** `ManagedPlatformWallet.inMemoryWatchedIdentityIds()`. */
    override fun inMemoryWatchedIdentityIds(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            array(wallet(managerId, walletId).inMemoryWatchedIdentityIds().map(Marshal::hex))
        }

    /** `ManagedPlatformWallet.inMemoryIdentityStates()`. */
    override fun inMemoryIdentityStates(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            array(wallet(managerId, walletId).inMemoryIdentityStates().map(PlatformResults::identityState))
        }

    /** Not available: the Kotlin SDK has no `listWalletIdsAtomic`. */
    override fun listWalletIdsAtomic(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("listWalletIdsAtomic", "listWalletIdsAtomic")
    }

    /** Not available: the Kotlin SDK has no `platformAddressSyncConfigSnapshot`. */
    override fun platformAddressSyncConfigSnapshot(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("platformAddressSyncConfigSnapshot", "platformAddressSyncConfigSnapshot")
    }

    /** Not available: the Kotlin SDK has no `identitySyncConfigSnapshot`. */
    override fun identitySyncConfigSnapshot(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("identitySyncConfigSnapshot", "identitySyncConfigSnapshot")
    }

    /** The arguments of a per-wallet snapshot the Kotlin SDK lacks, read before the refusal. */
    private fun ModuleCalls.readWalletArguments(managerId: String?, walletId: String?) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
    }

    /** Not available: the Kotlin SDK has no `coreWalletState`. */
    override fun coreWalletState(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        readWalletArguments(managerId, walletId)
        unavailable("coreWalletState", "coreWalletState")
    }

    /** Not available: the Kotlin SDK has no `identityWalletState`. */
    override fun identityWalletState(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        readWalletArguments(managerId, walletId)
        unavailable("identityWalletState", "identityWalletState")
    }

    /** Not available: the Kotlin SDK has no `platformAddressProviderState`. */
    override fun platformAddressProviderState(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            readWalletArguments(managerId, walletId)
            unavailable("platformAddressProviderState", "platformAddressProviderState")
        }

    /** Not available: the Kotlin SDK has no `trackedAssetLocks` snapshot. */
    override fun trackedAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        readWalletArguments(managerId, walletId)
        unavailable("trackedAssetLocks", "trackedAssetLocks snapshot")
    }

    /** Not available: the Kotlin SDK has no `instantSendLockTxids`. */
    override fun instantSendLockTxids(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        readWalletArguments(managerId, walletId)
        unavailable("instantSendLockTxids", "instantSendLockTxids")
    }

    /** Not available: the Kotlin SDK has no `identityManagerOutOfWalletIds`. */
    override fun identityManagerOutOfWalletIds(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            readWalletArguments(managerId, walletId)
            unavailable("identityManagerOutOfWalletIds", "identityManagerOutOfWalletIds")
        }

    /** Not available: the Kotlin SDK has no `identityManagerWalletIdentities`. */
    override fun identityManagerWalletIdentities(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            readWalletArguments(managerId, walletId)
            unavailable("identityManagerWalletIdentities", "identityManagerWalletIdentities")
        }

    companion object {
        const val NAME = NativeDashSdkPlatformSpec.NAME
    }
}
