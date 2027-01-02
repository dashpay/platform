package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.documents.AgreedFeeMultiplier
import org.dashfoundation.dashsdk.documents.DocumentActionFeeAgreement
import org.dashfoundation.dashsdk.documents.DocumentActionFeeQuote
import org.dashfoundation.dashsdk.documents.DocumentEraseNotSubmittedReason
import org.dashfoundation.dashsdk.documents.DocumentEraseOutcome
import org.dashfoundation.dashsdk.identity.DataContractUpdatePreview
import org.dashfoundation.dashsdk.identity.DataContractUpdateSource
import org.dashfoundation.dashsdk.moderation.ContractDocumentRemovalEntry
import org.dashfoundation.dashsdk.moderation.ContractFeePotState
import org.dashfoundation.dashsdk.moderation.ContractFeePots
import org.dashfoundation.dashsdk.moderation.ContractKeptFieldValue
import org.dashfoundation.dashsdk.moderation.ContractModerationDocument
import org.dashfoundation.dashsdk.moderation.ContractModerationList
import org.dashfoundation.dashsdk.moderation.ContractModerationReason
import org.dashfoundation.dashsdk.moderation.ContractModerationStatus
import org.dashfoundation.dashsdk.moderation.ContractWarning
import org.dashfoundation.dashsdk.persistence.DataContractSaveChange
import org.dashfoundation.dashsdk.persistence.SavedDataContract
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.queries.ContractWithSerialization
import org.dashfoundation.dashsdk.queries.DocumentLifecycle
import org.dashfoundation.dashsdk.queries.DocumentLifecycleState
import org.dashfoundation.dashsdk.queries.PropertyConstraintViolation
import org.dashfoundation.dashsdk.wallet.PrivateDocumentAuthMode
import org.dashfoundation.dashsdk.wallet.PrivateDocumentDirection
import org.dashfoundation.dashsdk.wallet.PrivateDocumentEntry
import org.dashfoundation.dashsdk.wallet.PrivateDocumentPayload
import org.dashfoundation.dashsdk.wallet.PrivateDocumentRecipientKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The Kotlin SDK's contracts-area results as the plain shapes of `src/NativeDashSdkContracts.ts`. */
class ContractsResultsTest {

    private val lifecycle = DocumentLifecycle(
        state = DocumentLifecycleState.DELETED,
        remainingRevisions = ULong.MAX_VALUE,
        deletedAtMs = 1_700_000_000_000u,
        erasingStartedAtMs = 0u,
        erasingFromTimeMs = 0u,
        erasingFromRevision = 0u,
    )

    private val reason = ContractModerationReason(
        code = 7,
        text = "spam",
        documents = listOf(ContractModerationDocument("note", "doc")),
        reasonDocumentId = null,
    )

    @Test
    fun `should pass a contract's JSON on unchanged and its serialization as hex`() {
        assertEquals(
            mapOf("json" to "{\"id\":\"x\"}", "serialization" to "00ff"),
            ContractsResults.withSerialization(ContractWithSerialization("{\"id\":\"x\"}", byteArrayOf(0, -1))),
        )
        assertEquals(
            mapOf("json" to "{}", "serialization" to null),
            ContractsResults.withSerialization(ContractWithSerialization("{}", null)),
        )
    }

    @Test
    fun `should write a saved contract's id as hex and its change by the name Rust gives it`() {
        val row = DataContractEntity(
            id = ByteArray(32) { 0xAB.toByte() }, name = "coin Token Contract", serializedContract = ByteArray(0),
            version = 3, networkRaw = 1,
        )
        assertEquals(
            mapOf(
                "contractId" to "ab".repeat(32), "name" to "coin Token Contract", "version" to 3,
                "change" to "keptNewer",
            ),
            ContractsResults.saved(SavedDataContract(row, DataContractSaveChange.KEPT_NEWER)),
        )
    }

    @Test
    fun `should write the lifecycle's 64-bit values as unsigned decimal strings`() {
        assertEquals(
            mapOf(
                "state" to "deleted",
                "remainingRevisions" to "18446744073709551615",
                "deletedAtMs" to "1700000000000",
                "erasingStartedAtMs" to "0",
                "erasingFromTimeMs" to "0",
                "erasingFromRevision" to "0",
            ),
            ContractsResults.lifecycle(lifecycle),
        )
        assertNull(ContractsResults.lifecycle(null))
    }

    @Test
    fun `should give each erase outcome its tag and the fields it carries`() {
        assertEquals(
            mapOf(
                "kind" to "notSubmitted",
                "reason" to "notNewestOwner",
                "owner" to "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec",
                "before" to null,
            ),
            ContractsResults.eraseOutcome(
                DocumentEraseOutcome.NotSubmitted(
                    DocumentEraseNotSubmittedReason.NOT_NEWEST_OWNER,
                    "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec",
                    null,
                ),
            ),
        )
        val submitted = ContractsResults.eraseOutcome(DocumentEraseOutcome.Submitted(lifecycle, null))
        assertEquals("submitted", submitted["kind"])
        assertEquals("deleted", (submitted["before"] as Map<*, *>)["state"])
        assertNull(submitted["after"])
        assertEquals(
            "preflightUnavailable",
            ContractsResults.eraseOutcome(
                DocumentEraseOutcome.NotSubmitted(DocumentEraseNotSubmittedReason.PREFLIGHT_UNAVAILABLE, null, null),
            )["reason"],
        )
    }

    @Test
    fun `should give the violation's kind by its name`() {
        assertEquals(
            mapOf("rule" to "positive", "violation" to "NotMet", "message" to "not met"),
            ContractsResults.violation(
                PropertyConstraintViolation("positive", PropertyConstraintViolation.Kind.NotMet, "not met"),
            ),
        )
        assertNull(ContractsResults.violation(null))
    }

    @Test
    fun `should give a fee quote's credits as decimals and its tolerance as a number`() {
        val multiplier = AgreedFeeMultiplier(1500uL, 20u)
        val quote = DocumentActionFeeQuote(1501uL, ULong.MAX_VALUE, DocumentActionFeeAgreement(1001uL, 2000uL, multiplier))
        val agreement = mapOf(
            "owner" to "1001",
            "moderators" to "2000",
            "feeMultiplier" to mapOf("knownPermille" to "1500", "increaseTolerancePercent" to 20),
        )
        val shown = mapOf("chargedOwner" to "1501", "chargedModerators" to "18446744073709551615", "agreement" to agreement)
        assertEquals(shown, ContractsResults.actionFeeQuote(quote))

        val fixed = quote.copy(agreement = quote.agreement.copy(feeMultiplier = null))
        assertEquals(
            shown + ("agreement" to agreement + ("feeMultiplier" to null)),
            ContractsResults.actionFeeQuote(fixed),
        )
        assertNull(ContractsResults.actionFeeQuote(null))
    }

    @Test
    fun `should copy every section of an update source and preview`() {
        val source = DataContractUpdateSource("{}", null, null, "[\"a\"]", "text", null, true)
        assertEquals(
            mapOf(
                "documents" to "{}",
                "tokens" to null,
                "groups" to null,
                "keywords" to "[\"a\"]",
                "description" to "text",
                "config" to null,
                "carriesSharedDefinitions" to true,
            ),
            ContractsResults.updateSource(source),
        )
        val none = DataContractUpdatePreview.SectionChanges(emptyList(), emptyList())
        val preview = DataContractUpdatePreview(
            1, 2, true, DataContractUpdatePreview.SectionChanges(listOf("note"), emptyList()), none, none,
            false, false, true, listOf("canBeDeleted"), listOf("m"), emptyList(),
        )
        val shape = ContractsResults.updatePreview(preview)
        assertEquals(1.0, shape["currentVersion"])
        assertEquals(2.0, shape["newVersion"])
        assertEquals(mapOf("added" to listOf("note"), "changed" to emptyList<String>()), shape["documentTypes"])
        assertEquals(listOf("canBeDeleted"), shape["configChangedFields"])
        assertEquals(12, shape.size)
    }

    @Test
    fun `should write moderation times as decimal strings and lists by their JSON names`() {
        val status = ContractModerationStatus(
            lists = listOf(ContractModerationList.BANLIST, ContractModerationList.WARNINGS),
            banned = true,
            banReason = reason,
            suspendedUntilMs = null,
            suspensionReason = null,
            warnings = listOf(ContractWarning(1_700_000_000_000, reason)),
        )
        val shape = ContractsResults.status(status)
        assertEquals(listOf("banlist", "warnings"), shape["lists"])
        assertEquals(true, shape["banned"])
        assertNull(shape["suspendedUntilMs"])
        val warning = (shape["warnings"] as List<*>).single() as Map<*, *>
        assertEquals("1700000000000", warning["warnedAtMs"])
        assertEquals(
            mapOf(
                "code" to 7,
                "text" to "spam",
                "documents" to listOf(mapOf("documentTypeName" to "note", "documentId" to "doc")),
                "reasonDocumentId" to null,
            ),
            warning["reason"],
        )
    }

    @Test
    fun `should tag kept values, keep 64-bit integers exact and turn base64 bytes into hex`() {
        val removal = ContractDocumentRemovalEntry(
            documentId = "doc",
            documentOwnerId = "owner",
            moderatorId = "moderator",
            reason = reason,
            removedAtMs = 1_700_000_000_000,
            documentHash = "ab",
            restoredBy = null,
            restoredAtMs = null,
            keptFields = mapOf(
                "big" to ContractKeptFieldValue.UInt(ULong.MAX_VALUE),
                "negative" to ContractKeptFieldValue.Int(Long.MIN_VALUE),
                "blob" to ContractKeptFieldValue.Bytes("AP8="),
                "none" to ContractKeptFieldValue.Null,
                "list" to ContractKeptFieldValue.Array(listOf(ContractKeptFieldValue.Bool(true))),
                "nested" to ContractKeptFieldValue.Object(mapOf("x" to ContractKeptFieldValue.Double(1.5))),
            ),
        )
        val kept = ContractsResults.removal(removal)["keptFields"] as Map<*, *>
        assertEquals(mapOf("type" to "uint", "value" to "18446744073709551615"), kept["big"])
        assertEquals(mapOf("type" to "int", "value" to "-9223372036854775808"), kept["negative"])
        assertEquals(mapOf("type" to "bytes", "value" to "00ff"), kept["blob"])
        assertEquals(mapOf("type" to "null"), kept["none"])
        assertEquals(mapOf("type" to "array", "value" to listOf(mapOf("type" to "bool", "value" to true))), kept["list"])
        assertEquals(
            mapOf("type" to "object", "value" to mapOf("x" to mapOf("type" to "double", "value" to 1.5))),
            kept["nested"],
        )
        assertEquals("1700000000000", ContractsResults.removal(removal)["removedAtMs"])
    }

    @Test
    fun `should write a fee pot's credits exactly`() {
        val pot = ContractFeePotState(ULong.MAX_VALUE, 3, 1_700_000_000_000, "claimant")
        val shape = ContractsResults.feePots(ContractFeePots(pot, pot))
        assertEquals(
            mapOf(
                "credits" to "18446744073709551615",
                "lastClaimEpoch" to 3,
                "lastClaimTimeMs" to "1700000000000",
                "lastClaimantId" to "claimant",
            ),
            shape["owner"],
        )
    }

    @Test
    fun `should give a private entry's ids as hex and its payload by kind`() {
        val entry = PrivateDocumentEntry(
            position = 0,
            blockHeight = 10,
            blockTimeMs = 1_700_000_000_000,
            direction = PrivateDocumentDirection.SENT,
            walletIdentityId = ByteArray(32) { 0x11 },
            walletKeyId = 3,
            recipientIdentityId = ByteArray(32) { 0x22 },
            authMode = PrivateDocumentAuthMode.DENIABLE_MAC,
            claimedSenderIdentityId = null,
            claimedSenderKeyId = null,
            commitment = ByteArray(32) { 0x33 },
            payload = PrivateDocumentPayload.Refused("no key"),
        )
        val shape = ContractsResults.privateEntry(entry)
        assertEquals("sent", shape["direction"])
        assertEquals("11".repeat(32), shape["walletIdentityId"])
        assertEquals("deniableMac", shape["authMode"])
        assertEquals("refused", shape["payload"])
        assertEquals("no key", shape["refusedReason"])
        assertEquals(false, shape.containsKey("propertiesJson"))
        assertEquals(3.0, shape["walletKeyId"])
        assertEquals(mapOf("keyId" to 4.0, "purpose" to 1), ContractsResults.recipientKey(PrivateDocumentRecipientKey(4, 1)))
    }

    @Test
    fun `should write path and keys as JSON arrays of strings`() {
        assertEquals("[\"60\",\"a\\\"b\"]", ContractsResults.jsonStrings(listOf("60", "a\"b")))
        assertEquals("[]", ContractsResults.jsonStrings(emptyList()))
    }
}
