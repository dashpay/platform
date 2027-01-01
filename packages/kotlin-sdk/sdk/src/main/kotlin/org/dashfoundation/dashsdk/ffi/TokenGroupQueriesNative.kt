package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over the `rs-sdk-ffi` token and group read queries the
 * Swift SDK calls and [QueriesNative] did not bridge, implemented in
 * `rs-unified-sdk-jni/src/token_group_queries.rs`. Each returns the FFI's
 * JSON text unchanged, or `null` where the FFI returned no data. The method
 * descriptors there are checked only at runtime: change both sides together
 * and keep `FfiSmokeTest.shouldBindTheTokenGroupQuerySymbolsAndRejectInvalidInput`
 * passing.
 *
 * Id lists cross as the comma-separated base58 text the FFI reads.
 */
internal object TokenGroupQueriesNative {
    init { NativeLoader.ensureLoaded() }

    /** `dash_sdk_identities_fetch_token_balances`. */
    external fun identitiesTokenBalances(sdk: Long, identityIds: String, tokenId: String): String?

    /** `dash_sdk_identity_fetch_token_infos`; a null [tokenIds] crosses as a null pointer. */
    external fun identityTokenInfos(sdk: Long, identityId: String, tokenIds: String?): String?

    /** `dash_sdk_identities_fetch_token_infos`. */
    external fun identitiesTokenInfos(sdk: Long, identityIds: String, tokenId: String): String?

    /**
     * `dash_sdk_group_get_infos`. The start position and its flag are read
     * only when [hasStartPosition]; [limit] 0 is Platform's default.
     */
    @Suppress("LongParameterList")
    external fun groupInfos(
        sdk: Long,
        contractId: String,
        hasStartPosition: Boolean,
        startGroupContractPosition: Int,
        startGroupContractPositionIncluded: Boolean,
        limit: Int,
    ): String?
}
