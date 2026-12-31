package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityDebitRecoveryRecord
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityDebitRecoveryStatus
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPoolBalance
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPoolSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPurchaseAvailability
import org.dashfoundation.dashsdk.wallet.ShieldedTokenSpendPreview
import org.dashfoundation.dashsdk.wallet.ShieldedTransferHold
import org.dashfoundation.dashsdk.wallet.UnresolvedShieldedTransfer
import org.dashfoundation.dashsdk.wallet.WalletDrainLockListing
import org.dashfoundation.dashsdk.wallet.WalletDrainOutcome
import org.dashfoundation.dashsdk.wallet.WalletDrainPreview
import org.dashfoundation.dashsdk.wallet.WalletDrainRecoveryAction
import org.dashfoundation.dashsdk.wallet.WalletDrainStatusRead
import org.dashfoundation.dashsdk.wallet.WalletDrainWithEvidence
import java.util.UUID

/**
 * One object argument of `src/NativeDashSdkShielded.ts`, or an object nested
 * in one, read field by field: the shielded area's own reader. It adds the
 * field types [Args] has no reader for (booleans, arrays of objects, unsigned
 * 64-bit values the Kotlin SDK takes as `ULong`, UUIDs) and reads every other
 * type through [Args], so a refusal is the same [BridgeException], naming the
 * argument and field by path (`args.keys[0].keyType`), never the value.
 */
internal class ShieldedArgs(private val map: ReadableMap, private val path: String) {
    private val args = Args(map, path)

    fun string(key: String): String = args.string(key)

    fun optString(key: String): String? = args.optString(key)

    fun count(key: String): Int = args.count(key)

    fun optCount(key: String): Int? = args.optCount(key)

    fun uint(key: String): UInt = Marshal.uint(args.number(key), name(key))

    fun hex(key: String, length: Int): ByteArray = args.hex(key, length)

    /** A txid in display order, as the wire-order bytes the Kotlin SDK takes ([Marshal.txid]). */
    fun txid(key: String): ByteArray = args.txid(key)

    fun bytes(key: String): ByteArray = Marshal.bytes(string(key), name(key))

    fun optBytes(key: String): ByteArray? = args.optBytes(key)

    /** An unsigned decimal that fits a `Long` ([Marshal.long]). */
    fun decimal(key: String): Long = args.decimal(key)

    fun optDecimal(key: String): Long? = optString(key)?.let { Marshal.long(it, name(key)) }

    /** An unsigned 64-bit decimal the Kotlin SDK takes as `ULong` ([ShieldedMarshal.ulong]). */
    fun ulong(key: String): ULong = ShieldedMarshal.ulong(string(key), name(key))

    /** A UUID in its canonical text form ([ShieldedMarshal.uuid]). */
    fun uuid(key: String): UUID = ShieldedMarshal.uuid(string(key), name(key))

    fun bool(key: String): Boolean {
        if (!present(key)) throw BridgeException("${name(key)} is missing")
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("${name(key)} must be a boolean")
        return map.getBoolean(key)
    }

    fun obj(key: String): ShieldedArgs {
        if (!present(key)) throw BridgeException("${name(key)} is missing")
        if (map.getType(key) != ReadableType.Map) throw BridgeException("${name(key)} must be an object")
        return ShieldedArgs(map.getMap(key) ?: throw BridgeException("${name(key)} is missing"), name(key))
    }

    fun optObj(key: String): ShieldedArgs? = if (present(key)) obj(key) else null

    /** A required array whose elements are all objects. */
    fun objects(key: String): List<ShieldedArgs> {
        if (!present(key)) throw BridgeException("${name(key)} is missing")
        if (map.getType(key) != ReadableType.Array) throw BridgeException("${name(key)} must be an array")
        val elements = map.getArray(key) ?: throw BridgeException("${name(key)} is missing")
        return (0 until elements.size()).map { index ->
            val element = "${name(key)}[$index]"
            if (elements.getType(index) != ReadableType.Map) throw BridgeException("$element must be an object")
            ShieldedArgs(elements.getMap(index) ?: throw BridgeException("$element is missing"), element)
        }
    }

    private fun present(key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    private fun name(key: String): String = "$path.$key"

    companion object {
        /** The object argument [name]: JavaScript `null` or `undefined` arrives as `null`. */
        fun of(map: ReadableMap?, name: String): ShieldedArgs = ShieldedArgs(Marshal.present(map, name), name)
    }
}

/**
 * Conversions between the encodings of `src/shielded.ts` and the Kotlin
 * SDK's shielded types. Each converts; none decides.
 */
internal object ShieldedMarshal {
    private val UUID_TEXT = Regex("^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")

    // ── Arguments ──────────────────────────────────────────────────────

    /** An unsigned 64-bit decimal as a `ULong`; only ASCII digits are read. */
    fun ulong(text: String, field: String): ULong {
        if (text.isEmpty() || text.any { it !in '0'..'9' }) {
            throw BridgeException("$field is not an unsigned decimal string")
        }
        return text.toULongOrNull() ?: throw BridgeException("$field does not fit in an unsigned 64-bit integer")
    }

    /**
     * A UUID in its canonical text form, `8-4-4-4-12` hex digits in either
     * letter case, as iOS's `UUID(uuidString:)` reads it. `UUID.fromString`
     * alone also accepts shorter groups, which iOS refuses.
     */
    fun uuid(text: String, field: String): UUID {
        if (!UUID_TEXT.matches(text)) throw BridgeException("$field must be a UUID in its canonical text form")
        return UUID.fromString(text)
    }

    fun feeKind(text: String, field: String): ShieldedProver.FeeKind = when (text) {
        "transfer" -> ShieldedProver.FeeKind.TransferOrShield
        "unshield" -> ShieldedProver.FeeKind.Unshield
        "withdrawal" -> ShieldedProver.FeeKind.Withdrawal
        "shieldFromIdentity" -> ShieldedProver.FeeKind.ShieldFromIdentity
        "identityTopUpFromPool" -> ShieldedProver.FeeKind.IdentityTopUpFromPool
        "tokenPurchaseFromPool" -> ShieldedProver.FeeKind.TokenPurchaseFromPool
        else -> throw BridgeException(
            "$field must be transfer, unshield, withdrawal, shieldFromIdentity, " +
                "identityTopUpFromPool or tokenPurchaseFromPool",
        )
    }

    fun tokenSpendKind(text: String, field: String): ShieldedTokenPoolSpendKind = when (text) {
        "shieldedTransfer" -> ShieldedTokenPoolSpendKind.ShieldedTransfer
        "unshield" -> ShieldedTokenPoolSpendKind.Unshield
        else -> throw BridgeException("$field must be shieldedTransfer or unshield")
    }

    fun drainPreviewStatus(text: String, field: String): WalletDrainPreview.Status = when (text) {
        "ready" -> WalletDrainPreview.Status.Ready
        "insufficientFunds" -> WalletDrainPreview.Status.InsufficientFunds
        "inputLimitMayBeExceeded" -> WalletDrainPreview.Status.InputLimitMayBeExceeded
        else -> throw BridgeException("$field must be ready, insufficientFunds or inputLimitMayBeExceeded")
    }

    fun drainState(text: String, field: String): WalletDrainOutcome.State = when (text) {
        "notSent" -> WalletDrainOutcome.State.NotSent
        "pending" -> WalletDrainOutcome.State.Pending
        "completed" -> WalletDrainOutcome.State.Completed
        else -> throw BridgeException("$field must be notSent, pending or completed")
    }

    /** `WalletDrainStatusRead`: `{ kind: 'reported', state }` or `{ kind: 'failed' }`. */
    fun drainStatusRead(read: ShieldedArgs, field: String): WalletDrainStatusRead = when (read.string("kind")) {
        "reported" -> WalletDrainStatusRead.Reported(drainState(read.string("state"), "$field.state"))
        "failed" -> WalletDrainStatusRead.Failed
        else -> throw BridgeException("$field.kind must be reported or failed")
    }

    /**
     * One `ShieldedIdentityKey` as the Kotlin SDK's [IdentityPubkey]. The
     * numbers are the protocol's; one the Kotlin SDK has no constant for is
     * refused, as it has no value to pass on.
     */
    fun identityPubkey(key: ShieldedArgs, field: String): IdentityPubkey {
        val keyType = key.count("keyType")
        val purpose = key.count("purpose")
        val securityLevel = key.count("securityLevel")
        return IdentityPubkey(
            keyId = key.count("keyId"),
            keyType = KeyType.entries.firstOrNull { it.ffiValue == keyType }
                ?: throw BridgeException("$field.keyType is not a key type the Kotlin SDK has"),
            purpose = KeyPurpose.entries.firstOrNull { it.ffiValue == purpose }
                ?: throw BridgeException("$field.purpose is not a key purpose the Kotlin SDK has"),
            securityLevel = SecurityLevel.entries.firstOrNull { it.ffiValue == securityLevel }
                ?: throw BridgeException("$field.securityLevel is not a security level the Kotlin SDK has"),
            pubkeyBytes = key.bytes("publicKey"),
            readOnly = key.bool("readOnly"),
            contractBounds = key.optObj("contractBounds")?.let { contractBounds(it, "$field.contractBounds") },
            totalBudget = key.optDecimal("totalBudget"),
            expiresAt = key.optDecimal("expiresAt"),
        )
    }

    fun contractBounds(bounds: ShieldedArgs, field: String): ContractBounds = when (bounds.string("kind")) {
        "singleContract" -> ContractBounds.SingleContract(bounds.hex("contractId", ByteLength.IDENTITY_ID))
        "singleContractDocumentType" -> ContractBounds.SingleContractDocumentType(
            bounds.hex("contractId", ByteLength.IDENTITY_ID),
            bounds.string("documentType"),
        )
        "contractGroup" -> ContractBounds.ContractGroup(bounds.hex("contractGroupId", ByteLength.IDENTITY_ID))
        else -> throw BridgeException(
            "$field.kind must be singleContract, singleContractDocumentType or contractGroup",
        )
    }

    // ── Results ────────────────────────────────────────────────────────

    fun recoveryRecord(record: ShieldedIdentityDebitRecoveryRecord): Map<String, Any?> = mapOf(
        "account" to record.accountIndex.toLong().toDouble(),
        "activityId" to Marshal.hex(record.activityId),
        "identityId" to record.identityId?.let(Marshal::hex),
        "nonce" to record.nonce?.toString(),
        "amount" to record.amount?.toString(),
        "status" to when (record.status) {
            ShieldedIdentityDebitRecoveryStatus.RETRYING -> "retrying"
            ShieldedIdentityDebitRecoveryStatus.PARKED -> "parked"
            ShieldedIdentityDebitRecoveryStatus.UNKNOWN -> "unknown"
        },
    )

    fun transferHold(hold: ShieldedTransferHold): Map<String, Any?> = mapOf(
        "transfers" to hold.transfers.map(::unresolvedTransfer),
        "unreadable" to hold.unreadable,
    )

    fun unresolvedTransfer(transfer: UnresolvedShieldedTransfer): Map<String, Any?> = mapOf(
        "account" to transfer.accountIndex.toLong().toDouble(),
        "activityId" to Marshal.hex(transfer.activityId),
        "recipient" to transfer.recipient?.let(Marshal::hex),
        "amount" to transfer.amount?.toString(),
        "fee" to transfer.fee?.toString(),
        "startedAtMs" to transfer.startedAtMs?.toString(),
        "rebroadcasts" to transfer.rebroadcasts.toLong().toDouble(),
    )

    /** `ShieldedAssetLock`: one stored asset-lock row, its values unchanged. */
    fun assetLock(row: AssetLockEntity): Map<String, Any?> = mapOf(
        "outPoint" to row.outPointHex,
        "status" to row.statusRaw.toDouble(),
        "amountDuffs" to row.amountDuffs.toString(),
        "account" to row.accountIndexRaw.toDouble(),
        "recipient" to row.shieldedRecipientRaw43?.let(Marshal::hex),
        "operationId" to row.operationId?.let(Marshal::hex),
        "createdAtMs" to row.createdAt.time.toString(),
        "updatedAtMs" to row.updatedAt.time.toString(),
    )

    fun drainPreview(preview: WalletDrainPreview): Map<String, Any?> = mapOf(
        "status" to when (preview.status) {
            WalletDrainPreview.Status.Ready -> "ready"
            WalletDrainPreview.Status.InsufficientFunds -> "insufficientFunds"
            WalletDrainPreview.Status.InputLimitMayBeExceeded -> "inputLimitMayBeExceeded"
        },
        "candidateInputCount" to Marshal.decimal(preview.candidateInputCount),
        "candidateBalanceDuffs" to Marshal.decimal(preview.candidateBalanceDuffs),
        "poolFeeCredits" to Marshal.decimal(preview.poolFeeCredits),
        "estimatedL1FeeDuffs" to preview.estimatedL1FeeDuffs?.let(Marshal::decimal),
        "estimatedRecipientCredits" to preview.estimatedRecipientCredits?.let(Marshal::decimal),
        "estimatedLockDuffs" to preview.estimatedLockDuffs?.let(Marshal::decimal),
    )

    fun drainStateName(state: WalletDrainOutcome.State): String = when (state) {
        WalletDrainOutcome.State.NotSent -> "notSent"
        WalletDrainOutcome.State.Pending -> "pending"
        WalletDrainOutcome.State.Completed -> "completed"
    }

    /**
     * `WalletDrainOutcome`; its error as the `DashSdkErrorInfo` fields a
     * rejection carries ([ErrorInfo]). The outpoint's `txidWire` is written
     * in display order ([Marshal.displayHex]), as the lock rows' `outPoint`.
     */
    fun drainOutcome(outcome: WalletDrainOutcome): Map<String, Any?> = mapOf(
        "state" to drainStateName(outcome.state),
        "outpoint" to outcome.outpoint?.let {
            mapOf("txid" to Marshal.displayHex(it.txidWire), "vout" to it.vout.toDouble())
        },
        "error" to outcome.error?.let { ErrorInfo.of(it).toMap() },
    )

    /**
     * `WalletDrainWithEvidence` of `src/shielded.ts`: the plain call's outcome, as
     * [drainOutcome] writes it, beside its evidence. The SDK hands out evidence only for a drain
     * whose outcome has no error, and `null` otherwise; nothing here decides which, and the
     * evidence's conversion cannot fail the drain ([BatchMarshal.walletWriteEvidence]).
     */
    fun drainWithEvidence(written: WalletDrainWithEvidence): Map<String, Any?> = mapOf(
        "outcome" to drainOutcome(written.outcome),
        "evidence" to written.evidence?.let(BatchMarshal::walletWriteEvidence),
    )

    fun recoveryActionName(action: WalletDrainRecoveryAction): String = when (action) {
        WalletDrainRecoveryAction.InProgress -> "inProgress"
        WalletDrainRecoveryAction.Resume -> "resume"
        WalletDrainRecoveryAction.CheckAgain -> "checkAgain"
    }

    fun lockListingName(listing: WalletDrainLockListing): String = when (listing) {
        WalletDrainLockListing.Unaffected -> "unaffected"
        WalletDrainLockListing.Hidden -> "hidden"
        WalletDrainLockListing.Offered -> "offered"
    }

    fun tokenPoolBalance(balance: ShieldedTokenPoolBalance): Map<String, Any?> = mapOf(
        "tokenId" to Marshal.hex(balance.tokenId),
        "dataContractId" to Marshal.hex(balance.dataContractId),
        "tokenPosition" to balance.tokenContractPosition.toDouble(),
        "account" to balance.accountIndex.toDouble(),
        "balance" to balance.balance.toString(),
        "unspentNoteCount" to balance.unspentNoteCount.toLong().toDouble(),
        "reservedBalance" to balance.reservedBalance.toString(),
        "scannedNoteCount" to balance.scannedNoteCount?.toString(),
        "poolNoteCount" to balance.poolNoteCount?.toString(),
        "scannedHeight" to balance.scannedHeight?.toString(),
        "lastError" to balance.lastError,
    )

    fun tokenSpendPreview(preview: ShieldedTokenSpendPreview): Map<String, Any?> = mapOf(
        "tokenNotes" to preview.tokenNotes.toLong().toDouble(),
        "feeNotes" to preview.feeNotes.toLong().toDouble(),
        "fee" to preview.fee.toString(),
    )

    fun purchaseAvailability(availability: ShieldedTokenPurchaseAvailability): String = when (availability) {
        ShieldedTokenPurchaseAvailability.Available -> "available"
        ShieldedTokenPurchaseAvailability.NoShieldedPool -> "noShieldedPool"
        ShieldedTokenPurchaseAvailability.ConfigurationUnreadable -> "configurationUnreadable"
    }

    // ── Events ─────────────────────────────────────────────────────────

    /**
     * `shieldedAssetLockBuilt`: the lock a funding built, reported before it
     * is stored or sent. Its wire-order txid is written in display order.
     */
    fun assetLockBuiltEvent(
        managerId: String,
        walletId: ByteArray,
        operationId: String?,
        outPoint: AssetLockBuiltOutPoint,
    ): Map<String, Any?> = mapOf(
        "type" to "shieldedAssetLockBuilt",
        "managerId" to managerId,
        "walletId" to Marshal.hex(walletId),
        "operationId" to operationId,
        "txid" to Marshal.displayHex(outPoint.txid),
        "vout" to Integer.toUnsignedLong(outPoint.vout).toDouble(),
        "outPoint" to outPoint.outPointHex,
    )

    /** `shieldedSeedProgress`; the Kotlin SDK hands the counters over as `Long`s holding Rust's `u64`. */
    fun seedProgressEvent(
        managerId: String,
        walletId: ByteArray,
        operationId: String?,
        batchIndex: Long,
        batchesTotalEstimate: Long,
        poolNotesNow: Long,
        target: Long,
    ): Map<String, Any?> = mapOf(
        "type" to "shieldedSeedProgress",
        "managerId" to managerId,
        "walletId" to Marshal.hex(walletId),
        "operationId" to operationId,
        "batchIndex" to Marshal.decimal(batchIndex),
        "batchesTotalEstimate" to Marshal.decimal(batchesTotalEstimate),
        "poolNotesNow" to Marshal.decimal(poolNotesNow),
        "target" to Marshal.decimal(target),
    )
}
