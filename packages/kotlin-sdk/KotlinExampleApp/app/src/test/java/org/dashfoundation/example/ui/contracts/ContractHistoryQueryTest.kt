package org.dashfoundation.example.ui.contracts

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class ContractHistoryQueryTest {

    private val query = QUERY_REGISTRY.single { it.name == "getDataContractHistory" }

    @Test
    fun shouldAskOnlyForTheContract() {
        assertEquals(listOf("id"), query.inputs.filter { it.required }.map { it.name })
        assertEquals(listOf("id", "limit", "startAtMs"), query.inputs.map { it.name })
    }

    @Test
    fun shouldRunInDiagnosticsOnAContractThatKeepsHistory() {
        assertTrue(query.runsInDiagnostics)
        assertEquals(QueryTestData.CONTRACT_WITH_HISTORY, query.diagnosticInputs["id"])
    }

    @Test
    fun shouldLeaveAnEmptyNumberToPlatformAndRefuseAMalformedOne() {
        assertNull(optionalWholeNumber(emptyMap(), "limit", "Limit"))
        assertNull(optionalWholeNumber(mapOf("limit" to " "), "limit", "Limit"))
        assertEquals(5L, optionalWholeNumber(mapOf("limit" to " 5 "), "limit", "Limit"))
        for (malformed in listOf("ten", "-1", "1.5")) {
            assertThrows(malformed, IllegalArgumentException::class.java) {
                optionalWholeNumber(mapOf("limit" to malformed), "limit", "Limit")
            }
        }
    }
}
