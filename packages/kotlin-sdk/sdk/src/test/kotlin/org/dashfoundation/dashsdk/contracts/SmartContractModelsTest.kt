package org.dashfoundation.dashsdk.contracts

import java.io.File
import java.math.BigInteger
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** The smart contract types against `golden.json`, which rs-dpp's own types wrote. */
class SmartContractModelsTest {
    private val json = SmartContractJson.json
    private val golden = json.parseToJsonElement(goldenFile()).jsonObject

    /** Reads every sample of [section] and writes it back; both must say the same. */
    private inline fun <reified T> assertRoundTrips(
        section: String,
        samples: List<JsonElement> = golden.getValue(section).jsonArray,
    ): List<T> {
        assertTrue("no sample in $section", samples.isNotEmpty())
        return samples.map { sample ->
            val value = json.decodeFromJsonElement<T>(sample)
            assertEquals(comparable(sample), comparable(json.encodeToJsonElement(value)))
            value
        }
    }

    /** Numbers by their digits: Rust writes those beyond 2^53 - 1 as strings and reads both. */
    private fun comparable(element: JsonElement): JsonElement = when (element) {
        is JsonObject -> JsonObject(element.mapValues { comparable(it.value) })
        is JsonArray -> JsonArray(element.map(::comparable))
        JsonNull -> element
        is JsonPrimitive -> JsonPrimitive(element.content)
    }

    @Test
    fun `should read and write every shape Rust writes`() {
        assertRoundTrips<SmartContractActionOutcome>("outcomes")
        assertRoundTrips<ContractExecutionState>("states")
        assertRoundTrips<ContractVersion>("versions")
        assertRoundTrips<ContractReceipt>("receipts")
        assertRoundTrips<ContractJob>("jobs")
        assertRoundTrips<ContractPoll>("polls")
        assertRoundTrips<StoredContractVote>("votes")
    }

    @Test
    fun `should write every action but a call as Rust reads it`() {
        val actions = golden.getValue("actions").jsonArray
            .filter { it.jsonObject.getValue("\$type").jsonPrimitive.content != "call" }
        assertRoundTrips<SmartContractAction>("actions", actions)
    }

    @Test
    fun `should keep amounts of more than 63 bits`() {
        val amount = json.decodeFromString<ContractAmount>(
            """{"asset":{"${'$'}type":"credits"},"amount":"18446744073709551615"}""",
        )
        assertEquals(ULong.MAX_VALUE, amount.amount)
    }

    @Test
    fun `should write a call with only what it was given`() {
        val call = ContractCall(
            method = "game.play",
            arguments = listOf(
                JsonPrimitive(3),
                contractIdentifier("11111111111111111111111111111111"),
                contractBytes("AQI="),
                contractInteger(BigInteger.TWO.pow(100)),
                contractFloat(2.0),
            ),
            maxFee = 5u,
            rights = listOf(ContractRight.Pull(ContractAmount(ContractAsset.Credits, 9u))),
        )

        assertEquals(
            """{"method":"game.play","arguments":[3,""" +
                """{"${'$'}identifier":"11111111111111111111111111111111"},{"${'$'}bytes":"AQI="},""" +
                """{"${'$'}integer":"1267650600228229401496703205376"},{"${'$'}float":2.0}],"maxFee":5,""" +
                """"rights":[{"${'$'}type":"pull","amount":{"asset":{"${'$'}type":"credits"},"amount":9}}]}""",
            SmartContractJson.encode(call),
        )
    }

    @Test
    fun `should read the result of a call of a contract that keeps no receipts`() {
        val result = SmartContractJson.decode<ContractCallResult>(
            """{"returned":null,"receiptId":"abc","receipt":null}""",
        )
        assertEquals("abc", result.receiptId)
        assertNull(result.receipt)
        assertNull(result.returned)
    }

    @Test
    fun `should refuse a variant it does not know`() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            SmartContractJson.decode<ContractTokenDeposits>("\"some\"")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            SmartContractJson.decode<ContractTokenDeposits>("{\"listed\":[],\"any\":null}")
        }
    }

    private fun goldenFile(): String {
        val relative = "packages/rs-dpp/src/smart_contract/golden.json"
        return generateSequence(File(System.getProperty("user.dir")).absoluteFile) { it.parentFile }
            .map { File(it, relative) }
            .firstOrNull { it.isFile }
            ?.readText()
            ?: throw AssertionError("the golden file $relative was not found")
    }
}
