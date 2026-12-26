package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.wallet.MasternodeCapabilities
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.MasternodeKeyVerification
import org.dashfoundation.dashsdk.wallet.MasternodeLocateMatch
import org.dashfoundation.dashsdk.wallet.MasternodeLocateResult
import org.dashfoundation.dashsdk.wallet.MasternodeLocatorMatchKind
import org.dashfoundation.dashsdk.wallet.MasternodePlatformLookup
import org.dashfoundation.dashsdk.wallet.MasternodeSource
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalSigningKey
import org.dashfoundation.dashsdk.wallet.PlatformAddressSyncPass
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.SpvSubProgress
import org.dashfoundation.dashsdk.wallet.SpvSyncProgressData
import org.dashfoundation.dashsdk.wallet.SpvSyncState
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.json.JSONArray

/** The arguments of `startSpv`, read from `StartSpvConfig`. */
internal data class SpvStart(
    val dataDir: String,
    val peers: List<String>,
    val restrictToConfiguredPeers: Boolean,
    /** `null`: the Kotlin SDK's own, which is also `null`. */
    val userAgent: String?,
    /** `null`: not passed, so the Kotlin SDK's default applies. */
    val startFromHeight: Int?,
) {
    /**
     * The peers to start with on a devnet, which has no seeds of its own: the
     * ones given, else the active masternodes [discover] lists. Restricted to
     * no peers, SPV starts offline, as on every network.
     */
    fun devnetPeers(discover: () -> List<String>?): List<String> {
        if (peers.isNotEmpty() || restrictToConfiguredPeers) return peers
        return discover()?.takeIf { it.isNotEmpty() }
            ?: throw BridgeException("the devnet's quorum service lists no active masternode to connect SPV to")
    }

    companion object {
        /** Reads the `config` argument; a field that does not convert is a [BridgeException] naming it. */
        fun of(config: ReadableMap?): SpvStart {
            val map = Marshal.present(config, "config")
            val args = Args(map, "config")
            return SpvStart(
                dataDir = args.string("dataDir"),
                peers = SyncArgs.strings(map, "peers", "config"),
                restrictToConfiguredPeers = SyncArgs.bool(map, "restrictToConfiguredPeers", "config"),
                userAgent = args.optString("userAgent"),
                startFromHeight = args.optCount("startFromHeight"),
            )
        }
    }
}

/**
 * Orders a manager's `stopSpv` with a start that first looks its peers up.
 * The SDK does not know of the start during the lookup, so a stop would find
 * nothing to stop and return, and the start would then bring SPV up after it.
 *
 * A stop is counted before it waits for [lock], and a start checks the count
 * under it: a stop either refuses the start or runs once the start is done,
 * and never waits for a lookup.
 */
internal class PendingSpvStarts {
    private val stops = AtomicInteger()
    private val lock = Mutex()

    /** Runs [lookup], then [start] with its result, unless [stop] was called since this began. */
    suspend fun <P> startAfter(lookup: suspend () -> P, start: suspend (P) -> Unit) {
        val stopsBefore = stops.get()
        val found = lookup()
        lock.withLock {
            if (stops.get() != stopsBefore) {
                throw BridgeException("SPV was stopped while the devnet's peers were looked up; it was not started")
            }
            start(found)
        }
    }

    suspend fun stop(stop: suspend () -> Unit) {
        stops.incrementAndGet()
        lock.withLock { stop() }
    }
}

/**
 * The sync area's field readers for what [Args] has none for: a boolean and a
 * list of strings. Same rules: present, not `null`, of its JavaScript type,
 * and a refusal names the field by path, never its value.
 */
internal object SyncArgs {
    fun bool(map: ReadableMap, key: String, path: String): Boolean {
        val name = "$path.$key"
        if (!map.hasKey(key) || map.isNull(key)) throw BridgeException("$name is missing")
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("$name must be a boolean")
        return map.getBoolean(key)
    }

    fun strings(map: ReadableMap, key: String, path: String): List<String> {
        val name = "$path.$key"
        if (!map.hasKey(key) || map.isNull(key)) throw BridgeException("$name is missing")
        if (map.getType(key) != ReadableType.Array) throw BridgeException("$name must be an array")
        val array = map.getArray(key) ?: throw BridgeException("$name is missing")
        return (0 until array.size()).map { index ->
            if (array.getType(index) != ReadableType.String) throw BridgeException("$name[$index] must be a string")
            array.getString(index) ?: throw BridgeException("$name[$index] must be a string")
        }
    }

    /** `MasternodeWithdrawalSigningKey` from its contract name, checked as iOS checks it. */
    fun signingKey(text: String, field: String): MasternodeWithdrawalSigningKey = when (text) {
        "owner" -> MasternodeWithdrawalSigningKey.OWNER
        "transfer" -> MasternodeWithdrawalSigningKey.TRANSFER
        else -> throw BridgeException("$field must be 'owner' or 'transfer'")
    }

    /**
     * `MasternodeKeyRole` from its contract name ([SyncResults.keyRoleName]),
     * checked as iOS checks it. A name this version does not know is refused
     * here; which roles a call takes is Rust's to say.
     */
    fun keyRole(text: String, field: String): MasternodeKeyRole =
        MasternodeKeyRole.entries.firstOrNull { SyncResults.keyRoleName(it) == text }
            ?: throw BridgeException(
                "$field must be one of " +
                    MasternodeKeyRole.entries.joinToString(", ") { "'${SyncResults.keyRoleName(it)}'" },
            )

    /**
     * The array argument [name] of `MasternodeKeyRole` names, as the set the
     * Kotlin SDK takes. JavaScript `null` or `undefined` arrives as `null`.
     */
    fun keyRoles(array: ReadableArray?, name: String): Set<MasternodeKeyRole> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).mapTo(LinkedHashSet()) { index ->
            if (elements.getType(index) != ReadableType.String) throw BridgeException("$name[$index] must be a string")
            keyRole(
                elements.getString(index) ?: throw BridgeException("$name[$index] must be a string"),
                "$name[$index]",
            )
        }
    }
}

/**
 * The Kotlin SDK's sync values as the plain shapes of
 * `src/NativeDashSdkSync.ts`. Every field is copied; nothing is renamed,
 * filtered or defaulted, except the two zero values the Kotlin SDK documents
 * as "none" ([tipSeconds], [banInfo]'s `bannedUntilMs`), which are `null`
 * here as the Swift SDK reports them.
 */
internal object SyncResults {
    /** `SpvSyncState`. */
    fun spvState(state: SpvSyncState): String = when (state) {
        SpvSyncState.WAIT_FOR_EVENTS -> "waitForEvents"
        SpvSyncState.WAITING_FOR_CONNECTIONS -> "waitingForConnections"
        SpvSyncState.SYNCING -> "syncing"
        SpvSyncState.SYNCED -> "synced"
        SpvSyncState.ERROR -> "error"
    }

    /** `NativeSpvSubProgress`, or `null` for a part not reported. */
    fun subProgress(progress: SpvSubProgress?): Map<String, Any?>? = progress?.let {
        mapOf(
            "state" to spvState(it.state),
            "currentHeight" to it.currentHeight.toDouble(),
            "targetHeight" to it.targetHeight.toDouble(),
            "percentage" to it.percentage,
        )
    }

    /** `NativeSpvSyncProgress`. */
    fun spvProgress(progress: SpvSyncProgressData): Map<String, Any?> = mapOf(
        "overallState" to spvState(progress.overallState),
        "overallPercentage" to progress.overallPercentage,
        "headers" to subProgress(progress.headers),
        "filterHeaders" to subProgress(progress.filterHeaders),
        "filters" to subProgress(progress.filters),
        "masternodes" to subProgress(progress.masternodes),
    )

    /** The tip's Unix seconds; `null` for the 0 the Kotlin SDK documents as "not running / no headers". */
    fun tipSeconds(unixSeconds: Long): String? = if (unixSeconds == 0L) null else Marshal.decimal(unixSeconds)

    /**
     * `NativeAddressBanInfo[]` from `addressBanInfo()`'s JSON array, in its
     * order; `null` (no entry) is an empty list. A `bannedUntilMs` of 0 is
     * `null`, as the Swift SDK reports "no ban window".
     */
    fun banInfo(json: String?): List<Map<String, Any?>> {
        if (json == null) return emptyList()
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            val row = array.getJSONObject(index)
            val bannedUntilMs = row.getLong("bannedUntilMs")
            mapOf(
                "address" to row.getString("address"),
                "banned" to row.getBoolean("banned"),
                "banCount" to row.getLong("banCount").toDouble(),
                "bannedUntilMs" to if (bannedUntilMs == 0L) null else Marshal.decimal(bannedUntilMs),
                "reason" to if (row.has("reason") && !row.isNull("reason")) row.getString("reason") else null,
            )
        }
    }

    /** `NativePlatformAddressWalletSyncResult`. */
    fun walletSyncResult(result: WalletSyncEvent.PlatformAddressResult): Map<String, Any?> = mapOf(
        "walletId" to Marshal.hex(result.walletId),
        "success" to result.success,
        "foundCount" to result.foundCount.toDouble(),
        "absentCount" to result.absentCount.toDouble(),
        "checkpointHeight" to Marshal.decimal(result.checkpointHeight),
        "newSyncHeight" to Marshal.decimal(result.newSyncHeight),
        "newSyncTimestamp" to Marshal.decimal(result.newSyncTimestamp),
        "lastKnownRecentBlock" to Marshal.decimal(result.lastKnownRecentBlock),
        "errorMessage" to result.errorMessage,
    )

    /** `NativePlatformAddressSyncEvent`: the manager's last completed pass. */
    fun platformAddressSyncEvent(pass: PlatformAddressSyncPass): Map<String, Any?> = mapOf(
        "syncUnixSeconds" to Marshal.decimal(pass.syncUnixSeconds),
        "passId" to Marshal.decimal(pass.passId),
        "walletResults" to pass.walletResults.map(::walletSyncResult),
    )

    /** `MasternodeSource`. */
    fun masternodeSource(source: MasternodeSource): String = when (source) {
        MasternodeSource.WALLET -> "wallet"
        MasternodeSource.TRACKED -> "tracked"
    }

    private fun hexOrNull(bytes: ByteArray?): String? = bytes?.let(Marshal::hex)

    /** `NativeMasternode`. */
    fun masternode(node: PlatformMasternode): Map<String, Any?> = mapOf(
        "proTxHash" to Marshal.hex(node.proTxHash),
        "hasRegistration" to node.hasRegistration,
        "registrationHeight" to node.registrationHeight.toDouble(),
        "orderIndex" to node.orderIndex.toDouble(),
        "typeIndex" to node.typeIndex.toDouble(),
        "isEvonode" to node.isEvonode,
        "revoked" to node.revoked,
        "revocationReason" to node.revocationReason.toDouble(),
        "status" to node.status.toDouble(),
        "txCount" to node.txCount.toDouble(),
        "collateralTxid" to node.collateralTxid?.let(Marshal::displayHex),
        "collateralVout" to node.collateralVout.toDouble(),
        "ownerKeyHash" to hexOrNull(node.ownerKeyHash),
        "votingKeyHash" to hexOrNull(node.votingKeyHash),
        "serviceAddress" to node.serviceAddress,
        "platformHTTPPort" to node.platformHttpPort?.toDouble(),
        "ownerAddress" to node.ownerAddress,
        "votingAddress" to node.votingAddress,
        "operatorPublicKey" to hexOrNull(node.operatorPublicKey),
        "platformNodeId" to hexOrNull(node.platformNodeId),
        "payoutAddress" to node.payoutAddress,
        "operatorPseudoAddress" to node.operatorPseudoAddress,
        "platformNodeAddress" to node.platformNodeAddress,
        "operatorInWallet" to node.operatorInWallet,
        "operatorAccountType" to node.operatorAccountType.toDouble(),
        "operatorKeyIndex" to node.operatorKeyIndex.toDouble(),
        "platformInWallet" to node.platformInWallet,
        "platformAccountType" to node.platformAccountType.toDouble(),
        "platformKeyIndex" to node.platformKeyIndex.toDouble(),
        "platformOwnershipChecked" to node.platformOwnershipChecked,
        "source" to masternodeSource(node.source),
        "label" to node.label,
    )

    /** The `MasternodeWithdrawalSigningKey` name `masternodeWithdraw` reads back. */
    fun signingKeyName(key: MasternodeWithdrawalSigningKey): String = when (key) {
        MasternodeWithdrawalSigningKey.OWNER -> "owner"
        MasternodeWithdrawalSigningKey.TRANSFER -> "transfer"
    }

    /** `NativeMasternodeWithdrawalKeys`, the derived fields as the Kotlin SDK reports them. */
    fun withdrawalKeys(keys: MasternodeWithdrawalKeys): Map<String, Any?> = mapOf(
        "ownerKeyIndex" to keys.ownerKeyIndex?.toDouble(),
        "transferKeyInWallet" to keys.transferKeyInWallet,
        "payoutAddress" to keys.payoutAddress,
        "canWithdraw" to keys.canWithdraw,
        "canChooseDestination" to keys.canChooseDestination,
        "preferredSigningKey" to keys.preferredSigningKey?.let(::signingKeyName),
    )

    // ── Tracked masternodes ────────────────────────────────────────────

    /** `MasternodeKeyRole`, the name [SyncArgs.keyRole] reads back. */
    fun keyRoleName(role: MasternodeKeyRole): String = when (role) {
        MasternodeKeyRole.OWNER -> "owner"
        MasternodeKeyRole.VOTING -> "voting"
        MasternodeKeyRole.OPERATOR -> "operator"
        MasternodeKeyRole.PLATFORM_NODE -> "platformNode"
        MasternodeKeyRole.OWNER_PAYOUT -> "ownerPayout"
        MasternodeKeyRole.OPERATOR_PAYOUT -> "operatorPayout"
    }

    /** `MasternodeLocatorMatchKind`. */
    fun matchKindName(kind: MasternodeLocatorMatchKind): String = when (kind) {
        MasternodeLocatorMatchKind.PRO_TX_HASH -> "proTxHash"
        MasternodeLocatorMatchKind.SERVICE_ADDRESS -> "serviceAddress"
        MasternodeLocatorMatchKind.KEY -> "key"
    }

    /** `MasternodePlatformLookup`. */
    fun platformLookupName(lookup: MasternodePlatformLookup): String = when (lookup) {
        MasternodePlatformLookup.NOT_NEEDED -> "notNeeded"
        MasternodePlatformLookup.NOT_REQUESTED -> "notRequested"
        MasternodePlatformLookup.DONE -> "done"
        MasternodePlatformLookup.UNAVAILABLE -> "unavailable"
    }

    /** `MasternodeKeyVerification`. */
    fun keyVerificationName(verification: MasternodeKeyVerification): String = when (verification) {
        MasternodeKeyVerification.MATCHES -> "matches"
        MasternodeKeyVerification.DOES_NOT_MATCH -> "doesNotMatch"
        MasternodeKeyVerification.UNVERIFIABLE -> "unverifiable"
    }

    /** `NativeMasternodeLocateMatch`. `proTxHash` keeps the wire order the tracking calls take, as [masternode] writes it. */
    fun locateMatch(match: MasternodeLocateMatch): Map<String, Any?> = mapOf(
        "proTxHash" to Marshal.hex(match.proTxHash),
        "serviceAddress" to match.serviceAddress,
        "platformHTTPPort" to match.platformHttpPort?.toDouble(),
        "operatorPublicKey" to Marshal.hex(match.operatorPublicKey),
        "votingKeyId" to Marshal.hex(match.votingKeyId),
        "platformNodeId" to hexOrNull(match.platformNodeId),
        "isValid" to match.isValid,
        "isEvonode" to match.isEvonode,
        "matchedBy" to matchKindName(match.matchedBy),
        "matchedKeys" to match.matchedKeys.map(::keyRoleName),
        "inWalletId" to hexOrNull(match.inWalletId),
        "alreadyTracked" to match.alreadyTracked,
    )

    /** `NativeMasternodeLocateResult`. */
    fun locateResult(result: MasternodeLocateResult): Map<String, Any?> = mapOf(
        "matches" to result.matches.map(::locateMatch),
        "platformLookup" to platformLookupName(result.platformLookup),
        "platformError" to result.platformError,
    )

    /** `NativeMasternodeCapabilities`. */
    fun capabilities(capabilities: MasternodeCapabilities): Map<String, Any?> = mapOf(
        "canWithdraw" to capabilities.canWithdraw,
        "canVote" to capabilities.canVote,
        "canUpdateService" to capabilities.canUpdateService,
        "identifiesPlatformNode" to capabilities.identifiesPlatformNode,
    )
}

/** The sync area's events (`SyncEvent` in `src/sync.ts`). Each names the manager it came from. */
internal object SyncEvents {
    /** A `spvProgress` event. */
    fun spvProgress(managerId: String, progress: SpvSyncProgressData): Map<String, Any?> =
        mapOf("type" to "spvProgress", "managerId" to managerId) + SyncResults.spvProgress(progress)

    /** A `spvTip` event. */
    fun spvTip(managerId: String, unixSeconds: Long): Map<String, Any?> = mapOf(
        "type" to "spvTip",
        "managerId" to managerId,
        "unixSeconds" to SyncResults.tipSeconds(unixSeconds),
    )

    /**
     * The event for one of the manager's `syncEvents`, or `null` for a kind
     * this module does not carry (the shielded ones go out from `DashSdk`).
     */
    fun syncEvent(managerId: String, event: WalletSyncEvent): Map<String, Any?>? = when (event) {
        is WalletSyncEvent.PlatformAddressResult ->
            mapOf("type" to "platformAddressSyncWalletResult", "managerId" to managerId) +
                SyncResults.walletSyncResult(event) +
                mapOf("passId" to Marshal.decimal(event.passId))
        is WalletSyncEvent.PlatformAddressPassCompleted -> mapOf(
            "type" to "platformAddressSyncCompleted",
            "managerId" to managerId,
            "passId" to Marshal.decimal(event.passId),
            "syncUnixSeconds" to Marshal.decimal(event.syncUnixSeconds),
            "walletCount" to event.walletCount.toDouble(),
        )
        else -> null
    }
}
