package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.subscriptions.AddressRole
import org.dashfoundation.dashsdk.subscriptions.DocumentAction
import org.dashfoundation.dashsdk.subscriptions.DocumentActionMatch
import org.dashfoundation.dashsdk.subscriptions.PriceClause
import org.dashfoundation.dashsdk.subscriptions.SubscriptionConfig
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent
import org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

/**
 * An event subscription's filters, options and events across the bridge
 * (`SubscriptionArgs`): every filter kind, action and role, optional fields
 * left out, the price clause split for the Kotlin SDK, and 64-bit values kept
 * exact. Every refusal is a BridgeException naming the field by path.
 */
class SubscriptionArgsTest {

    private val contract = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
    private val owner = "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF"
    private val address = "tdash1qqzx0pe5hn2s0vkjd3wnyqfv8ymgqqd4hcs3g9e"
    private val uint64Max = "18446744073709551615"
    private val aboveTwoTo53 = 9_007_199_254_740_993uL

    private fun refused(expected: String, read: () -> Unit) {
        try {
            read()
            fail("expected a refusal: $expected")
        } catch (error: BridgeException) {
            assertEquals(expected, error.message)
        }
    }

    private fun filters(vararg filters: JavaOnlyMap) = SubscriptionArgs.filters(JavaOnlyArray.of(*filters), "filters")

    @Test
    fun `should read a documents filter with every field and every action`() {
        val actions = listOf("create", "replace", "delete", "transfer", "updatePrice", "purchase")
        val read = filters(
            JavaOnlyMap.of(
                "type", "documents",
                "dataContractId", contract,
                "documentTypeName", "domain",
                "batchOwnerId", owner,
                "actions", JavaOnlyArray.from(
                    actions.map { action ->
                        JavaOnlyMap.of(
                            "action", action,
                            "newDocumentWhere", "[{\"field\":\"label\",\"operator\":\"==\",\"value\":\"a\"}]",
                            "originalDocumentWhere", "[{\"field\":\"\$id\",\"operator\":\"in\",\"value\":[\"x\"]}]",
                            "ownerIds", JavaOnlyArray.of(owner),
                            "price", "{\"operator\":\"<=\",\"value\":$uint64Max}",
                        )
                    },
                ),
            ),
        )

        val expectedActions = listOf(
            DocumentAction.CREATE,
            DocumentAction.REPLACE,
            DocumentAction.DELETE,
            DocumentAction.TRANSFER,
            DocumentAction.UPDATE_PRICE,
            DocumentAction.PURCHASE,
        ).map { action ->
            DocumentActionMatch(
                action = action,
                newDocumentWhereJson = "[{\"field\":\"label\",\"operator\":\"==\",\"value\":\"a\"}]",
                originalDocumentWhereJson = "[{\"field\":\"\$id\",\"operator\":\"in\",\"value\":[\"x\"]}]",
                ownerIds = listOf(owner),
                price = PriceClause("<=", uint64Max),
            )
        }
        assertEquals(
            listOf(SubscriptionFilter.Documents(contract, "domain", owner, expectedActions)),
            read,
        )
    }

    @Test
    fun `should leave out the optional fields of a documents filter and of an action`() {
        val read = filters(
            JavaOnlyMap.of("type", "documents", "dataContractId", contract),
            JavaOnlyMap.of(
                "type", "documents",
                "dataContractId", contract,
                "actions", JavaOnlyArray.of(JavaOnlyMap.of("action", "create")),
            ),
        )

        assertEquals(
            listOf(
                SubscriptionFilter.Documents(contract, null, null, null),
                SubscriptionFilter.Documents(contract, null, null, listOf(DocumentActionMatch(DocumentAction.CREATE))),
            ),
            read,
        )
    }

    @Test
    fun `should read an addresses filter with every role and with none`() {
        val read = filters(
            JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray.of(address), "role", "any"),
            JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray.of(address), "role", "sender"),
            JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray.of(address), "role", "recipient"),
            JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray.of(address)),
        )

        assertEquals(
            listOf(
                SubscriptionFilter.Addresses(listOf(address), AddressRole.ANY),
                SubscriptionFilter.Addresses(listOf(address), AddressRole.SENDER),
                SubscriptionFilter.Addresses(listOf(address), AddressRole.RECIPIENT),
                SubscriptionFilter.Addresses(listOf(address), null),
            ),
            read,
        )
    }

    @Test
    fun `should pass counts on unchecked, an empty filter list included`() {
        assertEquals(emptyList<SubscriptionFilter>(), filters())
        assertEquals(
            listOf(SubscriptionFilter.Addresses(emptyList(), null)),
            filters(JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray())),
        )
    }

    @Test
    fun `should refuse a tag it has no Kotlin value for, and a field of the wrong type`() {
        refused("filters is missing") { SubscriptionArgs.filters(null, "filters") }
        refused("filters[0] must be an object") { SubscriptionArgs.filters(JavaOnlyArray.of("x"), "filters") }
        refused("filters[0].type must be 'documents' or 'addresses'") {
            filters(JavaOnlyMap.of("type", "identities"))
        }
        refused("filters[0].addresses is missing") { filters(JavaOnlyMap.of("type", "addresses")) }
        refused("filters[0].addresses[0] must be a string") {
            filters(JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray.of(1.0)))
        }
        refused("filters[0].role must be 'any', 'sender' or 'recipient'") {
            filters(JavaOnlyMap.of("type", "addresses", "addresses", JavaOnlyArray.of(address), "role", "both"))
        }
        refused(
            "filters[0].actions[0].action must be 'create', 'replace', 'delete', 'transfer', 'updatePrice' or 'purchase'",
        ) {
            filters(
                JavaOnlyMap.of(
                    "type", "documents",
                    "dataContractId", contract,
                    "actions", JavaOnlyArray.of(JavaOnlyMap.of("action", "erase")),
                ),
            )
        }
        refused("filters[0].actions must be an array") {
            filters(JavaOnlyMap.of("type", "documents", "dataContractId", contract, "actions", "create"))
        }
    }

    @Test
    fun `should split a price clause keeping its value's text exact`() {
        assertEquals(PriceClause("<=", uint64Max), SubscriptionArgs.price("{\"operator\":\"<=\",\"value\":$uint64Max}", "p"))
        assertEquals(
            PriceClause("between", "[1,18446744073709551615]"),
            SubscriptionArgs.price("{\"value\": [1, 18446744073709551615], \"operator\": \"between\"}", "p"),
        )
    }

    @Test
    fun `should refuse a price clause the Kotlin SDK's PriceClause cannot carry`() {
        refused("p is not JSON") { SubscriptionArgs.price("<= 100", "p") }
        refused("p must be a JSON object with an operator and a value") { SubscriptionArgs.price("[\"<=\", 1]", "p") }
        refused("p must be a JSON object with an operator and a value, and nothing else") {
            SubscriptionArgs.price("{\"operator\":\"<=\"}", "p")
        }
        refused("p must be a JSON object with an operator and a value, and nothing else") {
            SubscriptionArgs.price("{\"field\":\"price\",\"operator\":\"<=\",\"value\":1}", "p")
        }
        refused("p.operator must be a string") { SubscriptionArgs.price("{\"operator\":1,\"value\":1}", "p") }
    }

    @Test
    fun `should read every option, 64-bit values over their whole range`() {
        val request = SubscriptionArgs.request(
            JavaOnlyArray(),
            JavaOnlyMap.of(
                "fromBlockHeight", uint64Max,
                "sources", 2.0,
                "idleTimeoutMs", "15000",
                "maxBackoffMs", uint64Max,
                "interruptedAfterFailures", 4_294_967_295.0,
            ),
        )

        assertEquals(ULong.MAX_VALUE, request.fromBlockHeight)
        assertEquals(SubscriptionConfig(2u, 15_000uL, ULong.MAX_VALUE, UInt.MAX_VALUE), request.config)
    }

    @Test
    fun `should pass no configuration when no setting is given, so every SDK default stays`() {
        val none = SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap())
        assertNull(none.fromBlockHeight)
        assertNull(none.config)

        val startOnly = SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap.of("fromBlockHeight", "12"))
        assertEquals(12uL, startOnly.fromBlockHeight)
        assertNull(startOnly.config)

        val one = SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap.of("sources", 3.0))
        assertEquals(SubscriptionConfig(sources = 3u), one.config)
    }

    @Test
    fun `should refuse an option that has no Kotlin value`() {
        refused("options is missing") { SubscriptionArgs.request(JavaOnlyArray(), null) }
        refused("options.fromBlockHeight does not fit in an unsigned 64-bit integer") {
            SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap.of("fromBlockHeight", "18446744073709551616"))
        }
        refused("options.idleTimeoutMs must be a decimal string of an unsigned 64-bit integer") {
            SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap.of("idleTimeoutMs", "-1"))
        }
        refused("options.fromBlockHeight must be a string") {
            SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap.of("fromBlockHeight", 12.0))
        }
        refused("options.sources must be a whole number from 0 to 4294967295") {
            SubscriptionArgs.request(JavaOnlyArray(), JavaOnlyMap.of("sources", 1.5))
        }
    }

    @Test
    fun `should write every kind of event, heights above 2^53 as exact decimal strings`() {
        val transition = SubscriptionEvent.StateTransition(
            blockHeight = aboveTwoTo53,
            blockTimeMs = 1_766_000_000_123uL,
            protocolVersion = 16u,
            stateTransitionHash = ByteArray(32) { 0xab.toByte() },
            stateTransition = byteArrayOf(2, 3, 0xff.toByte()),
            matchedFilters = listOf(0u, 2u),
            matchedBatchPositions = listOf(1u),
        )

        assertEquals(
            mapOf(
                "subscriptionId" to "subscription-1",
                "resumeHeight" to "9007199254740993",
                "type" to "stateTransition",
                "blockHeight" to "9007199254740993",
                "blockTimeMs" to "1766000000123",
                "protocolVersion" to 16.0,
                "stateTransitionHash" to "ab".repeat(32),
                "stateTransitionBytes" to "0203ff",
                "matchedFilters" to listOf(0.0, 2.0),
                "matchedBatchPositions" to listOf(1.0),
            ),
            SubscriptionArgs.event("subscription-1", transition, aboveTwoTo53),
        )
        assertEquals(
            mapOf(
                "subscriptionId" to "subscription-1",
                "resumeHeight" to "9007199254740994",
                "type" to "checkpoint",
                "blockHeight" to "9007199254740993",
            ),
            SubscriptionArgs.event("subscription-1", SubscriptionEvent.Checkpoint(aboveTwoTo53), aboveTwoTo53 + 1u),
        )
        assertEquals(
            mapOf("subscriptionId" to "s", "resumeHeight" to "18446744073709551615", "type" to "interrupted"),
            SubscriptionArgs.event("s", SubscriptionEvent.Interrupted, ULong.MAX_VALUE),
        )
        assertEquals(
            mapOf("subscriptionId" to "s", "resumeHeight" to "1", "type" to "resumed"),
            SubscriptionArgs.event("s", SubscriptionEvent.Resumed, 1uL),
        )
    }

    @Test
    fun `should write the end, with the error's fields only for a failed one`() {
        val removed = SubscriptionArgs.ended("s", PlatformSubscriptions.REMOVED, aboveTwoTo53, null)
        assertEquals(
            mapOf("type" to "ended", "subscriptionId" to "s", "resumeHeight" to "9007199254740993", "reason" to "removed"),
            removed,
        )
        assertFalse(removed.containsKey("error"))

        val failed = SubscriptionArgs.ended(
            "s",
            PlatformSubscriptions.FAILED,
            7uL,
            DashSdkError.InvalidParameter("the filters are refused"),
        )
        assertEquals("failed", failed["reason"])
        assertEquals("7", failed["resumeHeight"])
        @Suppress("UNCHECKED_CAST")
        val error = failed["error"] as Map<String, Any?>
        assertEquals(ErrorInfo.of(DashSdkError.InvalidParameter("the filters are refused")).toMap(), error)
        assertEquals("sdk", error["domain"])
    }
}
