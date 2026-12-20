package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.InvitationEntity
import org.dashfoundation.dashsdk.tokens.ContactInfoPublishOutcome
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressSupport
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressUpdate
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.InvitationPreview
import org.json.JSONArray
import java.util.Date

/**
 * The DashPay area's conversions between the module's plain values and the
 * Kotlin SDK's types, for [DashSdkDashPayModule]. Argument readers refuse a
 * value that does not convert with a [BridgeException] naming the field,
 * never its value; result builders copy every field unchanged.
 */
internal object DashPayMarshal {
    /** An outpoint's transaction id, in wire order. */
    const val TXID_LENGTH = 32

    // ── Arguments ──────────────────────────────────────────────────────

    /**
     * Whether the field [key] of the object argument [map] is given (present
     * and not `null`). [Args] reads every other field type; it has no reader
     * for an optional object or a boolean, which this area's arguments carry.
     */
    fun given(map: ReadableMap?, key: String): Boolean = map != null && map.hasKey(key) && !map.isNull(key)

    /** The required boolean field [key] of the object argument [map], named [name]. */
    fun bool(map: ReadableMap?, key: String, name: String): Boolean {
        if (!given(map, key)) throw BridgeException("$name.$key is missing")
        val fields = Marshal.present(map, name)
        if (fields.getType(key) != ReadableType.Boolean) throw BridgeException("$name.$key must be a boolean")
        return fields.getBoolean(key)
    }

    /** The contract's `PaymentAddressKind`. */
    fun addressKind(kind: String, field: String): DashPayPaymentAddressKind = when (kind) {
        "core" -> DashPayPaymentAddressKind.CORE
        "platform" -> DashPayPaymentAddressKind.PLATFORM
        "shielded" -> DashPayPaymentAddressKind.SHIELDED
        else -> throw BridgeException("$field must be 'core', 'platform' or 'shielded'")
    }

    /**
     * One `PaymentAddressUpdate` field of [args] (read from [map]), or
     * [DashPayPaymentAddressUpdate.Keep], the Kotlin SDK's own default for
     * the parameter, when it is absent.
     */
    fun addressUpdate(map: ReadableMap?, args: Args, key: String): DashPayPaymentAddressUpdate {
        if (!given(map, key)) return DashPayPaymentAddressUpdate.Keep
        val update = args.obj(key)
        return when (update.string("action")) {
            "keep" -> DashPayPaymentAddressUpdate.Keep
            "set" -> DashPayPaymentAddressUpdate.Set(
                update.optBytes("bytes") ?: throw BridgeException("args.$key.bytes is missing"),
            )
            "remove" -> DashPayPaymentAddressUpdate.Remove
            else -> throw BridgeException("args.$key.action must be 'keep', 'set' or 'remove'")
        }
    }

    // ── Registration keys ──────────────────────────────────────────────

    /**
     * The required `InvitationIdentityKey[]` field [key] of the object
     * argument [map], named [name], as the Kotlin SDK's [IdentityPubkey]
     * rows: each element converted field by field, in the order given, none
     * added, dropped or reordered.
     */
    fun identityKeys(map: ReadableMap?, key: String, name: String): List<IdentityPubkey> {
        if (!given(map, key)) throw BridgeException("$name.$key is missing")
        val fields = Marshal.present(map, name)
        if (fields.getType(key) != ReadableType.Array) throw BridgeException("$name.$key must be an array")
        val rows = fields.getArray(key) ?: throw BridgeException("$name.$key is missing")
        return (0 until rows.size()).map { index ->
            val path = "$name.$key[$index]"
            if (rows.getType(index) != ReadableType.Map) throw BridgeException("$path must be an object")
            identityKey(rows.getMap(index) ?: throw BridgeException("$path is missing"), path)
        }
    }

    /** One `InvitationIdentityKey` object, named [path]. */
    fun identityKey(row: ReadableMap, path: String): IdentityPubkey {
        val key = Args(row, path)
        val keyType = key.count("keyType")
        val purpose = key.count("purpose")
        val securityLevel = key.count("securityLevel")
        return IdentityPubkey(
            keyId = key.count("keyId"),
            keyType = KeyType.entries.firstOrNull { it.ffiValue == keyType }
                ?: throw BridgeException("$path.keyType is not a key type the Kotlin SDK knows"),
            purpose = KeyPurpose.entries.firstOrNull { it.ffiValue == purpose }
                ?: throw BridgeException("$path.purpose is not a key purpose the Kotlin SDK knows"),
            securityLevel = SecurityLevel.entries.firstOrNull { it.ffiValue == securityLevel }
                ?: throw BridgeException("$path.securityLevel is not a security level the Kotlin SDK knows"),
            pubkeyBytes = Marshal.bytes(key.string("publicKey"), "$path.publicKey"),
            readOnly = bool(row, "readOnly", path),
            contractBounds = if (given(row, "contractBounds")) {
                contractBounds(key.obj("contractBounds"), "$path.contractBounds")
            } else {
                null
            },
            totalBudget = key.optString("totalBudget")?.let { Marshal.long(it, "$path.totalBudget") },
            expiresAt = key.optString("expiresAt")?.let { Marshal.long(it, "$path.expiresAt") },
        )
    }

    /** An `InvitationKeyContractBounds` object, named [path]. */
    private fun contractBounds(bounds: Args, path: String): ContractBounds {
        val id = bounds.hex("id", ByteLength.IDENTITY_ID)
        return when (bounds.string("kind")) {
            "singleContract" -> ContractBounds.SingleContract(id)
            "singleContractDocumentType" ->
                ContractBounds.SingleContractDocumentType(id, bounds.string("documentTypeName"))
            "contractGroup" -> ContractBounds.ContractGroup(id)
            else -> throw BridgeException(
                "$path.kind must be singleContract, singleContractDocumentType or contractGroup",
            )
        }
    }

    // ── Results ────────────────────────────────────────────────────────

    fun paymentAddressSupport(support: DashPayPaymentAddressSupport): Map<String, Any?> = mapOf(
        "core" to support.core,
        "platform" to support.platform,
        "shielded" to support.shielded,
    )

    fun contactInfoOutcome(outcome: ContactInfoPublishOutcome): String = when (outcome) {
        ContactInfoPublishOutcome.PUBLISHED -> "published"
        ContactInfoPublishOutcome.DEFERRED_UNTIL_TWO_CONTACTS -> "deferredUntilTwoContacts"
        ContactInfoPublishOutcome.SKIPPED_WATCH_ONLY -> "skippedWatchOnly"
    }

    fun readiness(readiness: Dashpay.PrivateContactReadiness): Map<String, Any?> = mapOf(
        "privatePaymentsRestored" to readiness.privatePaymentsRestored,
        "privateStoreRead" to readiness.privateStoreRead,
        "unresolvedPrivatePayment" to readiness.unresolvedPrivatePayment,
        "privatePaymentsRestoreFailed" to readiness.privatePaymentsRestoreFailed,
    )

    fun paymentSent(result: Dashpay.SendPaymentResult): Map<String, Any?> = mapOf(
        "txid" to Marshal.hex(result.txid),
        "feeDuffs" to Marshal.decimal(result.feeDuffs),
    )

    /**
     * `NativeDashPayPayment[]` from the payments JSON of
     * `PlatformWalletManager.refreshDashPayPayments`, in its order. Its
     * `counterpartyId` key is the contract's `counterpartyIdentityId`; the
     * value is not changed.
     */
    fun payments(json: String): List<Map<String, Any?>> {
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            val row = array.getJSONObject(index)
            mapOf(
                "counterpartyIdentityId" to row.getString("counterpartyId"),
                "amountDuffs" to Marshal.decimal(row.getLong("amountDuffs")),
                "direction" to row.getInt("direction"),
                "status" to row.getInt("status"),
                "txid" to row.getString("txid"),
                "memo" to if (row.has("memo") && !row.isNull("memo")) row.getString("memo") else null,
            )
        }
    }

    /** The Kotlin SDK's preview has no inviter display name or avatar URL: both `null`. */
    fun invitationPreview(preview: InvitationPreview): Map<String, Any?> = mapOf(
        "structurallyValid" to preview.structurallyValid,
        "isInstant" to preview.isInstant,
        "hasInviter" to preview.hasInviter,
        "inviterUsername" to preview.inviterUsername,
        "amountDuffs" to Marshal.decimal(preview.amountDuffs),
        "expiryUnix" to Integer.toUnsignedString(preview.expiryUnix),
        "inviterDisplayName" to null,
        "inviterAvatarUrl" to null,
    )

    // ── Stored rows ────────────────────────────────────────────────────

    /** A stored [Date] in milliseconds since the Unix epoch. */
    fun milliseconds(date: Date): String = Marshal.decimal(date.time)

    /** A Rust `u32` the row keeps in an `Int`, written back unsigned. */
    private fun u32(value: Int): Double = Integer.toUnsignedLong(value).toDouble()

    fun contactRequest(row: DashpayContactRequestEntity): Map<String, Any?> = mapOf(
        "ownerIdentityId" to Marshal.hex(row.ownerIdentityId),
        "contactIdentityId" to Marshal.hex(row.contactIdentityId),
        "isOutgoing" to row.isOutgoing,
        "senderKeyIndex" to u32(row.senderKeyIndex),
        "recipientKeyIndex" to u32(row.recipientKeyIndex),
        "accountReference" to u32(row.accountReference),
        "coreHeightCreatedAt" to u32(row.coreHeightCreatedAt),
        "createdAtMillis" to Marshal.decimal(row.createdAtMillis),
        "autoAcceptProof" to row.autoAcceptProof?.let(Marshal::hex),
        "paymentChannelBroken" to row.paymentChannelBroken,
        "contactAlias" to row.contactAlias,
        "contactNote" to row.contactNote,
        "contactHidden" to row.contactHidden,
        "contactAccountLabel" to row.contactAccountLabel,
    )

    fun ignoredSender(row: DashpayIgnoredSenderEntity): Map<String, Any?> = mapOf(
        "ownerIdentityId" to Marshal.hex(row.ownerIdentityId),
        "ignoredSenderId" to Marshal.hex(row.ignoredSenderId),
        "ignoredAtMs" to milliseconds(row.ignoredAt),
    )

    fun storedPayment(row: DashpayPaymentEntity): Map<String, Any?> = mapOf(
        "ownerIdentityId" to Marshal.hex(row.ownerIdentityId),
        "counterpartyIdentityId" to Marshal.hex(row.counterpartyIdentityId),
        "amountDuffs" to Marshal.decimal(row.amountDuffs),
        "direction" to row.directionRaw,
        "status" to row.statusRaw,
        "txid" to row.txid,
        "memo" to row.memo,
        "createdAtMs" to milliseconds(row.createdAt),
    )

    fun invitation(row: InvitationEntity): Map<String, Any?> = mapOf(
        "outPointHex" to row.outPointHex,
        "rawOutPoint" to Marshal.hex(row.rawOutPoint),
        "walletId" to Marshal.hex(row.walletId),
        "fundingIndex" to u32(row.fundingIndexRaw),
        "amountDuffs" to Marshal.decimal(row.amountDuffs),
        "expiryUnix" to Integer.toUnsignedString(row.expiryUnix),
        "createdAtSecs" to Integer.toUnsignedString(row.createdAtSecs),
        "hasInviter" to row.hasInviter,
        "status" to row.statusRaw,
        "reclaimInFlight" to row.reclaimInFlight,
    )
}
