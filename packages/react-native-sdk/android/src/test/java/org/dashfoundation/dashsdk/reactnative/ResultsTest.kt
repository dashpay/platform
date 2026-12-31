package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.DashPaySyncSummary
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceSource
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate
import org.dashfoundation.dashsdk.wallet.PaidShieldedAddress
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayment
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedLocalAccountBalance
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceSnapshot
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceState
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipient
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipientChange
import org.dashfoundation.dashsdk.wallet.ShieldedTipReview
import org.junit.Assert.assertEquals
import org.junit.Test

class ResultsTest {

    /** The SDK's profile JSON omits what a profile does not publish; the contract has every field, null there. */
    @Test
    fun shouldGiveEveryProfileFieldNullWhereTheJsonHasNone() {
        assertEquals(
            mapOf(
                "displayName" to null,
                "publicMessage" to null,
                "avatarUrl" to null,
                "avatarHash" to null,
                "avatarFingerprint" to null,
                "corePaymentAddress" to null,
                "platformPaymentAddress" to null,
                "shieldedAddress" to null,
            ),
            Results.profile("{}"),
        )
        val json = """{"displayName":"Alice \"A\"","avatarHash":"${"ee".repeat(32)}",""" +
            """"platformPaymentAddress":"${"22".repeat(33)}","shieldedAddress":"${"33".repeat(43)}"}"""
        val profile = Results.profile(json)
        assertEquals("Alice \"A\"", profile["displayName"])
        assertEquals("ee".repeat(32), profile["avatarHash"])
        assertEquals("22".repeat(33), profile["platformPaymentAddress"])
        assertEquals("33".repeat(43), profile["shieldedAddress"])
        assertEquals(null, profile["publicMessage"])
        assertEquals(8, profile.size)
    }

    /** The SDK's `label` holds the full name; it crosses as `fullName`, unchanged, in the SDK's order. */
    @Test
    fun shouldReadSearchResultsInTheirOrder() {
        val json = """[{"label":"Alice.dash","identityId":"${"bb".repeat(32)}"},""" +
            """{"label":"alicia.dash","identityId":"${"cc".repeat(32)}"}]"""
        assertEquals(
            listOf(
                mapOf("fullName" to "Alice.dash", "identityId" to "bb".repeat(32)),
                mapOf("fullName" to "alicia.dash", "identityId" to "cc".repeat(32)),
            ),
            Results.searchResults(json),
        )
        assertEquals(emptyList<Any>(), Results.searchResults("[]"))
    }

    @Test
    fun shouldWriteTheDashPaySyncSummary() {
        assertEquals(
            mapOf("success" to 2, "errors" to 1, "syncUnixSeconds" to "1766000000"),
            Results.dashPaySyncSummary(DashPaySyncSummary(2, 1, 1_766_000_000)),
        )
        assertEquals(
            mapOf("success" to 0, "errors" to 0, "syncUnixSeconds" to "0"),
            Results.dashPaySyncSummary(DashPaySyncSummary(0, 0, 0)),
        )
    }

    /** Accounts keep the order Rust sent them in; 64-bit values are unsigned decimal strings. */
    @Test
    fun shouldWriteABalanceUpdateWithItsAccountsInTheSdksOrder() {
        val accounts = linkedMapOf(
            5 to ShieldedLocalAccountBalance(7, established = false, lastScannedIndex = null, ShieldedBalanceSource.NO_HISTORY, reservedCredits = 3),
            0 to ShieldedLocalAccountBalance(-1, established = true, lastScannedIndex = 42, ShieldedBalanceSource.SCANNED_THIS_SESSION),
        )
        val update = ShieldedBalanceUpdate(
            walletId = ByteArray(32) { 0xaa.toByte() },
            revision = 3,
            state = ShieldedLocalBalanceState.Ready(ShieldedLocalBalanceSnapshot(150_000_000_000, true, accounts, ordinaryReservedCredits = 9)),
        )
        assertEquals(
            mapOf(
                "walletId" to "aa".repeat(32),
                "revision" to "3",
                "state" to mapOf(
                    "kind" to "ready",
                    "ordinarySpendableCredits" to "150000000000",
                    "ordinaryReservedCredits" to "9",
                    "ordinaryBalanceEstablished" to true,
                    "accounts" to listOf(
                        mapOf(
                            "account" to 5,
                            "spendableCredits" to "7",
                            "reservedCredits" to "3",
                            "established" to false,
                            "lastScannedIndex" to null,
                            "source" to "noHistory",
                        ),
                        mapOf(
                            "account" to 0,
                            "spendableCredits" to "18446744073709551615",
                            "reservedCredits" to "0",
                            "established" to true,
                            "lastScannedIndex" to "42",
                            "source" to "scannedThisSession",
                        ),
                    ),
                ),
            ),
            Results.shieldedBalanceUpdate(update),
        )
        assertEquals(mapOf("kind" to "unbound"), Results.shieldedBalanceState(ShieldedLocalBalanceState.Unbound))
        assertEquals(
            mapOf("kind" to "restoreIncomplete"),
            Results.shieldedBalanceState(ShieldedLocalBalanceState.RestoreIncomplete),
        )
        assertEquals(
            "restored",
            ((Results.shieldedBalanceState(ready(ShieldedBalanceSource.RESTORED))["accounts"] as List<*>)[0] as Map<*, *>)["source"],
        )
    }

    @Test
    fun shouldTagTheTipReviewAndItsChange() {
        val recipient = ShieldedTipRecipient(ByteArray(32) { 0xcc.toByte() }, ByteArray(43) { 0xdd.toByte() })
        val previous = ShieldedTipRecipient(ByteArray(32) { 0x11 }, ByteArray(43) { 0x22 })
        val expectedRecipient = mapOf("identityId" to "cc".repeat(32), "address" to "dd".repeat(43))
        assertEquals(
            mapOf(
                "recipient" to expectedRecipient,
                "change" to mapOf(
                    "kind" to "changed",
                    "previous" to mapOf("identityId" to "11".repeat(32), "address" to "22".repeat(43)),
                ),
                "unresolved" to true,
            ),
            Results.tipReview(ShieldedTipReview(recipient, ShieldedTipRecipientChange.Changed(previous), true)),
        )
        assertEquals(
            mapOf("kind" to "new"),
            Results.tipReview(ShieldedTipReview(recipient, ShieldedTipRecipientChange.New, false))["change"],
        )
        assertEquals(
            mapOf("kind" to "unchanged"),
            Results.tipReview(ShieldedTipReview(recipient, ShieldedTipRecipientChange.Unchanged, false))["change"],
        )
        assertEquals(
            mapOf("kind" to "maybePaid", "recipient" to expectedRecipient),
            Results.tipReview(ShieldedTipReview(recipient, ShieldedTipRecipientChange.MaybePaid(recipient), false))["change"],
        )
    }

    @Test
    fun shouldTagTheIdentityBalance() {
        assertEquals(mapOf("kind" to "unverified"), Results.identityBalance(ShieldedIdentityBalance.Unverified))
        assertEquals(
            mapOf("kind" to "unavailable", "account" to 3),
            Results.identityBalance(ShieldedIdentityBalance.Unavailable(3)),
        )
        assertEquals(
            mapOf("kind" to "available", "account" to 3, "credits" to "250"),
            Results.identityBalance(ShieldedIdentityBalance.Available(3, 250)),
        )
    }

    /** Whose address was paid keeps its three cases, and a time the wallet does not know is null. */
    @Test
    fun shouldWriteTheReceivedShieldedPayments() {
        fun payment(paidTo: PaidShieldedAddress, firstSeenMs: Long?) = ReceivedShieldedPayment(
            noteCommitment = ByteArray(32) { 0x0c },
            paidTo = paidTo,
            credits = 123_000_000,
            seenAtHeight = 77,
            firstSeenMs = firstSeenMs,
            isSpent = false,
            needsOthersToSpend = true,
        )
        val written = Results.receivedPayments(
            ReceivedShieldedPayments(
                isEstablished = true,
                isAccountProved = false,
                isEveryContactKnown = true,
                loneTransferFee = 5,
                movableCredits = 6,
                unspentFromContacts = 7,
                payments = listOf(
                    payment(PaidShieldedAddress.OfContact(ByteArray(32) { 0x22 }), 1_700),
                    payment(PaidShieldedAddress.OfUnknownContact, null),
                    payment(PaidShieldedAddress.Other, null),
                ),
            ),
        )
        fun expected(paidTo: Map<String, Any?>, firstSeenMs: String?) = mapOf(
            "noteCommitment" to "0c".repeat(32),
            "paidTo" to paidTo,
            "credits" to "123000000",
            "seenAtHeight" to "77",
            "firstSeenMs" to firstSeenMs,
            "isSpent" to false,
            "needsOthersToSpend" to true,
        )
        assertEquals(
            mapOf(
                "isEstablished" to true,
                "isAccountProved" to false,
                "isEveryContactKnown" to true,
                "loneTransferFee" to "5",
                "movableCredits" to "6",
                "unspentFromContacts" to "7",
                "payments" to listOf(
                    expected(mapOf("kind" to "contact", "contactId" to "22".repeat(32)), "1700"),
                    expected(mapOf("kind" to "unknownContact"), null),
                    expected(mapOf("kind" to "other"), null),
                ),
            ),
            written,
        )
    }

    /** The stored numbers cross unchanged; "not set" flags and empty byte fields are null. */
    @Test
    fun shouldWriteAnActivityRowAsStored() {
        val pending = ShieldedActivityEntity(
            walletId = ByteArray(32),
            accountIndex = 1,
            entryId = ByteArray(32) { 0x0f },
            kindTag = 3,
            direction = 1,
            status = 0,
            amount = 100_000,
            fee = 999,
            hasFee = false,
            blockHeight = 777,
            hasBlockHeight = false,
            createdAtMs = 1_766_000_000_000,
            noteCmxs = ByteArray(32) { 0x0a } + ByteArray(32) { 0x0b },
        )
        assertEquals(
            mapOf(
                "account" to 1,
                "entryId" to "0f".repeat(32),
                "kind" to 3,
                "direction" to 1,
                "status" to 0,
                "amount" to "100000",
                "fee" to null,
                "blockHeight" to null,
                "createdAtMs" to "1766000000000",
                "identityId" to null,
                "counterparty" to null,
                "memo" to null,
                "memoText" to null,
                "noteCommitments" to listOf("0a".repeat(32), "0b".repeat(32)),
            ),
            Results.shieldedActivity(pending, null),
        )
        val confirmed = pending.copy(
            status = 1,
            hasFee = true,
            hasBlockHeight = true,
            identityId = ByteArray(32) { 0x01 },
            counterparty = ByteArray(43) { 0x02 },
            memo = ByteArray(36) { 0x03 },
        )
        val row = Results.shieldedActivity(confirmed, null)
        assertEquals("999", row["fee"])
        assertEquals("777", row["blockHeight"])
        assertEquals("01".repeat(32), row["identityId"])
        assertEquals("02".repeat(43), row["counterparty"])
        assertEquals("03".repeat(36), row["memo"])
        assertEquals(null, row["memoText"])
    }

    /** The memo's bytes stay hex beside the text the wallet read from them, which is copied as given. */
    @Test
    fun shouldWriteTheMemoTextBesideTheMemoBytes() {
        // A text memo "qa": kind 1 (little-endian), then the zero-padded text.
        val memo = ByteArray(36).also {
            it[0] = 0x01
            it[4] = 'q'.code.toByte()
            it[5] = 'a'.code.toByte()
        }
        val entry = ShieldedActivityEntity(
            walletId = ByteArray(32),
            accountIndex = 0,
            entryId = ByteArray(32) { 0x0f },
            kindTag = 2,
            direction = 0,
            status = 1,
            amount = 1,
            fee = 0,
            hasFee = false,
            blockHeight = 0,
            hasBlockHeight = false,
            createdAtMs = 0,
            memo = memo,
        )
        val row = Results.shieldedActivity(entry, "qa")
        assertEquals("01000000" + "7161" + "00".repeat(30), row["memo"])
        assertEquals("qa", row["memoText"])
    }

    @Test
    fun shouldWriteContactResults() {
        val contacts = Dashpay.Contacts(
            incoming = listOf(ByteArray(32) { 1 }),
            outgoing = emptyList(),
            established = listOf(ByteArray(32) { 2 }, ByteArray(32) { 3 }),
        )
        assertEquals(
            mapOf(
                "incoming" to listOf("01".repeat(32)),
                "outgoing" to emptyList<String>(),
                "established" to listOf("02".repeat(32), "03".repeat(32)),
            ),
            Results.contactLists(contacts),
        )
        assertEquals(
            mapOf("receivedPrivately" to true, "sentPrivately" to false, "shieldedAddress" to "44".repeat(43)),
            Results.privateContact(Dashpay.PrivateContactInfo(true, false, ByteArray(43) { 0x44 })),
        )
        assertEquals(null, Results.privateContact(Dashpay.PrivateContactInfo(false, true, null))["shieldedAddress"])
        assertEquals(
            mapOf(
                "requestCount" to 4.0,
                "pagesRead" to 2.0,
                "rejectedCount" to 1.0,
                "nextPosition" to "12345678901234",
                "complete" to false,
                "unpersistedIdentityCount" to 0.0,
            ),
            Results.privateContactSync(Dashpay.PrivateContactSyncResult(4, 2, 1, 12_345_678_901_234, false, 0)),
        )
    }

    private fun ready(source: ShieldedBalanceSource): ShieldedLocalBalanceState = ShieldedLocalBalanceState.Ready(
        ShieldedLocalBalanceSnapshot(0, false, mapOf(0 to ShieldedLocalAccountBalance(0, false, null, source))),
    )
}
