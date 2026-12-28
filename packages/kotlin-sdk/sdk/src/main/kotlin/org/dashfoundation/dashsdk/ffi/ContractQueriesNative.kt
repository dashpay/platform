package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the data contract reads beside the single fetch: a
 * keep-history contract's history and several contracts at once. Mirrors
 * `rs-unified-sdk-jni/src/contract_queries.rs`, one export per C function of
 * `rs-sdk-ffi` (`dash_sdk_data_contract_fetch_history` and
 * `dash_sdk_data_contracts_fetch_many`). The parameter lists are checked
 * against the exports by that file's tests: change both sides together.
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.queries.Contracts]
 * (`fetchHistory`, `fetchMany`). `sdk` is `Sdk.handle`. Ids are base58
 * strings. Each read returns the JSON the C function wrote, or null when it
 * returned no data; errors throw [DashSDKException].
 */
internal object ContractQueriesNative {

    /**
     * `{"entries":[{"time_ms","version","contract":{"id","owner_id"}}]}`
     * (`dash_sdk_data_contract_fetch_history`). [limit] and [offset] must
     * fit a `u32`; 0 is passed as it is (Platform's default count, no
     * offset). [startAtMs]
     * is an unsigned 64-bit time as its two's-complement `Long`.
     */
    external fun dataContractFetchHistory(
        sdk: Long,
        contractId: String,
        limit: Long,
        offset: Long,
        startAtMs: Long,
    ): String?

    /**
     * Each id of [contractIds] mapped to its contract JSON, or to null when
     * Platform proves it absent, from one proved request
     * (`dash_sdk_data_contracts_fetch_many`).
     */
    external fun dataContractsFetchMany(sdk: Long, contractIds: Array<String>): String?
}
