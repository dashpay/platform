package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.wallet.op

import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.AddressPublicKeysNative
import org.dashfoundation.dashsdk.ffi.ContractQueriesNative
import org.dashfoundation.dashsdk.ffi.DpnsContestsNative
import org.dashfoundation.dashsdk.ffi.NativeCleaner
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.QueriesNative
import org.dashfoundation.dashsdk.voting.ContestedIndexValue

/**
 * Read-only Platform query surface, grouped like the Swift SDK's lazy
 * sub-objects (`sdk.identities`, …). All calls block a worker thread at the
 * FFI boundary (the Rust side runs them on its Tokio runtime), so every
 * entry point is a suspend function on [Dispatchers.IO].
 *
 * Results are the raw JSON strings from Rust — the persistence layer and
 * ViewModels decode them with kotlinx.serialization as needed, mirroring
 * how the Swift wrappers hand `Data`/JSON up to their callers.
 */
class Identities internal constructor(private val sdk: Sdk) {

    /** Fetch an identity as JSON, or null if it doesn't exist. */
    suspend fun fetch(identityId: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.identityFetch(sdk.handle, identityId) }
    }

    /** Fetch an identity's balance in credits, or null if it doesn't exist. */
    suspend fun fetchBalance(identityId: String): Long? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.identityFetchBalance(sdk.handle, identityId) }
            ?.toLongOrNull()
    }

    /**
     * Fetch an identity's public keys, as a JSON object keyed by key id; `{}` for an identity
     * Platform does not hold.
     */
    suspend fun fetchPublicKeys(identityId: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.identityFetchPublicKeys(sdk.handle, identityId) }
    }

    /**
     * Read the public keys of [identityId] (32 bytes) from Platform, with the Platform time they
     * were proved at and whether each key had expired then — port of Swift
     * `SDK.fetchIdentityPublicKeys(identityId:)` (`SDK+IdentityPublicKeys.swift`), over
     * `platform_wallet_fetch_identity_public_keys`.
     *
     * A read-only, proved query: it loads, reloads and changes no managed identity. Every key is
     * returned, disabled ones included, with its usage limits where it carries them. [fetchPublicKeys]
     * runs the same query and answers JSON without the block time.
     *
     * [FetchedIdentityPublicKeys.blockTimeMs] is a lower bound on Platform's current time, not
     * the current time: the SDK accepts a proof up to its time tolerance (31 minutes) old.
     * [FetchedIdentityPublicKey.expiredAtProofTime] is Rust's decision at that time, not the
     * key's validity now: a key may since have expired or had its expiry extended.
     *
     * An identity always holds at least one key, so Platform answering with no keys means it has
     * no such identity: [FetchedIdentityPublicKeys.keys] is then null, and the block time is still
     * the proof's.
     *
     * Throws [DashSdkError.InvalidParameter] for an id that is not 32 bytes, before anything is
     * sent; the SDK's error for a failed query; and [DashSdkError.SerializationError] for a key
     * whose purpose, security level or type this SDK does not know, rather than returning the
     * other keys without it.
     */
    suspend fun fetchPublicKeysWithBlockTime(identityId: ByteArray): FetchedIdentityPublicKeys =
        sdk.queryGate.op {
            decodeFetchedIdentityPublicKeys(
                mapNativeErrors {
                    QueriesNative.identityFetchPublicKeysWithBlockTime(sdk.handle, identityId)
                },
            )
        }

    /** Fetch an identity's balance + revision as a JSON object, or null. */
    suspend fun fetchBalanceAndRevision(identityId: String): String? =
        sdk.queryGate.op {
            mapNativeErrors { QueriesNative.identityFetchBalanceAndRevision(sdk.handle, identityId) }
        }

    /**
     * What is left of the budgets of [keyIds] (protocol version 14), as a JSON
     * object keyed by key id: `{"5": "1000", "6": null}`. A budgeted key maps to
     * the credits left as a decimal string; a key without a budget, or that the
     * identity does not have, maps to null. Raising a budget with
     * `IdentityUpdates.updateKeyLimits` raises what is left by the same amount. Each key id
     * is the bit pattern of its `u32` id, as Room stores it, so an id past [Int.MAX_VALUE]
     * is passed as the negative [Int] it is stored as; the answer keys it as the `u32`.
     */
    suspend fun fetchKeysRemainingBudgets(identityId: String, keyIds: List<Int>): String? =
        sdk.queryGate.op {
            require(keyIds.isNotEmpty()) { "keyIds must hold at least one key id" }
            mapNativeErrors {
                QueriesNative.identityFetchKeysRemainingBudgets(
                    sdk.handle,
                    identityId,
                    keyIds.toIntArray(),
                )
            }
        }

    /**
     * Fetch the identity that owns a unique public-key [hashHex] (hex), as
     * JSON, or null if none.
     */
    suspend fun fetchByPublicKeyHash(hashHex: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.identityFetchByPublicKeyHash(sdk.handle, hashHex) }
    }

    /**
     * Fetch identities sharing a non-unique public-key [hashHex] (hex), as a
     * JSON array. [startAfter] (base58 identity id) paginates; null for the
     * first page.
     */
    suspend fun fetchByNonUniquePublicKeyHash(
        hashHex: String,
        startAfter: String? = null,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.identityFetchByNonUniquePublicKeyHash(sdk.handle, hashHex, startAfter)
        }
    }

    /**
     * Fetch balances for many identities. [identityIds] are raw 32-byte ids
     * (the caller owns any base58 decoding). Returns a JSON array
     * `[{"identityIdHex":..,"balance":..,"found":..}]`, or null. Empty input
     * short-circuits to `"[]"`.
     */
    suspend fun fetchBalances(identityIds: List<ByteArray>): String? =
        sdk.queryGate.op {
            if (identityIds.isEmpty()) return@op "[]"
            require(identityIds.all { it.size == 32 }) {
                "each identity id must be exactly 32 bytes"
            }
            val flat = ByteArray(identityIds.size * 32)
            identityIds.forEachIndexed { i, id -> id.copyInto(flat, i * 32) }
            mapNativeErrors { QueriesNative.identitiesFetchBalances(sdk.handle, flat) }
        }

    /** Fetch an identity's current nonce, or null if not found. */
    suspend fun fetchNonce(identityId: String): Long? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.identityFetchNonce(sdk.handle, identityId) }
            ?.toLongOrNull()
    }

    /** Fetch an identity's nonce for a specific contract, or null if not found. */
    suspend fun fetchContractNonce(identityId: String, contractId: String): Long? =
        sdk.queryGate.op {
            mapNativeErrors {
                QueriesNative.identityFetchContractNonce(sdk.handle, identityId, contractId)
            }?.toLongOrNull()
        }

    /**
     * Contract keys for many identities, as a JSON object keyed by base58
     * identity id. [identityIds] are base58 identity ids; [purposes] are the
     * key purpose numbers (0 authentication … 6 owner). [documentTypeName]
     * may be null. The arguments are checked and answered by the Rust SDK
     * (see `dash_sdk_identities_fetch_contract_keys`): no identity ids answer
     * `"{}"` without a query, an unknown purpose is refused, and no purposes
     * for some identities is refused (invalid parameter). Returns the JSON.
     */
    suspend fun fetchContractKeys(
        identityIds: List<String>,
        contractId: String,
        purposes: List<Int>,
        documentTypeName: String? = null,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.identitiesFetchContractKeys(
                sdk.handle,
                identityIds.joinToString(","),
                contractId,
                documentTypeName,
                purposes.joinToString(","),
            )
        }
    }
}

/**
 * Platform address queries — mirrors Swift's `sdk.addresses`. Inputs are
 * addresses in storage form, of any type: the type byte then the hash, 21
 * bytes for P2PKH or P2SH and 33 for P2PQKH or P2PQSH, matching Swift's
 * `getInfo(addressBytes:)`. Rust decodes them and refuses a malformed one.
 * [PlatformAddressText.storageBytes] turns a bech32m string of any type into
 * those bytes.
 */
class Addresses internal constructor(private val sdk: Sdk) {

    /**
     * Fetch a single address's balance + nonce as a JSON object
     * `{"addressHex":..,"nonce":..,"balance":..,"found":..}`, or null.
     * [address] is its storage bytes, of any type.
     */
    suspend fun fetchInfo(address: ByteArray): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.addressFetchInfo(sdk.handle, address) }
    }

    /**
     * Fetch balance + nonce for many addresses as a JSON array, in input
     * order. [addresses] are storage bytes of any type, and may mix 21- and
     * 33-byte addresses. Empty input short-circuits to `"[]"`. Port of Swift's
     * `Addresses.getInfos(addressesBytesList:)`.
     */
    suspend fun fetchInfos(addresses: List<ByteArray>): String? = sdk.queryGate.op {
        if (addresses.isEmpty()) return@op "[]"
        val rows = encodeAddressRows(addresses)
        mapNativeErrors { QueriesNative.addressesFetchInfosRows(sdk.handle, rows) }
    }

    /**
     * The public keys [addresses] (storage bytes of any type) have stored, verified against a
     * proof: one entry per distinct address, in Rust's order. Port of Swift's
     * `Addresses.getPublicKeys(addressesBytesList:)` (`Address/AddressPublicKeys.swift`).
     *
     * [addresses] must not be empty: the request is always proved, and a node refuses a proved
     * request without addresses, so an empty list throws that error instead of returning an
     * empty list as [fetchInfos] does. Also throws for a malformed address, for more addresses
     * than a node answers in one request, and on a network below protocol version 16.
     */
    suspend fun fetchPublicKeys(addresses: List<ByteArray>): List<AddressPublicKeyEntry> = sdk.queryGate.op {
        val rows = encodeAddressRows(addresses)
        decodeAddressPublicKeys(mapNativeErrors { AddressPublicKeysNative.fetchPublicKeys(sdk.handle, rows) })
    }
}

/**
 * Read-only contested-resource and voting queries — mirrors the iOS query
 * catalog (`getContestedResources`, vote state, voters, identity votes,
 * vote polls by end date). Casting a vote is a state transition owned by a
 * sibling module, not this class.
 */
class Voting internal constructor(private val sdk: Sdk) {

    /**
     * Load the masternode [wireOrderProTxHash] for voting, with the voting key of
     * [votingAddress] when one is given (`dash_sdk_masternode_load_for_voting`, rs-sdk's
     * `load_masternode_for_voting`, which holds the rule): its owner identity when Platform
     * holds one, or else, for a masternode without an owner identity (a shared masternode),
     * its voter identity when Platform proves the owner absent and the voter holding the
     * enabled voting key. Port of Swift `SDK.loadMasternodeForVoting(proTxHash:votingAddress:)`
     * (`SDK+MasternodeVotingLoad.swift`).
     *
     * @param wireOrderProTxHash the masternode's 32-byte pro_tx_hash in **wire order**.
     * @throws DashSdkError when nothing is proved (the owner identity, or the voter identity
     *   after a proved-absent owner, could not be fetched), and
     *   [DashSdkError.InvalidParameter] for a value of the wrong length.
     */
    suspend fun loadMasternodeForVoting(
        wireOrderProTxHash: ByteArray,
        votingAddress: org.dashfoundation.dashsdk.voting.MasternodeVotingKeyAddress?,
    ): org.dashfoundation.dashsdk.voting.MasternodeVotingLoad {
        if (wireOrderProTxHash.size != 32) {
            throw DashSdkError.InvalidParameter("proTxHash must be exactly 32 bytes")
        }
        return sdk.queryGate.op {
            org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheckCodec.decodeLoad(
                mapNativeErrors {
                    org.dashfoundation.dashsdk.ffi.MasternodeVotingKeyNative.loadForVoting(
                        sdk.handle,
                        wireOrderProTxHash,
                        votingAddress?.bytes,
                    )
                },
                votingAddress,
            )
        }
    }

    /**
     * Whether the voting key with [votingAddress] can vote for the masternode
     * [wireOrderProTxHash], as Platform's state proves it
     * (`dash_sdk_masternode_check_voting_key`, rs-sdk's `check_masternode_voting_key`). Port of
     * Swift `SDK.checkMasternodeVotingKey(proTxHash:votingAddress:)`
     * (`SDK+MasternodeVotingKeyCheck.swift`).
     *
     * One proof-verified fetch of the masternode's voter identity; no Core or SPV sync. A
     * failed fetch is [org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheck.Undetermined],
     * not a throw. A masternode registered, or a voting key changed, in the last few blocks
     * reads as Invalid until Platform processes the masternode list update.
     *
     * @param wireOrderProTxHash the masternode's 32-byte pro_tx_hash in **wire order**, as the
     *   vote calls take it, not the byte order of the hex Core displays.
     * @throws DashSdkError.InvalidParameter for a value of the wrong length.
     */
    suspend fun checkMasternodeVotingKey(
        wireOrderProTxHash: ByteArray,
        votingAddress: org.dashfoundation.dashsdk.voting.MasternodeVotingKeyAddress,
    ): org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheck {
        if (wireOrderProTxHash.size != 32) {
            throw DashSdkError.InvalidParameter("proTxHash must be exactly 32 bytes")
        }
        return sdk.queryGate.op {
            org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheckCodec.decodeCheck(
                mapNativeErrors {
                    org.dashfoundation.dashsdk.ffi.MasternodeVotingKeyNative.checkVotingKey(
                        sdk.handle,
                        wireOrderProTxHash,
                        votingAddress.bytes,
                    )
                },
            )
        }
    }

    /**
     * Contested resources for a contract/document-type/index. The index-value
     * JSON bounds ([startIndexValuesJson], [endIndexValuesJson], each a JSON
     * array of strings) and [orderAscending] mirror the iOS catalog. Returns
     * JSON, or null.
     *
     * Index values are strings the FFI reads in this order: a value starting
     * with a backslash (`\`) is text with that one backslash removed; else a
     * `0x`-prefixed value is hex bytes; else the value is text. Encode text
     * with [ContestedIndexValue.text] (a DPNS label normalized to `0xf0rd`
     * must be sent as `\0xf0rd`) and bytes with [ContestedIndexValue.bytes].
     * In the JSON array the backslash is itself escaped:
     * `["dash", "\\0xf0rd"]`.
     *
     * Each returned resource carries `id` and `index_values`, already encoded
     * this way (see [ContestedIndexValue] for when they can be passed back
     * unchanged).
     */
    suspend fun contestedResources(
        contractId: String,
        documentTypeName: String,
        indexName: String,
        startIndexValuesJson: String? = null,
        endIndexValuesJson: String? = null,
        count: Int = 0,
        orderAscending: Boolean = true,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.contestedResourcesGet(
                sdk.handle,
                contractId,
                documentTypeName,
                indexName,
                startIndexValuesJson,
                endIndexValuesJson,
                count,
                orderAscending,
            )
        }
    }

    /**
     * Vote state (contenders + tallies) for a contested resource.
     * [indexValuesJson] is a JSON array of the index path values;
     * [resultType] is the u8 enum discriminant. Returns JSON, or null.
     *
     * Every JSON field except `contenders` may be absent, so read each as
     * optional, not as zero: a contender's `vote_count` is left out when its
     * tally was not read (documents-only result type); `abstain_vote_tally`
     * and `lock_vote_tally` are left out when not returned; `winner_info`
     * (with `block_info`) is present only once the poll has ended.
     *
     * Index values are strings the FFI reads in this order: a value starting
     * with a backslash (`\`) is text with that one backslash removed; else a
     * `0x`-prefixed value is hex bytes; else the value is text. Encode text
     * with [ContestedIndexValue.text] (a DPNS label normalized to `0xf0rd`
     * must be sent as `\0xf0rd`) and bytes with [ContestedIndexValue.bytes].
     * In the JSON array the backslash is itself escaped:
     * `["dash", "\\0xf0rd"]`.
     */
    suspend fun contestedResourceVoteState(
        contractId: String,
        documentTypeName: String,
        indexName: String,
        indexValuesJson: String,
        resultType: Int,
        allowIncludeLockedAndAbstaining: Boolean = true,
        count: Int = 0,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.contestedResourceVoteState(
                sdk.handle,
                contractId,
                documentTypeName,
                indexName,
                indexValuesJson,
                resultType,
                allowIncludeLockedAndAbstaining,
                count,
            )
        }
    }

    /**
     * Voters who voted for a specific contestant, as JSON, or null.
     * [indexValuesJson] is a JSON array of the index path values.
     *
     * Index values are strings the FFI reads in this order: a value starting
     * with a backslash (`\`) is text with that one backslash removed; else a
     * `0x`-prefixed value is hex bytes; else the value is text. Encode text
     * with [ContestedIndexValue.text] (a DPNS label normalized to `0xf0rd`
     * must be sent as `\0xf0rd`) and bytes with [ContestedIndexValue.bytes].
     * In the JSON array the backslash is itself escaped:
     * `["dash", "\\0xf0rd"]`.
     */
    suspend fun contestedResourceVotersForIdentity(
        contractId: String,
        documentTypeName: String,
        indexName: String,
        indexValuesJson: String,
        contestantId: String,
        count: Int = 0,
        orderAscending: Boolean = true,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.contestedResourceVotersForIdentity(
                sdk.handle,
                contractId,
                documentTypeName,
                indexName,
                indexValuesJson,
                contestantId,
                count,
                orderAscending,
            )
        }
    }

    /**
     * One page of the contested-resource votes cast by an identity, as JSON, or null.
     * Each vote carries `vote_poll_id`, `resource_vote_choice` and `vote_count`, the
     * number of times the identity has voted on that vote poll. The votes come in the
     * order of their vote poll ids: to read the next page, pass the last vote's
     * `vote_poll_id` as [startAfter].
     */
    suspend fun contestedResourceIdentityVotes(
        identityId: String,
        limit: Int = 0,
        startAfter: String? = null,
        orderAscending: Boolean = true,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.contestedResourceIdentityVotes(
                sdk.handle, identityId, limit, startAfter, orderAscending,
            )
        }
    }

    /**
     * Vote polls whose end date falls in `[startTimeMs, endTimeMs]` (bounds
     * inclusive per the `*Included` flags). Returns JSON, or null.
     *
     * To read the next page, pass the `timestamp` of the last entry as [startTimeMs]
     * (as [endTimeMs] when [ascending] is false). Keep that bound included and skip the
     * polls you already have: [limit] counts polls, so a page can end between two polls
     * with the same end time, and excluding the bound would miss the rest of them. If a
     * full page holds a single end time, ask again with a larger [limit]. A node takes no
     * more than its own cap, 100 by default: polls beyond that with one end time can not be
     * read this way.
     */
    suspend fun votePollsByEndDate(
        startTimeMs: Long = 0,
        startTimeIncluded: Boolean = true,
        endTimeMs: Long = 0,
        endTimeIncluded: Boolean = true,
        limit: Int = 0,
        ascending: Boolean = true,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.votingVotePollsByEndDate(
                sdk.handle,
                startTimeMs,
                startTimeIncluded,
                endTimeMs,
                endTimeIncluded,
                limit,
                ascending,
            )
        }
    }
}

/** Evonode proposed-epoch-block queries — mirrors the iOS catalog. */
class Evonodes internal constructor(private val sdk: Sdk) {

    /**
     * Proposed-block counts for [epoch] by pro-tx-hash list. [idsJson] is a
     * JSON array of pro-tx-hash strings. Epoch 0 is the first epoch; for the
     * running one take `index` from [SystemQueries.currentEpoch]. Returns
     * JSON, or null.
     */
    suspend fun proposedEpochBlocksByIds(epoch: Int, idsJson: String): String? =
        sdk.queryGate.op {
            mapNativeErrors {
                QueriesNative.evonodeProposedEpochBlocksByIds(sdk.handle, epoch, idsJson)
            }
        }

    /**
     * Proposed-block counts for [epoch], paginated by range.
     * [startAfter]/[startAt] (pro-tx-hash) may be null. Epoch 0 is the first
     * epoch, as in [proposedEpochBlocksByIds]. Returns JSON, or null.
     */
    suspend fun proposedEpochBlocksByRange(
        epoch: Int,
        limit: Int = 0,
        startAfter: String? = null,
        startAt: String? = null,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.evonodeProposedEpochBlocksByRange(
                sdk.handle, epoch, limit, startAfter, startAt,
            )
        }
    }
}

/**
 * System / protocol / epoch queries — GroveDB path elements, prefunded
 * balances, total credits, quorums, epochs, protocol-version upgrade state.
 */
class SystemQueries internal constructor(private val sdk: Sdk) {

    /**
     * GroveDB path-elements query. [pathJson] is a JSON array of the path
     * segments and [keysJson] a JSON array of the keys to read under it, each
     * string hex bytes or plain text. Both are needed: the read names its
     * keys and cannot list a subtree. Returns a JSON array of elements, or
     * null. Backs the iOS `GroveDBPathElementsView`.
     */
    suspend fun groveDbPathElements(pathJson: String, keysJson: String): String? =
        sdk.queryGate.op {
            mapNativeErrors { QueriesNative.systemGetPathElements(sdk.handle, pathJson, keysJson) }
        }

    /** Prefunded specialized balance for a base58 [id], as JSON, or null. */
    suspend fun prefundedSpecializedBalance(id: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.systemGetPrefundedSpecializedBalance(sdk.handle, id) }
    }

    /** Total credits currently in Platform, or null. */
    suspend fun totalCreditsInPlatform(): Long? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.systemGetTotalCreditsInPlatform(sdk.handle) }
            ?.toLongOrNull()
    }

    /** Current quorums info as a JSON array, or null. */
    suspend fun currentQuorumsInfo(): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.systemGetCurrentQuorumsInfo(sdk.handle) }
    }

    /**
     * Epochs info as a JSON array. [startEpoch] (decimal string) may be null,
     * which starts from epoch 0 when [ascending] (not from the current epoch,
     * which an unbounded descending proved query cannot read: use
     * [currentEpoch]). [count] 0 (the default) asks for the SDK's default
     * page of 100 epochs, as Swift's nil count does; the node refuses a
     * proved read of 0, so the native layer reads 0 as no count given.
     * Returns JSON, or null.
     */
    suspend fun epochsInfo(
        startEpoch: String? = null,
        count: Int = 0,
        ascending: Boolean = true,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.systemGetEpochsInfo(sdk.handle, startEpoch, count, ascending)
        }
    }

    /**
     * The current (newest started) epoch, read with proofs — port of Swift `SDK.getCurrentEpoch()`
     * (`FFI/PlatformQueryExtensions.swift`), over `dash_sdk_system_get_current_epoch`. A JSON
     * object with the keys [epochsInfo] writes per epoch: `index`, `first_block_time`,
     * `first_block_height`, `first_core_block_height`, `fee_multiplier_permille` and
     * `protocol_version`.
     *
     * Returns null when Platform has no epoch yet (Swift throws there). Throws when the read
     * fails, so a caller can tell "the network is at this version" from "nobody answered",
     * which [refreshProtocolVersion] cannot: it returns the version it already had when its
     * read fails.
     */
    suspend fun currentEpoch(): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.systemGetCurrentEpoch(sdk.handle) }
    }

    /**
     * Refresh the SDK's protocol version from the connected network — port of
     * iOS `SDK.refreshProtocolVersion`. Drives a proven `getEpochsInfo` query
     * and ratchets the SDK's auto-detected version up to the network's; the
     * result propagates to every clone of the underlying `Sdk` (including a
     * `PlatformWalletManager`'s), so fee-sensitive flows pick it up. Call on
     * app start and after every network switch. Returns the version after the
     * (possible) ratchet, or null.
     */
    suspend fun refreshProtocolVersion(): Int? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.refreshProtocolVersion(sdk.handle) }?.toIntOrNull()
    }

    /** Protocol-version upgrade state (per-version tallies) as JSON, or null. */
    suspend fun protocolVersionUpgradeState(): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.protocolVersionUpgradeState(sdk.handle) }
    }

    /**
     * Protocol-version upgrade vote status by evonode. [startProTxHash] may
     * be null. [count] 0 (the default) asks for the SDK's default page of 100
     * entries, as Swift's nil count does; the node refuses a count of 0, so
     * the native layer reads 0 as no count given. Returns JSON, or null.
     */
    suspend fun protocolVersionUpgradeVoteStatus(
        startProTxHash: String? = null,
        count: Int = 0,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.protocolVersionUpgradeVoteStatus(sdk.handle, startProTxHash, count)
        }
    }
}

/** Group (multi-party control) read queries — mirrors the iOS catalog. */
// `sdk` is internal for the calls kept in `TokenGroupQueries.kt`.
class Groups internal constructor(internal val sdk: Sdk) {

    /** Group info (required power + members) at a position, as JSON, or null. */
    suspend fun info(contractId: String, groupContractPosition: Int): String? =
        sdk.queryGate.op {
            mapNativeErrors {
                QueriesNative.groupGetInfo(sdk.handle, contractId, groupContractPosition)
            }
        }

    /**
     * The owner, admins, name and description of the contract group [contractGroupId]
     * (base58), read with a proof (`dash_sdk_contract_group_get_info`) — port of Swift
     * `SDK.getContractGroupInfo` (`FFI/PlatformQueryExtensions.swift`).
     *
     * Not [info]: that is a token group's required power and members at a contract position.
     *
     * Returns null when the proof shows no such group (Swift throws `SDKError.notFound`).
     * Throws when the group was not read: a malformed id as [DashSdkError.InvalidParameter]
     * before anything is sent, a failed fetch as the SDK's error, and an answer that does not
     * decode as [DashSdkError.SerializationError]. Keep the two apart: a group that could not
     * be read is not a group that does not exist.
     */
    suspend fun contractGroupInfo(contractGroupId: String): ContractGroupInfo? =
        sdk.queryGate.op {
            ContractGroupInfo.decode(
                mapNativeErrors { QueriesNative.contractGroupGetInfo(sdk.handle, contractGroupId) },
            )
        }

    /**
     * Group actions at a position filtered by [status] (u8 enum discriminant).
     * [startAtActionId] may be null; [startAtActionIdIncluded] says whether
     * that action belongs to the page (`false` reads the page after it), as
     * Swift's `startActionIdIncluded` does. A position, status or limit that
     * does not fit the FFI's width throws. Returns JSON, or null.
     */
    suspend fun actions(
        contractId: String,
        groupContractPosition: Int,
        status: Int,
        startAtActionId: String? = null,
        limit: Int = 0,
        startAtActionIdIncluded: Boolean = true,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.groupGetActions(
                sdk.handle, contractId, groupContractPosition, status, startAtActionId,
                startAtActionIdIncluded, limit,
            )
        }
    }

    /** Signers of a specific group action, as JSON, or null. */
    suspend fun actionSigners(
        contractId: String,
        groupContractPosition: Int,
        status: Int,
        actionId: String,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.groupGetActionSigners(
                sdk.handle, contractId, groupContractPosition, status, actionId,
            )
        }
    }
}

class Dpns internal constructor(private val sdk: Sdk) {

    /** Resolve a DPNS name to its record (JSON), or null if unregistered. */
    suspend fun resolve(name: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.dpnsResolve(sdk.handle, name) }
    }

    /** Check label availability; returns the JSON availability object. */
    suspend fun checkAvailability(label: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.dpnsCheckAvailability(sdk.handle, label) }
    }

    /**
     * Homograph-normalize a DPNS label (`oxford` -> `0xf0rd`), the form
     * Platform indexes names and contests under. Computed by Rust
     * (`dash_sdk_dpns_normalize_username`); no network call.
     */
    fun normalizeLabel(label: String): String = mapNativeErrors {
        checkNotNull(QueriesNative.dpnsNormalizeUsername(label)) {
            "DPNS label normalization returned no value"
        }
    }

    /** Usernames owned by an identity (JSON array). */
    suspend fun usernames(identityId: String, limit: Int = 0): String? =
        sdk.queryGate.op {
            mapNativeErrors { QueriesNative.dpnsGetUsernames(sdk.handle, identityId, limit) }
        }

    /** Search names by prefix (JSON array). */
    suspend fun search(prefix: String, limit: Int = 0): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.dpnsSearch(sdk.handle, prefix, limit) }
    }

    /**
     * The fund, in credits, a registration of [name] pays to join the name's
     * contest now, or null when the name joins no contest (it is not
     * contested, or empty). Port of Swift `SDK.dpnsContestFundToJoin(name:)`
     * (`SDK+DPNSContests.swift`).
     *
     * Rust decides whether the name is contested and what its contest costs
     * (`Sdk::dpns_contest_fund_to_join`, one proved request for the DPNS
     * contract and one per 100 contenders), through
     * `dash_sdk_dpns_get_contest_fund_to_join`. It is what
     * `IdentityRegistration.registerDpnsName` charges when its
     * `maxContestFund` is null; pass the value read here as `maxContestFund`
     * to pay no more than the figure shown. A registration signed later may
     * need more: the contest grows.
     *
     * @param name a label or a full name, in any case (`"alice"`,
     *   `"Alice.DASH"`); Rust strips the `.dash` suffix and normalizes it.
     */
    suspend fun contestFundToJoin(name: String): Long? = sdk.queryGate.op {
        DpnsContestCodec.contestFund(
            mapNativeErrors { DpnsContestsNative.contestFundToJoin(sdk.handle, name) },
        )
    }

    /**
     * The contested DPNS usernames: the normalized labels with a contest on
     * record, in ascending order. Rust reads them in pages until [limit]
     * labels are read or none are left. Port of Swift
     * `SDK.dpnsGetAllContestedUsernames(limit:startAfter:)`.
     *
     * @param limit the most labels; 0 returns every label. A negative value
     *   is refused.
     * @param startAfter a normalized label to list after (exclusive), or null
     *   to start from the first.
     */
    suspend fun allContestedUsernames(limit: Int = 0, startAfter: String? = null): List<String> =
        sdk.queryGate.op {
            DpnsContestCodec.labels(
                mapNativeErrors { DpnsContestsNative.allContestedUsernames(sdk.handle, limit, startAfter) },
            )
        }

    /**
     * The vote state of the contest for the DPNS username [name], as the JSON
     * object Rust writes (`dash_sdk_dpns_get_contested_vote_state`):
     * `{"winner"?, "blockInfo"?, "contenders": [{"identifier", "votes",
     * "voteCount"?}], "abstainVotes"?, "lockVotes"?}`. `blockInfo`
     * (`{"height", "coreHeight", "timeMs"}`) and `winner` are present once the
     * contest ended. Port of Swift `SDK.dpnsGetContestedVoteState(name:limit:)`,
     * which returns the same object parsed.
     *
     * @param name a label or a full name in any case; Rust normalizes it.
     * @param limit the most contenders returned; 0 returns every contender.
     *   The Swift SDK's default, 100, is kept.
     */
    suspend fun contestedVoteState(name: String, limit: Int = 100): String = sdk.queryGate.op {
        mapNativeErrors { DpnsContestsNative.contestedVoteState(sdk.handle, name, limit) }
    }

    /**
     * The masternodes that voted for [contestantId] (base58) in the contest
     * for the DPNS username [name], as the JSON array Rust writes
     * (`dash_sdk_dpns_get_contested_voters_for_identity`): `[{"voter_id":
     * base58}]` in voter id order. Port of Swift
     * `SDK.dpnsGetContestedVotersForIdentity(name:contestantId:limit:)`.
     *
     * Live contests only: a contest that has ended is Rust's error, never
     * `[]`. `[]` means no live voter entries were found; the contest or the
     * contestant may not exist.
     *
     * @param limit the most voters; 0 (the Swift SDK's default) returns every
     *   voter, read in pages by Rust.
     */
    suspend fun contestedVotersForIdentity(name: String, contestantId: String, limit: Int = 0): String =
        sdk.queryGate.op {
            mapNativeErrors {
                DpnsContestsNative.contestedVotersForIdentity(sdk.handle, name, contestantId, limit)
            }
        }
}

// `sdk` is internal for the calls kept in `TokenGroupQueries.kt`.
class TokenQueries internal constructor(internal val sdk: Sdk) {

    /**
     * Canonical base58 token id for a contract id + token position. Pure
     * computation — no network. Returns null on a malformed contract id.
     * Mirrors Swift's `calculateTokenId(contractId:position:)`.
     */
    suspend fun calculateTokenId(contractId: String, position: Int): String? =
        sdk.queryGate.op {
            require(position in 0..0xFFFF) { "position must be in 0..65535, got $position" }
            mapNativeErrors { QueriesNative.calculateTokenId(contractId, position) }
        }

    /**
     * Identity token balances as JSON `{"<base58Id>": <u64>, ...}`.
     * [tokenIds] are base58 token ids. Null if the query fails.
     */
    suspend fun identityTokenBalances(
        identityId: String,
        tokenIds: List<String>,
    ): String? = sdk.queryGate.op {
        if (tokenIds.isEmpty()) return@op null
        mapNativeErrors {
            QueriesNative.identityFetchTokenBalances(
                sdk.handle, identityId, tokenIds.joinToString(","),
            )
        }
    }

    /**
     * On-chain token statuses as JSON `{"<base58Id>": {"paused": bool}, ...}`.
     * [tokenIds] are base58 token ids. Null if the query fails.
     */
    suspend fun statuses(tokenIds: List<String>): String? = sdk.queryGate.op {
        if (tokenIds.isEmpty()) return@op null
        mapNativeErrors { QueriesNative.tokenGetStatuses(sdk.handle, tokenIds.joinToString(",")) }
    }

    /**
     * Data-contract locator for a single base58 [tokenId] as JSON
     * `{"contract_id": "<base58>", "token_contract_position": <u16>}`, or
     * null if the token is unknown.
     */
    suspend fun contractInfo(tokenId: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.tokenGetContractInfo(sdk.handle, tokenId) }
    }

    /** A token's total supply, or null. */
    suspend fun totalSupply(tokenId: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.tokenGetTotalSupply(sdk.handle, tokenId) }
    }

    /**
     * An identity's last perpetual-distribution claim for a token, as JSON,
     * or null.
     */
    suspend fun perpetualDistributionLastClaim(
        tokenId: String,
        identityId: String,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.tokenGetPerpetualDistributionLastClaim(sdk.handle, tokenId, identityId)
        }
    }

    /**
     * Direct-purchase prices for [tokenIds] (base58) as JSON, or null. Empty
     * input short-circuits to null.
     */
    suspend fun directPurchasePrices(tokenIds: List<String>): String? =
        sdk.queryGate.op {
            if (tokenIds.isEmpty()) return@op null
            mapNativeErrors {
                QueriesNative.tokenGetDirectPurchasePrices(sdk.handle, tokenIds.joinToString(","))
            }
        }

    /**
     * Pre-programmed distributions for a token, paginated. [startTimeMs] is
     * Unix milliseconds over the full `u64` range, as Swift's `UInt64`
     * (0 is no start point). [startRecipient] (base58) may be null. Returns
     * JSON, or null.
     */
    suspend fun preProgrammedDistributions(
        tokenId: String,
        startTimeMs: ULong = 0u,
        startRecipient: String? = null,
        startRecipientIncluded: Boolean = true,
        limit: Int = 0,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.tokenGetPreProgrammedDistributions(
                sdk.handle,
                tokenId,
                startTimeMs.toLong(),
                startRecipient,
                startRecipientIncluded,
                limit,
            )
        }
    }
}

class Contracts internal constructor(private val sdk: Sdk) {

    /** Fetch a data contract as JSON, or null if it doesn't exist. */
    suspend fun fetchJson(contractId: String): String? = sdk.queryGate.op {
        mapNativeErrors { QueriesNative.dataContractFetchJson(sdk.handle, contractId) }
    }

    /**
     * One page of every data contract on Platform, in ascending contract id order,
     * as a JSON array of `{"id", "dataContract"}` objects. Pass the last `id` as
     * [startAfter] for the next page; [limit] 0 means 100. With [idsOnly] the
     * `dataContract` fields are null. Returns null on failure.
     */
    suspend fun fetchByRange(
        limit: Int = 0,
        startAfter: String? = null,
        startAt: String? = null,
        idsOnly: Boolean = false,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.dataContractsFetchByRange(
                sdk.handle, limit, startAfter, startAt, idsOnly,
            )
        }
    }

    /**
     * The history of the keep-history contract [contractId] (base58), as the
     * JSON text of its entries array: the newest [limit] versions stored after
     * [startAtMs], listed oldest first, `[{"time_ms", "version", "contract":
     * {"id", "owner_id"}}]`, read with proofs. `time_ms` is when that version
     * was stored (milliseconds since the Unix epoch) and `version` is the
     * contract's version. Port of Swift's
     * `SDK.dataContractGetHistory(id:limit:offset:startAtMs:)`
     * (`PlatformQueryExtensions.swift`), with the same defaults: a null
     * [limit] leaves the count to Platform (10, also the most it accepts), a
     * null [startAtMs] is 0 (no time filter). [offset] must be null or 0: the
     * read asks for proofs, and Platform refuses an offset on a proved read.
     * Returns `[]` for a verified empty history, for example of a contract
     * that does not keep history; a failed read throws.
     */
    suspend fun fetchHistory(
        contractId: String,
        limit: UInt? = null,
        offset: UInt? = null,
        startAtMs: ULong? = null,
    ): String = sdk.queryGate.op {
        val json = mapNativeErrors {
            ContractQueriesNative.dataContractFetchHistory(
                sdk.handle,
                contractId,
                (limit ?: 0u).toLong(),
                (offset ?: 0u).toLong(),
                (startAtMs ?: 0uL).toLong(),
            )
        }
        ContractQueriesJson.historyEntries(json)
    }

    /**
     * The contracts [contractIds] (base58), fetched with proofs in one
     * request: each id Platform answered for, in the answer's order, mapped
     * to its contract JSON (the shape [fetchJson] returns), or to null when
     * Platform proved it absent. The request fails as a whole: one error
     * throws for every id. Kotlin counterpart of Swift's
     * `SDK.dataContractGetMultiple(ids:)`, over the same C function.
     */
    suspend fun fetchMany(contractIds: List<String>): Map<String, String?> = sdk.queryGate.op {
        val json = mapNativeErrors {
            ContractQueriesNative.dataContractsFetchMany(sdk.handle, contractIds.toTypedArray())
        }
        ContractQueriesJson.contracts(json)
    }

    /**
     * Fetch a data contract with both its JSON form and its canonical
     * serialized bytes in a single round-trip, or null if not found.
     * Mirrors Swift's `dataContractGetWithSerialization`.
     */
    suspend fun fetchWithSerialization(contractId: String): ContractWithSerialization? =
        sdk.queryGate.op {
            val payload = mapNativeErrors {
                QueriesNative.dataContractFetchWithSerialization(sdk.handle, contractId)
            } ?: return@op null
            val json = payload.getOrNull(0) as? String ?: return@op null
            val serialization = payload.getOrNull(1) as? ByteArray
            ContractWithSerialization(json = json, binarySerialization = serialization)
        }

    /**
     * Fetch a contract as a native handle for document queries. The handle
     * must be [DataContractRef.close]d; prefer `use {}`.
     */
    suspend fun fetch(contractId: String): DataContractRef = sdk.queryGate.op {
        val handle = mapNativeErrors { QueriesNative.dataContractFetch(sdk.handle, contractId) }
        DataContractRef(handle)
    }

    /**
     * Pre-load known contracts into the SDK's context provider so proof
     * verification resolves them without a network fetch — mirrors
     * Swift's `SDK.loadKnownContracts`. Each pair is
     * `(base58ContractId, versionedBinarySerialization)`; the second element
     * must be the contract's versioned binary serialization (what
     * `DataContract.versionedDeserialize` expects), NOT its JSON. Entries with
     * an empty id or empty bytes are skipped; empty input short-circuits.
     * A provider that keeps no contracts ignores them, and one that holds a
     * newer version of a contract keeps that.
     *
     * Rust reads a contract at this SDK's protocol version or, when that
     * version cannot, at the first later one that can. Contracts stored on an
     * earlier run therefore load before the SDK has learned its network's
     * version. Load them again after `sdk.system.refreshProtocolVersion()`, so
     * they are read as that version reads them.
     *
     * Throws when a contract cannot be read: the message names each such
     * contract with the reason, and every other one is loaded all the same.
     */
    suspend fun loadKnownContracts(contracts: List<Pair<String, ByteArray>>) =
        sdk.queryGate.op {
            val filtered = contracts.filter { it.first.isNotEmpty() && it.second.isNotEmpty() }
            if (filtered.isEmpty()) return@op
            mapNativeErrors {
                QueriesNative.addKnownContracts(
                    sdk.handle,
                    filtered.joinToString(",") { it.first },
                    filtered.map { it.second }.toTypedArray(),
                )
            }
        }

    /**
     * The `propertyConstraints` rules (protocol version 14) of [documentType],
     * in name order (the order consensus checks them in). Empty for a type
     * declaring none, and for every type while this SDK's protocol version is
     * below 14. Port of Swift's `SDK.documentPropertyConstraints`.
     *
     * Each rule lists the properties it reads and how
     * ([DocumentPropertyConstraint.reads]), whether it reads the owner
     * ([DocumentPropertyConstraint.readsOwner]), the system times, heights
     * and revisions it reads ([DocumentPropertyConstraint.readsSystem]),
     * whether it reads the stored version of the document through `$old.`
     * ([DocumentPropertyConstraint.readsStored]), the `countOf` and `sumOf`
     * totals it reads ([DocumentPropertyConstraint.readsTotals]) and the values
     * it reads of referenced documents ([DocumentPropertyConstraint.readsReferenced]).
     *
     * [serializedContract] is the contract's platform serialization, the bytes
     * kept beside a fetched contract ([ContractWithSerialization.binarySerialization],
     * `DataContractEntity.binarySerialization`). Rust reads it at this SDK's
     * protocol version; no network call.
     *
     * @throws DashSdkError.NotFound for a document type the contract does not declare.
     * @throws DashSdkError.SerializationError for bytes that are not a contract.
     * @throws DashSdkError.InvalidParameter for empty contract bytes.
     */
    suspend fun propertyConstraints(
        serializedContract: ByteArray,
        documentType: String,
    ): List<DocumentPropertyConstraint> = sdk.queryGate.op {
        val json = mapNativeErrors {
            QueriesNative.dataContractGetPropertyConstraints(
                sdk.handle,
                serializedContract,
                documentType,
            )
        } ?: throw DashSdkError.InternalError("No propertyConstraints rules returned")
        DocumentPropertyConstraint.listFromJson(json)
    }

    /**
     * The first `propertyConstraints` rule a document to create would break,
     * or `null` when it meets them all (always so while this SDK's protocol
     * version is below 14). Port of Swift's
     * `SDK.checkDocumentPropertyConstraints`.
     *
     * [propertiesJson] is the properties JSON the document would be created
     * with (what `DocumentTransactions.create` takes) and [ownerId] the 32-byte
     * identity that would own it, which `$ownerId` reads. Rust builds the
     * document the create path builds and judges it with the check consensus
     * runs; nothing but the rules is checked. A create has no stored version,
     * so a rule reading one through `$old.`
     * ([DocumentPropertyConstraint.readsStored]) is judged as consensus judges
     * it on a create, every such read absent (a stored time, height or
     * revision reads 0), and `$revision` reads 1, the revision a created
     * document starts at. The device clock stands in for the block time the
     * create records (`$createdAt`, `$updatedAt`, `$transferredAt`), so a
     * rule comparing one is judged as of now; a rule reading a block height
     * the create records (`$createdAtBlockHeight`, ..., without `$old.`) is
     * not judged, since the height is unknown until the block (a stored
     * height, `$old.$createdAtBlockHeight`, ..., reads 0 and is judged), nor
     * is a rule reading a
     * `countOf` or `sumOf` total ([DocumentPropertyConstraint.readsTotals]),
     * which the platform reads from state when the document is sent, nor one
     * reading a value of a referenced document
     * ([DocumentPropertyConstraint.readsReferenced]), which the platform reads
     * when it checks the reference; consensus may still refuse the document
     * for any of these. [serializedContract] is as for [propertyConstraints];
     * no network call.
     *
     * @throws DashSdkError.InvalidParameter for empty contract bytes, an owner
     *   id that is not 32 bytes, or properties that are not a JSON object.
     * @throws DashSdkError.NotFound for a document type the contract does not declare.
     * @throws DashSdkError.SerializationError for bytes that are not a contract.
     */
    suspend fun checkPropertyConstraints(
        serializedContract: ByteArray,
        documentType: String,
        propertiesJson: String,
        ownerId: ByteArray,
    ): PropertyConstraintViolation? = sdk.queryGate.op {
        val json = mapNativeErrors {
            QueriesNative.dataContractCheckPropertyConstraints(
                sdk.handle,
                serializedContract,
                documentType,
                propertiesJson,
                ownerId,
            )
        } ?: throw DashSdkError.InternalError("No propertyConstraints verdict returned")
        PropertyConstraintViolation.fromJson(json)
    }

    companion object {
        /**
         * [contractJson] (a contract as [fetchJson] and [fetchWithSerialization]
         * return it) with its property type shorthands (protocol version 14)
         * written in full: `"type": "identifier"` becomes the 32-byte identifier
         * byte array and `"type": "bytes", "size": n` a byte array of exactly n
         * bytes, in every document type schema (object members and typed array
         * `items` included) and in `schemaDefs`. Everything else comes back as
         * given. Rust expands them as Platform does when it parses the
         * contract; the contract itself is stored as sent, so keep [contractJson]
         * and read the schemas from this view. Needs no SDK; no network call.
         * Port of the expansion Swift's `DataContractParser` runs before parsing.
         *
         * @throws DashSdkError.InvalidParameter for text that is not a JSON object.
         */
        fun expandPropertyTypeShorthands(contractJson: String): String {
            NativeLoader.ensureLoaded()
            return mapNativeErrors {
                QueriesNative.dataContractJsonExpandPropertyTypeShorthands(contractJson)
            } ?: throw DashSdkError.InternalError("No contract JSON returned")
        }
    }
}

/**
 * A data contract fetched with both representations — port of the Swift
 * `dataContractGetWithSerialization` result. [json] is the contract's JSON
 * form; [binarySerialization] is its canonical serialized bytes (null when
 * the network omitted them).
 */
data class ContractWithSerialization(
    val json: String,
    val binarySerialization: ByteArray?,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is ContractWithSerialization) return false
        if (json != other.json) return false
        if (binarySerialization != null) {
            if (other.binarySerialization == null) return false
            if (!binarySerialization.contentEquals(other.binarySerialization)) return false
        } else if (other.binarySerialization != null) {
            return false
        }
        return true
    }

    override fun hashCode(): Int {
        var result = json.hashCode()
        result = 31 * result + (binarySerialization?.contentHashCode() ?: 0)
        return result
    }
}

/** Owned native data-contract handle. */
class DataContractRef internal constructor(handle: Long) : AutoCloseable {
    private val handleRef = AtomicLong(handle)
    private val cleanable = NativeCleaner.register(this, HandleCleanup(handleRef))

    internal val value: Long
        get() = handleRef.get().also { check(it != 0L) { "DataContractRef has been closed" } }

    /** Idempotent: destroys the handle exactly once, on [close] or the GC backstop. */
    override fun close() {
        cleanable.clean()
    }

    /** Runs on [NativeCleaner] or [close]; destroys the handle exactly once. */
    private class HandleCleanup(private val handleRef: AtomicLong) : Runnable {
        override fun run() {
            val h = handleRef.getAndSet(0)
            if (h != 0L) QueriesNative.dataContractDestroy(h)
        }
    }
}

/**
 * Unwrap the first document object from a `dash_sdk_document_search` response.
 *
 * The FFI returns a JSON object `{"documents":[ {...}, ... ],"total_count":N}`
 * (see `dash_sdk_document_search` in rs-sdk-ffi), so a single-document fetch
 * has to reach into `documents[0]`. Older builds returned a bare array
 * `[ {...} ]`, so that shape is still accepted defensively — mirroring
 * `DocumentsScreen.parseDocuments` in the example app.
 *
 * Returns the first document as a compact JSON object string, or null when the
 * response is blank, malformed, or carries no documents.
 */
internal fun unwrapFirstDocument(response: String?): String? {
    if (response.isNullOrBlank()) return null
    val root = runCatching { Json.parseToJsonElement(response) }.getOrNull() ?: return null
    val documents = when (root) {
        is JsonArray -> root
        is JsonObject -> root["documents"] as? JsonArray ?: return null
        else -> return null
    }
    val first = documents.firstOrNull() as? JsonObject ?: return null
    return first.toString()
}

class Documents internal constructor(private val sdk: Sdk) {

    /**
     * Fetch a single document by id as its JSON object, or null if not
     * found. Implemented over the bridged [search] with a `$id = documentId`
     * where clause (rs-sdk-ffi exposes single-document fetch only as an
     * opaque handle, which has no JSON serializer across the FFI). The
     * document id is base58, so it needs no JSON escaping. Returns the first
     * matching document object, unwrapped from the search response's
     * `documents` array (see [unwrapFirstDocument]), or null.
     */
    suspend fun fetch(
        contract: DataContractRef,
        documentType: String,
        documentId: String,
    ): String? = sdk.queryGate.op {
        val whereJson = """[{"field":"${'$'}id","operator":"=","value":"$documentId"}]"""
        val response = mapNativeErrors {
            QueriesNative.documentSearch(
                sdk.handle, contract.value, documentType, whereJson, null, 1, 0, null,
            )
        } ?: return@op null
        unwrapFirstDocument(response)
    }

    /**
     * Search documents; returns the JSON object
     * `{"documents":[…],"total_count":n}`. The first page of the
     * cursor-aware [search] overload, kept with its original parameters so
     * the JVM methods compiled callers link against (this descriptor and its
     * defaults bridge) stay in place.
     *
     * [startAt] is not implemented: any value above 0 is refused. Page with
     * the overload that takes `startAfter`.
     */
    suspend fun search(
        contract: DataContractRef,
        documentType: String,
        whereJson: String? = null,
        orderByJson: String? = null,
        limit: Int = 0,
        startAt: Int = 0,
    ): String? = search(contract, documentType, whereJson, orderByJson, limit, startAt, null)

    /**
     * Search documents; returns the JSON object
     * `{"documents":[…],"total_count":n}`.
     *
     * To page, pass the `${'$'}id` of the last document of the previous page
     * as [startAfter] (base58), with the same [whereJson], [orderByJson] and
     * [limit]. The next page starts after that document in the index's
     * order, so it resumes inside a run of documents that share the ordered
     * field's value (for example the same `${'$'}updatedAt`), which a
     * `>`/`>=` on that field cannot do. A page with fewer documents than
     * [limit] (100 when [limit] is 0) is the last one. [startAfter] null is
     * the first page.
     *
     * Drive places the cursor at the [startAfter] document's current stored
     * values. If that document changes on an ordered field between pages
     * (another device updates it, moving its `${'$'}updatedAt`), the next page
     * starts from its new position, without an error: moved forward, it
     * skips the documents in between; moved back, it repeats documents
     * already returned. If it is deleted, the search fails with "startAfter
     * document not found". Order by a field that never changes and that the
     * index supports, such as `${'$'}createdAt`, or restart from the first page
     * when the cursor is gone.
     *
     * Not with `containsAny` in [whereJson]: Drive refuses [startAfter] there,
     * and a document holding several of the elements is counted against
     * [limit] once per element but returned once, so a short page does not
     * mean the matches ran out. Page each element with `contains` instead,
     * and take the array out of [orderByJson]: Drive orders by a typed array
     * only under `containsAny`. Leave [orderByJson] unset to page in the
     * index's order, the only choice when the index ends at the array; to
     * sort, use a field the index has after the array, such as
     * `${'$'}createdAt`.
     *
     * [startAt] is not implemented: any value above 0 is refused. Use
     * [startAfter].
     *
     * A callable reference must name the overload it means by its type, for
     * example `val page: suspend (DataContractRef, String, String?, String?,
     * Int, Int, String?) -> String? = sdk.documents::search`; a bare
     * `sdk.documents::search` matches both overloads.
     */
    suspend fun search(
        contract: DataContractRef,
        documentType: String,
        whereJson: String? = null,
        orderByJson: String? = null,
        limit: Int = 0,
        startAt: Int = 0,
        startAfter: String?,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.documentSearch(
                sdk.handle, contract.value, documentType, whereJson, orderByJson, limit, startAt,
                startAfter,
            )
        }
    }

    /**
     * Read a page of a keep-history document's revision history with its
     * lifecycle block (see [DocumentLifecycle]); returns the JSON object
     * `{"entries":[{"time_ms","revision","document"}],"lifecycle":{…}}` or
     * null when the response is missing. [contractId] is base58 and is
     * resolved through the SDK's current context provider. Exactly one
     * [filter] applies; [limit] is at most ten, 0 for the default. Needs the
     * protocol-15 history layout: a page served from the earlier layout has no
     * lifecycle block and the FFI refuses it.
     */
    suspend fun history(
        contractId: String,
        documentType: String,
        documentId: String,
        filter: DocumentHistoryFilter = DocumentHistoryFilter.StartAtTime(0),
        limit: Int = 0,
    ): String? = sdk.queryGate.op {
        require(limit >= 0) { "limit must be non-negative, got $limit" }
        mapNativeErrors {
            QueriesNative.documentHistory(
                sdk.handle,
                contractId,
                documentType,
                documentId,
                filter.code,
                filter.timeMs,
                filter.revision,
                limit,
            )
        }
    }

    /**
     * Read where a keep-history document stands right now: its lifecycle
     * state and the exact number of revisions still retained. A current
     * observation, not the outcome of any particular transition. The wallet's
     * erase-and-observe operation returns its submission decision together
     * with the lifecycle observations before and after submission.
     */
    suspend fun lifecycle(
        contractId: String,
        documentType: String,
        documentId: String,
    ): DocumentLifecycle? =
        history(contractId, documentType, documentId, DocumentHistoryFilter.StartAtTime(0), 1)
            ?.let(DocumentLifecycle::fromHistoryJson)

    /**
     * Fetch a document together with the names of its properties whose values
     * Platform still has to draw at random (`sys.random`, protocol version
     * 17); returns the JSON object `{"document":{…},"pending":["rarity"]}`.
     * The document lacks these properties until the block after the one that
     * created it writes them, and one that lacks them later has lost them;
     * [waitForRandomValues] gives them earlier.
     * `document` is null if it does not exist. [contractId] is base58 and is
     * resolved through the SDK's current context provider. Mirrors Swift's
     * `SDK.documentGetPendingRandomValues` in `PlatformQueryExtensions.swift`.
     */
    suspend fun pendingRandomValues(
        contractId: String,
        documentType: String,
        documentId: String,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.documentPendingRandomValues(
                sdk.handle, contractId, documentType, documentId,
            )
        }
    }

    /**
     * Fetch a document with the values Platform draws for it at random
     * (`sys.random`, protocol version 17), as soon as they can be known,
     * which is before the next block writes them; returns the document's JSON
     * object. Values given early hold once the next block is committed, which
     * writes the same ones into the document, or none at all where it cannot.
     * Do not show them as final before that: get the document again once that
     * block is there and compare it. Call it as soon as the state transition
     * that creates the document was executed: asked later about one that lost
     * its values, it can only tell if the document says when it was created
     * (`${'$'}createdAt` or `${'$'}createdAtBlockHeight`). Fails when they cannot be read within
     * [timeoutMs], for example because the document does not exist, with
     * [org.dashfoundation.dashsdk.errors.DashSdkError.RandomValuesNotWritten]
     * when the document lost them, and when they are not
     * written yet and the network runs a protocol version newer than this SDK
     * knows. The native call cannot be interrupted, so cancelling the
     * coroutine does not cut it short, and closing the SDK waits for it.
     * Mirrors Swift's `SDK.documentWaitForRandomValues` in
     * `PlatformQueryExtensions.swift`.
     */
    suspend fun waitForRandomValues(
        contractId: String,
        documentType: String,
        documentId: String,
        timeoutMs: Long,
    ): String? = sdk.queryGate.op {
        require(timeoutMs >= 0) { "timeoutMs must be non-negative, got $timeoutMs" }
        mapNativeErrors {
            QueriesNative.documentWaitForRandomValues(
                sdk.handle, contractId, documentType, documentId, timeoutMs,
            )
        }
    }

    /** Count documents; returns the JSON count result. */
    suspend fun count(
        contract: DataContractRef,
        documentType: String,
        whereJson: String? = null,
        orderByJson: String? = null,
        groupByJson: String? = null,
        // -1 = server default (no cap). Drive rejects an explicit limit of 0
        // on aggregate queries ("zero-cap query is structurally meaningless"),
        // and these forms have no limit control, so default to the server cap.
        limit: Long = -1,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.documentCount(
                sdk.handle, contract.value, documentType, whereJson, orderByJson, groupByJson, limit,
            )
        }
    }

    /** Sum a numeric property; returns the JSON sum result. */
    suspend fun sum(
        contract: DataContractRef,
        documentType: String,
        property: String,
        whereJson: String? = null,
        orderByJson: String? = null,
        groupByJson: String? = null,
        // -1 = server default (no cap). Drive rejects an explicit limit of 0
        // on aggregate queries ("zero-cap query is structurally meaningless"),
        // and these forms have no limit control, so default to the server cap.
        limit: Long = -1,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.documentSum(
                sdk.handle, contract.value, documentType, property,
                whereJson, orderByJson, groupByJson, limit,
            )
        }
    }

    /** Average a numeric property; returns the JSON average result. */
    suspend fun average(
        contract: DataContractRef,
        documentType: String,
        property: String,
        whereJson: String? = null,
        orderByJson: String? = null,
        groupByJson: String? = null,
        // -1 = server default (no cap). Drive rejects an explicit limit of 0
        // on aggregate queries ("zero-cap query is structurally meaningless"),
        // and these forms have no limit control, so default to the server cap.
        limit: Long = -1,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            QueriesNative.documentAverage(
                sdk.handle, contract.value, documentType, property,
                whereJson, orderByJson, groupByJson, limit,
            )
        }
    }
}
