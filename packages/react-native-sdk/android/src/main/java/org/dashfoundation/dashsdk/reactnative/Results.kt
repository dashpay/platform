package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.DashPaySyncSummary
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceSource
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate
import org.dashfoundation.dashsdk.wallet.PaidShieldedAddress
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceState
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipient
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipientChange
import org.dashfoundation.dashsdk.wallet.ShieldedTipReview
import org.json.JSONArray
import org.json.JSONObject

/**
 * The Kotlin SDK's results as the plain shapes of `src/NativeDashSdk.ts`:
 * maps, lists, strings, numbers, booleans and `null`, which the module turns
 * into React Native's `WritableMap` and `WritableArray`. Every field is
 * copied; nothing is renamed, filtered, sorted or defaulted.
 */
internal object Results {
    private const val NOTE_COMMITMENT_BYTES = 32

    /** The profile JSON of `Dashpay.getProfile` and `getContactProfile`: a key the profile does not publish is absent from it. */
    private val PROFILE_FIELDS = listOf(
        "displayName",
        "publicMessage",
        "avatarUrl",
        "avatarHash",
        "avatarFingerprint",
        "corePaymentAddress",
        "platformPaymentAddress",
        "shieldedAddress",
    )

    /** `NativeDashPayProfile` from the SDK's profile JSON; every field is present, `null` where the JSON has none. */
    fun profile(json: String): Map<String, Any?> {
        val obj = JSONObject(json)
        return PROFILE_FIELDS.associateWith { key ->
            if (obj.has(key) && !obj.isNull(key)) obj.getString(key) else null
        }
    }

    /**
     * `NativeDpnsSearchResult[]` from the JSON array of
     * `Dashpay.searchDpnsNames`, in its order. Its `label` key holds the full
     * name (`alice.dash`), which the contract calls `fullName`; the value is
     * not changed.
     */
    fun searchResults(json: String): List<Map<String, Any?>> {
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            val row = array.getJSONObject(index)
            mapOf(
                "fullName" to row.getString("label"),
                "identityId" to row.getString("identityId"),
            )
        }
    }

    /** `NativeDashPaySyncSummary`. */
    fun dashPaySyncSummary(summary: DashPaySyncSummary): Map<String, Any?> = mapOf(
        "success" to summary.success,
        "errors" to summary.errors,
        "syncUnixSeconds" to Marshal.decimal(summary.syncUnixSeconds),
    )

    /** `NativeShieldedBalanceUpdate`. */
    fun shieldedBalanceUpdate(update: ShieldedBalanceUpdate): Map<String, Any?> = mapOf(
        "walletId" to Marshal.hex(update.walletId),
        "revision" to Marshal.decimal(update.revision),
        "state" to shieldedBalanceState(update.state),
    )

    /** `NativeShieldedBalanceState`; the accounts in the order the SDK holds them. */
    fun shieldedBalanceState(state: ShieldedLocalBalanceState): Map<String, Any?> = when (state) {
        ShieldedLocalBalanceState.Unbound -> mapOf("kind" to "unbound")
        ShieldedLocalBalanceState.RestoreIncomplete -> mapOf("kind" to "restoreIncomplete")
        is ShieldedLocalBalanceState.Ready -> mapOf(
            "kind" to "ready",
            "ordinarySpendableCredits" to Marshal.decimal(state.snapshot.ordinarySpendableCredits),
            "ordinaryReservedCredits" to Marshal.decimal(state.snapshot.ordinaryReservedCredits),
            "ordinaryBalanceEstablished" to state.snapshot.ordinaryBalanceEstablished,
            "accounts" to state.snapshot.accounts.map { (account, balance) ->
                mapOf(
                    "account" to account,
                    "spendableCredits" to Marshal.decimal(balance.spendableCredits),
                    "reservedCredits" to Marshal.decimal(balance.reservedCredits),
                    "established" to balance.established,
                    "lastScannedIndex" to balance.lastScannedIndex?.let(Marshal::decimal),
                    "source" to when (balance.source) {
                        ShieldedBalanceSource.NO_HISTORY -> "noHistory"
                        ShieldedBalanceSource.RESTORED -> "restored"
                        ShieldedBalanceSource.SCANNED_THIS_SESSION -> "scannedThisSession"
                    },
                )
            },
        )
    }

    /** `NativeShieldedTipRecipient`. */
    fun tipRecipient(recipient: ShieldedTipRecipient): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(recipient.identityId),
        "address" to Marshal.hex(recipient.address),
    )

    /** `NativeShieldedTipReview`. */
    fun tipReview(review: ShieldedTipReview): Map<String, Any?> = mapOf(
        "recipient" to tipRecipient(review.recipient),
        "change" to when (val change = review.change) {
            ShieldedTipRecipientChange.New -> mapOf("kind" to "new")
            ShieldedTipRecipientChange.Unchanged -> mapOf("kind" to "unchanged")
            is ShieldedTipRecipientChange.Changed -> mapOf(
                "kind" to "changed",
                "previous" to tipRecipient(change.previous),
            )
            is ShieldedTipRecipientChange.MaybePaid -> mapOf(
                "kind" to "maybePaid",
                "recipient" to tipRecipient(change.recipient),
            )
        },
        "unresolved" to review.unresolved,
    )

    /** `NativeShieldedIdentityBalance`. */
    fun identityBalance(balance: ShieldedIdentityBalance): Map<String, Any?> = when (balance) {
        ShieldedIdentityBalance.Unverified -> mapOf("kind" to "unverified")
        is ShieldedIdentityBalance.Unavailable -> mapOf("kind" to "unavailable", "account" to balance.account)
        is ShieldedIdentityBalance.Available -> mapOf(
            "kind" to "available",
            "account" to balance.account,
            "credits" to Marshal.decimal(balance.credits),
        )
    }

    /** `NativeReceivedShieldedPayments`. */
    fun receivedPayments(received: ReceivedShieldedPayments): Map<String, Any?> = mapOf(
        "isEstablished" to received.isEstablished,
        "isAccountProved" to received.isAccountProved,
        "isEveryContactKnown" to received.isEveryContactKnown,
        "loneTransferFee" to Marshal.decimal(received.loneTransferFee),
        "movableCredits" to Marshal.decimal(received.movableCredits),
        "unspentFromContacts" to Marshal.decimal(received.unspentFromContacts),
        "payments" to received.payments.map { payment ->
            mapOf(
                "noteCommitment" to Marshal.hex(payment.noteCommitment),
                "paidTo" to when (val paidTo = payment.paidTo) {
                    PaidShieldedAddress.Other -> mapOf("kind" to "other")
                    is PaidShieldedAddress.OfContact ->
                        mapOf("kind" to "contact", "contactId" to Marshal.hex(paidTo.contactId))
                    PaidShieldedAddress.OfUnknownContact -> mapOf("kind" to "unknownContact")
                },
                "credits" to Marshal.decimal(payment.credits),
                "seenAtHeight" to Marshal.decimal(payment.seenAtHeight),
                "firstSeenMs" to payment.firstSeenMs?.let { Marshal.decimal(it) },
                "isSpent" to payment.isSpent,
                "needsOthersToSpend" to payment.needsOthersToSpend,
            )
        },
    )

    /**
     * `NativeShieldedActivityEntry` from a stored row. The numbers are the
     * stored ones; an empty byte field is `null`, as the row stores "none".
     * [memoText] is the memo's text as the wallet read it
     * (`PlatformWalletManager.shieldedMemoText`), copied as given.
     */
    fun shieldedActivity(entry: ShieldedActivityEntity, memoText: String?): Map<String, Any?> = mapOf(
        "account" to entry.accountIndex,
        "entryId" to Marshal.hex(entry.entryId),
        "kind" to entry.kindTag,
        "direction" to entry.direction,
        "status" to entry.status,
        "amount" to Marshal.decimal(entry.amount),
        "fee" to if (entry.hasFee) Marshal.decimal(entry.fee) else null,
        "blockHeight" to if (entry.hasBlockHeight) Marshal.decimal(entry.blockHeight) else null,
        "createdAtMs" to Marshal.decimal(entry.createdAtMs),
        "identityId" to hexOrNull(entry.identityId),
        "counterparty" to hexOrNull(entry.counterparty),
        "memo" to hexOrNull(entry.memo),
        "memoText" to memoText,
        "noteCommitments" to entry.noteCmxs.asList().chunked(NOTE_COMMITMENT_BYTES)
            .filter { it.size == NOTE_COMMITMENT_BYTES }
            .map { Marshal.hex(it.toByteArray()) },
    )

    /** `NativeContactLists`. */
    fun contactLists(contacts: Dashpay.Contacts): Map<String, Any?> = mapOf(
        "incoming" to contacts.incoming.map(Marshal::hex),
        "outgoing" to contacts.outgoing.map(Marshal::hex),
        "established" to contacts.established.map(Marshal::hex),
    )

    /** `NativePrivateContactInfo`. */
    fun privateContact(info: Dashpay.PrivateContactInfo): Map<String, Any?> = mapOf(
        "receivedPrivately" to info.receivedPrivately,
        "sentPrivately" to info.sentPrivately,
        "shieldedAddress" to info.shieldedAddress?.let(Marshal::hex),
    )

    /**
     * `NativePrivateContactSyncReport`. The counts are numbers in the
     * contract: exact in a JavaScript number up to 2^53 - 1. The store
     * position is a 64-bit decimal string.
     */
    fun privateContactSync(result: Dashpay.PrivateContactSyncResult): Map<String, Any?> = mapOf(
        "requestCount" to result.requestCount.toDouble(),
        "pagesRead" to result.pagesRead.toDouble(),
        "rejectedCount" to result.rejectedCount.toDouble(),
        "nextPosition" to Marshal.decimal(result.nextPosition),
        "complete" to result.complete,
        "unpersistedIdentityCount" to result.unpersistedIdentityCount.toDouble(),
    )

    private fun hexOrNull(bytes: ByteArray): String? = if (bytes.isEmpty()) null else Marshal.hex(bytes)
}
