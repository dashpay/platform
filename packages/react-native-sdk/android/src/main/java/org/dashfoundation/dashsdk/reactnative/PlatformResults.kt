package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.queries.NodeReportedTransitionError
import org.dashfoundation.dashsdk.queries.NodeTransitionStatus
import org.dashfoundation.dashsdk.queries.OwnerTransactionsInBlock
import org.dashfoundation.dashsdk.queries.PlatformBlock
import org.dashfoundation.dashsdk.queries.PlatformBlockList
import org.dashfoundation.dashsdk.queries.PlatformBlockTransaction
import org.dashfoundation.dashsdk.queries.ProtocolVersionInfo
import org.dashfoundation.dashsdk.queries.TransitionStatusByHash
import org.dashfoundation.dashsdk.services.DataManager
import org.dashfoundation.dashsdk.wallet.CoreWalletStateSnapshot
import org.dashfoundation.dashsdk.wallet.IdentitySyncConfigSnapshot
import org.dashfoundation.dashsdk.wallet.IdentityWalletStateSnapshot
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformAddressProviderStateSnapshot
import org.dashfoundation.dashsdk.wallet.PlatformAddressSyncConfigSnapshot
import org.dashfoundation.dashsdk.wallet.TrackedAssetLockSnapshot
import org.dashfoundation.dashsdk.wallet.WalletIdentityRow
import org.json.JSONArray

/**
 * The platform area's conversions ([DashSdkPlatformModule]): its arguments
 * into the Kotlin SDK's types, and the SDK's results into the plain shapes of
 * `src/NativeDashSdkPlatform.ts`, as Kotlin maps and lists the module hands
 * to React Native. Every 64-bit quantity is a decimal string and bytes are
 * lowercase hex. A refusal is a [BridgeException] naming the argument, never
 * its value.
 */
internal object PlatformResults {

    // ── Arguments ──────────────────────────────────────────────────────

    /** `QuorumMode` by its contract name. */
    fun quorumMode(name: String, field: String): Sdk.QuorumMode = when (name) {
        "auto" -> Sdk.QuorumMode.AUTO
        "spv" -> Sdk.QuorumMode.SPV
        "trusted" -> Sdk.QuorumMode.TRUSTED
        else -> throw BridgeException("$field must be 'auto', 'spv' or 'trusted'")
    }

    /** `DataManager.Category` by its contract name. */
    fun dataCategory(name: String, field: String): DataManager.Category = when (name) {
        "wallets" -> DataManager.Category.WALLETS
        "transactions" -> DataManager.Category.TRANSACTIONS
        "identities" -> DataManager.Category.IDENTITIES
        "dpns" -> DataManager.Category.DPNS
        "dashpay" -> DataManager.Category.DASHPAY
        "contracts" -> DataManager.Category.CONTRACTS
        "tokens" -> DataManager.Category.TOKENS
        "platformAddresses" -> DataManager.Category.PLATFORM_ADDRESSES
        "shielded" -> DataManager.Category.SHIELDED
        "assetLocks" -> DataManager.Category.ASSET_LOCKS
        else -> throw BridgeException(
            "$field must be one of 'wallets', 'transactions', 'identities', 'dpns', 'dashpay', " +
                "'contracts', 'tokens', 'platformAddresses', 'shielded', 'assetLocks'",
        )
    }

    /** The ids the Kotlin SDK takes as a JSON array of strings, from the strings given. */
    fun jsonArrayOf(values: List<String>): String = JSONArray(values).toString()

    // ── Results ────────────────────────────────────────────────────────

    fun quorumSource(source: Sdk.QuorumSource): String = when (source) {
        Sdk.QuorumSource.TRUSTED -> "trusted"
        Sdk.QuorumSource.SPV -> "spv"
        Sdk.QuorumSource.CUSTOM -> "custom"
    }

    fun blockTransaction(transaction: PlatformBlockTransaction): Map<String, Any?> = mapOf(
        "hash" to transaction.hash,
        "code" to transaction.code.toDouble(),
        "executed" to transaction.executed,
        "gasUsed" to transaction.gasUsed.toString(),
        "resultData" to transaction.resultData,
        "type" to transaction.type,
        "ownerId" to transaction.ownerId,
    )

    fun block(block: PlatformBlock): Map<String, Any?> = mapOf(
        "height" to Marshal.decimal(block.height),
        "hash" to block.hash,
        "timeMs" to Marshal.decimal(block.timeMs),
        "coreChainLockedHeight" to block.coreChainLockedHeight.toDouble(),
        "appHash" to block.appHash,
        "proposerProTxHash" to block.proposerProTxHash,
        "transactions" to block.transactions.map(::blockTransaction),
    )

    fun blocks(list: PlatformBlockList): Map<String, Any?> = mapOf(
        "proved" to list.proved,
        "blocks" to list.blocks.map(::block),
    )

    fun ownerTransactions(answer: OwnerTransactionsInBlock): Map<String, Any?> = mapOf(
        "proved" to answer.proved,
        "height" to Marshal.decimal(answer.height),
        "transactions" to answer.transactions.map(::blockTransaction),
    )

    private fun reportedError(error: NodeReportedTransitionError?): Map<String, Any?>? = error?.let {
        mapOf(
            "code" to it.code.toDouble(),
            "message" to it.message,
            "consensusError" to it.consensusError,
        )
    }

    private fun decimalOrNull(value: Long?): String? = value?.let(Marshal::decimal)

    private val prefundedBalanceJson = Regex("""^\{"balance":(0|[1-9][0-9]{0,19})\}$""")

    /**
     * The credits of `Sdk.system.prefundedSpecializedBalance`'s
     * `{"balance":<credits>}` as the decimal string iOS gives, read from the
     * text so a `u64` above `Long.MAX_VALUE` keeps every digit. Any other
     * text is a `bridge` error.
     */
    fun prefundedBalance(json: String): String =
        prefundedBalanceJson.matchEntire(json)?.groupValues?.get(1)
            ?: throw BridgeException("prefundedSpecializedBalance returned unexpected JSON: $json")

    fun nodeTransitionStatus(status: NodeTransitionStatus): Map<String, Any?> = mapOf(
        "proved" to status.proved,
        "status" to when (status.status) {
            NodeTransitionStatus.Status.COMMITTED -> "committed"
            NodeTransitionStatus.Status.PENDING -> "pending"
            NodeTransitionStatus.Status.UNKNOWN -> "unknown"
        },
        "height" to decimalOrNull(status.height),
        "error" to reportedError(status.error),
        "nodeHeight" to decimalOrNull(status.nodeHeight),
    )

    fun transitionStatusByHash(status: TransitionStatusByHash): Map<String, Any?> = mapOf(
        "proved" to status.proved,
        "status" to when (status.status) {
            TransitionStatusByHash.Status.IN_BLOCK -> "inBlock"
            TransitionStatusByHash.Status.COMMITTED_NOT_PROVED -> "committedNotProved"
            TransitionStatusByHash.Status.COMMITTED_REFUTED -> "committedRefuted"
            TransitionStatusByHash.Status.PENDING -> "pending"
            TransitionStatusByHash.Status.UNKNOWN -> "unknown"
        },
        "blockHeight" to decimalOrNull(status.blockHeight),
        "blockHash" to status.blockHash,
        "blockTimeMs" to decimalOrNull(status.blockTimeMs),
        "transaction" to status.transaction?.let(::blockTransaction),
        "height" to decimalOrNull(status.height),
        "error" to reportedError(status.error),
        "nodeHeight" to decimalOrNull(status.nodeHeight),
    )

    fun storageCount(model: String, count: Long): Map<String, Any?> = mapOf(
        "model" to model,
        "count" to Marshal.decimal(count),
    )

    /** `ProtocolVersionInfo`. */
    fun protocolVersionInfo(info: ProtocolVersionInfo): Map<String, Any?> = mapOf(
        "verifiedVersion" to info.verifiedVersion?.toDouble(),
        "effectiveVersion" to info.effectiveVersion.toDouble(),
        "maximumSupportedVersion" to info.maximumSupportedVersion.toDouble(),
        "newerProtocolAvailable" to info.newerProtocolAvailable,
        "zeroPriceIsFree" to info.zeroPriceIsFree,
    )

    /** `DataStatistics`: each count a decimal string, as on iOS. */
    fun dataStatistics(stats: DataManager.DataStatistics): Map<String, Any?> = mapOf(
        "identities" to Marshal.decimal(stats.identities),
        "documents" to Marshal.decimal(stats.documents),
        "contracts" to Marshal.decimal(stats.contracts),
        "tokenBalances" to Marshal.decimal(stats.tokenBalances),
    )

    /** `PlatformAddressSyncConfigSnapshot`: the 64-bit values as decimal strings. */
    fun platformAddressSyncConfig(snapshot: PlatformAddressSyncConfigSnapshot): Map<String, Any?> = mapOf(
        "intervalSeconds" to snapshot.intervalSeconds.toString(),
        "watchListSize" to snapshot.watchListSize.toDouble(),
        "lastEventUnixSeconds" to snapshot.lastEventUnixSeconds.toString(),
    )

    /** `IdentitySyncConfigSnapshot`. */
    fun identitySyncConfig(snapshot: IdentitySyncConfigSnapshot): Map<String, Any?> = mapOf(
        "intervalSeconds" to snapshot.intervalSeconds.toString(),
        "queueDepth" to snapshot.queueDepth.toDouble(),
    )

    /** `CoreWalletStateSnapshot`. */
    fun coreWalletState(snapshot: CoreWalletStateSnapshot): Map<String, Any?> = mapOf(
        "syncedHeight" to snapshot.syncedHeight.toDouble(),
        "lastProcessedHeight" to snapshot.lastProcessedHeight.toDouble(),
    )

    /** `IdentityWalletStateSnapshot`. */
    fun identityWalletState(snapshot: IdentityWalletStateSnapshot): Map<String, Any?> = mapOf(
        "lastScannedIndex" to snapshot.lastScannedIndex.toDouble(),
        "scanPending" to snapshot.scanPending,
    )

    /** `PlatformAddressProviderStateSnapshot`. */
    fun platformAddressProviderState(snapshot: PlatformAddressProviderStateSnapshot): Map<String, Any?> = mapOf(
        "initialized" to snapshot.initialized,
        "accountsWatched" to snapshot.accountsWatched.toDouble(),
        "foundCount" to snapshot.foundCount.toDouble(),
        "knownBalancesCount" to snapshot.knownBalancesCount.toDouble(),
        "watermarkHeight" to snapshot.watermarkHeight.toDouble(),
    )

    /** `TrackedAssetLockSnapshot`; the SDK's wire-order txid is written in display order ([Marshal.displayHex]). */
    fun trackedAssetLock(lock: TrackedAssetLockSnapshot): Map<String, Any?> = mapOf(
        "outpointTxid" to Marshal.displayHex(lock.outpointTxid),
        "outpointVout" to lock.outpointVout.toDouble(),
        "lockType" to lock.lockType.toDouble(),
        "status" to lock.status.toDouble(),
        "registrationIndex" to lock.registrationIndex.toDouble(),
        "instantLockPresent" to lock.instantLockPresent,
        "chainLockHeight" to lock.chainLockHeight.toDouble(),
        "identityRecipient" to lock.identityRecipient?.let(Marshal::hex),
        "identityRecipientUnassigned" to lock.identityRecipientUnassigned,
    )

    /** `WalletIdentityRow`. */
    fun walletIdentityRow(row: WalletIdentityRow): Map<String, Any?> = mapOf(
        "registrationIndex" to row.registrationIndex.toDouble(),
        "identityId" to Marshal.hex(row.identityId),
    )

    fun inMemorySummary(summary: ManagedPlatformWallet.InMemorySummary): Map<String, Any?> = mapOf(
        "identitiesCount" to summary.identitiesCount.toDouble(),
        "watchedCount" to summary.watchedCount.toDouble(),
        "lastScannedIndex" to summary.lastScannedIndex.toDouble(),
        "trackedAssetLocksCount" to summary.trackedAssetLocksCount.toDouble(),
    )

    fun identityState(state: ManagedPlatformWallet.IdentityState): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(state.identityId),
        "index" to state.index.toDouble(),
        "watched" to state.watched,
        "status" to when (state.status) {
            ManagedPlatformWallet.IdentityStatus.UNKNOWN -> "unknown"
            ManagedPlatformWallet.IdentityStatus.PENDING_CREATION -> "pendingCreation"
            ManagedPlatformWallet.IdentityStatus.ACTIVE -> "active"
            ManagedPlatformWallet.IdentityStatus.FAILED_CREATION -> "failedCreation"
            ManagedPlatformWallet.IdentityStatus.NOT_FOUND -> "notFound"
        },
    )
}
