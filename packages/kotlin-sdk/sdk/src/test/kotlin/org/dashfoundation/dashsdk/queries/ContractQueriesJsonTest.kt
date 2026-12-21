package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * What [Contracts.fetchHistory] and [Contracts.fetchMany] read out of the JSON
 * `dash_sdk_data_contract_fetch_history` and `dash_sdk_data_contracts_fetch_many` write. Pure
 * JVM: no native library is loaded.
 */
class ContractQueriesJsonTest {

    @Test
    fun shouldReturnTheHistoryEntriesArray() {
        val entries = ContractQueriesJson.historyEntries(
            """{"entries":[{"time_ms":1797828337964,"version":1,"contract":{"id":"A","owner_id":"B"}},""" +
                """{"time_ms":1797828660060,"version":2,"contract":{"id":"A","owner_id":"B"}}]}""",
        )
        assertEquals(
            """[{"time_ms":1797828337964,"version":1,"contract":{"id":"A","owner_id":"B"}},""" +
                """{"time_ms":1797828660060,"version":2,"contract":{"id":"A","owner_id":"B"}}]""",
            entries,
        )
    }

    @Test
    fun shouldReturnAnEmptyHistory() {
        assertEquals("[]", ContractQueriesJson.historyEntries("""{"entries":[]}"""))
    }

    @Test
    fun shouldRefuseAHistoryWithoutEntries() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractQueriesJson.historyEntries("""{"items":[]}""")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractQueriesJson.historyEntries(null)
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractQueriesJson.historyEntries("not json")
        }
    }

    @Test
    fun shouldMapEachIdToItsContractOrNullInTheAnswersOrder() {
        val contracts = ContractQueriesJson.contracts(
            """{"B":{"id":"B","version":1},"A":null,"C":{"id":"C","version":2}}""",
        )
        assertEquals(listOf("B", "A", "C"), contracts.keys.toList())
        assertEquals("""{"id":"B","version":1}""", contracts["B"])
        assertEquals(null, contracts["A"])
        assertEquals("""{"id":"C","version":2}""", contracts["C"])
    }

    @Test
    fun shouldRefuseAContractThatIsNotAnObject() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractQueriesJson.contracts("""{"A":"contract"}""")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractQueriesJson.contracts(null)
        }
    }
}
