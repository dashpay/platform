package org.dashfoundation.example.ui.contracts

import java.io.File
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.LenientJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** The system and epoch rows of the query catalog, and what Run All Queries gives them. */
class SystemQueriesCatalogTest {

    private fun query(name: String) = QUERY_REGISTRY.single { it.name == name }

    /** The native call refuses to go without keys, so the form must ask for them. */
    @Test
    fun shouldAskForTheKeysOfAPathElementsReadAndRunItWithSome() {
        val pathElements = query("getPathElements")
        assertEquals(listOf("path", "keys"), pathElements.inputs.filter { it.required }.map { it.name })
        for (input in pathElements.inputs) {
            val values = LenientJson.parseToJsonElement(pathElements.diagnosticInputs.getValue(input.name)).jsonArray
            // The root itself cannot be proved, so the path must name something too
            assertTrue(input.name, values.isNotEmpty() && values.all { it.jsonPrimitive.isString })
        }
    }

    /** The SDK refuses to count a type whose contract does not make it countable. */
    @Test
    fun shouldCountADocumentTypeTheDocumentHistoryContractDeclaresCountable() {
        val contract = File("../../../document-history-contract")
        val idBytes = Regex("""const ID_BYTES: \[u8; 32] = \[([\d,\s]+)]""")
            .find(contract.resolve("src/lib.rs").readText())!!.groupValues[1]
            .split(",").map { it.trim() }.filter { it.isNotEmpty() }
            .map { it.toInt().toByte() }.toByteArray()
        val schema = LenientJson.parseToJsonElement(
            contract.resolve("schema/v1/document-history-contract-documents.json").readText(),
        ).jsonObject

        val inputs = query("countDocuments").diagnosticInputs
        assertEquals(Base58.encode(idBytes), inputs["contractId"])
        val type = schema.getValue(inputs.getValue("documentType")).jsonObject
        assertTrue(type.getValue("documentsCountable").jsonPrimitive.boolean)
    }

    @Test
    fun shouldOfferTheStatusAndTheFinalizedEpochs() {
        assertTrue(query("getStatus").inputs.isEmpty())
        assertTrue(query("getFinalizedEpochInfos").inputs.none { it.required })
    }

    @Test
    fun shouldRefuseAnOrderThatIsNotTrueOrFalse() {
        fun read(text: String?) =
            optionalBoolean(listOfNotNull(text?.let { "ascending" to it }).toMap(), "ascending", "Ascending Order")
        assertNull(read(null))
        assertNull(read(" "))
        assertEquals(true, read("true"))
        assertEquals(false, read(" False "))
        val refused = assertThrows(IllegalArgumentException::class.java) { read("newest") }
        assertEquals("Ascending Order must be true or false", refused.message)
    }

    /** A query Run All Queries starts must get every input it needs. */
    @Test
    fun shouldListEachQueryOnceAndGiveRunAllOnlyInputsThatExist() {
        assertEquals(QUERY_REGISTRY.map { it.name }.distinct(), QUERY_REGISTRY.map { it.name })
        for (query in QUERY_REGISTRY) {
            val known = query.inputs.map { it.name }.toSet()
            assertTrue(query.name, known.containsAll(query.diagnosticInputs.keys))
        }
    }
}
