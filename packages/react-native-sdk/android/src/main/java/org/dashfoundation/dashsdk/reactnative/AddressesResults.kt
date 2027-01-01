package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.credits.FundingInput
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.queries.AddressBranchState
import org.dashfoundation.dashsdk.queries.AddressLeafBoundary
import org.dashfoundation.dashsdk.queries.AddressPublicKeyEntry
import org.dashfoundation.dashsdk.queries.AddressTreeElement
import org.dashfoundation.dashsdk.queries.AddressTrunkState
import org.dashfoundation.dashsdk.queries.BlockAddressBalanceChanges
import org.dashfoundation.dashsdk.queries.CompactedAddressChange
import org.dashfoundation.dashsdk.queries.CompactedBlockRange
import org.dashfoundation.dashsdk.queries.CreditOperation
import org.dashfoundation.dashsdk.wallet.BalanceHistoryEntry
import org.dashfoundation.dashsdk.wallet.CompactedBalanceHistoryEntry
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.P2pqkhAddressRecord
import org.dashfoundation.dashsdk.wallet.P2pqkhBalance
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscovery
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.dashsdk.wallet.P2pqkhWithdrawalPreflight
import org.dashfoundation.dashsdk.wallet.WithdrawalAmountPreflight
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.dashsdk.wallet.PlatformAddressBalanceHistory
import org.json.JSONArray
import org.json.JSONObject

/**
 * The Platform address area's Kotlin SDK results as the plain shapes of
 * `src/NativeDashSdkAddresses.ts`: maps, lists, strings, numbers, booleans
 * and `null`. Every field is copied; nothing is renamed, filtered, sorted or
 * defaulted. 64-bit quantities are written unsigned ([Marshal.decimal]), and
 * a 32-bit unsigned quantity the SDK holds in an `Int` as a non-negative
 * number.
 */
internal object AddressesResults {
    /** A 32-bit unsigned quantity the SDK carries in an `Int`, as a JavaScript number. */
    private fun unsigned(value: Int): Long = Integer.toUnsignedLong(value)

    /** `PlatformAddressRow`: one `PlatformAddressEntity`. */
    fun platformAddressRow(row: PlatformAddressEntity): Map<String, Any?> = mapOf(
        "address" to row.address,
        "addressType" to row.addressType,
        "addressHash" to Marshal.hex(row.addressHash),
        "publicKey" to Marshal.hex(row.publicKey),
        "accountIndex" to unsigned(row.accountIndex).toDouble(),
        "addressIndex" to unsigned(row.addressIndex).toDouble(),
        "derivationPath" to row.derivationPath,
        "isUsed" to row.isUsed,
        "balance" to Marshal.decimal(row.balance),
        "nonce" to unsigned(row.nonce).toDouble(),
        "firstSeenHeight" to unsigned(row.firstSeenHeight).toDouble(),
        "lastSeenHeight" to unsigned(row.lastSeenHeight).toString(),
        "createdAtMs" to row.createdAt.time.toString(),
        "lastUpdatedMs" to row.lastUpdated.time.toString(),
    )

    /** `PlatformAddressBalance`: one `FundingInput` of `addressesWithBalances()`. */
    fun addressBalance(entry: FundingInput): Map<String, Any?> = mapOf(
        "addressType" to entry.addressType,
        "hash" to Marshal.hex(entry.hash),
        "credits" to Marshal.decimal(entry.credits),
    )

    /** `PlatformAddressMinAmounts`. */
    fun minAmounts(amounts: ManagedPlatformWallet.MinAmounts): Map<String, Any?> = mapOf(
        "minInput" to Marshal.decimal(amounts.minInput),
        "minOutput" to Marshal.decimal(amounts.minOutput),
    )

    /** `WithdrawalPayout`. */
    fun withdrawalPayout(payout: WithdrawalPayout): Map<String, Any?> = mapOf(
        "coreFee" to Marshal.decimal(payout.coreFee),
        "payout" to Marshal.decimal(payout.payout),
        "minimum" to Marshal.decimal(payout.minimum),
    )

    /**
     * `PlatformAddressUpdatedBalance`. The Kotlin SDK's `UpdatedBalance`
     * carries no nonce, account index or address index: those are `null`.
     */
    fun updatedBalance(entry: ManagedPlatformWallet.UpdatedBalance): Map<String, Any?> = mapOf(
        "addressType" to entry.addressType,
        "hash" to Marshal.hex(entry.hash),
        "balance" to Marshal.decimal(entry.balance),
        "nonce" to null,
        "accountIndex" to null,
        "addressIndex" to null,
    )

    fun updatedBalances(entries: List<ManagedPlatformWallet.UpdatedBalance>): List<Map<String, Any?>> =
        entries.map(::updatedBalance)

    /** `PlatformAddressBalanceHistory`. */
    fun balanceHistory(history: PlatformAddressBalanceHistory): Map<String, Any?> = mapOf(
        "recent" to history.recent.map(::historyEntry),
        "compacted" to history.compacted.map(::compactedHistoryEntry),
        "provedHeight" to Marshal.decimal(history.provedHeight),
    )

    private fun historyEntry(entry: BalanceHistoryEntry): Map<String, Any?> = mapOf(
        "blockHeight" to Marshal.decimal(entry.blockHeight),
        "addressType" to entry.addressType,
        "hash" to entry.hashHex,
        "address" to entry.address,
        "change" to when (val change = entry.change) {
            is BalanceHistoryEntry.Change.Set -> mapOf("kind" to "set", "credits" to Marshal.decimal(change.credits))
            is BalanceHistoryEntry.Change.Added -> mapOf("kind" to "added", "credits" to Marshal.decimal(change.credits))
        },
    )

    private fun compactedHistoryEntry(entry: CompactedBalanceHistoryEntry): Map<String, Any?> = mapOf(
        "startBlockHeight" to Marshal.decimal(entry.startBlockHeight),
        "endBlockHeight" to Marshal.decimal(entry.endBlockHeight),
        "addressType" to entry.addressType,
        "hash" to entry.hashHex,
        "address" to entry.address,
        "change" to when (val change = entry.change) {
            is CompactedBalanceHistoryEntry.Change.SetFinal ->
                mapOf("kind" to "setFinal", "credits" to Marshal.decimal(change.credits))
            is CompactedBalanceHistoryEntry.Change.Additions -> mapOf(
                "kind" to "additions",
                "total" to Marshal.decimal(change.total),
                "entries" to change.entries.map { addition(it.blockHeight, it.credits) },
            )
        },
    )

    /** `PlatformAddressCreditAddition`. */
    private fun addition(blockHeight: Long, credits: Long): Map<String, Any?> = mapOf(
        "blockHeight" to Marshal.decimal(blockHeight),
        "credits" to Marshal.decimal(credits),
    )

    /**
     * `PlatformWithdrawalPreflight` of the Kotlin SDK's full-balance
     * preflight, which reports no input count or range: those are `null`.
     */
    fun preflight(preflight: P2pqkhWithdrawalPreflight): Map<String, Any?> = mapOf(
        "canWithdraw" to preflight.canWithdraw,
        "netWithdrawable" to Marshal.decimal(preflight.netWithdrawable),
        "estimatedFee" to Marshal.decimal(preflight.estimatedFee),
        "reason" to preflight.reason,
        "inputCount" to null,
        "minWithdrawable" to null,
        "maxWithdrawable" to null,
    )

    /**
     * `PlatformWithdrawalPreflight` of the Kotlin SDK's amount preflight:
     * every field the Swift SDK's amount preflight reports, `amount` as
     * `netWithdrawable`.
     */
    fun amountPreflight(preflight: WithdrawalAmountPreflight): Map<String, Any?> = mapOf(
        "canWithdraw" to preflight.canWithdraw,
        "netWithdrawable" to Marshal.decimal(preflight.amount),
        "estimatedFee" to Marshal.decimal(preflight.estimatedFee),
        "reason" to preflight.reason,
        "inputCount" to preflight.inputCount.toDouble(),
        "minWithdrawable" to preflight.minWithdrawable?.let(Marshal::decimal),
        "maxWithdrawable" to preflight.maxWithdrawable?.let(Marshal::decimal),
    )

    /** `PostQuantumAddress`. */
    fun postQuantumAddress(address: P2pqkhAddress): Map<String, Any?> = mapOf(
        "hash" to Marshal.hex(address.hash),
        "destination" to Marshal.hex(address.destination.storageBytes),
        "bech32m" to address.bech32m,
    )

    /** `PostQuantumAddressRecord`. */
    fun postQuantumRecord(record: P2pqkhAddressRecord): Map<String, Any?> = mapOf(
        "address" to postQuantumAddress(record.address),
        "accountIndex" to record.accountIndex.toDouble(),
        "keyClass" to record.keyClass.toDouble(),
        "keyType" to record.keyType.toDouble(),
        "addressIndex" to record.addressIndex.toDouble(),
        "funds" to record.funds?.let {
            mapOf(
                "balance" to Marshal.decimal(it.balance),
                "nonce" to it.nonce.toDouble(),
                "asOfHeight" to Marshal.decimal(it.asOfHeight),
            )
        },
        "isUsed" to record.isUsed,
    )

    /** `PostQuantumBalance`. */
    fun postQuantumBalance(balance: P2pqkhBalance): Map<String, Any?> = mapOf(
        "proven" to Marshal.decimal(balance.proven),
        "unprovenAddresses" to Marshal.decimal(balance.unprovenAddresses),
    )

    /** `NativePostQuantumDiscovery`. */
    fun postQuantumDiscovery(discovery: P2pqkhDiscovery): Map<String, Any?> = mapOf(
        "end" to postQuantumDiscoveryEnd(discovery.end),
        "derived" to Marshal.decimal(discovery.derived),
        "passes" to unsigned(discovery.passes).toDouble(),
        "showsEveryCredit" to discovery.showsEveryCredit,
    )

    /** `PostQuantumDiscoveryEnd`. */
    fun postQuantumDiscoveryEnd(end: P2pqkhDiscoveryEnd): String = when (end) {
        P2pqkhDiscoveryEnd.NOT_ENDED -> "notEnded"
        P2pqkhDiscoveryEnd.COMPLETE -> "complete"
        P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE -> "networkWithoutAddressType"
        P2pqkhDiscoveryEnd.UNRESOLVED -> "unresolved"
        P2pqkhDiscoveryEnd.PASS_LIMIT -> "passLimit"
        P2pqkhDiscoveryEnd.STOPPED -> "stopped"
        P2pqkhDiscoveryEnd.SYNC_CLOSED -> "syncClosed"
    }

    /** `AssetLockRow`: one `AssetLockEntity`. The Kotlin SDK stores no external flag, so `recipientIsExternal` is `null`. */
    fun assetLockRow(row: AssetLockEntity): Map<String, Any?> = mapOf(
        "outPointHex" to row.outPointHex,
        "transactionBytes" to Marshal.hex(row.transactionBytes),
        "fundingTypeRaw" to row.fundingTypeRaw,
        "identityIndexRaw" to row.identityIndexRaw,
        "accountIndexRaw" to row.accountIndexRaw,
        "amountDuffs" to row.amountDuffs.toString(),
        "statusRaw" to row.statusRaw,
        "proofBytes" to row.proofBytes?.let(Marshal::hex),
        "recipientPlatformAddressHash" to row.recipientPlatformAddressHash?.let(Marshal::hex),
        "recipientPlatformAddressType" to row.recipientPlatformAddressType,
        "recipientIsExternal" to null,
        "operationId" to row.operationId?.let(Marshal::hex),
        "shieldedRecipientRaw43" to row.shieldedRecipientRaw43?.let(Marshal::hex),
        "identityRecipientId" to row.identityRecipientId?.let(Marshal::hex),
        "createdAtMs" to row.createdAt.time.toString(),
        "updatedAtMs" to row.updatedAt.time.toString(),
    )

    // ── Address queries ────────────────────────────────────────────────

    /**
     * `PlatformAddressInfoEntry` of one object of `Addresses.fetchInfo` or
     * `fetchInfos` JSON (`{"addressHex", "nonce", "balance", "found"}`):
     * nonce and balance are `null` when `found` is false, where Rust writes
     * its not-found sentinels in them.
     */
    private fun infoEntry(obj: JSONObject): Map<String, Any?> {
        val found = obj.getBoolean("found")
        return mapOf(
            "address" to obj.getString("addressHex"),
            "found" to found,
            "nonce" to if (found) obj.getLong("nonce").toDouble() else null,
            "balance" to if (found) Marshal.decimal(obj.getLong("balance")) else null,
        )
    }

    /**
     * `PlatformAddressInfo | null` of `Addresses.fetchInfo`'s JSON: `null`
     * for no JSON and for an address Platform does not have (`found`
     * false), as the Swift SDK's `getInfo` returns `nil` for it.
     */
    fun addressInfo(json: String?): Map<String, Any?>? {
        if (json == null) return null
        val entry = infoEntry(JSONObject(json))
        if (entry["found"] != true) return null
        return mapOf("address" to entry["address"], "nonce" to entry["nonce"], "balance" to entry["balance"])
    }

    /** `PlatformAddressInfoEntry[]` of `Addresses.fetchInfos`' JSON array, in its order; no JSON is an empty list. */
    fun addressInfos(json: String?): List<Map<String, Any?>> {
        if (json == null) return emptyList()
        val array = JSONArray(json)
        return (0 until array.length()).map { infoEntry(array.getJSONObject(it)) }
    }

    /** `AddressPublicKeyEntry`. */
    fun publicKeyEntry(entry: AddressPublicKeyEntry): Map<String, Any?> = mapOf(
        "address" to Marshal.hex(entry.addressBytes),
        "publicKey" to entry.publicKey?.let { mapOf("keyType" to it.keyType, "data" to Marshal.hex(it.data)) },
    )

    private fun treeElement(element: AddressTreeElement): Map<String, Any?> = mapOf(
        "key" to element.keyHex,
        "nonce" to element.nonce.toDouble(),
        "balance" to Marshal.decimal(element.balance),
    )

    private fun leafBoundary(boundary: AddressLeafBoundary): Map<String, Any?> = mapOf(
        "key" to boundary.keyHex,
        "hash" to boundary.hashHex,
        "estimatedCount" to Marshal.decimal(boundary.estimatedCount),
    )

    /** `AddressTrunkState`. */
    fun trunkState(state: AddressTrunkState): Map<String, Any?> = mapOf(
        "checkpointHeight" to Marshal.decimal(state.checkpointHeight),
        "elements" to state.elements.map(::treeElement),
        "leafBoundaries" to state.leafBoundaries.map(::leafBoundary),
    )

    /** `AddressBranchState`. */
    fun branchState(state: AddressBranchState): Map<String, Any?> = mapOf(
        "elements" to state.elements.map(::treeElement),
        "leafBoundaries" to state.leafBoundaries.map(::leafBoundary),
    )

    /** `AddressBlockBalanceChanges[]`, in the SDK's order. */
    fun recentChanges(blocks: List<BlockAddressBalanceChanges>): List<Map<String, Any?>> = blocks.map { block ->
        mapOf(
            "blockHeight" to Marshal.decimal(block.blockHeight),
            "changes" to block.changes.map { change ->
                mapOf(
                    "address" to change.addressHex,
                    "operation" to when (change.operation) {
                        CreditOperation.SET -> "set"
                        CreditOperation.ADD -> "add"
                    },
                    "credits" to Marshal.decimal(change.credits),
                )
            },
        )
    }

    /** `AddressCompactedBlockRange[]`, in the SDK's order. */
    fun compactedChanges(ranges: List<CompactedBlockRange>): List<Map<String, Any?>> = ranges.map { range ->
        mapOf(
            "startBlockHeight" to Marshal.decimal(range.startBlockHeight),
            "endBlockHeight" to Marshal.decimal(range.endBlockHeight),
            "changes" to range.changes.map { change ->
                mapOf(
                    "address" to change.addressHex,
                    "operation" to when (val operation = change.operation) {
                        is CompactedAddressChange.Operation.SetCredits ->
                            mapOf("kind" to "set", "credits" to Marshal.decimal(operation.credits))
                        is CompactedAddressChange.Operation.AddToCredits -> mapOf(
                            "kind" to "add",
                            "entries" to operation.entries.map { addition(it.blockHeight, it.credits) },
                        )
                    },
                )
            },
        )
    }
}
