package org.dashfoundation.dashsdk.testnet

import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Live testnet read-path checks — opt-in via `-Ptestnet=true` (see
 * [TestnetTest]). Fixtures are the known-good testnet values
 * `DiagnosticsView.swift` uses (`TestData`, themselves shared with the
 * WASM SDK docs) so all three SDKs verify against the same objects.
 *
 * Each test builds a fresh trusted testnet SDK (no wallet, no
 * persistence) and exercises one query family end-to-end: connectivity,
 * proof verification, and JSON marshalling through the JNI shim.
 */
@RunWith(AndroidJUnit4::class)
@TestnetTest
class TestnetQueriesTest {

    @get:Rule
    val testnetGuard = TestnetGuard()

    private fun <T> withTestnetSdk(block: suspend (Sdk) -> T): T = runBlocking {
        Sdk.create(
            SdkConfig(
                network = Network.TESTNET,
                requestRetryCount = 3,
                requestTimeoutMs = 30_000,
            ),
        ).use { sdk -> block(sdk) }
    }

    @Test
    fun identityFetchByKnownTestnetId() {
        val json = withTestnetSdk { sdk ->
            sdk.identities.fetch(KNOWN_IDENTITY_ID)
        }
        assertNotNull("known testnet identity should resolve", json)
        assertTrue(
            "identity JSON should carry an id field",
            json!!.contains("id"),
        )
    }

    @Test
    fun dpnsResolveKnownName() {
        val json = withTestnetSdk { sdk ->
            sdk.dpns.resolve("$KNOWN_DPNS_LABEL.dash")
        }
        assertNotNull("known testnet DPNS name should resolve", json)
    }

    @Test
    fun dataContractFetchDpnsContract() {
        val json = withTestnetSdk { sdk ->
            sdk.contracts.fetchJson(DPNS_CONTRACT_ID)
        }
        assertNotNull("DPNS contract should fetch", json)
        assertTrue(
            "DPNS contract should define the domain document type",
            json!!.contains("domain"),
        )
    }

    /**
     * `startAfter` crosses the JNI into the FFI query's `StartAfter` cursor:
     * a page of three after the third DPNS `dash` name is exactly names four
     * to six of one page of six, in the same index order.
     */
    @Test
    fun documentSearchStartAfterContinuesAfterTheLastIdOfThePreviousPage() {
        val (six, first, second) = withTestnetSdk { sdk ->
            sdk.contracts.fetch(DPNS_CONTRACT_ID).use { contract ->
                suspend fun page(limit: Int, startAfter: String?): List<String> = documentIds(
                    sdk.documents.search(
                        contract = contract,
                        documentType = "domain",
                        whereJson = DASH_NAMES_WHERE,
                        orderByJson = BY_LABEL,
                        limit = limit,
                        startAfter = startAfter,
                    ),
                )
                val six = page(6, null)
                val first = page(3, null)
                Triple(six, first, page(3, first.last()))
            }
        }
        assertEquals("testnet should hold at least six dash names", 6, six.size)
        assertEquals(six.take(3), first)
        assertEquals(six.drop(3), second)
    }

    /** A cursor that is not a base58 id is refused by Rust, with Rust's reason. */
    @Test
    fun documentSearchRefusesAStartAfterThatIsNotAnId() {
        val error = withTestnetSdk { sdk ->
            sdk.contracts.fetch(DPNS_CONTRACT_ID).use { contract ->
                runCatching {
                    sdk.documents.search(
                        contract = contract,
                        documentType = "domain",
                        whereJson = DASH_NAMES_WHERE,
                        orderByJson = BY_LABEL,
                        limit = 3,
                        startAfter = "not-an-id",
                    )
                }.exceptionOrNull()
            }
        }
        assertNotNull("a bad cursor must be refused", error)
        assertTrue(
            error!!.message.orEmpty(),
            error.message.orEmpty().contains("Invalid start_after id"),
        )
    }

    /** The base58 `${'$'}id` of each document of a `documents.search` response, in order. */
    private fun documentIds(response: String?): List<String> {
        assertNotNull("search should answer", response)
        return Json.parseToJsonElement(response!!).jsonObject.getValue("documents").jsonArray.map {
            val id = (it as JsonObject)["${'$'}id"]
            assertTrue("${'$'}id should be a string, got $id", id is JsonPrimitive && id.isString)
            (id as JsonPrimitive).content
        }
    }

    private companion object {
        /** Second-level names under `dash`, the `parentNameAndLabel` index's prefix. */
        const val DASH_NAMES_WHERE =
            """[{"field":"normalizedParentDomainName","operator":"==","value":"dash"}]"""

        /** The `parentNameAndLabel` index's order. */
        const val BY_LABEL = """[{"field":"normalizedLabel","ascending":true}]"""

        /** ← `DiagnosticsView.swift` `TestData.testIdentityId`. */
        const val KNOWN_IDENTITY_ID = "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk"

        /** ← `DiagnosticsView.swift` `TestData.dpnsContractId`. */
        const val DPNS_CONTRACT_ID = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"

        /** ← `DiagnosticsView.swift` `TestData.testUsername`. */
        const val KNOWN_DPNS_LABEL = "therealslimshaddy5"
    }
}
