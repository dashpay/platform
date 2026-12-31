package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.TrackedMasternodesNative
import org.dashfoundation.dashsdk.wallet.MasternodeCodec.hexBytes
import org.dashfoundation.dashsdk.wallet.MasternodeCodec.optLongOrNull
import org.dashfoundation.dashsdk.wallet.MasternodeCodec.optStringOrNull
import org.json.JSONObject

// The masternodes a person follows without owning them ("tracked"
// masternodes): finding one, tracking and untracking it, renaming it,
// refreshing what is known of it, checking a key against one of its roles and
// withdrawing its Platform credits with a private key the person supplies.
// Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerTrackedMasternodes.swift`
// and `PlatformWalletManagerMasternodeLocator.swift` (`locateMasternode`,
// `verifyMasternodeKey` and their types). Every decision (what a locator text names, which roles a key
// fills, what a set of roles allows, the rules and the signing of a
// withdrawal) is `platform-wallet`'s; these functions copy values.
//
// Not ported: Swift's `trackedMasternodeUpdateService`,
// `trackedMasternodePrepareUpdateService` and the update-registrar calls.

/**
 * A private key's job on a masternode. Port of Swift's `MasternodeKeyRole`;
 * the discriminants are the FFI wire values (`platform_wallet::masternode::MasternodeKeyRole`).
 */
enum class MasternodeKeyRole(internal val ffiValue: Int) {
    /** secp256k1; signs ProUpRegTx and is the OWNER key of the Platform owner identity (it can sign withdrawals). */
    OWNER(0),

    /** secp256k1; governance and contested-resource voting. */
    VOTING(1),

    /** BLS12-381; signs ProUpServTx. */
    OPERATOR(2),

    /** ed25519; the Tenderdash node key. It identifies an evonode and signs nothing a wallet does. */
    PLATFORM_NODE(3),

    /** secp256k1 key of the owner payout address: the TRANSFER key of the owner identity, which withdraws owner rewards. */
    OWNER_PAYOUT(4),

    /** secp256k1 key of the operator payout address. */
    OPERATOR_PAYOUT(5),
    ;

    internal companion object {
        /** The roles of an FFI bit mask (bit = discriminant), in discriminant order. */
        fun fromMask(mask: Int): List<MasternodeKeyRole> = entries.filter { mask and (1 shl it.ffiValue) != 0 }

        /** The FFI bit mask of [roles]. */
        fun mask(roles: Set<MasternodeKeyRole>): Int = roles.fold(0) { mask, role -> mask or (1 shl role.ffiValue) }
    }
}

/** How the locator found a masternode. Port of Swift's `MasternodeLocatorMatchKind`. */
enum class MasternodeLocatorMatchKind(internal val ffiValue: Int) {
    PRO_TX_HASH(0),
    SERVICE_ADDRESS(1),

    /** A private key: see [MasternodeLocateMatch.matchedKeys]. */
    KEY(2),
    ;

    internal companion object {
        /** As Swift's `MasternodeLocatorMatchKind(rawValue:) ?? .proTxHash`. */
        fun fromFfi(value: Int): MasternodeLocatorMatchKind = entries.firstOrNull { it.ffiValue == value } ?: PRO_TX_HASH
    }
}

/** Outcome of the optional Platform step of a locate. Port of Swift's `MasternodePlatformLookup`. */
enum class MasternodePlatformLookup(internal val ffiValue: Int) {
    /** The text held no secp256k1 key, so Platform had nothing to add. */
    NOT_NEEDED(0),

    /** A secp256k1 key was given and `searchPlatform` was off. */
    NOT_REQUESTED(1),

    /** Ran to completion. */
    DONE(2),

    /**
     * Attempted and failed: the local matches stand, and the owner and payout
     * roles were not checked. [MasternodeLocateResult.platformError] says why.
     */
    UNAVAILABLE(3),
    ;

    internal companion object {
        /** As Swift's `MasternodePlatformLookup(rawValue:) ?? .unavailable`. */
        fun fromFfi(value: Int): MasternodePlatformLookup = entries.firstOrNull { it.ffiValue == value } ?: UNAVAILABLE
    }
}

/** The result of checking a key against a role ([verifyMasternodeKey]). Port of Swift's `MasternodeKeyVerification`. */
enum class MasternodeKeyVerification(internal val ffiValue: Int) {
    MATCHES(0),
    DOES_NOT_MATCH(1),

    /**
     * The reference for this role is not known (for example the owner key
     * hash of a masternode that is not one of a loaded wallet's and whose
     * registration details have not been fetched). Not a pass.
     */
    UNVERIFIABLE(2),
    ;

    internal companion object {
        /** As Swift's `MasternodeKeyVerification(rawValue:) ?? .unverifiable`. */
        fun fromFfi(value: Int): MasternodeKeyVerification = entries.firstOrNull { it.ffiValue == value } ?: UNVERIFIABLE
    }
}

/**
 * One masternode a locator text names: what the deterministic masternode list
 * knows about it and how it was matched. Port of Swift's
 * `MasternodeLocateMatch`; every field is Rust's, copied.
 */
class MasternodeLocateMatch(
    /** proTxHash, 32 bytes in wire order, as [PlatformMasternode.proTxHash]. */
    val proTxHash: ByteArray,
    /** `"ip:port"` of the Core P2P endpoint; null for an entry reachable over Tor or I2P only. */
    val serviceAddress: String?,
    /** Platform HTTP (DAPI) port, evonodes only. */
    val platformHttpPort: Int?,
    /** Operator BLS public key as the list serializes it, 48 bytes. */
    val operatorPublicKey: ByteArray,
    /** Voting key id (hash160), 20 bytes. */
    val votingKeyId: ByteArray,
    /** Tenderdash node id, 20 bytes, evonodes only. */
    val platformNodeId: ByteArray?,
    /** `false` when PoSe-banned. */
    val isValid: Boolean,
    val isEvonode: Boolean,
    val matchedBy: MasternodeLocatorMatchKind,
    /**
     * The roles the given key fills on this masternode; empty unless
     * [matchedBy] is [MasternodeLocatorMatchKind.KEY]. Usually one; a key
     * used as both owner and voting key gives two.
     */
    val matchedKeys: List<MasternodeKeyRole>,
    /** The id of the loaded wallet this masternode is already one of, or null. */
    val inWalletId: ByteArray?,
    /** Already in the tracked-masternode registry. */
    val alreadyTracked: Boolean,
) {
    /** [proTxHash] as hex in display order (the bytes reversed), as explorers and dashmate print it. */
    val proTxHashHex: String get() = proTxHash.reversedArray().joinToString("") { "%02x".format(it) }

    /** The host part of [serviceAddress]; an IPv6 host keeps its brackets. As Swift's `serviceHost`. */
    val serviceHost: String?
        get() {
            val address = serviceAddress ?: return null
            if (address.startsWith("[")) {
                val close = address.indexOf(']')
                return if (close < 0) null else address.substring(0, close + 1)
            }
            val colon = address.lastIndexOf(':')
            return if (colon < 0) address else address.substring(0, colon)
        }

    /**
     * `https://host:port` of the node's DAPI, for an evonode with a routable
     * service address. As Swift's `platformDAPIAddress`.
     */
    val platformDapiAddress: String?
        get() {
            val port = platformHttpPort ?: return null
            val host = serviceHost ?: return null
            val authorityHost = if (host.contains(':') && !host.startsWith("[")) "[$host]" else host
            return "https://$authorityHost:$port"
        }

    private fun fields(): List<Any?> = listOf(
        proTxHash.toList(), serviceAddress, platformHttpPort, operatorPublicKey.toList(),
        votingKeyId.toList(), platformNodeId?.toList(), isValid, isEvonode, matchedBy,
        matchedKeys, inWalletId?.toList(), alreadyTracked,
    )

    override fun equals(other: Any?): Boolean = other is MasternodeLocateMatch && fields() == other.fields()

    override fun hashCode(): Int = fields().hashCode()

    override fun toString(): String =
        "MasternodeLocateMatch(proTxHash=$proTxHashHex, isEvonode=$isEvonode, matchedBy=$matchedBy, " +
            "matchedKeys=$matchedKeys)"
}

/** What [locateMasternode] found. Port of Swift's `MasternodeLocateResult`. */
data class MasternodeLocateResult(
    /** In the list's order, one entry per proTxHash. Empty means nothing on the list answers the text. */
    val matches: List<MasternodeLocateMatch>,
    val platformLookup: MasternodePlatformLookup,
    /** The reason when [platformLookup] is [MasternodePlatformLookup.UNAVAILABLE]. */
    val platformError: String?,
)

/**
 * What a host can do with a masternode given the key roles it holds for it.
 * Port of Swift's `MasternodeCapabilities`. Rust computes it
 * (`platform_wallet_masternode_capabilities`), so iOS and Android offer the
 * same actions; nothing here derives a capability from a role.
 */
data class MasternodeCapabilities(
    /** Withdraw the owner identity's claimable balance (the owner key or the payout address key). */
    val canWithdraw: Boolean,
    /** Cast governance and contested-resource votes. */
    val canVote: Boolean,
    /** Sign ProUpServTx (the operator BLS key). */
    val canUpdateService: Boolean,
    /** Prove which Tenderdash node this is (no wallet action uses it). */
    val identifiesPlatformNode: Boolean,
) {
    companion object {
        /**
         * The capabilities of a host that holds the keys of [roles], as Rust
         * decides them. Port of Swift's `MasternodeCapabilities(holding:)`.
         * A local native call: no manager and no network.
         *
         * @throws org.dashfoundation.dashsdk.errors.DashSdkError on a native failure.
         */
        fun holding(roles: Set<MasternodeKeyRole>): MasternodeCapabilities =
            fromBits(mapNativeErrors { TrackedMasternodesNative.capabilities(MasternodeKeyRole.mask(roles)) })

        /** The bits `platform_wallet_masternode_capabilities` writes: 0 withdraw, 1 vote, 2 update service, 3 platform node. */
        internal fun fromBits(bits: Int): MasternodeCapabilities = MasternodeCapabilities(
            canWithdraw = bits and 1 != 0,
            canVote = bits and (1 shl 1) != 0,
            canUpdateService = bits and (1 shl 2) != 0,
            identifiesPlatformNode = bits and (1 shl 3) != 0,
        )
    }
}

/** Decodes the JSON `TrackedMasternodesNative.locate` returns. Internal; tested on the JVM. */
internal object MasternodeLocateCodec {
    fun decode(json: String): MasternodeLocateResult {
        val value = JSONObject(json)
        val rows = value.getJSONArray("matches")
        return MasternodeLocateResult(
            matches = (0 until rows.length()).map { decodeMatch(rows.getJSONObject(it)) },
            platformLookup = MasternodePlatformLookup.fromFfi(value.getInt("platformLookup")),
            platformError = value.optStringOrNull("platformError"),
        )
    }

    private fun decodeMatch(row: JSONObject): MasternodeLocateMatch = MasternodeLocateMatch(
        proTxHash = row.getString("proTxHash").hexBytes(),
        serviceAddress = row.optStringOrNull("serviceAddress"),
        platformHttpPort = row.optLongOrNull("platformHttpPort")?.toInt(),
        operatorPublicKey = row.getString("operatorPublicKey").hexBytes(),
        votingKeyId = row.getString("votingKeyId").hexBytes(),
        platformNodeId = row.optStringOrNull("platformNodeId")?.hexBytes(),
        isValid = row.getBoolean("isValid"),
        isEvonode = row.getBoolean("isEvonode"),
        matchedBy = MasternodeLocatorMatchKind.fromFfi(row.getInt("matchedBy")),
        matchedKeys = MasternodeKeyRole.fromMask(row.getInt("matchedKeyRoles")),
        inWalletId = row.optStringOrNull("inWalletId")?.hexBytes(),
        alreadyTracked = row.getBoolean("alreadyTracked"),
    )
}

/**
 * Whether tracked masternodes are still tracked after the app restarts, with
 * the persistence this manager was built on. When false, tracking works but
 * ends with the process. Port of Swift's `trackedMasternodesAreDurable`.
 *
 * The stored set is read back by [PlatformWalletManager.loadPersistedWallets],
 * with or without a stored wallet. Call it before tracking anything on a new
 * manager: each change stores the whole set the manager holds in place of
 * the stored one.
 */
val PlatformWalletManager.trackedMasternodesAreDurable: Boolean
    get() = persistenceCapabilities.contains(PlatformWalletPersistenceCapabilities.TRACKED_MASTERNODES)

/**
 * Track the masternode [proTxHash] (32 bytes, wire order, as
 * [MasternodeLocateMatch.proTxHash] carries it) independently of any wallet,
 * with an optional [label] (null or blank is none). Local: the record is
 * seeded from the current masternode list; call [refreshTrackedMasternode]
 * afterwards for the Platform and registration details. Returns the new
 * record ([MasternodeSource.TRACKED]). Port of Swift's `trackMasternode`.
 *
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError when it is already
 *   tracked, and on any other native failure.
 */
suspend fun PlatformWalletManager.trackMasternode(
    proTxHash: ByteArray,
    label: String? = null,
): PlatformMasternode = teardownGate.op {
    MasternodeCodec.decodeOne(mapNativeErrors { TrackedMasternodesNative.track(managerHandle, proTxHash, label) })
}

/**
 * Stop tracking [proTxHash] (wire order). Returns whether a record existed.
 * Port of Swift's `untrackMasternode`.
 */
suspend fun PlatformWalletManager.untrackMasternode(proTxHash: ByteArray): Boolean = teardownGate.op {
    mapNativeErrors { TrackedMasternodesNative.untrack(managerHandle, proTxHash) }
}

/**
 * Rename the tracked masternode [proTxHash] (wire order); a null or blank
 * [label] clears it. Port of Swift's `setTrackedMasternodeLabel`.
 */
suspend fun PlatformWalletManager.setTrackedMasternodeLabel(proTxHash: ByteArray, label: String?): Unit =
    teardownGate.op {
        mapNativeErrors { TrackedMasternodesNative.setLabel(managerHandle, proTxHash, label) }
    }

/**
 * Every tracked masternode ([MasternodeSource.TRACKED]), its status resolved
 * against the current masternode list, in the order they were tracked. The
 * same record as [masternodes] returns, so one list renders both. Port of
 * Swift's `trackedMasternodes()`. A failed read throws; it is not an empty
 * list. Local; no network.
 *
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError on a native failure.
 */
suspend fun PlatformWalletManager.trackedMasternodes(): List<PlatformMasternode> = teardownGate.op {
    MasternodeCodec.decodeList(mapNativeErrors { TrackedMasternodesNative.list(managerHandle) })
}

/**
 * Refresh everything the wallet layer can learn about the tracked masternode
 * [proTxHash] (wire order): its list entry, its Platform owner and operator
 * identities (the owner and payout key hashes) and, once, its registration
 * transaction (registration height, collateral). Asks the network. What a
 * step learned is kept even when a later step fails (the error is still
 * thrown). Returns the refreshed record. Port of Swift's
 * `refreshTrackedMasternode`.
 */
suspend fun PlatformWalletManager.refreshTrackedMasternode(proTxHash: ByteArray): PlatformMasternode =
    teardownGate.op {
        MasternodeCodec.decodeOne(mapNativeErrors { TrackedMasternodesNative.refresh(managerHandle, proTxHash) })
    }

/**
 * Withdraw [amountCredits] from the owner identity of the tracked masternode
 * [proTxHash] (wire order) with a private key the caller supplies. Returns
 * the identity's new balance in credits. Port of Swift's
 * `trackedMasternodeWithdraw`.
 *
 * - [MasternodeKeyRole.OWNER]: Platform pays the registered payout address;
 *   [destinationAddress] must be null (Rust refuses one).
 * - [MasternodeKeyRole.OWNER_PAYOUT]: [destinationAddress] (base58, the
 *   manager's network) is the destination; null pays the payout address.
 *
 * Rust refuses every other role, and an owner-key withdrawal of a masternode
 * whose owner key hash is not known yet ([refreshTrackedMasternode] learns
 * it).
 *
 * [key] is the private key as the person holds it, WIF or 64 hex characters.
 * It is used for this one call and kept nowhere: it crosses JNI as a UTF-8
 * copy that is zeroed before this returns, and the JNI layer zeroes the one
 * it reads. The wallet function behind it copies the text once more for the
 * call and does not zero that copy, and the [String] itself cannot be zeroed,
 * so the caller drops its reference. An error's message never contains it.
 *
 * Only a failure before anything was sent is an ordinary error that may be
 * retried. Once the withdrawal may have reached a node, any outcome short of
 * the proved balance throws the masternode-withdrawal-unconfirmed error
 * (code 42,
 * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.MasternodeWithdrawalUnconfirmed]):
 * the withdrawal may have executed, so do not retry before checking whether
 * it went through. The claimable balance alone does not prove it, since
 * other activity on the identity changes it too.
 *
 * Cancellation: if the caller is cancelled after the native call completed,
 * the new balance is still returned (see [opReturningCompletedResult]).
 */
suspend fun PlatformWalletManager.trackedMasternodeWithdraw(
    proTxHash: ByteArray,
    amountCredits: Long,
    role: MasternodeKeyRole,
    key: String,
    destinationAddress: String? = null,
): Long = teardownGate.opReturningCompletedResult {
    sendTrackedMasternodeWithdraw(
        managerHandle, proTxHash, amountCredits, role, key, destinationAddress, null,
        TrackedMasternodeWithdrawNativeCall.Jni,
    )
}

/**
 * [trackedMasternodeWithdraw] with the evidence of its wait beside the new balance: the same
 * call, refusing, failing and succeeding exactly as it does, and holding [key] as it does. Its
 * one step,
 * [WriteStep.IdentityCreditWithdrawal][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreditWithdrawal],
 * always holds what the wait established: a withdrawal succeeds only with a result of its wait,
 * so this write gives no absent reason. Port of Swift's
 * `PlatformWalletManager.trackedMasternodeWithdrawWithWaitResult`.
 *
 * A returned result means the write succeeded. A thrown error is the plain form's, and does not
 * by itself mean that nothing was sent: read its payment class
 * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before running it
 * again. A panic in the native call is such an error, classed as possibly sent. An evidence with
 * no steps means this call holds no result of a wait; it never means that nothing was sent.
 */
suspend fun PlatformWalletManager.trackedMasternodeWithdrawWithWaitResult(
    proTxHash: ByteArray,
    amountCredits: Long,
    role: MasternodeKeyRole,
    key: String,
    destinationAddress: String? = null,
): WalletWriteResult<Long> = teardownGate.opReturningCompletedResult {
    sendWithWaitResult { out ->
        sendTrackedMasternodeWithdraw(
            managerHandle, proTxHash, amountCredits, role, key, destinationAddress, out,
            TrackedMasternodeWithdrawNativeCall.Jni,
        )
    }
}

/**
 * The body [trackedMasternodeWithdraw] and its twin share, run inside the gate. The UTF-8 copy of
 * [key] is zeroed before it returns, whether the call succeeded or threw.
 */
@Suppress("LongParameterList")
internal fun sendTrackedMasternodeWithdraw(
    managerHandle: Long,
    proTxHash: ByteArray,
    amountCredits: Long,
    role: MasternodeKeyRole,
    key: String,
    destinationAddress: String?,
    waitResultOut: Array<String?>?,
    native: TrackedMasternodeWithdrawNativeCall,
): Long {
    val keyUtf8 = key.toByteArray(Charsets.UTF_8)
    try {
        return mapNativeErrors {
            native.call(managerHandle, proTxHash, amountCredits, role.ffiValue, keyUtf8, destinationAddress, waitResultOut)
        }
    } finally {
        keyUtf8.fill(0)
    }
}

/** The JNI call behind [trackedMasternodeWithdraw], a seam for the JVM tests. */
internal fun interface TrackedMasternodeWithdrawNativeCall {
    @Suppress("LongParameterList")
    fun call(
        managerHandle: Long,
        proTxHash: ByteArray,
        amountCredits: Long,
        role: Int,
        keyUtf8: ByteArray,
        destinationAddress: String?,
        waitResultOut: Array<String?>?,
    ): Long

    companion object {
        /** [TrackedMasternodesNative.withdraw]. */
        val Jni = TrackedMasternodeWithdrawNativeCall(TrackedMasternodesNative::withdraw)
    }
}

/**
 * Find the masternodes [query] names: an IP (`1.2.3.4`, `1.2.3.4:9999`, a
 * DAPI URL), a proTxHash (hex in display order, as explorers print it), or a
 * private key (owner, voting or payout key in WIF or hex, operator BLS key in
 * hex, Tenderdash node key in dashmate's base64 or in hex). For a key each
 * match says which roles it fills. Port of Swift's `locateMasternode`.
 *
 * [searchPlatform] also asks Platform for the owner and payout roles of a
 * secp256k1 key, one query per key. That shows a node which key hash the
 * person holds, so it is off unless asked for. The result's
 * [MasternodeLocateResult.platformLookup] reports that step; the local
 * matches stand either way.
 *
 * [query] may be a private key, so it is held like one: it crosses JNI as a
 * UTF-8 copy that is zeroed before this returns, the JNI layer zeroes the
 * one it reads, and an error's message never contains it. The wallet
 * function behind it copies the text once more for the call and does not
 * zero that copy.
 *
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError with Rust's reason
 *   when the text cannot be read (empty, not one of the forms, a WIF of the
 *   other network, a node key whose halves do not match), and before the
 *   masternode list has synced (native code 46).
 */
suspend fun PlatformWalletManager.locateMasternode(
    query: String,
    searchPlatform: Boolean = false,
): MasternodeLocateResult = teardownGate.op {
    val textUtf8 = query.toByteArray(Charsets.UTF_8)
    val json = try {
        mapNativeErrors { TrackedMasternodesNative.locate(managerHandle, textUtf8, searchPlatform) }
    } finally {
        textUtf8.fill(0)
    }
    MasternodeLocateCodec.decode(json)
}

/**
 * Check [key] against the [role] key of the masternode [proTxHash] (32
 * bytes, wire order). Port of Swift's `verifyMasternodeKey`. Local; no
 * network.
 *
 * The reference is the masternode's list entry (voting, operator, platform
 * node) merged with the owning wallet's record (owner, payout) when the
 * masternode is one of a loaded wallet's.
 * [MasternodeKeyVerification.UNVERIFIABLE] means the reference for that role
 * is not known: it is NOT a pass. While the masternode list does not follow
 * the chain (sync is catching up), voting, operator and platform node are
 * unverifiable for every masternode.
 *
 * [key] is the private key as the person holds it. It is held as
 * [trackedMasternodeWithdraw] holds its key: the UTF-8 copy that crosses JNI
 * is zeroed before this returns, the JNI layer zeroes the one it reads, and
 * an error's message never contains it.
 *
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError with Rust's reason
 *   when [key] is not a key of the role's curve or is a WIF of the other
 *   network (native code 2); when the masternode list, the loaded wallets
 *   and the tracked masternodes all lack the masternode (native code 98,
 *   [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.NotFound]);
 *   and, for a masternode neither a wallet nor the tracked masternodes know
 *   while the list does not follow the chain, the masternode-list-unavailable
 *   error (native code 46), which ends once sync catches up.
 */
suspend fun PlatformWalletManager.verifyMasternodeKey(
    proTxHash: ByteArray,
    role: MasternodeKeyRole,
    key: String,
): MasternodeKeyVerification = teardownGate.op {
    val keyUtf8 = key.toByteArray(Charsets.UTF_8)
    try {
        MasternodeKeyVerification.fromFfi(
            mapNativeErrors { TrackedMasternodesNative.verifyKey(managerHandle, proTxHash, role.ffiValue, keyUtf8) },
        )
    } finally {
        keyUtf8.fill(0)
    }
}
