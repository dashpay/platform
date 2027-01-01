package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.batch.BatchIntent
import org.dashfoundation.dashsdk.batch.BatchItem
import org.dashfoundation.dashsdk.batch.BatchItemKind
import org.dashfoundation.dashsdk.batch.BatchItemResult
import org.dashfoundation.dashsdk.batch.BatchOutcome
import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.BatchResult
import org.dashfoundation.dashsdk.batch.BatchStateBeforeBlock
import org.dashfoundation.dashsdk.batch.EmergencyAction
import org.dashfoundation.dashsdk.batch.EntryState
import org.dashfoundation.dashsdk.batch.GasFeesPaidBy
import org.dashfoundation.dashsdk.batch.GroupActionInfo
import org.dashfoundation.dashsdk.batch.GroupActionStatus
import org.dashfoundation.dashsdk.batch.IdentityStateBeforeBlock
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.StateEntry
import org.dashfoundation.dashsdk.batch.StateKey
import org.dashfoundation.dashsdk.batch.StateValue
import org.dashfoundation.dashsdk.batch.TokenDistribution
import org.dashfoundation.dashsdk.batch.TokenPaymentInfo
import org.dashfoundation.dashsdk.batch.TokenPriceTier
import org.dashfoundation.dashsdk.batch.TokenPricing
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.documents.AgreedFeeMultiplier
import org.dashfoundation.dashsdk.documents.DocumentActionFeeAgreement
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The batch calls' item readers and their conversions of the Kotlin SDK's batch results and records. */
class BatchMarshalTest {

    private val contractHex = "cc".repeat(32)
    private val identityHex = "bb".repeat(32)
    private val recipientHex = "cd".repeat(32)
    private val actionHex = "ab".repeat(32)
    private val contract = TokensBase58.encode(Marshal.bytes(contractHex, "id"))
    private val identity = TokensBase58.encode(Marshal.bytes(identityHex, "id"))
    private val recipient = TokensBase58.encode(Marshal.bytes(recipientHex, "id"))
    private val action = TokensBase58.encode(Marshal.bytes(actionHex, "id"))

    private fun item(vararg keysAndValues: Any?): BatchItem =
        BatchMarshal.item(TokensArgs(JavaOnlyMap.of(*keysAndValues), "args.items[0]"))

    private fun refused(expected: String, read: () -> Unit) {
        try {
            read()
            fail("expected a BridgeException: $expected")
        } catch (error: BridgeException) {
            assertEquals(expected, error.message)
        }
    }

    // ── Items ──────────────────────────────────────────────────────────

    /** Every document item, its ids handed to the SDK as base58 and its properties as the SDK's JSON object. */
    @Test
    fun shouldReadEveryDocumentItemIntoTheSdksItem() {
        val payment = JavaOnlyMap.of(
            "tokenContractPosition", 1.0, "paymentTokenContractId", recipientHex, "maximumTokenCost", "10",
            "gasFeesPaidBy", "preferContractOwner",
        )
        assertEquals(
            BatchItem.DocumentCreate(
                contractId = contract,
                documentType = "note",
                properties = Json.parseToJsonElement("""{"message":"hi"}""").jsonObject,
                entropy = "ef".repeat(32),
                contestFund = 1000uL,
                payment = TokenPaymentInfo(1u, recipient, null, 10uL, GasFeesPaidBy.PreferContractOwner),
            ),
            item(
                "kind", "documentCreate", "contractId", contractHex, "documentType", "note",
                "properties", """{"message":"hi"}""", "entropy", "EF".repeat(32), "contestFund", "1000",
                "payment", payment,
            ),
        )
        assertEquals(
            BatchItem.DocumentReplace(contract, "note", action, JsonObject(emptyMap()), null),
            item(
                "kind", "documentReplace", "contractId", contractHex, "documentType", "note",
                "documentId", actionHex, "properties", "{}",
            ),
        )
        assertEquals(
            BatchItem.DocumentDelete(contract, "note", action, TokenPaymentInfo(0u)),
            item(
                "kind", "documentDelete", "contractId", contractHex, "documentType", "note",
                "documentId", actionHex, "payment", JavaOnlyMap.of("tokenContractPosition", 0.0),
            ),
        )
        assertEquals(
            BatchItem.DocumentTransfer(contract, "note", action, recipient),
            item(
                "kind", "documentTransfer", "contractId", contractHex, "documentType", "note",
                "documentId", actionHex, "recipientId", recipientHex,
            ),
        )
        assertEquals(
            BatchItem.DocumentUpdatePrice(contract, "note", action, 5uL),
            item(
                "kind", "documentUpdatePrice", "contractId", contractHex, "documentType", "note",
                "documentId", actionHex, "price", "5",
            ),
        )
        assertEquals(
            BatchItem.DocumentPurchase(contract, "note", action, ULong.MAX_VALUE),
            item(
                "kind", "documentPurchase", "contractId", contractHex, "documentType", "note",
                "documentId", actionHex, "price", "18446744073709551615",
            ),
        )
    }

    /** The agreement of each document item, by the fee multiplier and fixed, and none for an item without one. */
    @Test
    fun shouldReadTheActionFeeAgreementOfEveryDocumentItem() {
        fun agreed(multiplier: Any?) = JavaOnlyMap.of("owner", "18446744073709551615", "moderators", "0", "feeMultiplier", multiplier)
        val byMultiplier = DocumentActionFeeAgreement(ULong.MAX_VALUE, 0uL, AgreedFeeMultiplier(1500uL, 20u))
        val read = mapOf(
            byMultiplier to agreed(JavaOnlyMap.of("knownPermille", "1500", "increaseTolerancePercent", 20.0)),
            byMultiplier.copy(feeMultiplier = null) to agreed(null),
            null to null,
        )
        for ((expected, given) in read) {
            val kinds = listOf(
                "documentCreate", "documentReplace", "documentDelete", "documentTransfer", "documentUpdatePrice", "documentPurchase",
            )
            val agreements = kinds.map { kind ->
                when (
                    val item = item(
                        "kind", kind, "contractId", contractHex, "documentType", "note", "documentId", actionHex,
                        "recipientId", recipientHex, "properties", "{}", "price", "5", "actionFeeAgreement", given,
                    )
                ) {
                    is BatchItem.DocumentCreate -> item.actionFeeAgreement
                    is BatchItem.DocumentReplace -> item.actionFeeAgreement
                    is BatchItem.DocumentDelete -> item.actionFeeAgreement
                    is BatchItem.DocumentTransfer -> item.actionFeeAgreement
                    is BatchItem.DocumentUpdatePrice -> item.actionFeeAgreement
                    is BatchItem.DocumentPurchase -> item.actionFeeAgreement
                    else -> error("not a document item: $item")
                }
            }
            assertEquals(List(kinds.size) { expected }, agreements)
        }
    }

    /** Every token item, with its group action and pricing as the SDK takes them. */
    @Test
    fun shouldReadEveryTokenItemIntoTheSdksItem() {
        val propose = JavaOnlyMap.of("kind", "propose", "position", 2.0)
        val confirm = JavaOnlyMap.of("kind", "confirm", "position", 2.0, "actionId", actionHex)
        assertEquals(
            BatchItem.TokenMint(contract, 0u, 7uL, recipient, "note", GroupActionInfo(2u, true)),
            item(
                "kind", "tokenMint", "contractId", contractHex, "tokenPosition", 0.0, "amount", "7",
                "recipientId", recipientHex, "publicNote", "note", "group", propose,
            ),
        )
        assertEquals(
            BatchItem.TokenBurn(contract, 1u, 7uL, null, GroupActionInfo(2u, false, action)),
            item("kind", "tokenBurn", "contractId", contractHex, "tokenPosition", 1.0, "amount", "7", "group", confirm),
        )
        assertEquals(
            BatchItem.TokenTransfer(contract, 0u, 7uL, recipient),
            item(
                "kind", "tokenTransfer", "contractId", contractHex, "tokenPosition", 0.0, "amount", "7",
                "recipientId", recipientHex,
            ),
        )
        for ((kind, expected) in listOf(
            "tokenFreeze" to BatchItem.TokenFreeze(contract, 0u, identity),
            "tokenUnfreeze" to BatchItem.TokenUnfreeze(contract, 0u, identity),
            "tokenDestroyFrozenFunds" to BatchItem.TokenDestroyFrozenFunds(contract, 0u, identity),
        )) {
            assertEquals(
                kind,
                expected,
                item("kind", kind, "contractId", contractHex, "tokenPosition", 0.0, "frozenIdentityId", identityHex),
            )
        }
        assertEquals(
            BatchItem.TokenClaim(contract, 0u, TokenDistribution.OncePerIdentity),
            item("kind", "tokenClaim", "contractId", contractHex, "tokenPosition", 0.0, "distribution", "oncePerIdentity"),
        )
        assertEquals(
            BatchItem.TokenEmergencyAction(contract, 0u, EmergencyAction.Resume),
            item("kind", "tokenEmergencyAction", "contractId", contractHex, "tokenPosition", 0.0, "action", "resume"),
        )
        val tiers = JavaOnlyMap.of(
            "kind", "setPrices",
            "tiers", JavaOnlyArray.of(JavaOnlyMap.of("minimumAmount", "1", "pricePerToken", "100")),
        )
        assertEquals(
            BatchItem.TokenSetPrice(contract, 0u, TokenPricing.SetPrices(listOf(TokenPriceTier(1uL, 100uL)))),
            item("kind", "tokenSetPrice", "contractId", contractHex, "tokenPosition", 0.0, "pricing", tiers),
        )
        assertEquals(
            BatchItem.TokenSetPrice(contract, 0u, TokenPricing.SinglePrice(9uL)),
            item(
                "kind", "tokenSetPrice", "contractId", contractHex, "tokenPosition", 0.0,
                "pricing", JavaOnlyMap.of("kind", "singlePrice", "price", "9"),
            ),
        )
        assertEquals(
            BatchItem.TokenSetPrice(contract, 0u, null),
            item("kind", "tokenSetPrice", "contractId", contractHex, "tokenPosition", 0.0, "pricing", null),
        )
        assertEquals(
            BatchItem.TokenDirectPurchase(contract, 0u, 10uL, 900uL),
            item(
                "kind", "tokenDirectPurchase", "contractId", contractHex, "tokenPosition", 0.0, "amount", "10",
                "totalAgreedPrice", "900",
            ),
        )
    }

    /** Properties go to Rust as typed: a 64-bit integer keeps every digit on its way through the SDK's JSON. */
    @Test
    fun shouldKeepEveryDigitOfALargeIntegerInTheProperties() {
        val create = item(
            "kind", "documentCreate", "contractId", contractHex, "documentType", "note",
            "properties", """{"count":18446744073709551615}""",
        ) as BatchItem.DocumentCreate
        assertEquals("""{"count":18446744073709551615}""", create.properties.toString())
    }

    @Test
    fun shouldRefuseWhatDoesNotConvertNamingTheFieldButNotTheValue() {
        refused("args.items[0].kind must be one of ${BatchMarshal.ITEM_KINDS.joinToString(", ") { "\"$it\"" }}") {
            item("kind", "documentErase")
        }
        for (text in listOf("[]", "1", "{", "")) {
            refused("args.items[0].properties must be the text of one JSON object") {
                item(
                    "kind", "documentReplace", "contractId", contractHex, "documentType", "note",
                    "documentId", actionHex, "properties", text,
                )
            }
        }
        refused("args.items[0].pricing is missing (null for none)") {
            item("kind", "tokenSetPrice", "contractId", contractHex, "tokenPosition", 0.0)
        }
        refused("args.items[0].group.kind must be \"propose\" or \"confirm\"") {
            item(
                "kind", "tokenBurn", "contractId", contractHex, "tokenPosition", 0.0, "amount", "1",
                "group", JavaOnlyMap.of("kind", "signExisting"),
            )
        }
        refused("args.items[0].action must be \"pause\" or \"resume\"") {
            item("kind", "tokenEmergencyAction", "contractId", contractHex, "tokenPosition", 0.0, "action", "stop")
        }
        refused("args.items[0].contractId must be 32 bytes, got 1") {
            item("kind", "tokenTransfer", "contractId", "ab", "tokenPosition", 0.0, "amount", "1", "recipientId", recipientHex)
        }
        refused("args.items must be an array") {
            BatchMarshal.items(TokensArgs(JavaOnlyMap.of("items", "x"), "args"))
        }
    }

    @Test
    fun shouldReadTheItemsInTheOrderGiven() {
        val items = BatchMarshal.items(
            TokensArgs(
                JavaOnlyMap.of(
                    "items",
                    JavaOnlyArray.of(
                        JavaOnlyMap.of("kind", "tokenBurn", "contractId", contractHex, "tokenPosition", 0.0, "amount", "2"),
                        JavaOnlyMap.of("kind", "tokenBurn", "contractId", contractHex, "tokenPosition", 0.0, "amount", "1"),
                    ),
                ),
                "args",
            ),
        )
        assertEquals(listOf(2uL, 1uL), items.map { (it as BatchItem.TokenBurn).amount })
    }

    // ── Records and results ────────────────────────────────────────────

    private val unresolved = BatchIntent(
        intentId = actionHex,
        attempts = listOf(BatchIntent.Attempt(actionHex, "split")),
        state = BatchIntent.State.Unresolved,
        identityId = identity,
        nonces = listOf(BatchIntent.NonceRange(contract, 7uL, ULong.MAX_VALUE)),
        heldNonces = listOf(BatchIntent.NonceRange(contract, 7uL, 8uL)),
        consumedNonces = listOf(BatchIntent.ConsumedNonce(contract, 6uL)),
        notesSpentElsewhere = listOf("0f".repeat(32)),
        firstContract = contract,
    )

    /** A record crosses with its ids as hex, its nonces as decimals, and the SDK's own `mayStillExecute`. */
    @Test
    fun shouldPassARecordOnWithIdsAsHexAndTheSdksVerdict() {
        assertEquals(
            mapOf(
                "intentId" to actionHex,
                "attempts" to listOf(mapOf("id" to actionHex, "form" to "split")),
                "state" to mapOf("type" to "unresolved"),
                "mayStillExecute" to true,
                "neverSent" to false,
                "wallet" to mapOf(
                    "identityId" to identityHex,
                    "firstContract" to contractHex,
                    "nonces" to listOf(mapOf("contractId" to contractHex, "first" to "7", "last" to "18446744073709551615")),
                    "heldNonces" to listOf(mapOf("contractId" to contractHex, "first" to "7", "last" to "8")),
                    "consumedNonces" to listOf(mapOf("contractId" to contractHex, "nonce" to "6")),
                    "notesSpentElsewhere" to listOf("0f".repeat(32)),
                ),
            ),
            BatchMarshal.intent(unresolved),
        )
        val included = BatchMarshal.intent(
            unresolved.copy(
                state = BatchIntent.State.Included(actionHex, VerifiedTransactionReceipt(ULong.MAX_VALUE, 0u, -1)),
                mayStillExecute = false,
            ),
        )
        assertEquals(false, included["mayStillExecute"])
        assertEquals(
            mapOf(
                "type" to "included",
                "attemptId" to actionHex,
                "receipt" to mapOf("blockHeight" to "18446744073709551615", "code" to 0.0, "gasUsed" to "-1"),
            ),
            included["state"],
        )
    }

    /** A state the SDK does not model still may execute, and crosses whole as JSON text. */
    @Test
    fun shouldPassAStateTheSdkDoesNotModelOnAsJsonText() {
        val payload = Json.parseToJsonElement("""{"type":"later","tag":9,"height":18446744073709551615}""").jsonObject
        val record = BatchMarshal.intent(BatchIntent(actionHex, emptyList(), BatchIntent.State.Other(9, payload)))
        assertEquals(true, record["mayStillExecute"])
        assertNull(record["wallet"])
        assertEquals(mapOf("type" to "other", "tag" to 9, "json" to payload.toString()), record["state"])
        assertTrue((record["state"] as Map<*, *>)["json"].toString().contains("18446744073709551615"))
    }

    /** A batch that went through is never a rejection: its result, or the writes' two reasons for none. */
    @Test
    fun shouldGiveTheResultOfABatchThatWentThroughOrSayWhyThereIsNone() {
        fun withBalanceOf(identityId: String) = BatchResult(
            items = emptyList(),
            batchEntries = listOf(
                StateEntry(StateKey.IdentityCreditBalance(identityId), EntryState.Value(StateValue.Credits(7u))),
            ),
            guarantee = ProofGuarantee.AffectedState,
            ownerBalance = 7u,
            metadata = BatchResponseMetadata(42uL, 7u, 3u, 1766000000000uL, 16u, "local"),
            receipt = null,
            intent = null,
        )
        val readable = withBalanceOf(identity)
        assertEquals(
            mapOf("kind" to "available", "result" to BatchMarshal.result(readable)),
            BatchMarshal.outcome(BatchOutcome.Available(readable)),
        )
        assertEquals(mapOf("kind" to "notWritten"), BatchMarshal.outcome(WalletWriteEvidenceResult.NotWritten))
        assertEquals(
            mapOf("kind" to "unreadable", "reason" to "items is missing"),
            BatchMarshal.outcome(WalletWriteEvidenceResult.Unreadable("items is missing")),
        )

        // The SDK keeps an id as the text Rust wrote: one that is not base58 does not convert.
        val given = BatchMarshal.outcome(BatchOutcome.Available(withBalanceOf("0OIl0OIl")))
        assertEquals("unreadable", given["kind"])
        val reason = given["reason"] as String
        assertTrue(reason, reason.contains("is not base58 text"))
    }

    @Test
    fun shouldPassAResultOnInItsTwoParts() {
        val document = Json.parseToJsonElement("""{"message":"hi"}""").jsonObject
        val other = Json.parseToJsonElement("""{"type":"other","tag":255,"wire_tag":40}""").jsonObject
        val result = BatchResult(
            items = listOf(
                BatchItemResult(
                    0u,
                    BatchItemKind.DocumentCreate,
                    listOf(
                        StateEntry(
                            StateKey.Document(contract, "note", action, false),
                            EntryState.Value(StateValue.Document(document)),
                        ),
                        StateEntry(
                            StateKey.GroupActionSigner(contract, 2u, action, GroupActionStatus.Closed, identity),
                            EntryState.Value(StateValue.GroupSignerPower(5u, null)),
                        ),
                    ),
                ),
                BatchItemResult(1u, BatchItemKind.Other(255, other), listOf(StateEntry(StateKey.Other(255, other), EntryState.Absent))),
            ),
            batchEntries = listOf(
                StateEntry(
                    StateKey.IdentityCreditBalance(identity),
                    EntryState.Value(StateValue.Credits(ULong.MAX_VALUE)),
                ),
                StateEntry(
                    StateKey.TokenDirectPurchasePrice(contract),
                    EntryState.Value(StateValue.TokenPricingSchedule(TokenPricing.SetPrices(listOf(TokenPriceTier(1uL, 2uL))))),
                ),
            ),
            guarantee = ProofGuarantee.AffectedState,
            ownerBalance = null,
            metadata = BatchResponseMetadata(42uL, 7u, 3u, 1766000000000uL, 16u, "local"),
            receipt = null,
            intent = unresolved,
        )

        val map = BatchMarshal.result(result)

        val items = map["items"] as List<*>
        assertEquals(
            mapOf(
                "itemIndex" to 0.0,
                "kind" to mapOf("type" to "documentCreate"),
                "entries" to listOf(
                    mapOf(
                        "key" to mapOf(
                            "type" to "document", "contractId" to contractHex, "documentType" to "note",
                            "documentId" to actionHex, "contested" to false,
                        ),
                        "state" to mapOf(
                            "type" to "value",
                            "value" to mapOf("type" to "document", "json" to """{"message":"hi"}"""),
                        ),
                    ),
                    mapOf(
                        "key" to mapOf(
                            "type" to "groupActionSigner", "contractId" to contractHex, "groupPosition" to 2,
                            "actionId" to actionHex, "status" to mapOf("type" to "closed"), "signerId" to identityHex,
                        ),
                        "state" to mapOf(
                            "type" to "value",
                            "value" to mapOf("type" to "groupSignerPower", "memberPower" to 5.0, "totalPower" to null),
                        ),
                    ),
                ),
            ),
            items[0],
        )
        val otherJson = mapOf("type" to "other", "tag" to 255, "json" to other.toString())
        assertEquals(
            mapOf(
                "itemIndex" to 1.0,
                "kind" to otherJson,
                "entries" to listOf(mapOf("key" to otherJson, "state" to mapOf("type" to "absent"))),
            ),
            items[1],
        )
        assertEquals(
            listOf(
                mapOf(
                    "key" to mapOf("type" to "identityCreditBalance", "identityId" to identityHex),
                    "state" to mapOf(
                        "type" to "value",
                        "value" to mapOf("type" to "credits", "credits" to "18446744073709551615"),
                    ),
                ),
                mapOf(
                    "key" to mapOf("type" to "tokenDirectPurchasePrice", "tokenId" to contractHex),
                    "state" to mapOf(
                        "type" to "value",
                        "value" to mapOf(
                            "type" to "tokenPricingSchedule",
                            "pricing" to mapOf(
                                "type" to "setPrices",
                                "tiers" to listOf(mapOf("minimumAmount" to "1", "pricePerToken" to "2")),
                            ),
                        ),
                    ),
                ),
            ),
            map["batchEntries"],
        )
        assertEquals(mapOf("type" to "affectedState"), map["guarantee"])
        assertNull(map["ownerBalance"])
        assertTrue(map.containsKey("receipt"))
        assertNull(map["receipt"])
        assertEquals(
            mapOf(
                "height" to "42", "coreChainLockedHeight" to 7.0, "epoch" to 3.0, "timeMs" to "1766000000000",
                "protocolVersion" to 16.0, "chainId" to "local",
            ),
            map["metadata"],
        )
        assertEquals(BatchMarshal.intent(unresolved), map["intent"])
        assertEquals(mapOf("type" to "notInResponse"), map["stateBeforeBlock"])
    }

    @Test
    fun shouldPassTheStateBeforeTheBlockOnInTheShapeOfTheFinalState() {
        val before = BatchStateBeforeBlock(
            items = listOf(
                BatchItemResult(
                    0u,
                    BatchItemKind.TokenMint,
                    listOf(StateEntry(StateKey.TokenBalance(contract, identity), EntryState.Absent)),
                ),
            ),
            batchEntries = listOf(
                StateEntry(StateKey.IdentityCreditBalance(identity), EntryState.Value(StateValue.Credits(ULong.MAX_VALUE))),
            ),
            ownerBalance = ULong.MAX_VALUE,
            metadata = BatchResponseMetadata(41uL, 7u, 3u, 1765999999000uL, 16u, "local"),
        )
        fun marshal(state: StateBeforeBlockVerification) = BatchMarshal.result(
            BatchResult(
                items = emptyList(),
                batchEntries = emptyList(),
                guarantee = ProofGuarantee.AffectedState,
                ownerBalance = null,
                metadata = BatchResponseMetadata(42uL, 7u, 3u, 1766000000000uL, 16u, "local"),
                receipt = null,
                intent = null,
                stateBeforeBlock = state,
            ),
        )["stateBeforeBlock"]

        assertEquals(
            mapOf(
                "type" to "verified",
                "items" to listOf(
                    mapOf(
                        "itemIndex" to 0.0,
                        "kind" to mapOf("type" to "tokenMint"),
                        "entries" to listOf(
                            mapOf(
                                "key" to mapOf("type" to "tokenBalance", "tokenId" to contractHex, "identityId" to identityHex),
                                "state" to mapOf("type" to "absent"),
                            ),
                        ),
                    ),
                ),
                "batchEntries" to listOf(
                    mapOf(
                        "key" to mapOf("type" to "identityCreditBalance", "identityId" to identityHex),
                        "state" to mapOf(
                            "type" to "value",
                            "value" to mapOf("type" to "credits", "credits" to "18446744073709551615"),
                        ),
                    ),
                ),
                "ownerBalance" to "18446744073709551615",
                "metadata" to mapOf(
                    "height" to "41", "coreChainLockedHeight" to 7.0, "epoch" to 3.0, "timeMs" to "1765999999000",
                    "protocolVersion" to 16.0, "chainId" to "local",
                ),
            ),
            marshal(StateBeforeBlockVerification.Verified(before)),
        )
        assertEquals(mapOf("type" to "notReadable"), marshal(StateBeforeBlockVerification.NotReadable))
        val metadata = mapOf(
            "height" to "41", "coreChainLockedHeight" to 7.0, "epoch" to 3.0, "timeMs" to "1765999999000",
            "protocolVersion" to 16.0, "chainId" to "local",
        )
        assertEquals(
            mapOf(
                "type" to "verifiedBalanceTransfer",
                "sender" to mapOf("identityId" to identityHex, "balance" to "18446744073709551615", "revision" to null),
                "recipient" to mapOf("identityId" to contractHex, "balance" to null, "revision" to null),
                "ownerBalance" to null,
                "metadata" to metadata,
            ),
            marshal(
                StateBeforeBlockVerification.VerifiedBalanceTransfer(
                    IdentityStateBeforeBlock(identity, ULong.MAX_VALUE, null),
                    IdentityStateBeforeBlock(contract, null, null),
                    null,
                    before.metadata,
                ),
            ),
        )
        assertEquals(
            mapOf(
                "type" to "verifiedIdentity",
                "identity" to mapOf("identityId" to identityHex, "balance" to "5", "revision" to "3"),
                "ownerBalance" to "7",
                "metadata" to metadata,
            ),
            marshal(StateBeforeBlockVerification.VerifiedIdentity(IdentityStateBeforeBlock(identity, 5u, 3u), 7u, before.metadata)),
        )
        assertEquals(
            mapOf(
                "type" to "verifiedEntries",
                "entries" to listOf(
                    mapOf(
                        "key" to mapOf("type" to "addressBalance", "address" to "00aa"),
                        "state" to mapOf(
                            "type" to "value",
                            "value" to mapOf("type" to "addressFunds", "nonce" to 4.0, "balance" to "18446744073709551615"),
                        ),
                    ),
                    mapOf(
                        "key" to mapOf("type" to "identityRevision", "identityId" to identityHex),
                        "state" to mapOf("type" to "value", "value" to mapOf("type" to "revision", "revision" to "2")),
                    ),
                    mapOf(
                        "key" to mapOf("type" to "creditPoolNullifier", "nullifier" to "bb"),
                        "state" to mapOf("type" to "absent"),
                    ),
                ),
                "ownerBalance" to null,
                "metadata" to metadata,
            ),
            marshal(
                StateBeforeBlockVerification.VerifiedEntries(
                    listOf(
                        StateEntry(StateKey.AddressBalance("00aa"), EntryState.Value(StateValue.AddressFunds(4u, ULong.MAX_VALUE))),
                        StateEntry(StateKey.IdentityRevision(identity), EntryState.Value(StateValue.Revision(2u))),
                        StateEntry(StateKey.CreditPoolNullifier("bb"), EntryState.Absent),
                    ),
                    null,
                    before.metadata,
                ),
            ),
        )
        assertEquals(
            mapOf(
                "guarantee" to mapOf("type" to "affectedState"),
                "executionProved" to true,
                "ownerBalance" to "9",
                "metadata" to metadata,
                "receipt" to mapOf("blockHeight" to "42", "code" to 0.0, "gasUsed" to "5"),
                "stateBeforeBlock" to mapOf("type" to "notReadable"),
            ),
            BatchMarshal.waitEvidence(
                WaitEvidence(
                    ProofGuarantee.AffectedState,
                    true,
                    9u,
                    before.metadata,
                    VerifiedTransactionReceipt(42u, 0u, 5),
                    StateBeforeBlockVerification.NotReadable,
                ),
            ),
        )
        val payload = Json.parseToJsonElement("""{"type":"other","tag":255,"debug":"x"}""").jsonObject
        assertEquals(
            mapOf("type" to "other", "tag" to 255, "json" to payload.toString()),
            marshal(StateBeforeBlockVerification.Other(255, payload)),
        )
    }
}
