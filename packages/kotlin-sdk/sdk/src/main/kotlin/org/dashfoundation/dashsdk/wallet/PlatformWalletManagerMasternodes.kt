package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.MasternodesNative
import org.dashfoundation.dashsdk.ffi.SyncStatusNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.json.JSONArray
import org.json.JSONObject

// A wallet's own masternodes and their credit claim, the voting-key lookup
// and the last shielded sync time. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerMasternodes.swift`,
// `PlatformWalletManagerMasternodeLocator.swift` (`masternodeProTxHashes`) and
// `PlatformWalletManagerShieldedSync.swift` (`lastShieldedSyncUnixSeconds`).
// Every decision (the aggregation, which keys the wallet holds, the claim's
// key and destination rules, the signing) is `platform-wallet`'s; these
// functions copy values.

/** Where a [PlatformMasternode] record came from. Port of Swift's `MasternodeSource`. */
enum class MasternodeSource(internal val ffiValue: Int) {
    /** Aggregated from the wallet's own retained provider transactions. */
    WALLET(0),

    /** Tracked by the user, independently of every wallet. */
    TRACKED(1),
    ;

    internal companion object {
        /** As Swift's `MasternodeSource(rawValue:) ?? .wallet`: a value this build does not know is a wallet record. */
        fun fromFfi(value: Int): MasternodeSource = entries.firstOrNull { it.ffiValue == value } ?: WALLET
    }
}

/**
 * One masternode of a wallet, as Rust aggregates it from the wallet's
 * provider transactions. Port of Swift's `PlatformMasternode`; every field
 * is Rust's, copied. 32-bit unsigned values are carried as [Long].
 */
class PlatformMasternode(
    /** proTxHash, 32 bytes in wire order: the group key and the registration txid. */
    val proTxHash: ByteArray,
    val hasRegistration: Boolean,
    val registrationHeight: Long,
    /** Stable cross-type registration-order position (sort key). */
    val orderIndex: Long,
    /** 1-based index within the masternode's type (with [isEvonode]: "Evonode N" / "Masternode N"). */
    val typeIndex: Long,
    val isEvonode: Boolean,
    val revoked: Boolean,
    val revocationReason: Int,
    /** Status discriminant: 0 Active, 1 Inactive, 2 Retired, 3 Unknown (keep the prior value). */
    val status: Int,
    val txCount: Long,
    val collateralTxid: ByteArray?,
    /** `0` when there is no collateral. */
    val collateralVout: Long,
    val ownerKeyHash: ByteArray?,
    val votingKeyHash: ByteArray?,
    /** `"ip:port"`, or null. */
    val serviceAddress: String?,
    /** Platform HTTP (DAPI) port, evonodes only. */
    val platformHttpPort: Int?,
    /** Base58 owner P2PKH address for the wallet's network. */
    val ownerAddress: String?,
    /** Base58 voting P2PKH address for the wallet's network. */
    val votingAddress: String?,
    /** Operator BLS public key, 48 bytes. */
    val operatorPublicKey: ByteArray?,
    /** Platform node id, 20 bytes, evonodes only. */
    val platformNodeId: ByteArray?,
    val payoutAddress: String?,
    /** Base58 P2PKH pseudo-address of `hash160(operator BLS key)`. */
    val operatorPseudoAddress: String?,
    /** Base58 P2PKH address of the platform node id (evonode). */
    val platformNodeAddress: String?,
    val operatorInWallet: Boolean,
    /** Account type tag (10 operator keys); meaningful only when [operatorInWallet]. */
    val operatorAccountType: Int,
    val operatorKeyIndex: Long,
    val platformInWallet: Boolean,
    /** Account type tag (11 platform keys); meaningful only when [platformInWallet]. */
    val platformAccountType: Int,
    val platformKeyIndex: Long,
    /** Whether Rust could check platform-node ownership; when false, [platformInWallet] is unchecked. */
    val platformOwnershipChecked: Boolean,
    val source: MasternodeSource,
    /** User label of a tracked masternode. */
    val label: String?,
) {
    /**
     * [proTxHash] as hex in display order (the bytes reversed), as explorers
     * and dashmate print it; the masternode's Platform identity id is these
     * bytes. Port of Swift's `proTxHashHex`.
     */
    val proTxHashHex: String get() = proTxHash.reversedArray().joinToString("") { "%02x".format(it) }

    private fun fields(): List<Any?> = listOf(
        proTxHash.toList(), hasRegistration, registrationHeight, orderIndex, typeIndex,
        isEvonode, revoked, revocationReason, status, txCount, collateralTxid?.toList(),
        collateralVout, ownerKeyHash?.toList(), votingKeyHash?.toList(), serviceAddress,
        platformHttpPort, ownerAddress, votingAddress, operatorPublicKey?.toList(),
        platformNodeId?.toList(), payoutAddress, operatorPseudoAddress, platformNodeAddress,
        operatorInWallet, operatorAccountType, operatorKeyIndex, platformInWallet,
        platformAccountType, platformKeyIndex, platformOwnershipChecked, source, label,
    )

    override fun equals(other: Any?): Boolean = other is PlatformMasternode && fields() == other.fields()

    override fun hashCode(): Int = fields().hashCode()

    override fun toString(): String =
        "PlatformMasternode(proTxHash=${proTxHash.joinToString("") { "%02x".format(it) }}, " +
            "isEvonode=$isEvonode, status=$status, source=$source)"
}

/** Which wallet key signs a masternode credit withdrawal. Port of Swift's `MasternodeWithdrawalSigningKey`. */
enum class MasternodeWithdrawalSigningKey {
    /** The `ProviderOwnerKeys` key: pays the registered payout address only. */
    OWNER,

    /** The payout-script (identity `TRANSFER`) key: any destination. */
    TRANSFER,
}

/**
 * Which masternode-withdrawal signing keys a wallet holds and where an
 * owner-key claim is paid ([masternodeWithdrawalKeys]). Port of Swift's
 * `MasternodeWithdrawalKeys`, including its derived properties.
 */
data class MasternodeWithdrawalKeys(
    /** `ProviderOwnerKeys` index of the owner key when the wallet holds it. */
    val ownerKeyIndex: Long?,
    /** The wallet holds the payout-script key, so the destination may be chosen. */
    val transferKeyInWallet: Boolean,
    /** Registered payout address, or null when the node has no encodable payout script. */
    val payoutAddress: String?,
) {
    val ownerKeyInWallet: Boolean get() = ownerKeyIndex != null

    /** At least one wallet-held key can sign a withdrawal. */
    val canWithdraw: Boolean get() = ownerKeyInWallet || transferKeyInWallet

    /** The destination may differ from the payout address. */
    val canChooseDestination: Boolean get() = transferKeyInWallet

    /**
     * The key a claim signs with: the transfer key when the wallet holds it
     * (it permits any destination), else the owner key. As Swift's
     * `preferredSigningKey`.
     */
    val preferredSigningKey: MasternodeWithdrawalSigningKey?
        get() = when {
            transferKeyInWallet -> MasternodeWithdrawalSigningKey.TRANSFER
            ownerKeyInWallet -> MasternodeWithdrawalSigningKey.OWNER
            else -> null
        }
}

/** Decodes the JSON `MasternodesNative` returns. Internal; tested on the JVM. */
internal object MasternodeCodec {
    fun decodeList(json: String): List<PlatformMasternode> {
        val rows = JSONArray(json)
        return (0 until rows.length()).map { decode(rows.getJSONObject(it)) }
    }

    /** One record, as the tracked masternode calls return it. */
    fun decodeOne(json: String): PlatformMasternode = decode(JSONObject(json))

    fun decodeWithdrawalKeys(json: String): MasternodeWithdrawalKeys {
        val value = JSONObject(json)
        return MasternodeWithdrawalKeys(
            ownerKeyIndex = value.optLongOrNull("ownerKeyIndex"),
            transferKeyInWallet = value.getBoolean("transferKeyInWallet"),
            payoutAddress = value.optStringOrNull("payoutAddress"),
        )
    }

    private fun decode(row: JSONObject): PlatformMasternode = PlatformMasternode(
        proTxHash = row.getString("proTxHash").hexBytes(),
        hasRegistration = row.getBoolean("hasRegistration"),
        registrationHeight = row.getLong("registrationHeight"),
        orderIndex = row.getLong("orderIndex"),
        typeIndex = row.getLong("typeIndex"),
        isEvonode = row.getBoolean("isEvonode"),
        revoked = row.getBoolean("revoked"),
        revocationReason = row.getInt("revocationReason"),
        status = row.getInt("status"),
        txCount = row.getLong("txCount"),
        collateralTxid = row.optStringOrNull("collateralTxid")?.hexBytes(),
        collateralVout = row.getLong("collateralVout"),
        ownerKeyHash = row.optStringOrNull("ownerKeyHash")?.hexBytes(),
        votingKeyHash = row.optStringOrNull("votingKeyHash")?.hexBytes(),
        serviceAddress = row.optStringOrNull("serviceAddress"),
        platformHttpPort = row.optLongOrNull("platformHttpPort")?.toInt(),
        ownerAddress = row.optStringOrNull("ownerAddress"),
        votingAddress = row.optStringOrNull("votingAddress"),
        operatorPublicKey = row.optStringOrNull("operatorPublicKey")?.hexBytes(),
        platformNodeId = row.optStringOrNull("platformNodeId")?.hexBytes(),
        payoutAddress = row.optStringOrNull("payoutAddress"),
        operatorPseudoAddress = row.optStringOrNull("operatorPseudoAddress"),
        platformNodeAddress = row.optStringOrNull("platformNodeAddress"),
        operatorInWallet = row.getBoolean("operatorInWallet"),
        operatorAccountType = row.getInt("operatorAccountType"),
        operatorKeyIndex = row.getLong("operatorKeyIndex"),
        platformInWallet = row.getBoolean("platformInWallet"),
        platformAccountType = row.getInt("platformAccountType"),
        platformKeyIndex = row.getLong("platformKeyIndex"),
        platformOwnershipChecked = row.getBoolean("platformOwnershipChecked"),
        source = MasternodeSource.fromFfi(row.getInt("source")),
        label = row.optStringOrNull("label"),
    )

    fun JSONObject.optStringOrNull(key: String): String? = if (isNull(key)) null else getString(key)

    fun JSONObject.optLongOrNull(key: String): Long? = if (isNull(key)) null else getLong(key)

    fun String.hexBytes(): ByteArray {
        require(length % 2 == 0) { "odd-length hex" }
        return ByteArray(length / 2) { substring(it * 2, it * 2 + 2).toInt(16).toByte() }
    }
}

/**
 * The wallet's masternodes, aggregated in Rust from its provider
 * transactions (and the masternodes the user tracks). Port of Swift's
 * `masternodes(for:)`. Unlike the Swift call, a failed read throws
 * instead of returning an empty list, so it is never mistaken for a wallet
 * without masternodes.
 *
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError on a native failure.
 */
suspend fun PlatformWalletManager.masternodes(walletId: ByteArray): List<PlatformMasternode> = teardownGate.op {
    val json = mapNativeErrors { MasternodesNative.list(managerHandle, walletId) }
    MasternodeCodec.decodeList(json)
}

/**
 * Which masternode-withdrawal signing keys this wallet holds for the
 * masternode [proTxHash] (32 bytes, wire order), and its registered payout
 * address. Seedless and local: no resolver, no network. The same resolution
 * [masternodeWithdraw] signs with. Port of Swift's `masternodeWithdrawalKeys`.
 *
 * @param ownerKeyIndexHint a `ProviderOwnerKeys` index the host already
 *   knows for the owner key; Rust verifies it by derivation before falling
 *   back to its scan. Null when unknown. A value outside the 32-bit unsigned
 *   range is refused.
 */
suspend fun PlatformWalletManager.masternodeWithdrawalKeys(
    walletId: ByteArray,
    proTxHash: ByteArray,
    ownerKeyIndexHint: Long? = null,
): MasternodeWithdrawalKeys = teardownGate.op {
    val json = mapNativeErrors {
        MasternodesNative.withdrawalKeys(
            managerHandle,
            walletId,
            proTxHash,
            ownerKeyIndexHint != null,
            ownerKeyIndexHint ?: 0L,
        )
    }
    MasternodeCodec.decodeWithdrawalKeys(json)
}

/**
 * Claim (withdraw) [amountCredits] from the Platform identity of the
 * masternode [proTxHash] (wire order) to Core, signed with the wallet key
 * [signingKey] derived through the manager's mnemonic resolver. Returns the
 * identity's remaining balance. Port of Swift's `masternodeWithdraw`.
 *
 * - [MasternodeWithdrawalSigningKey.OWNER]: Platform pays the registered
 *   payout address; [destinationAddress] must be null (Rust refuses one).
 * - [MasternodeWithdrawalSigningKey.TRANSFER]: [destinationAddress] (base58,
 *   the wallet's network) is the destination; null pays the registered
 *   payout address.
 *
 * Only a failure before anything was sent is an ordinary error that may be
 * retried. Once the withdrawal may have reached a node, any outcome short of
 * the proved balance throws the masternode-withdrawal-unconfirmed error
 * (code 42): the claim may have executed, so do not retry before reading
 * the claimable balance again.
 *
 * Cancellation: if the caller is cancelled after the native call completed,
 * the remaining balance is still returned (see [opReturningCompletedResult]).
 */
suspend fun PlatformWalletManager.masternodeWithdraw(
    walletId: ByteArray,
    proTxHash: ByteArray,
    amountCredits: Long,
    signingKey: MasternodeWithdrawalSigningKey,
    destinationAddress: String? = null,
    ownerKeyIndexHint: Long? = null,
): Long = teardownGate.opReturningCompletedResult {
    sendMasternodeWithdraw(
        managerHandle, walletId, proTxHash, amountCredits, signingKey, destinationAddress, ownerKeyIndexHint,
        mnemonicResolverHandle, null, MasternodeWithdrawNativeCall.Jni,
    )
}

/**
 * [masternodeWithdraw] with the evidence of its wait beside the remaining balance: the same call,
 * refusing, failing and succeeding exactly as it does. Its one step,
 * [WriteStep.IdentityCreditWithdrawal][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreditWithdrawal]
 * (a masternode's claim is a credit withdrawal of its identity), always holds what the wait
 * established: a withdrawal succeeds only with a result of its wait, so this write gives no
 * absent reason. Port of Swift's `PlatformWalletManager.masternodeWithdrawWithWaitResult`.
 *
 * A returned result means the write succeeded. A thrown error is the plain form's, and does not
 * by itself mean that nothing was sent: read its payment class
 * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before running it
 * again. A panic in the native call is such an error, classed as possibly sent. An evidence with
 * no steps means this call holds no result of a wait; it never means that nothing was sent.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.masternodeWithdrawWithWaitResult(
    walletId: ByteArray,
    proTxHash: ByteArray,
    amountCredits: Long,
    signingKey: MasternodeWithdrawalSigningKey,
    destinationAddress: String? = null,
    ownerKeyIndexHint: Long? = null,
): WalletWriteResult<Long> = teardownGate.opReturningCompletedResult {
    sendWithWaitResult { out ->
        sendMasternodeWithdraw(
            managerHandle, walletId, proTxHash, amountCredits, signingKey, destinationAddress, ownerKeyIndexHint,
            mnemonicResolverHandle, out, MasternodeWithdrawNativeCall.Jni,
        )
    }
}

/** The body [masternodeWithdraw] and its twin share, run inside the gate. */
@Suppress("LongParameterList")
internal fun sendMasternodeWithdraw(
    managerHandle: Long,
    walletId: ByteArray,
    proTxHash: ByteArray,
    amountCredits: Long,
    signingKey: MasternodeWithdrawalSigningKey,
    destinationAddress: String?,
    ownerKeyIndexHint: Long?,
    mnemonicResolverHandle: Long,
    waitResultOut: Array<String?>?,
    native: MasternodeWithdrawNativeCall,
): Long = mapNativeErrors {
    native.call(
        managerHandle,
        walletId,
        proTxHash,
        amountCredits,
        signingKey == MasternodeWithdrawalSigningKey.OWNER,
        destinationAddress,
        ownerKeyIndexHint != null,
        ownerKeyIndexHint ?: 0L,
        mnemonicResolverHandle,
        waitResultOut,
    )
}

/** The JNI call behind [masternodeWithdraw], a seam for the JVM tests. */
internal fun interface MasternodeWithdrawNativeCall {
    @Suppress("LongParameterList")
    fun call(
        managerHandle: Long,
        walletId: ByteArray,
        proTxHash: ByteArray,
        amountCredits: Long,
        ownerKey: Boolean,
        destinationAddress: String?,
        hasOwnerKeyIndexHint: Boolean,
        ownerKeyIndexHint: Long,
        resolverHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long

    companion object {
        /** [MasternodesNative.withdraw]. */
        val Jni = MasternodeWithdrawNativeCall(MasternodesNative::withdraw)
    }
}

/**
 * The proTxHash (32 bytes, wire order) of every masternode on the accepted
 * local masternode list whose voting key hash is [votingKeyId] (hash160 of the
 * voting public key, 20 bytes). Port of Swift's `masternodeProTxHashes`.
 *
 * An empty list means no entry in the local list votes with this key.
 * Throws [org.dashfoundation.dashsdk.errors.DashSdkError] if the list is
 * unavailable or fails SPV's freshness checks, including excessive lag
 * behind the header tip or an out-of-range tip time. No network request.
 */
suspend fun PlatformWalletManager.masternodeProTxHashes(votingKeyId: ByteArray): List<ByteArray> =
    teardownGate.op {
        splitIds(mapNativeErrors { WalletManagerNative.masternodesByVotingKey(managerHandle, votingKeyId) })
    }

/**
 * Unix seconds of the last completed shielded sync pass, or 0 when none has
 * completed on this manager. Port of Swift's `lastShieldedSyncUnixSeconds()`
 * (`PlatformWalletManagerShieldedSync.swift`). Shielded builds only.
 */
suspend fun PlatformWalletManager.lastShieldedSyncUnixSeconds(): Long = teardownGate.op {
    mapNativeErrors { SyncStatusNative.lastShieldedSyncUnixSeconds(managerHandle) }
}
