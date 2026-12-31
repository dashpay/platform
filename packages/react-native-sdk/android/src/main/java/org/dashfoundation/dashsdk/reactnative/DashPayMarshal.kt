package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.InvitationEntity
import org.dashfoundation.dashsdk.tokens.ContactCodeKind
import org.dashfoundation.dashsdk.tokens.ContactInfoPublishOutcome
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestOutcome
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressSupport
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressUpdate
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.InvitationPreview
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.tokens.ShownContactCode
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.json.JSONArray
import java.util.Date

/**
 * The DashPay area's conversions between the module's plain values and the
 * Kotlin SDK's types, for [DashSdkDashPayModule]. Argument readers refuse a
 * value that does not convert with a [BridgeException] naming the field,
 * never its value; result builders copy every field unchanged.
 */
internal object DashPayMarshal {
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

    /** `ContactRequestIntent`: which request of the older types the user asked for. */
    fun contactRequestIntent(intent: String, field: String): ContactRequestIntent = when (intent) {
        "first" -> ContactRequestIntent.FIRST
        "again" -> ContactRequestIntent.AGAIN
        else -> throw BridgeException("$field must be 'first' or 'again'")
    }

    /** `ShieldedAddressChoice` of an older request or reply; null keeps the SDK's default. */
    fun shieldedAddressChoice(choice: String?, field: String): ShieldedAddressChoice = when (choice) {
        null, "give" -> ShieldedAddressChoice.GIVE
        "leaveOut" -> ShieldedAddressChoice.LEAVE_OUT
        else -> throw BridgeException("$field must be 'give' or 'leaveOut'")
    }

    /** `KeyExchangeRequestIntent`: which request the user asked for. */
    fun keyExchangeRequestIntent(intent: String, field: String): KeyExchangeRequestIntent = when (intent) {
        "first" -> KeyExchangeRequestIntent.FIRST
        "rotation" -> KeyExchangeRequestIntent.ROTATION
        else -> throw BridgeException("$field must be 'first' or 'rotation'")
    }

    // ── Registration keys ──────────────────────────────────────────────

    /**
     * The `keys` field of a claim's or reclaim's object argument [args]: the
     * identities area's `IdentityKey` rows, read by its own reader
     * ([IdentityArgs.identityKeys]), so a row the identities calls return
     * converts here exactly as it does there. Each row is converted field by
     * field, in the order given, none added, dropped or reordered.
     */
    fun claimKeys(args: ReadableMap?): List<IdentityPubkey> = IdentityArgs.of(args, "args").identityKeys("keys")

    // ── Results ────────────────────────────────────────────────────────

    fun paymentAddressSupport(support: DashPayPaymentAddressSupport): Map<String, Any?> = mapOf(
        "core" to support.core,
        "platform" to support.platform,
        "shielded" to support.shielded,
    )

    /** `ContactRequestRoute`: Rust's answer, by name. */
    fun contactRequestRoute(route: Dashpay.ContactRequestRoute): String = when (route) {
        Dashpay.ContactRequestRoute.CLASSICAL -> "classical"
        Dashpay.ContactRequestRoute.KEY_EXCHANGE -> "keyExchange"
        Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING -> "keyExchangeKeysMissing"
        Dashpay.ContactRequestRoute.CLASSICAL_KEYS_MISSING -> "classicalKeysMissing"
    }

    /** `ContactRequestOutcome`, by name. */
    fun contactRequestOutcome(outcome: ContactRequestOutcome): String = when (outcome) {
        ContactRequestOutcome.SENT -> "sent"
        ContactRequestOutcome.ALREADY_SENT -> "alreadySent"
    }

    /** `ContactRequestResult` of a send. The request itself is the pair of ids the caller passed. */
    fun contactRequestResult(outcome: ContactRequestOutcome, missing: MissingShieldedAddress?): Map<String, Any?> =
        mapOf(
            "outcome" to contactRequestOutcome(outcome),
            "missingShieldedAddress" to missing?.let(::missingShieldedAddress),
        )

    /** `AcceptedContactRequest`. The contact itself is the pair of ids the caller passed. */
    fun acceptedContactRequest(missing: MissingShieldedAddress?): Map<String, Any?> =
        mapOf("missingShieldedAddress" to missing?.let(::missingShieldedAddress))

    /** `MissingShieldedAddress`. Rust says which reasons are expected. */
    fun missingShieldedAddress(missing: MissingShieldedAddress): Map<String, Any?> = mapOf(
        "reason" to when (missing.reason) {
            MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT -> "networkDoesNotCarryIt"
            MissingShieldedAddress.Reason.BUILT_WITHOUT_SHIELDED -> "builtWithoutShielded"
            MissingShieldedAddress.Reason.SHIELDED_NOT_SET_UP -> "shieldedNotSetUp"
            MissingShieldedAddress.Reason.IDENTITY_NOT_PROVED -> "identityNotProved"
            MissingShieldedAddress.Reason.IDENTITY_CHANGED -> "identityChanged"
            MissingShieldedAddress.Reason.NO_SHIELDED_ACCOUNT -> "noShieldedAccount"
            MissingShieldedAddress.Reason.NOT_WANTED -> "notWanted"
        },
        "isExpected" to missing.isExpected,
    )

    /** `KeyExchangeRequestOutcome`. The request itself is the pair of ids the caller passed. */
    fun keyExchangeRequestOutcome(outcome: KeyExchangeRequestOutcome): String = when (outcome) {
        KeyExchangeRequestOutcome.SENT -> "sent"
        KeyExchangeRequestOutcome.ALREADY_SENT -> "alreadySent"
    }

    /** `ShownContactCode`. Its text has a key in it: it goes to the caller alone. */
    fun shownContactCode(shown: ShownContactCode): Map<String, Any?> = mapOf(
        "code" to shown.code,
        "kind" to contactCodeKind(shown.kind),
        "validUntil" to shown.validUntil.toDouble(),
        "recorded" to shown.recorded,
    )

    fun contactCodeKind(kind: ContactCodeKind): String = when (kind) {
        ContactCodeKind.OLDER_REQUEST -> "olderRequest"
        ContactCodeKind.KEY_EXCHANGE_REQUEST -> "keyExchangeRequest"
    }

    /** `KeyExchangeRequestFromCode`: [hasProof] is null where the request could not be asked. */
    fun keyExchangeRequestFromCode(outcome: KeyExchangeRequestOutcome, hasProof: Boolean?): Map<String, Any?> = mapOf(
        "outcome" to keyExchangeRequestOutcome(outcome),
        "hasContactCodeProof" to hasProof,
    )

    /** `LatestContactRequests`: Rust's three answers, by name. */
    fun latestContactRequests(latest: LatestContactRequests): Map<String, Any?> = mapOf(
        "sent" to latestContactRequest(latest.sent),
        "received" to latestContactRequest(latest.received),
        "rotation" to keyExchangeRotation(latest.rotation),
    )

    fun latestContactRequest(request: LatestContactRequest): String = when (request) {
        LatestContactRequest.NONE -> "none"
        LatestContactRequest.OLDER_TYPE -> "olderType"
        LatestContactRequest.KEY_EXCHANGE -> "keyExchange"
    }

    fun keyExchangeRotation(rotation: KeyExchangeRotation): String = when (rotation) {
        KeyExchangeRotation.POSSIBLE -> "possible"
        KeyExchangeRotation.NOTHING_TO_FOLLOW -> "nothingToFollow"
        KeyExchangeRotation.EARLIER_UNSETTLED -> "earlierUnsettled"
        KeyExchangeRotation.REFERENCES_USED_UP -> "referencesUsedUp"
        KeyExchangeRotation.NOT_READ_YET -> "notReadYet"
    }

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

    /** `KeyExchangeContactSyncReport`: Rust's 64-bit counts as decimal strings, the 32-bit ones as numbers. */
    fun keyExchangeSync(result: Dashpay.KeyExchangeContactSyncResult): Map<String, Any?> = mapOf(
        "newRequestCount" to result.newRequestCount.toDouble(),
        "entriesRead" to Marshal.decimal(result.entriesRead),
        "requestsOpened" to Marshal.decimal(result.requestsOpened),
        "requestsRejected" to Marshal.decimal(result.requestsRejected),
        "entriesNotYet" to Marshal.decimal(result.entriesNotYet),
        "entriesNotServed" to Marshal.decimal(result.entriesNotServed),
        "bucketsReadCount" to result.bucketsReadCount.toDouble(),
        "identitiesWaitingCount" to result.identitiesWaitingCount.toDouble(),
        "unpersistedIdentityCount" to result.unpersistedIdentityCount.toDouble(),
        "identitiesReplacedCount" to result.identitiesReplacedCount.toDouble(),
        "wrappingKeyUnavailable" to result.wrappingKeyUnavailable,
        "disposition" to keyExchangeReadDisposition(result.disposition),
    )

    /** `KeyExchangeReadDisposition`: Rust's answer, by name. */
    fun keyExchangeReadDisposition(disposition: Dashpay.KeyExchangeReadDisposition): String = when (disposition) {
        Dashpay.KeyExchangeReadDisposition.COMPLETE -> "complete"
        Dashpay.KeyExchangeReadDisposition.BLOCKED -> "blocked"
        Dashpay.KeyExchangeReadDisposition.READ_AGAIN -> "readAgain"
    }

    /** `ContactRequestSyncReport`, every identity in the list the SDK has it in. */
    fun contactRequestSync(report: Dashpay.ContactSyncReport): Map<String, Any?> = mapOf(
        "failedIdentityIds" to report.failedIdentities.map(Marshal::hex),
        "degradedIdentityIds" to report.degradedIdentities.map(Marshal::hex),
        "unpersistedIdentityIds" to report.unpersistedIdentities.map(Marshal::hex),
        "identitiesAttempted" to report.attemptedCount.toDouble(),
        "complete" to report.isComplete,
        "reachedNone" to report.reachedNone,
    )

    /**
     * `DashPayPaymentSent`. The Kotlin SDK returns the txid in wire order;
     * it is written in display order ([Marshal.displayHex]), the order of
     * the payments list's `txid` and of block explorers.
     */
    fun paymentSent(result: Dashpay.SendPaymentResult): Map<String, Any?> = mapOf(
        "txid" to Marshal.displayHex(result.txid),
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

    /**
     * `StoredInvitation`. The row's 36-byte `rawOutPoint` (txid in wire
     * order, vout little-endian) is written as the two values the reclaim
     * calls take: the txid in display order and the vout.
     */
    fun invitation(row: InvitationEntity): Map<String, Any?> {
        val (txid, vout) = Marshal.outPoint(row.rawOutPoint, "rawOutPoint")
        return mapOf(
            "outPointHex" to row.outPointHex,
            "outPointTxid" to txid,
            "outPointVout" to vout.toDouble(),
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
}
