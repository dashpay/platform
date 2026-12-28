package org.dashfoundation.example.ui.contracts

import kotlinx.serialization.json.Json
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.queries.ContractGroupInfo
import org.dashfoundation.dashsdk.queries.NodeTransitionStatus
import org.dashfoundation.dashsdk.queries.OwnerTransactionsInBlock
import org.dashfoundation.dashsdk.queries.PlatformBlockList
import org.dashfoundation.dashsdk.queries.TransitionStatusByHash
import org.dashfoundation.dashsdk.queries.finalizedEpochInfos
import org.dashfoundation.dashsdk.queries.platformStatus
import org.dashfoundation.example.ui.identity.decode32ByteHex

/**
 * The runnable platform-query registry — the Kotlin counterpart of the
 * `QueryDefinition` lists in `PlatformQueriesView.swift` and the
 * `queriesToTest` catalog in `DiagnosticsView.swift`. Every query the
 * app offers has one entry here. A few iOS rows are not ported although the
 * Kotlin SDK has their read, such as several contracts by id and the identity
 * token infos.
 *
 * Address queries (`getAddressInfo` / `getAddressesInfos`) live on their
 * own [AddressQueriesScreen] as in iOS, so they are not registry rows.
 *
 * [QueryDefinition.diagnosticInputs] carries the known-good testnet
 * fixtures from `DiagnosticsView.swift`'s `TestData` so the Diagnostics
 * screen can run every registry entry unattended (← `runAllQueries`).
 */

internal data class QueryInput(
    val name: String,
    val label: String,
    val required: Boolean,
    val placeholder: String = "",
)

internal class QueryDefinition(
    val name: String,
    val label: String,
    val description: String,
    val inputs: List<QueryInput>,
    val diagnosticInputs: Map<String, String> = emptyMap(),
    /**
     * False keeps the query out of the Diagnostics "Run All" even when it
     * needs no input: `DiagnosticsView.swift`'s `queriesToTest` does not run
     * it, as for the decision proposal reads, which fail on any network
     * below protocol version 15.
     */
    val runsInDiagnostics: Boolean = true,
    /**
     * A note the form shows before anything is sent, as for the transition status reads,
     * which send a hash to the app's nodes (`QueryDetailView.swift`'s `queryDetail.privacyNote`).
     */
    val privacyNote: String? = null,
    /**
     * True clears the result when an input is edited or the SDK replaced, and drops a read
     * that completes after either: the block and transition status reads, whose answers would
     * otherwise sit beside an edited height, identity or hash (`QueryDetailView.swift`'s
     * `inputBoundQueries`).
     */
    val resultFollowsInputs: Boolean = false,
    val execute: suspend (Sdk, Map<String, String>) -> String?,
)

/**
 * Testnet fixtures — the exact values `DiagnosticsView.swift` uses in its
 * `TestData` struct (themselves lifted from the WASM SDK docs for
 * cross-SDK consistency), and the countable type, which Swift has no query for.
 */
internal object QueryTestData {
    const val TEST_IDENTITY_ID = "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk"
    const val TEST_IDENTITY_ID_2 = "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF"
    const val DPNS_CONTRACT_ID = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
    const val CONTRACT_WITH_HISTORY = "HLY575cNazmc5824FxqaEMEBuzFeE4a98GDRNKbyJqCM"
    const val TEST_PUBLIC_KEY_HASH = "b7e904ce25ed97594e72f7af0e66f298031c1754"
    const val TEST_NON_UNIQUE_PUBLIC_KEY_HASH = "518038dc858461bcee90478fd994bba8057b7531"
    const val TEST_DOCUMENT_TYPE = "domain"
    const val TEST_DOCUMENT_ID = "7NYmEKQsYtniQRUmxwdPGeVcirMoPh5ZPyAKz8BWFy3r"
    const val TEST_USERNAME = "therealslimshaddy5"

    // The Document History system contract, on every network. A count needs a countable document
    // type, which DPNS's `domain` is not: the SDK refuses a count it cannot verify.
    const val COUNTABLE_CONTRACT_ID = "6voHRaoiPcfmMhbqCA9dixH98xcgPQ9UEcuaXjpVu3LD"
    const val COUNTABLE_DOCUMENT_TYPE = "transfer"

    const val TEST_TOKEN_ID = "Hqyu8WcRwXCTwbNxdga4CN5gsVEGc67wng4TFzceyLUv"
    const val TEST_GROUP_CONTRACT_ID = "49PJEnNx7ReCitzkLdkDNr4s6RScGsnNexcdSZJ1ph5N"
    const val TEST_ACTION_ID = "6XJzL6Qb8Zhwxt4HFwh8NAn7q1u4dwdoUf8EmgzDudFZ"
    const val TEST_PREFUNDED_SPECIALIZED_BALANCE_ID =
        "AzaU7zqCT7X1kxh8yWxkT9PxAgNqWDu4Gz13emwcRyAT"

    // Contested DPNS resource fixtures (parentNameAndLabel index).
    const val CONTESTED_INDEX_NAME = "parentNameAndLabel"
    const val CONTESTED_INDEX_VALUES_JSON = "[\"dash\",\"alice\"]"

    // rs-sdk-ffi enum discriminants used by the voting/group catalogs.
    const val VOTE_RESULT_DOCUMENTS = "0"
    const val VOTE_RESULT_DOCUMENTS_AND_TALLY = "2"
    const val GROUP_STATUS_ACTIVE = "0"
    const val KEY_PURPOSES_CSV = "0,1,2,3"

    // GroveDB diagnostic read, `GroveDBPathElementsView.swift`'s preset: the DPNS contract
    // (its id in hex) under the `DataContractDocuments` root, byte 0x40. A read at the root
    // itself (an empty path) fails proof verification.
    const val PATH_ELEMENTS_PATH_JSON = "[\"40\"]"
    const val PATH_ELEMENTS_KEYS_JSON =
        "[\"e668c659af66aee1e72c186dde7b5b7e0a1d712a09c40d5721f622bf53c53155\"]"
}

internal val QUERY_REGISTRY: List<QueryDefinition> = listOf(
    // ── Identity ────────────────────────────────────────────────────────
    QueryDefinition(
        name = "getIdentity",
        label = "Get Identity",
        description = "Fetch an identity by its base58 identifier.",
        inputs = listOf(QueryInput("identityId", "Identity ID", required = true)),
        diagnosticInputs = mapOf("identityId" to QueryTestData.TEST_IDENTITY_ID),
    ) { sdk, inputs -> sdk.identities.fetch(inputs.getValue("identityId")) },
    QueryDefinition(
        name = "getIdentityKeys",
        label = "Get Identity Keys",
        description = "Retrieve the public keys associated with an identity.",
        inputs = listOf(QueryInput("identityId", "Identity ID", required = true)),
        diagnosticInputs = mapOf("identityId" to QueryTestData.TEST_IDENTITY_ID),
    ) { sdk, inputs -> sdk.identities.fetchPublicKeys(inputs.getValue("identityId")) },
    QueryDefinition(
        name = "getIdentitiesContractKeys",
        label = "Get Identities Contract Keys",
        description = "Get keys for multiple identities related to a specific contract.",
        inputs = listOf(
            QueryInput("identityIds", "Identity IDs (comma-separated)", required = true),
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = false, placeholder = "domain"),
            QueryInput("purposes", "Purposes (comma-separated)", required = false, placeholder = "0,1,2,3"),
        ),
        diagnosticInputs = mapOf(
            "identityIds" to
                "${QueryTestData.TEST_IDENTITY_ID},${QueryTestData.TEST_IDENTITY_ID_2}",
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "documentType" to QueryTestData.TEST_DOCUMENT_TYPE,
            "purposes" to QueryTestData.KEY_PURPOSES_CSV,
        ),
    ) { sdk, inputs ->
        val ids = inputs.getValue("identityIds").split(",")
            .map { it.trim() }.filter { it.isNotEmpty() }
        val purposes = (inputs["purposes"]?.takeIf { it.isNotBlank() } ?: QueryTestData.KEY_PURPOSES_CSV)
            .split(",").mapNotNull { it.trim().toIntOrNull() }
        sdk.identities.fetchContractKeys(
            identityIds = ids,
            contractId = inputs.getValue("contractId"),
            purposes = purposes,
            documentTypeName = inputs["documentType"]?.takeIf { it.isNotBlank() },
        )
    },
    QueryDefinition(
        name = "getIdentityNonce",
        label = "Get Identity Nonce",
        description = "Get the current nonce for an identity.",
        inputs = listOf(QueryInput("identityId", "Identity ID", required = true)),
        diagnosticInputs = mapOf("identityId" to QueryTestData.TEST_IDENTITY_ID),
    ) { sdk, inputs ->
        sdk.identities.fetchNonce(inputs.getValue("identityId"))?.let { "{\"nonce\": $it}" }
    },
    QueryDefinition(
        name = "getIdentityContractNonce",
        label = "Get Identity Contract Nonce",
        description = "Get the nonce for an identity in relation to a specific contract.",
        inputs = listOf(
            QueryInput("identityId", "Identity ID", required = true),
            QueryInput("contractId", "Contract ID", required = true),
        ),
        diagnosticInputs = mapOf(
            "identityId" to QueryTestData.TEST_IDENTITY_ID,
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
        ),
    ) { sdk, inputs ->
        sdk.identities.fetchContractNonce(
            inputs.getValue("identityId"),
            inputs.getValue("contractId"),
        )?.let { "{\"contractNonce\": $it}" }
    },
    QueryDefinition(
        name = "getIdentityBalance",
        label = "Get Identity Balance",
        description = "Fetch an identity's balance in credits.",
        inputs = listOf(QueryInput("identityId", "Identity ID", required = true)),
        diagnosticInputs = mapOf("identityId" to QueryTestData.TEST_IDENTITY_ID),
    ) { sdk, inputs ->
        sdk.identities.fetchBalance(inputs.getValue("identityId"))
            ?.let { "{\"balance\": $it}" }
    },
    QueryDefinition(
        name = "getIdentitiesBalances",
        label = "Get Identities Balances",
        description = "Get balances for multiple identities (base58 ids).",
        inputs = listOf(
            QueryInput("identityIds", "Identity IDs (comma-separated)", required = true),
        ),
        diagnosticInputs = mapOf(
            "identityIds" to
                "${QueryTestData.TEST_IDENTITY_ID},${QueryTestData.TEST_IDENTITY_ID_2}",
        ),
    ) { sdk, inputs ->
        val idBytes = inputs.getValue("identityIds").split(",")
            .map { it.trim() }.filter { it.isNotEmpty() }
            .mapNotNull { org.dashfoundation.example.util.Base58.decodeIdentifier(it) }
        sdk.identities.fetchBalances(idBytes)
    },
    QueryDefinition(
        name = "getIdentityBalanceAndRevision",
        label = "Get Identity Balance and Revision",
        description = "Get both balance and revision number for an identity.",
        inputs = listOf(QueryInput("identityId", "Identity ID", required = true)),
        diagnosticInputs = mapOf("identityId" to QueryTestData.TEST_IDENTITY_ID),
    ) { sdk, inputs -> sdk.identities.fetchBalanceAndRevision(inputs.getValue("identityId")) },
    QueryDefinition(
        name = "getIdentityByPublicKeyHash",
        label = "Get Identity by Public Key Hash",
        description = "Find an identity by its unique public key hash (hex).",
        inputs = listOf(QueryInput("publicKeyHash", "Public Key Hash (hex)", required = true)),
        diagnosticInputs = mapOf("publicKeyHash" to QueryTestData.TEST_PUBLIC_KEY_HASH),
    ) { sdk, inputs -> sdk.identities.fetchByPublicKeyHash(inputs.getValue("publicKeyHash")) },
    QueryDefinition(
        name = "getIdentityByNonUniquePublicKeyHash",
        label = "Get Identity by Non-Unique Public Key Hash",
        description = "Find identities by a non-unique public key hash (hex).",
        inputs = listOf(
            QueryInput("publicKeyHash", "Public Key Hash (hex)", required = true),
            QueryInput("startAfter", "Start After (base58 id)", required = false),
        ),
        diagnosticInputs = mapOf(
            "publicKeyHash" to QueryTestData.TEST_NON_UNIQUE_PUBLIC_KEY_HASH,
        ),
    ) { sdk, inputs ->
        sdk.identities.fetchByNonUniquePublicKeyHash(
            inputs.getValue("publicKeyHash"),
            inputs["startAfter"]?.takeIf { it.isNotBlank() },
        )
    },

    // ── Data Contract ───────────────────────────────────────────────────
    QueryDefinition(
        name = "getDataContract",
        label = "Get Data Contract",
        description = "Fetch a data contract as JSON by its base58 identifier.",
        inputs = listOf(QueryInput("contractId", "Contract ID", required = true)),
        diagnosticInputs = mapOf("contractId" to QueryTestData.DPNS_CONTRACT_ID),
    ) { sdk, inputs -> sdk.contracts.fetchJson(inputs.getValue("contractId")) },
    // `QueryDetailView.swift`'s getDataContractHistory, with its input names. Its Offset input
    // is left out: Platform refuses an offset on a proved read, which this is.
    QueryDefinition(
        name = "getDataContractHistory",
        label = "Get Data Contract History",
        description = "Get the version history of a data contract: its newest stored versions, " +
            "oldest first. Empty for a contract that does not keep history.",
        inputs = listOf(
            QueryInput("id", "Data Contract ID", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "1 to 10"),
            QueryInput(
                "startAtMs", "Start At (milliseconds)", required = false,
                placeholder = "Start from specific timestamp",
            ),
        ),
        diagnosticInputs = mapOf("id" to QueryTestData.CONTRACT_WITH_HISTORY, "limit" to "10"),
    ) { sdk, inputs ->
        sdk.contracts.fetchHistory(
            contractId = inputs.getValue("id"),
            limit = optionalWholeNumber(inputs, "limit", "Limit")?.toIntOrThrow("Limit")?.toUInt(),
            startAtMs = optionalWholeNumber(inputs, "startAtMs", "Start At")?.toULong(),
        )
    },
    QueryDefinition(
        name = "getDataContractWithSerialization",
        label = "Get Data Contract with Serialization",
        description = "Fetch a data contract's JSON plus its canonical serialized bytes.",
        inputs = listOf(QueryInput("contractId", "Contract ID", required = true)),
        diagnosticInputs = mapOf("contractId" to QueryTestData.DPNS_CONTRACT_ID),
    ) { sdk, inputs ->
        sdk.contracts.fetchWithSerialization(inputs.getValue("contractId"))?.let { result ->
            val bytes = result.binarySerialization?.size ?: 0
            "{\"serializedBytes\": $bytes, \"json\": ${result.json}}"
        }
    },
    QueryDefinition(
        name = "getDataContractsByRange",
        label = "Get Data Contracts by Range",
        description = "Enumerate data contracts one page at a time, ordered by id.",
        inputs = listOf(
            QueryInput("limit", "Limit", required = false, placeholder = "5"),
            QueryInput("startAfter", "Start After (base58 id)", required = false),
            QueryInput("idsOnly", "IDs Only", required = false, placeholder = "false"),
        ),
        diagnosticInputs = mapOf("limit" to "5"),
    ) { sdk, inputs ->
        sdk.contracts.fetchByRange(
            limit = inputs["limit"]?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.takeIf { it.isNotBlank() },
            idsOnly = inputs["idsOnly"]?.toBooleanStrictOrNull() ?: false,
        )
    },

    // ── Documents ───────────────────────────────────────────────────────
    QueryDefinition(
        name = "getDocuments",
        label = "Get Documents",
        description = "Query documents of a contract's document type.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "domain"),
            QueryInput(
                "where", "Where (JSON)", required = false,
                placeholder = "[{\"field\":\"...\",\"operator\":\"==\",\"value\":\"...\"}]",
            ),
            QueryInput(
                "orderBy", "Order By (JSON)", required = false,
                placeholder = "[{\"field\":\"...\",\"ascending\":true}]",
            ),
            QueryInput("limit", "Limit", required = false, placeholder = "25"),
            QueryInput("startAfter", "Start After (base58 id)", required = false),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "documentType" to QueryTestData.TEST_DOCUMENT_TYPE,
            "limit" to "5",
        ),
    ) { sdk, inputs ->
        sdk.contracts.fetch(inputs.getValue("contractId")).use { contract ->
            sdk.documents.search(
                contract = contract,
                documentType = inputs.getValue("documentType"),
                whereJson = inputs["where"]?.takeIf { it.isNotBlank() },
                orderByJson = inputs["orderBy"]?.takeIf { it.isNotBlank() },
                limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
                startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
            )
        }
    },
    QueryDefinition(
        name = "getDocument",
        label = "Get Document",
        description = "Fetch a single document by its base58 id.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "domain"),
            QueryInput("documentId", "Document ID", required = true),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "documentType" to QueryTestData.TEST_DOCUMENT_TYPE,
            "documentId" to QueryTestData.TEST_DOCUMENT_ID,
        ),
    ) { sdk, inputs ->
        sdk.contracts.fetch(inputs.getValue("contractId")).use { contract ->
            sdk.documents.fetch(
                contract = contract,
                documentType = inputs.getValue("documentType"),
                documentId = inputs.getValue("documentId"),
            )
        }
    },
    QueryDefinition(
        name = "getDocumentPendingRandomValues",
        label = "Get Pending Random Values",
        description = "Fetch a document and the names of the values Platform still has to draw for it (protocol version 17).",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "card"),
            QueryInput("documentId", "Document ID", required = true),
        ),
    ) { sdk, inputs ->
        sdk.documents.pendingRandomValues(
            contractId = inputs.getValue("contractId"),
            documentType = inputs.getValue("documentType"),
            documentId = inputs.getValue("documentId"),
        )
    },
    QueryDefinition(
        name = "waitForRandomValues",
        label = "Wait for Random Values",
        description = "Fetch a document with the values Platform draws for it, before the next block writes them (protocol version 17).",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "card"),
            QueryInput("documentId", "Document ID", required = true),
            QueryInput("timeoutMs", "Timeout (milliseconds)", required = true, placeholder = "30000"),
        ),
    ) { sdk, inputs ->
        sdk.documents.waitForRandomValues(
            contractId = inputs.getValue("contractId"),
            documentType = inputs.getValue("documentType"),
            documentId = inputs.getValue("documentId"),
            timeoutMs = requireNotNull(inputs.getValue("timeoutMs").trim().toLongOrNull()) {
                "Timeout must be a number of milliseconds"
            },
        )
    },
    QueryDefinition(
        name = "countDocuments",
        label = "Count Documents",
        description = "Count documents of a contract's countable document type (aggregate).",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "transfer"),
            QueryInput(
                "where", "Where (JSON)", required = false,
                placeholder = "[{\"field\":\"...\",\"operator\":\"==\",\"value\":\"...\"}]",
            ),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.COUNTABLE_CONTRACT_ID,
            "documentType" to QueryTestData.COUNTABLE_DOCUMENT_TYPE,
        ),
    ) { sdk, inputs ->
        sdk.contracts.fetch(inputs.getValue("contractId")).use { contract ->
            sdk.documents.count(
                contract = contract,
                documentType = inputs.getValue("documentType"),
                whereJson = inputs["where"]?.takeIf { it.isNotBlank() },
            )
        }
    },

    // ── DPNS ────────────────────────────────────────────────────────────
    QueryDefinition(
        name = "dpnsResolve",
        label = "DPNS Resolve",
        description = "Resolve a DPNS name (e.g. alice.dash) to its record.",
        inputs = listOf(QueryInput("name", "Name", required = true, placeholder = "alice.dash")),
        diagnosticInputs = mapOf("name" to QueryTestData.TEST_USERNAME),
    ) { sdk, inputs -> sdk.dpns.resolve(inputs.getValue("name")) },
    QueryDefinition(
        name = "dpnsCheckAvailability",
        label = "DPNS Check Availability",
        description = "Check whether a DPNS label is still available.",
        inputs = listOf(QueryInput("label", "Label", required = true, placeholder = "alice")),
        diagnosticInputs = mapOf("label" to QueryTestData.TEST_USERNAME),
    ) { sdk, inputs -> sdk.dpns.checkAvailability(inputs.getValue("label")) },
    QueryDefinition(
        name = "dpnsGetUsernames",
        label = "DPNS Usernames",
        description = "List usernames owned by an identity.",
        inputs = listOf(
            QueryInput("identityId", "Identity ID", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "10"),
        ),
        diagnosticInputs = mapOf("identityId" to QueryTestData.TEST_IDENTITY_ID, "limit" to "5"),
    ) { sdk, inputs ->
        sdk.dpns.usernames(
            inputs.getValue("identityId"),
            inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    QueryDefinition(
        name = "dpnsSearch",
        label = "DPNS Search",
        description = "Search DPNS names by prefix.",
        inputs = listOf(
            QueryInput("prefix", "Prefix", required = true, placeholder = "ali"),
            QueryInput("limit", "Limit", required = false, placeholder = "10"),
        ),
        diagnosticInputs = mapOf("prefix" to "dash", "limit" to "5"),
    ) { sdk, inputs ->
        sdk.dpns.search(
            inputs.getValue("prefix"),
            inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
        )
    },

    // ── Voting & Contested Resources ──────────────────────────────────────
    QueryDefinition(
        name = "getContestedResources",
        label = "Get Contested Resources",
        description = "List the contested values of one index property: the one after the start " +
            "index values. Without them that is the first property, for DPNS the parent domain.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "domain"),
            QueryInput("indexName", "Index Name", required = true, placeholder = "parentNameAndLabel"),
            QueryInput(
                "startIndexValues", "Start Index Values (JSON)", required = false,
                placeholder = "[\"dash\"] lists the contested names",
            ),
            QueryInput(
                "endIndexValues", "End Index Values (JSON)", required = false,
                placeholder = "Values after the listed property",
            ),
            QueryInput("count", "Count", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "documentType" to QueryTestData.TEST_DOCUMENT_TYPE,
            "indexName" to QueryTestData.CONTESTED_INDEX_NAME,
            "count" to "5",
        ),
    ) { sdk, inputs ->
        sdk.voting.contestedResources(
            contractId = inputs.getValue("contractId"),
            documentTypeName = inputs.getValue("documentType"),
            indexName = inputs.getValue("indexName"),
            startIndexValuesJson = inputs["startIndexValues"]?.ifBlank { null },
            endIndexValuesJson = inputs["endIndexValues"]?.ifBlank { null },
            count = inputs["count"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    QueryDefinition(
        name = "getContestedResourceVoteState",
        label = "Get Contested Resource Vote State",
        description = "Get contenders + tallies for a contested resource.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "domain"),
            QueryInput("indexName", "Index Name", required = true, placeholder = "parentNameAndLabel"),
            QueryInput(
                "indexValues", "Index Values (JSON)", required = true,
                placeholder = "[\"dash\", \"a11ce\"]; 0x label: [\"dash\", \"\\\\0xf0rd\"]",
            ),
            QueryInput("resultType", "Result Type (0/1/2)", required = false, placeholder = "2"),
            QueryInput("count", "Count", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "documentType" to QueryTestData.TEST_DOCUMENT_TYPE,
            "indexName" to QueryTestData.CONTESTED_INDEX_NAME,
            "indexValues" to QueryTestData.CONTESTED_INDEX_VALUES_JSON,
            "resultType" to QueryTestData.VOTE_RESULT_DOCUMENTS_AND_TALLY,
            "count" to "5",
        ),
    ) { sdk, inputs ->
        sdk.voting.contestedResourceVoteState(
            contractId = inputs.getValue("contractId"),
            documentTypeName = inputs.getValue("documentType"),
            indexName = inputs.getValue("indexName"),
            indexValuesJson = inputs.getValue("indexValues"),
            resultType = inputs["resultType"]?.trim()?.toIntOrNull() ?: 2,
            count = inputs["count"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    QueryDefinition(
        name = "getContestedResourceVotersForIdentity",
        label = "Get Contested Resource Voters for Identity",
        description = "Get voters who voted for a contestant in a contested resource.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("documentType", "Document Type", required = true, placeholder = "domain"),
            QueryInput("indexName", "Index Name", required = true, placeholder = "parentNameAndLabel"),
            QueryInput(
                "indexValues", "Index Values (JSON)", required = true,
                placeholder = "[\"dash\", \"a11ce\"]; 0x label: [\"dash\", \"\\\\0xf0rd\"]",
            ),
            QueryInput("contestantId", "Contestant ID", required = true),
            QueryInput("count", "Count", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "documentType" to QueryTestData.TEST_DOCUMENT_TYPE,
            "indexName" to QueryTestData.CONTESTED_INDEX_NAME,
            "indexValues" to QueryTestData.CONTESTED_INDEX_VALUES_JSON,
            "contestantId" to QueryTestData.TEST_IDENTITY_ID,
            "count" to "5",
        ),
    ) { sdk, inputs ->
        sdk.voting.contestedResourceVotersForIdentity(
            contractId = inputs.getValue("contractId"),
            documentTypeName = inputs.getValue("documentType"),
            indexName = inputs.getValue("indexName"),
            indexValuesJson = inputs.getValue("indexValues"),
            contestantId = inputs.getValue("contestantId"),
            count = inputs["count"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    QueryDefinition(
        name = "getContestedResourceIdentityVotes",
        label = "Get Contested Resource Identity Votes",
        description = "Get the contested-resource votes cast by an identity. Next page: the last " +
            "vote's vote_poll_id in Start After.",
        inputs = listOf(
            QueryInput("identityId", "Identity ID", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "5"),
            QueryInput("startAfter", "Start After (vote poll ID)", required = false),
        ),
        diagnosticInputs = mapOf(
            "identityId" to QueryTestData.TEST_IDENTITY_ID,
            "limit" to "5",
        ),
    ) { sdk, inputs ->
        sdk.voting.contestedResourceIdentityVotes(
            identityId = inputs.getValue("identityId"),
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
        )
    },
    QueryDefinition(
        name = "getVotePollsByEndDate",
        label = "Get Vote Polls by End Date",
        description = "Get vote polls whose end date falls in a time window. Next page: the last " +
            "timestamp in Start Time; its polls come again. A page of that timestamp alone: raise the " +
            "limit, up to 100.",
        inputs = listOf(
            QueryInput("startTimeMs", "Start Time (ms)", required = false),
            QueryInput("endTimeMs", "End Time (ms)", required = false),
            QueryInput("limit", "Limit", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf("limit" to "5"),
    ) { sdk, inputs ->
        sdk.voting.votePollsByEndDate(
            startTimeMs = inputs["startTimeMs"]?.trim()?.toLongOrNull() ?: 0,
            endTimeMs = inputs["endTimeMs"]?.trim()?.toLongOrNull() ?: 0,
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
        )
    },

    // ── Decision Proposals (protocol version 15) ──────────────────────────
    // The typed reads of `Sdk.decisionProposals`, shown as their Kotlin
    // values. `DecisionProposalsScreen` is the full flow (list, file, edit,
    // vote); these rows run each read on its own.
    QueryDefinition(
        name = "getDecisionProposal",
        label = "Get Decision Proposal",
        description = "Fetch a decision proposal by its base58 id.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.decisionProposals.fetch(inputs.getValue("proposalId").trim())?.toString()
    },
    QueryDefinition(
        name = "getDecisionProposalsByEndDate",
        label = "Get Decision Proposals by End Date",
        description = "Proposals closing soonest first; the current time as the start lists the open ones.",
        inputs = listOf(
            QueryInput("endDateFromMs", "End date from (ms, included)", required = false),
            QueryInput("endDateToMs", "End date before (ms)", required = false),
            QueryInput("limit", "Limit", required = false, placeholder = "20"),
            QueryInput("startAfter", "Start after proposal ID", required = false),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.decisionProposals.listByEndDate(
            endDateFromMs = inputs["endDateFromMs"]?.trim()?.toLongOrNull() ?: 0,
            endDateToMs = inputs["endDateToMs"]?.trim()?.toLongOrNull() ?: 0,
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
        ).describeProposals()
    },
    QueryDefinition(
        name = "getDecisionProposalsByOwner",
        label = "Get Decision Proposals by Owner",
        description = "The proposals an identity filed, in the order it filed them.",
        inputs = listOf(
            QueryInput("ownerId", "Owner Identity ID", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "20"),
            QueryInput("startAfter", "Start after proposal ID", required = false),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.decisionProposals.listByOwner(
            ownerId = inputs.getValue("ownerId").trim(),
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
        ).describeProposals()
    },
    QueryDefinition(
        name = "getDecisionProposalsByCreatedAt",
        label = "Get Decision Proposals by Creation",
        description = "Every decision proposal, newest first.",
        inputs = listOf(
            QueryInput("limit", "Limit", required = false, placeholder = "20"),
            QueryInput("startAfter", "Start after proposal ID", required = false),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.decisionProposals.listByCreatedAt(
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
        ).describeProposals()
    },
    QueryDefinition(
        name = "getDecisionProposalVotePollId",
        label = "Get Decision Proposal Vote Poll ID",
        description = "The id a proposal's yes/no poll is listed under.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.decisionProposals.votePollId(inputs.getValue("proposalId").trim())
    },
    QueryDefinition(
        name = "getDecisionProposalVotePollState",
        label = "Get Decision Proposal Vote Poll State",
        description = "The status, tallies and result of a proposal's yes/no poll.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.decisionProposals.votePollState(inputs.getValue("proposalId").trim())?.toString()
    },
    QueryDefinition(
        name = "getMasternodeDecisionProposalVote",
        label = "Get Masternode Decision Proposal Vote",
        description = "A masternode's answer on a proposal while its poll is open.",
        inputs = listOf(
            QueryInput("proTxHash", "pro_tx_hash (64 hex chars, wire order)", required = true),
            QueryInput("proposalId", "Proposal ID", required = true),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        val proTxHash = requireNotNull(decode32ByteHex(inputs.getValue("proTxHash"))) {
            "pro_tx_hash must be 32 bytes (64 hex characters)"
        }
        sdk.decisionProposals.masternodeVote(proTxHash, inputs.getValue("proposalId").trim())
            ?.toString()
    },

    // ── Multiple Choice Proposals (protocol version 15) ───────────────────
    // The typed reads of `Sdk.multipleChoiceProposals`, shown as their
    // Kotlin values. `MultipleChoiceProposalsScreen` is the full flow (list,
    // file, edit, enter a choice, vote); these rows run each read on its own.
    QueryDefinition(
        name = "getMultipleChoiceProposal",
        label = "Get Multiple Choice Proposal",
        description = "Fetch a multiple choice proposal by its base58 id.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.multipleChoiceProposals.fetch(inputs.getValue("proposalId").trim())?.toString()
    },
    QueryDefinition(
        name = "getMultipleChoiceProposalsByOwner",
        label = "Get Multiple Choice Proposals by Owner",
        description = "The multiple choice proposals an identity filed, in the order it filed them.",
        inputs = listOf(
            QueryInput("ownerId", "Owner Identity ID", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "20"),
            QueryInput("startAfter", "Start after proposal ID", required = false),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.multipleChoiceProposals.listByOwner(
            ownerId = inputs.getValue("ownerId").trim(),
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
        ).describeProposals()
    },
    QueryDefinition(
        name = "getMultipleChoiceProposalsByCreatedAt",
        label = "Get Multiple Choice Proposals by Creation",
        description = "Every multiple choice proposal, newest first.",
        inputs = listOf(
            QueryInput("limit", "Limit", required = false, placeholder = "20"),
            QueryInput("startAfter", "Start after proposal ID", required = false),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.multipleChoiceProposals.listByCreatedAt(
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.trim()?.takeIf { it.isNotEmpty() },
        ).describeProposals()
    },
    QueryDefinition(
        name = "getMultipleChoiceProposalVote",
        label = "Get Multiple Choice Proposal Vote",
        description = "The choices of a proposal with their tallies, and how the vote ended once it did.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.multipleChoiceProposals.vote(inputs.getValue("proposalId").trim()).toString()
    },
    QueryDefinition(
        name = "getMultipleChoiceProposalKeptChoice",
        label = "Get Multiple Choice Proposal Kept Choice",
        description = "The choice a proposal's finished vote kept.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        sdk.multipleChoiceProposals.keptChoice(inputs.getValue("proposalId").trim())?.toString()
    },
    QueryDefinition(
        name = "getMasternodeMultipleChoiceVote",
        label = "Get Masternode Multiple Choice Vote",
        description = "A masternode's answer among a proposal's choices while the vote runs.",
        inputs = listOf(
            QueryInput("proTxHash", "pro_tx_hash (64 hex chars, wire order)", required = true),
            QueryInput("proposalId", "Proposal ID", required = true),
        ),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        val proTxHash = requireNotNull(decode32ByteHex(inputs.getValue("proTxHash"))) {
            "pro_tx_hash must be 32 bytes (64 hex characters)"
        }
        sdk.multipleChoiceProposals
            .masternodeVote(proTxHash, inputs.getValue("proposalId").trim())
            ?.toString()
    },
    QueryDefinition(
        name = "getMultipleChoiceProposalProcessingFee",
        label = "Get Multiple Choice Proposal Processing Fee",
        description = "What creating a multiple choice proposal adds to the processing fee, in credits.",
        inputs = emptyList(),
        runsInDiagnostics = false,
    ) { sdk, _ ->
        "${sdk.multipleChoiceProposals.processingFee()} credits"
    },
    QueryDefinition(
        name = "getMultipleChoiceProposalChoiceFundToJoin",
        label = "Get Choice Fund to Join",
        description = "The contest fund a choice entered now for a proposal pays, in credits.",
        inputs = listOf(QueryInput("proposalId", "Proposal ID", required = true)),
        runsInDiagnostics = false,
    ) { sdk, inputs ->
        "${sdk.multipleChoiceProposals.choiceFundToJoin(inputs.getValue("proposalId").trim())} credits"
    },

    // ── Protocol & Version ────────────────────────────────────────────────
    QueryDefinition(
        name = "getProtocolVersionUpgradeState",
        label = "Get Protocol Version Upgrade State",
        description = "Per-version tallies for the current protocol upgrade window.",
        inputs = emptyList(),
    ) { sdk, _ -> sdk.system.protocolVersionUpgradeState() },
    QueryDefinition(
        name = "getProtocolVersionUpgradeVoteStatus",
        label = "Get Protocol Version Upgrade Vote Status",
        description = "Protocol-version upgrade vote status by evonode.",
        inputs = listOf(
            QueryInput("startProTxHash", "Start Pro-Tx-Hash", required = false),
            QueryInput("count", "Count", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf("count" to "5"),
    ) { sdk, inputs ->
        sdk.system.protocolVersionUpgradeVoteStatus(
            startProTxHash = inputs["startProTxHash"]?.takeIf { it.isNotBlank() },
            count = inputs["count"]?.trim()?.toIntOrNull() ?: 0,
        )
    },

    // ── Epoch & Block ─────────────────────────────────────────────────────
    // `QueryDetailView.swift`'s getCurrentEpoch, also in `DiagnosticsView.swift`'s Run All.
    QueryDefinition(
        name = "getCurrentEpoch",
        label = "Get Current Epoch",
        description = "Get information about the current epoch",
        inputs = emptyList(),
    ) { sdk, _ ->
        sdk.system.currentEpoch()
    },
    QueryDefinition(
        name = "getEpochsInfo",
        label = "Get Epochs Info",
        description = "Information about epochs starting from a given epoch.",
        inputs = listOf(
            QueryInput("startEpoch", "Start Epoch", required = false),
            QueryInput("count", "Count", required = false, placeholder = "1"),
        ),
        diagnosticInputs = mapOf("count" to "1"),
    ) { sdk, inputs ->
        sdk.system.epochsInfo(
            startEpoch = inputs["startEpoch"]?.takeIf { it.isNotBlank() },
            count = inputs["count"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    // `QueryDetailView.swift`'s getFinalizedEpochInfos, with its input names. Ascending unless told
    // otherwise, where Swift descends: a descending read without a start epoch is refused.
    QueryDefinition(
        name = "getFinalizedEpochInfos",
        label = "Get Finalized Epoch Info",
        description = "Epochs that ended, with the blocks, fees and rewards each closed with. " +
            "Never lists the running one.",
        inputs = listOf(
            QueryInput("startEpoch", "Start Epoch", required = false),
            QueryInput("count", "Count", required = false),
            QueryInput("ascending", "Ascending Order", required = false, placeholder = "true, or false for newest first"),
        ),
        // As `DiagnosticsView.swift` runs it: the first epoch
        diagnosticInputs = mapOf("count" to "1"),
    ) { sdk, inputs ->
        sdk.finalizedEpochInfos(
            startEpoch = optionalWholeNumber(inputs, "startEpoch", "Start Epoch"),
            count = optionalWholeNumber(inputs, "count", "Count")?.toIntOrThrow("Count") ?: 0,
            ascending = optionalBoolean(inputs, "ascending", "Ascending Order") ?: true,
        )
    },
    QueryDefinition(
        name = "getEvonodesProposedEpochBlocksByIds",
        label = "Get Evonodes Proposed Epoch Blocks by IDs",
        description = "Proposed-block counts for an epoch by pro-tx-hash list.",
        inputs = listOf(
            QueryInput("epoch", "Epoch", required = true),
            QueryInput("ids", "Pro-Tx-Hashes (JSON array)", required = true),
        ),
        diagnosticInputs = mapOf(
            "epoch" to "5",
            "ids" to "[\"78adfbe419a528bb0f17e9a31b4ecc4f6b73ad1c97cdcef90f96bb6f0c432c87\"]",
        ),
    ) { sdk, inputs ->
        sdk.evonodes.proposedEpochBlocksByIds(
            epoch = requiredWholeNumber(inputs, "epoch", "Epoch").toIntOrThrow("Epoch"),
            idsJson = inputs.getValue("ids"),
        )
    },
    QueryDefinition(
        name = "getEvonodesProposedEpochBlocksByRange",
        label = "Get Evonodes Proposed Epoch Blocks by Range",
        description = "Proposed-block counts for an epoch, paginated by range.",
        inputs = listOf(
            QueryInput("epoch", "Epoch", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "5"),
            QueryInput("startAfter", "Start After (pro-tx-hash)", required = false),
        ),
        diagnosticInputs = mapOf(
            "epoch" to "100",
            "limit" to "5",
            "startAfter" to "85F15A31D3838293A9C1D72A1A0FA21E66110CE20878BD4C1024C4AE1D5BE824",
        ),
    ) { sdk, inputs ->
        sdk.evonodes.proposedEpochBlocksByRange(
            epoch = requiredWholeNumber(inputs, "epoch", "Epoch").toIntOrThrow("Epoch"),
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
            startAfter = inputs["startAfter"]?.takeIf { it.isNotBlank() },
        )
    },

    // Blocks (protocol version 15): the Block Explorer is the full flow; these rows return
    // the JSON rs-sdk-ffi writes, decoded and written back
    QueryDefinition(
        name = "getBlocks",
        label = "Get Blocks",
        description = "Up to 10 consecutive blocks with every state transition and its " +
            "result, proved by the block's quorum signature (protocol version 15).",
        inputs = listOf(
            QueryInput("startHeight", "Start Height", required = true, placeholder = "The first block's height, from 1"),
            QueryInput("count", "Count", required = true, placeholder = "1 to 10"),
        ),
        runsInDiagnostics = false,
        resultFollowsInputs = true,
    ) { sdk, inputs ->
        val blocks = sdk.blocks.getBlocks(
            startHeight = requiredWholeNumber(inputs, "startHeight", "Start Height"),
            count = requiredWholeNumber(inputs, "count", "Count").toIntOrThrow("Count"),
        )
        CatalogJson.encodeToString(PlatformBlockList.serializer(), blocks)
    },
    QueryDefinition(
        name = "getOwnerTransactionsInBlock",
        label = "Get Owner Transactions In Block",
        description = "An identity's state transitions in one block: each proved, the list " +
            "not proved complete (protocol version 15).",
        inputs = listOf(
            QueryInput("height", "Block Height", required = true),
            QueryInput("ownerId", "Identity ID", required = true, placeholder = "Base58 identity id"),
        ),
        runsInDiagnostics = false,
        resultFollowsInputs = true,
    ) { sdk, inputs ->
        val answer = sdk.blocks.getOwnerTransactionsInBlock(
            height = requiredWholeNumber(inputs, "height", "Block Height"),
            ownerId = inputs.getValue("ownerId"),
        )
        CatalogJson.encodeToString(OwnerTransactionsInBlock.serializer(), answer)
    },

    // ── Token ─────────────────────────────────────────────────────────────
    QueryDefinition(
        name = "calculateTokenId",
        label = "Calculate Token ID",
        description = "Canonical base58 token id for a contract id + token position (offline).",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("position", "Token Position", required = false, placeholder = "0"),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.DPNS_CONTRACT_ID,
            "position" to "0",
        ),
    ) { sdk, inputs ->
        sdk.tokenQueries.calculateTokenId(
            inputs.getValue("contractId"),
            inputs["position"]?.trim()?.toIntOrNull() ?: 0,
        )?.let { "{\"tokenId\": \"$it\"}" }
    },
    QueryDefinition(
        name = "getIdentityTokenBalances",
        label = "Get Identity Token Balances",
        description = "Token balances for an identity across a set of tokens.",
        inputs = listOf(
            QueryInput("identityId", "Identity ID", required = true),
            QueryInput("tokenIds", "Token IDs (comma-separated)", required = true),
        ),
        diagnosticInputs = mapOf(
            "identityId" to QueryTestData.TEST_IDENTITY_ID,
            "tokenIds" to QueryTestData.TEST_TOKEN_ID,
        ),
    ) { sdk, inputs ->
        sdk.tokenQueries.identityTokenBalances(
            inputs.getValue("identityId"),
            inputs.getValue("tokenIds").split(",").map { it.trim() }.filter { it.isNotEmpty() },
        )
    },
    QueryDefinition(
        name = "getTokenStatuses",
        label = "Get Token Statuses",
        description = "On-chain statuses (paused flags) for a set of tokens.",
        inputs = listOf(
            QueryInput("tokenIds", "Token IDs (comma-separated)", required = true),
        ),
        diagnosticInputs = mapOf("tokenIds" to QueryTestData.TEST_TOKEN_ID),
    ) { sdk, inputs ->
        sdk.tokenQueries.statuses(
            inputs.getValue("tokenIds").split(",").map { it.trim() }.filter { it.isNotEmpty() },
        )
    },
    QueryDefinition(
        name = "getTokenDirectPurchasePrices",
        label = "Get Token Direct Purchase Prices",
        description = "Direct-purchase prices for a set of tokens.",
        inputs = listOf(
            QueryInput("tokenIds", "Token IDs (comma-separated)", required = true),
        ),
        diagnosticInputs = mapOf("tokenIds" to QueryTestData.TEST_TOKEN_ID),
    ) { sdk, inputs ->
        sdk.tokenQueries.directPurchasePrices(
            inputs.getValue("tokenIds").split(",").map { it.trim() }.filter { it.isNotEmpty() },
        )
    },
    QueryDefinition(
        name = "getTokenContractInfo",
        label = "Get Token Contract Info",
        description = "The data-contract locator for a single token id.",
        inputs = listOf(QueryInput("tokenId", "Token ID", required = true)),
        diagnosticInputs = mapOf("tokenId" to QueryTestData.TEST_TOKEN_ID),
    ) { sdk, inputs -> sdk.tokenQueries.contractInfo(inputs.getValue("tokenId")) },
    QueryDefinition(
        name = "getTokenPerpetualDistributionLastClaim",
        label = "Get Token Perpetual Distribution Last Claim",
        description = "An identity's last perpetual-distribution claim for a token.",
        inputs = listOf(
            QueryInput("tokenId", "Token ID", required = true),
            QueryInput("identityId", "Identity ID", required = true),
        ),
        diagnosticInputs = mapOf(
            "tokenId" to QueryTestData.TEST_TOKEN_ID,
            "identityId" to QueryTestData.TEST_IDENTITY_ID,
        ),
    ) { sdk, inputs ->
        sdk.tokenQueries.perpetualDistributionLastClaim(
            inputs.getValue("tokenId"),
            inputs.getValue("identityId"),
        )
    },
    QueryDefinition(
        name = "getTokenTotalSupply",
        label = "Get Token Total Supply",
        description = "A token's total supply.",
        inputs = listOf(QueryInput("tokenId", "Token ID", required = true)),
        diagnosticInputs = mapOf("tokenId" to QueryTestData.TEST_TOKEN_ID),
    ) { sdk, inputs -> sdk.tokenQueries.totalSupply(inputs.getValue("tokenId")) },
    QueryDefinition(
        name = "getTokenPreProgrammedDistributions",
        label = "Get Token Pre-Programmed Distributions",
        description = "Pre-programmed distributions for a token, paginated.",
        inputs = listOf(
            QueryInput("tokenId", "Token ID", required = true),
            QueryInput("limit", "Limit", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf(
            "tokenId" to QueryTestData.TEST_TOKEN_ID,
            "limit" to "5",
        ),
    ) { sdk, inputs ->
        sdk.tokenQueries.preProgrammedDistributions(
            tokenId = inputs.getValue("tokenId"),
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
        )
    },

    // ── Group ─────────────────────────────────────────────────────────────
    QueryDefinition(
        name = "getGroupInfo",
        label = "Get Group Info",
        description = "Group info (required power + members) at a position.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("position", "Group Position", required = false, placeholder = "0"),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.TEST_GROUP_CONTRACT_ID,
            "position" to "0",
        ),
    ) { sdk, inputs ->
        sdk.groups.info(
            inputs.getValue("contractId"),
            inputs["position"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    QueryDefinition(
        name = "getGroupActions",
        label = "Get Group Actions",
        description = "Group actions at a position filtered by status (0 active, 1 closed).",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("position", "Group Position", required = false, placeholder = "0"),
            QueryInput("status", "Status (0/1)", required = false, placeholder = "0"),
            QueryInput("limit", "Limit", required = false, placeholder = "5"),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.TEST_GROUP_CONTRACT_ID,
            "position" to "0",
            "status" to QueryTestData.GROUP_STATUS_ACTIVE,
            "limit" to "5",
        ),
    ) { sdk, inputs ->
        sdk.groups.actions(
            contractId = inputs.getValue("contractId"),
            groupContractPosition = inputs["position"]?.trim()?.toIntOrNull() ?: 0,
            status = inputs["status"]?.trim()?.toIntOrNull() ?: 0,
            limit = inputs["limit"]?.trim()?.toIntOrNull() ?: 0,
        )
    },
    QueryDefinition(
        name = "getGroupActionSigners",
        label = "Get Group Action Signers",
        description = "Signers of a specific group action.",
        inputs = listOf(
            QueryInput("contractId", "Contract ID", required = true),
            QueryInput("position", "Group Position", required = false, placeholder = "0"),
            QueryInput("status", "Status (0/1)", required = false, placeholder = "0"),
            QueryInput("actionId", "Action ID", required = true),
        ),
        diagnosticInputs = mapOf(
            "contractId" to QueryTestData.TEST_GROUP_CONTRACT_ID,
            "position" to "0",
            "status" to QueryTestData.GROUP_STATUS_ACTIVE,
            "actionId" to QueryTestData.TEST_ACTION_ID,
        ),
    ) { sdk, inputs ->
        sdk.groups.actionSigners(
            contractId = inputs.getValue("contractId"),
            groupContractPosition = inputs["position"]?.trim()?.toIntOrNull() ?: 0,
            status = inputs["status"]?.trim()?.toIntOrNull() ?: 0,
            actionId = inputs.getValue("actionId"),
        )
    },
    // `QueryDetailView.swift`'s getContractGroupInfo. A proved absence is shown as Swift's
    // `SDKError.notFound` message, apart from a group that could not be read.
    QueryDefinition(
        name = "getContractGroupInfo",
        label = "Get Contract Group Info",
        description = "Get the owner, admins, name and description of a contract group",
        inputs = listOf(
            QueryInput(
                "contractGroupId",
                "Contract Group ID",
                required = true,
                placeholder = "Base58 encoded ID",
            ),
        ),
    ) { sdk, inputs ->
        val info = checkNotNull(
            sdk.groups.contractGroupInfo(inputs.getValue("contractGroupId").trim()),
        ) { "Contract group not found" }
        CatalogJson.encodeToString(ContractGroupInfo.serializer(), info)
    },

    // ── System & Utility ──────────────────────────────────────────────────
    QueryDefinition(
        name = "getStatus",
        label = "Get Status",
        description = "The network, its protocol version and the current Platform and Core heights.",
        inputs = emptyList(),
    ) { sdk, _ -> sdk.platformStatus() },
    QueryDefinition(
        name = "getTotalCreditsInPlatform",
        label = "Get Total Credits in Platform",
        description = "Total credits currently in Platform.",
        inputs = emptyList(),
    ) { sdk, _ ->
        sdk.system.totalCreditsInPlatform()?.let { "{\"totalCredits\": $it}" }
    },
    QueryDefinition(
        name = "getCurrentQuorumsInfo",
        label = "Get Current Quorums Info",
        description = "Information about current validator quorums.",
        inputs = emptyList(),
    ) { sdk, _ -> sdk.system.currentQuorumsInfo() },
    QueryDefinition(
        name = "getPrefundedSpecializedBalance",
        label = "Get Prefunded Specialized Balance",
        description = "Balance of a prefunded specialized account by base58 id.",
        inputs = listOf(QueryInput("id", "Balance ID", required = true)),
        diagnosticInputs = mapOf("id" to QueryTestData.TEST_PREFUNDED_SPECIALIZED_BALANCE_ID),
    ) { sdk, inputs -> sdk.system.prefundedSpecializedBalance(inputs.getValue("id")) },
    QueryDefinition(
        name = "getPathElements",
        label = "Get GroveDB Path Elements",
        description = "Fetch raw GroveDB elements by path (diagnostic).",
        inputs = listOf(
            QueryInput("path", "Path (JSON array)", required = true, placeholder = "[\"40\"]"),
            QueryInput("keys", "Keys (JSON array)", required = true, placeholder = "Hex bytes or plain text"),
        ),
        diagnosticInputs = mapOf(
            "path" to QueryTestData.PATH_ELEMENTS_PATH_JSON,
            "keys" to QueryTestData.PATH_ELEMENTS_KEYS_JSON,
        ),
    ) { sdk, inputs ->
        sdk.system.groveDbPathElements(
            pathJson = inputs.getValue("path"),
            keysJson = inputs.getValue("keys"),
        )
    },
    // Transition status (protocol version 15): the Transition Status Checker is the full flow
    QueryDefinition(
        name = "getRecentStateTransitionStatus",
        label = "Get Recent State Transition Status (unproved)",
        description = "Public transitions only: the hash goes to the app's nodes. What one " +
            "node says of a transition hash: committed, pending or unknown. Unproved, one " +
            "node's word (protocol version 15).",
        inputs = listOf(
            QueryInput("transitionHash", "State Transition Hash", required = true, placeholder = "64 hex characters"),
        ),
        runsInDiagnostics = false,
        privacyNote = TransitionStatusPrivacy.NOTE,
        resultFollowsInputs = true,
    ) { sdk, inputs ->
        val status = sdk.blocks.getRecentStateTransitionStatus(inputs.getValue("transitionHash"))
        CatalogJson.encodeToString(NodeTransitionStatus.serializer(), status)
    },
    QueryDefinition(
        name = "getStateTransitionStatusByHash",
        label = "Check State Transition Status",
        description = "Public transitions only: the hash goes to the app's nodes. A " +
            "transition hash's status, proved by its block when the node says committed; " +
            "otherwise the node's unproved word (protocol version 15).",
        inputs = listOf(
            QueryInput("transitionHash", "State Transition Hash", required = true, placeholder = "64 hex characters"),
        ),
        runsInDiagnostics = false,
        privacyNote = TransitionStatusPrivacy.NOTE,
        resultFollowsInputs = true,
    ) { sdk, inputs ->
        val status = sdk.blocks.getStateTransitionStatusByHash(inputs.getValue("transitionHash"))
        CatalogJson.encodeToString(TransitionStatusByHash.serializer(), status)
    },
)

/** Writes a decoded block or status answer back as the snake_case JSON rs-sdk-ffi wrote. */
private val CatalogJson = Json

/** The form input [key] read as a whole number, refused with its [label] otherwise. */
private fun requiredWholeNumber(inputs: Map<String, String>, key: String, label: String): Long =
    inputs[key]?.trim()?.toLongOrNull()?.takeIf { it >= 0 }
        ?: throw IllegalArgumentException("$label must be a whole number")

/** The form input [key] as [requiredWholeNumber] reads it, or null when it is left empty. */
internal fun optionalWholeNumber(inputs: Map<String, String>, key: String, label: String): Long? =
    if (inputs[key].isNullOrBlank()) null else requiredWholeNumber(inputs, key, label)

/** The form input [key] read as true or false, null when it is left empty, refused with its [label] otherwise. */
internal fun optionalBoolean(inputs: Map<String, String>, key: String, label: String): Boolean? =
    when (inputs[key]?.trim()?.lowercase()) {
        null, "" -> null
        "true" -> true
        "false" -> false
        else -> throw IllegalArgumentException("$label must be true or false")
    }

/** This whole number as an Int, refused with its [label] when it does not fit. */
private fun Long.toIntOrThrow(label: String): Int =
    takeIf { it <= Int.MAX_VALUE }?.toInt()
        ?: throw IllegalArgumentException("$label must be a whole number")

/**
 * A decision proposal listing page (yes/no or multiple choice) as text: its size, then one
 * proposal per line.
 */
private fun List<Any>.describeProposals(): String =
    "$size proposal" + (if (size == 1) "" else "s") +
        joinToString(separator = "\n", prefix = if (isEmpty()) "" else "\n")
