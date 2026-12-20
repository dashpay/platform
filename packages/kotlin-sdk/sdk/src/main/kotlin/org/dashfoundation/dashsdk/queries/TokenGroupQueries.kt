package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.TokenGroupQueriesNative
import org.dashfoundation.dashsdk.wallet.op

// Token and group read queries the Swift SDK has
// (`FFI/PlatformQueryExtensions.swift`) beside the ones in
// `PlatformQueries.kt`. Each calls the `rs-sdk-ffi` function the Swift SDK
// calls and returns its JSON text unchanged (ids base58, as the other
// `TokenQueries` calls), or `null` where the FFI returned no data. Ids are base58 text, and a list crosses as the
// comma-separated text the FFI reads; what the FFI refuses (an empty list,
// a malformed id) is thrown as its error.

/**
 * Several identities' balances of the token [tokenId], as JSON
 * `{"<base58 identity id>": <u64> | null, ...}` (`null` for an identity that
 * never held the token). Port of Swift
 * `SDK.getIdentitiesTokenBalances(identityIds:tokenId:)`, over
 * `dash_sdk_identities_fetch_token_balances`; the Swift SDK leaves the
 * `null` entries out of its dictionary, this returns Rust's text.
 */
suspend fun TokenQueries.identitiesTokenBalances(identityIds: List<String>, tokenId: String): String? =
    sdk.queryGate.op {
        mapNativeErrors {
            TokenGroupQueriesNative.identitiesTokenBalances(sdk.handle, identityIds.joinToString(","), tokenId)
        }
    }

/**
 * The identity [identityId]'s infos of [tokenIds], as the JSON array
 * `[{"tokenId": "<base58>", "frozen": true | false | null}, ...]`. Port of
 * Swift `SDK.getIdentityTokenInfos(identityId:tokenIds:limit:offset:)`, over
 * `dash_sdk_identity_fetch_token_infos`. A `null` [tokenIds] crosses as a
 * null pointer, which the FFI refuses, as it does for the Swift SDK.
 * Platform's query takes no page, so there is no `limit` or `offset`.
 */
suspend fun TokenQueries.identityTokenInfos(identityId: String, tokenIds: List<String>?): String? =
    sdk.queryGate.op {
        mapNativeErrors {
            TokenGroupQueriesNative.identityTokenInfos(sdk.handle, identityId, tokenIds?.joinToString(","))
        }
    }

/**
 * Several identities' infos of the token [tokenId], as JSON text. Port of
 * Swift `SDK.getIdentitiesTokenInfos(identityIds:tokenId:)`, over
 * `dash_sdk_identities_fetch_token_infos`.
 */
suspend fun TokenQueries.identitiesTokenInfos(identityIds: List<String>, tokenId: String): String? =
    sdk.queryGate.op {
        mapNativeErrors {
            TokenGroupQueriesNative.identitiesTokenInfos(sdk.handle, identityIds.joinToString(","), tokenId)
        }
    }

/**
 * The groups of the data contract [contractId] (base58), read with a proof,
 * one page at a time, as the JSON array
 * `[{"group_contract_position": <u16>, "required_power": <u32>, "members": [{"id": "<base58>", "power": <u32>}, ...]}, ...]`
 * in ascending position; `[]` when the page holds no group, as Swift answers.
 *
 * [startAtGroupContractPosition] `null` starts at the contract's first
 * group; [startGroupContractPositionIncluded] says whether the group at the
 * start position belongs to the page (`false` reads the page after it).
 * [limit] 0 is Platform's default. A position or limit outside `0..65535`
 * throws. Port of Swift
 * `SDK.getGroupInfos(contractId:startAtGroupContractPosition:startGroupContractPositionIncluded:count:)`,
 * over `dash_sdk_group_get_infos`.
 */
suspend fun Groups.infos(
    contractId: String,
    startAtGroupContractPosition: Int? = null,
    startGroupContractPositionIncluded: Boolean = true,
    limit: Int = 0,
): String = sdk.queryGate.op {
    mapNativeErrors {
        TokenGroupQueriesNative.groupInfos(
            sdk.handle, contractId, startAtGroupContractPosition != null,
            startAtGroupContractPosition ?: 0, startGroupContractPositionIncluded, limit,
        )
    } ?: "[]"
}
