package org.dashfoundation.example.ui.storage

import org.dashfoundation.dashsdk.persistence.UInt64Value
import org.junit.Assert.assertEquals
import org.junit.Test

class StorageModelsTest {
    @Test
    fun `core address presentation omits retained balance`() {
        val model = STORAGE_MODELS.single { it.name == "coreAddresses" }
        val fields = mapOf<String, Any?>("poolTypeTag" to 2L, "addressIndex" to 3L, "isUsed" to 1L)
        for (balance in listOf(null, 0L, 123L)) {
            val row = StorageRow(1, fields + ("balance" to balance))
            assertEquals("pool 2 • #3 • used", model.subtitle(row))
            assertEquals(fields, model.detailColumns(row))
        }
    }

    @Test
    fun `other models retain balance in details`() {
        val row = StorageRow(1, mapOf("balance" to 123L))
        STORAGE_MODELS.filter { it.name != "coreAddresses" }.forEach { model ->
            assertEquals(model.name, row.columns, model.detailColumns(row))
        }
        assertEquals("123 credits", STORAGE_MODELS.single { it.name == "identities" }.subtitle(row))
        val platformAddress = StorageRow(1, mapOf("addressIndex" to 3L, "balance" to 123L))
        assertEquals("#3 • 123", STORAGE_MODELS.single { it.name == "platformAddresses" }.subtitle(platformAddress))
    }

    @Test
    fun `token balance subtitle decodes unsigned blob`() {
        val model = STORAGE_MODELS.single { it.name == "tokenBalances" }
        val row = StorageRow(
            rowId = 1,
            columns = mapOf("balance" to UInt64Value(ULong.MAX_VALUE).toBigEndianBytes()),
        )

        assertEquals("18446744073709551615", model.subtitle(row))
    }

    @Test
    fun `pending operation rows are listed per network by id and say only whether they are open`() {
        val model = STORAGE_MODELS.single { it.name == "pendingOperations" }
        assertEquals("pending_operations", model.tableName)
        assertEquals("networkRaw", model.networkColumn)
        // Rust's times are whole seconds; the detail screen must not read them as milliseconds.
        assertEquals(setOf("createdAt", "closedAt"), model.secondsColumns)
        val id = ByteArray(16) { 0xAB.toByte() }
        // What a row means is Rust's to say; the body is not decoded here.
        val open = StorageRow(1, mapOf("operationId" to id, "isOpen" to 1L, "body" to byteArrayOf(1)))
        assertEquals("ab".repeat(16), model.headline(open))
        assertEquals("open", model.subtitle(open))
        assertEquals("closed", model.subtitle(StorageRow(2, mapOf("operationId" to id, "isOpen" to 0L))))
    }
}
