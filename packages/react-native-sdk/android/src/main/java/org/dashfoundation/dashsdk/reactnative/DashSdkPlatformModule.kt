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
import org.dashfoundation.dashsdk.queries.finalizedEpochInfos
import org.dashfoundation.dashsdk.queries.platformStatus
import org.dashfoundation.dashsdk.queries.protocolVersionInfo
import org.dashfoundation.dashsdk.services.DataManager
import org.dashfoundation.dashsdk.wallet.coreWalletState
import org.dashfoundation.dashsdk.wallet.identityManagerOutOfWalletIds
import org.dashfoundation.dashsdk.wallet.identityManagerWalletIdentities
import org.dashfoundation.dashsdk.wallet.identitySyncConfigSnapshot
import org.dashfoundation.dashsdk.wallet.identityWalletState
import org.dashfoundation.dashsdk.wallet.instantSendLockTxids
import org.dashfoundation.dashsdk.wallet.listWalletIdsAtomic
import org.dashfoundation.dashsdk.wallet.platformAddressProviderState
import org.dashfoundation.dashsdk.wallet.platformAddressSyncConfigSnapshot
import org.dashfoundation.dashsdk.wallet.trackedAssetLocksSnapshot

/**
 * The platform area's module, `DashSdkPlatform`: the codegen spec of
 * `src/NativeDashSdkPlatform.ts` over the Kotlin SDK. Platform's system
 * queries, blocks and transition status on the manager's `Sdk`, the SDK's
 * quorum settings and version, and the diagnostics of the manager's stores
 * and loaded wallets.
 *
 * Each call reads every argument first, inside [ModuleCalls.run], then makes
 * one Kotlin SDK call. A call the Kotlin SDK cannot make rejects with
 * [Unavailable.onAndroid] once its arguments are read. A result the SDK
 * returns as JSON text resolves as that text, unchanged and unparsed:
 * parsing it into React Native's values would turn 64-bit numbers into
 * doubles.
 *
 * Event subscriptions are the module's one state ([PlatformSubscriptions]):
 * their events go out through the module's own [EventGate].
 */
class DashSdkPlatformModule(reactContext: ReactApplicationContext) : NativeDashSdkPlatformSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    private val events = calls.eventGate { emitOnEvent(it) }

    private val subscriptions = PlatformSubscriptions(events::emit, calls::logFailure)

    /**
     * Stops events first (see [EventGate]), then cancels every event
     * subscription, then the calls in flight, whose promises reject.
     */
    override fun invalidate() {
        events.close()
        subscriptions.close()
        calls.close()
        super.invalidate()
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
        entry(managerId).sdk.system.protocolVersionUpgradeState()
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
        if (pageSize == null) {
            system.protocolVersionUpgradeVoteStatus(startProTxHash = startProTxHash)
        } else {
            system.protocolVersionUpgradeVoteStatus(startProTxHash = startProTxHash, count = pageSize)
        }
    }

    /** `Sdk.protocolVersionInfo()`. */
    override fun protocolVersionInfo(managerId: String?, promise: Promise) = calls.run(promise) {
        map(PlatformResults.protocolVersionInfo(entry(managerId).sdk.protocolVersionInfo()))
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
        if (count == null) {
            system.epochsInfo(startEpoch = startEpoch, ascending = ascending)
        } else {
            system.epochsInfo(startEpoch = startEpoch, count = count, ascending = ascending)
        }
    }

    /** `Sdk.system.currentEpoch()`. */
    override fun getCurrentEpoch(managerId: String?, promise: Promise) = calls.run(promise) {
        entry(managerId).sdk.system.currentEpoch()
    }

    /** `Sdk.finalizedEpochInfos(startEpoch[, count], ascending)`. */
    override fun getFinalizedEpochInfos(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = Args.of(args, "args")
        val startEpoch = given.optNumber("startEpoch")?.let { Marshal.uint(it, "args.startEpoch").toLong() }
        val count = given.optCount("count")
        val ascending = optBoolean(Marshal.present(args, "args"), "ascending", "args")
            ?: throw BridgeException("args.ascending is missing")
        val sdk = entry(managerId).sdk
        if (count == null) {
            sdk.finalizedEpochInfos(startEpoch = startEpoch, ascending = ascending)
        } else {
            sdk.finalizedEpochInfos(startEpoch = startEpoch, count = count, ascending = ascending)
        }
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
        entry(managerId).sdk.evonodes.proposedEpochBlocksByIds(epochNumber, idsJson)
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
        if (limit == null) {
            evonodes.proposedEpochBlocksByRange(epoch, startAfter = startAfter, startAt = startAt)
        } else {
            evonodes.proposedEpochBlocksByRange(epoch, limit, startAfter, startAt)
        }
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

    /** `Sdk.platformStatus()`, its JSON text. */
    override fun getStatus(managerId: String?, promise: Promise) = calls.run(promise) {
        entry(managerId).sdk.platformStatus()
    }

    /** `Sdk.system.totalCreditsInPlatform()`. */
    override fun getTotalCreditsInPlatform(managerId: String?, promise: Promise) = calls.run(promise) {
        entry(managerId).sdk.system.totalCreditsInPlatform()?.let(Marshal::decimal)
    }

    /** `Sdk.system.currentQuorumsInfo()`. */
    override fun getCurrentQuorumsInfo(managerId: String?, promise: Promise) = calls.run(promise) {
        entry(managerId).sdk.system.currentQuorumsInfo()
    }

    /** `Sdk.system.prefundedSpecializedBalance(id)`, its credits as a decimal string. */
    override fun getPrefundedSpecializedBalance(managerId: String?, id: String?, promise: Promise) =
        calls.run(promise) {
            val balanceId = Marshal.present(id, "id")
            entry(managerId).sdk.system.prefundedSpecializedBalance(balanceId)?.let(PlatformResults::prefundedBalance)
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

    /** `DataManager(database, walletStorage).getDataStatistics()`. */
    override fun getDataStatistics(managerId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        map(PlatformResults.dataStatistics(DataManager(entry.database, entry.walletStorage).getDataStatistics()))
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
        "transaction_accounting" to dao.countTransactionAccounting(),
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

    /** `PlatformWalletManager.listWalletIdsAtomic()`. */
    override fun listWalletIdsAtomic(managerId: String?, promise: Promise) = calls.run(promise) {
        array(manager(managerId).listWalletIdsAtomic().map(Marshal::hex))
    }

    /** `PlatformWalletManager.platformAddressSyncConfigSnapshot()`. */
    override fun platformAddressSyncConfigSnapshot(managerId: String?, promise: Promise) = calls.run(promise) {
        map(PlatformResults.platformAddressSyncConfig(manager(managerId).platformAddressSyncConfigSnapshot()))
    }

    /** `PlatformWalletManager.identitySyncConfigSnapshot()`. */
    override fun identitySyncConfigSnapshot(managerId: String?, promise: Promise) = calls.run(promise) {
        map(PlatformResults.identitySyncConfig(manager(managerId).identitySyncConfigSnapshot()))
    }

    /** `PlatformWalletManager.coreWalletState(walletId)`; `null` when the manager does not hold the wallet. */
    override fun coreWalletState(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val manager = manager(managerId)
        manager.coreWalletState(walletIdBytes(walletId))?.let { map(PlatformResults.coreWalletState(it)) }
    }

    /** `PlatformWalletManager.identityWalletState(walletId)`; `null` when the manager does not hold the wallet. */
    override fun identityWalletState(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val manager = manager(managerId)
        manager.identityWalletState(walletIdBytes(walletId))?.let { map(PlatformResults.identityWalletState(it)) }
    }

    /** `PlatformWalletManager.platformAddressProviderState(walletId)`; `null` when the manager does not hold the wallet. */
    override fun platformAddressProviderState(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            manager.platformAddressProviderState(walletIdBytes(walletId))
                ?.let { map(PlatformResults.platformAddressProviderState(it)) }
        }

    /** `PlatformWalletManager.trackedAssetLocksSnapshot(walletId)`: every tracked lock in memory. */
    override fun trackedAssetLocksInMemory(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            array(manager.trackedAssetLocksSnapshot(walletIdBytes(walletId)).map { map(PlatformResults.trackedAssetLock(it)) })
        }

    /** `PlatformWalletManager.instantSendLockTxids(walletId)`, each wire-order txid in display order. */
    override fun instantSendLockTxids(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val manager = manager(managerId)
        array(manager.instantSendLockTxids(walletIdBytes(walletId)).map(Marshal::displayHex))
    }

    /** `PlatformWalletManager.identityManagerOutOfWalletIds(walletId)`. */
    override fun identityManagerOutOfWalletIds(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            array(manager.identityManagerOutOfWalletIds(walletIdBytes(walletId)).map(Marshal::hex))
        }

    /** `PlatformWalletManager.identityManagerWalletIdentities(walletId)`. */
    override fun identityManagerWalletIdentities(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            array(
                manager.identityManagerWalletIdentities(walletIdBytes(walletId))
                    .map { map(PlatformResults.walletIdentityRow(it)) },
            )
        }

    companion object {
        const val NAME = NativeDashSdkPlatformSpec.NAME
    }

    // ── Event subscriptions ────────────────────────────────────────────

    /**
     * `Sdk.subscribeToEvents(filters, fromBlockHeight, config)` on the
     * manager's SDK, collected by [PlatformSubscriptions]: resolves the first
     * resume height once it is open.
     */
    override fun subscribeToEvents(
        managerId: String?,
        subscriptionId: String?,
        filters: ReadableArray?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        val id = Marshal.present(subscriptionId, "subscriptionId")
        val request = SubscriptionArgs.request(filters, options)
        val entry = entry(managerId)
        subscriptions.open(
            id = id,
            managerId = entry.id,
            onManagerClose = entry::onClose,
            subscription = entry.sdk.subscribeToEvents(request.filters, request.fromBlockHeight, request.config).asSource(),
        )
    }

    /** JavaScript took the subscription's last event. No promise: an id that names none is ignored. */
    override fun acknowledgeSubscriptionEvent(subscriptionId: String?) {
        subscriptionId?.let(subscriptions::acknowledge)
    }

    /** `EventSubscription.cancel()`: `remove()` in JavaScript. Ignored for an id that names none. */
    override fun cancelSubscription(subscriptionId: String?) {
        subscriptionId?.let { subscriptions.cancel(it, PlatformSubscriptions.REMOVED) }
    }
}
