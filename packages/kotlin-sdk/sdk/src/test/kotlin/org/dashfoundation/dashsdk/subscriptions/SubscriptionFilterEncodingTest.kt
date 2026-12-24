package org.dashfoundation.dashsdk.subscriptions

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The filters encode to exactly the JSON `dash_sdk_subscription_open` reads
 * (`rs-sdk-ffi/src/subscription/request.rs`): camelCase keys, one key per filter, only the
 * fields given, where clauses embedded as given.
 */
class SubscriptionFilterEncodingTest {

    private val contract = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
    private val owner = "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF"

    @Test
    fun shouldEncodeADocumentsFilterWithOnlyItsContract() {
        assertEquals(
            """[{"documents":{"dataContractId":"$contract"}}]""",
            SubscriptionFilter.encode(listOf(SubscriptionFilter.Documents(contract))),
        )
    }

    @Test
    fun shouldEncodeEveryFieldOfADocumentsFilter() {
        val filter = SubscriptionFilter.Documents(
            dataContractId = contract,
            documentTypeName = "note",
            batchOwnerId = owner,
            actions = listOf(
                DocumentActionMatch(
                    action = DocumentAction.CREATE,
                    newDocumentWhereJson = """[{"field":"label","operator":"==","value":"a"}]""",
                ),
                DocumentActionMatch(
                    action = DocumentAction.DELETE,
                    originalDocumentWhereJson = """[{"field":"${'$'}id","operator":"==","value":"$owner"}]""",
                ),
                DocumentActionMatch(action = DocumentAction.TRANSFER, ownerIds = listOf(owner)),
                DocumentActionMatch(
                    action = DocumentAction.UPDATE_PRICE,
                    price = PriceClause.of("<=", 100_000uL),
                ),
            ),
        )
        assertEquals(
            """[{"documents":{"dataContractId":"$contract","documentTypeName":"note",""" +
                """"batchOwnerId":"$owner","actions":[""" +
                """{"action":"create","newDocumentWhere":[{"field":"label","operator":"==","value":"a"}]},""" +
                """{"action":"delete","originalDocumentWhere":[{"field":"${'$'}id","operator":"==","value":"$owner"}]},""" +
                """{"action":"transfer","ownerIds":["$owner"]},""" +
                """{"action":"updatePrice","price":{"operator":"<=","value":100000}}]}}]""",
            SubscriptionFilter.encode(listOf(filter)),
        )
    }

    @Test
    fun shouldEncodeEachActionByItsWireName() {
        val names = DocumentAction.entries.map { action ->
            SubscriptionFilter.encode(
                listOf(SubscriptionFilter.Documents(contract, actions = listOf(DocumentActionMatch(action)))),
            ).substringAfter("\"action\":\"").substringBefore('"')
        }
        assertEquals(listOf("create", "replace", "delete", "transfer", "updatePrice", "purchase"), names)
    }

    @Test
    fun shouldLeaveAnActionOutWhenNoneIsGivenSoTheSdkDecides() {
        assertEquals(
            """[{"documents":{"dataContractId":"$contract","actions":[{"ownerIds":[]}]}}]""",
            SubscriptionFilter.encode(
                listOf(
                    SubscriptionFilter.Documents(
                        contract,
                        actions = listOf(DocumentActionMatch(action = null, ownerIds = emptyList())),
                    ),
                ),
            ),
        )
    }

    @Test
    fun shouldEncodeAnAddressesFilterWithAndWithoutARole() {
        val addresses = listOf("tdash1kq2zvgv0aldqnszauyswcqfmtx0zfgh5ksxpqr", "tdash1example")
        assertEquals(
            """[{"addresses":{"addresses":["${addresses[0]}","${addresses[1]}"]}}]""",
            SubscriptionFilter.encode(listOf(SubscriptionFilter.Addresses(addresses))),
        )
        val roles = AddressRole.entries.map { role ->
            SubscriptionFilter.encode(listOf(SubscriptionFilter.Addresses(addresses.take(1), role)))
        }
        assertEquals(
            listOf("any", "sender", "recipient").map { role ->
                """[{"addresses":{"addresses":["${addresses[0]}"],"role":"$role"}}]"""
            },
            roles,
        )
    }

    @Test
    fun shouldEncodeSeveralFiltersInOrder() {
        assertEquals(
            """[{"addresses":{"addresses":["a"]}},{"documents":{"dataContractId":"$contract"}}]""",
            SubscriptionFilter.encode(
                listOf(SubscriptionFilter.Addresses(listOf("a")), SubscriptionFilter.Documents(contract)),
            ),
        )
    }

    /** A u64 price and a where value above 2^53 keep every digit: nothing passes through a double. */
    @Test
    fun shouldKeepIntegersAbove2Pow53Exactly() {
        val beyondDouble = "9007199254740993"
        val filter = SubscriptionFilter.Documents(
            contract,
            actions = listOf(
                DocumentActionMatch(
                    action = DocumentAction.PURCHASE,
                    newDocumentWhereJson = """[{"field":"n","operator":">","value":$beyondDouble}]""",
                    price = PriceClause.of("<", ULong.MAX_VALUE),
                ),
            ),
        )
        assertEquals(
            """[{"documents":{"dataContractId":"$contract","actions":[{"action":"purchase",""" +
                """"newDocumentWhere":[{"field":"n","operator":">","value":$beyondDouble}],""" +
                """"price":{"operator":"<","value":18446744073709551615}}]}}]""",
            SubscriptionFilter.encode(listOf(filter)),
        )
    }

    @Test
    fun shouldEmbedAPriceValueArrayAsGiven() {
        val filter = SubscriptionFilter.Documents(
            contract,
            actions = listOf(DocumentActionMatch(DocumentAction.PURCHASE, price = PriceClause("between", "[1, 5]"))),
        )
        assertEquals(
            """[{"documents":{"dataContractId":"$contract","actions":[{"action":"purchase",""" +
                """"price":{"operator":"between","value":[1,5]}}]}}]""",
            SubscriptionFilter.encode(listOf(filter)),
        )
    }

    /** Counts are the SDK's to check: no filters encodes to an empty array, refused by Rust. */
    @Test
    fun shouldEncodeNoFiltersAsAnEmptyArray() {
        assertEquals("[]", SubscriptionFilter.encode(emptyList()))
    }

    @Test
    fun shouldRefuseAWhereClauseThatIsNotJson() {
        val error = assertThrows(DashSdkError.InvalidParameter::class.java) {
            SubscriptionFilter.encode(
                listOf(
                    SubscriptionFilter.Documents(
                        contract,
                        actions = listOf(DocumentActionMatch(DocumentAction.CREATE, newDocumentWhereJson = "[{")),
                    ),
                ),
            )
        }
        assertEquals(true, error.message?.startsWith("newDocumentWhereJson is not JSON"))
    }
}
