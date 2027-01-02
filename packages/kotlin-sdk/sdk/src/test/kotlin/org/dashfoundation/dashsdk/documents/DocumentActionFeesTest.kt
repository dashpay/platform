package org.dashfoundation.dashsdk.documents

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.batch.BatchItem
import org.dashfoundation.dashsdk.batch.BatchJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The JSON the action fee agreement crosses JNI in, both ways: the one rs-sdk-ffi writes in a quote
 * and reads in a document write and in a batch item (`document/action_fee.rs`).
 */
class DocumentActionFeesTest {
    private val byMultiplier = DocumentActionFeeAgreement(1001u, 2000u, AgreedFeeMultiplier(1500u, 20u))
    private val fixed = DocumentActionFeeAgreement(ULong.MAX_VALUE, 0u, null)

    private val byMultiplierJson =
        """{"owner":1001,"moderators":2000,"fee_multiplier":{"known_permille":1500,"increase_tolerance_percent":20}}"""
    private val fixedJson = """{"owner":18446744073709551615,"moderators":0,"fee_multiplier":null}"""

    @Test
    fun `should write an agreement as Rust reads it`() {
        assertEquals(byMultiplierJson, byMultiplier.toJson())
        assertEquals(fixedJson, fixed.toJson())
    }

    @Test
    fun `should read a quote and hand its agreement back unchanged`() {
        val quote = BatchJson.actionFeeQuote(
            """{"charged":{"owner":1501,"moderators":3000},"agreement":$byMultiplierJson}""",
        )
        assertEquals(DocumentActionFeeQuote(1501u, 3000u, byMultiplier), quote)
        assertEquals(byMultiplierJson, quote?.agreement?.toJson())
    }

    @Test
    fun `should read no quote for an action that is not charged`() {
        assertNull(BatchJson.actionFeeQuote("null"))
        assertThrows(Exception::class.java) { BatchJson.actionFeeQuote("""{"charged":{"owner":1}}""") }
    }

    @Test
    fun `should name every action as the actionFees keyword does`() {
        assertEquals(
            listOf("create", "replace", "delete", "transfer", "update_price", "purchase"),
            DocumentFeeAction.entries.map { it.wireName },
        )
    }

    @Test
    fun `should write the agreement of each document item and none for an item without one`() {
        fun items(fee: DocumentActionFeeAgreement?) = listOf(
            BatchItem.DocumentCreate("c", "note", JsonObject(emptyMap()), actionFeeAgreement = fee),
            BatchItem.DocumentReplace("c", "note", "d", JsonObject(emptyMap()), actionFeeAgreement = fee),
            BatchItem.DocumentDelete("c", "note", "d", actionFeeAgreement = fee),
            BatchItem.DocumentTransfer("c", "note", "d", "r", actionFeeAgreement = fee),
            BatchItem.DocumentUpdatePrice("c", "note", "d", 1u, actionFeeAgreement = fee),
            BatchItem.DocumentPurchase("c", "note", "d", 1u, actionFeeAgreement = fee),
        )
        fun written(fee: DocumentActionFeeAgreement?) =
            Json.parseToJsonElement(BatchJson.encode(items(fee))).jsonArray.map { it.jsonObject["action_fee_agreement"] }

        assertEquals(List(6) { Json.parseToJsonElement(byMultiplierJson) }, written(byMultiplier))
        assertEquals(List(6) { null }, written(null))
    }
}
