package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for read-only Platform queries — mirrors
 * `rs-unified-sdk-jni/src/queries.rs`. All payloads are JSON strings
 * produced by the Rust layer; parsing happens in the public wrappers.
 */
internal object QueriesNative {

    /** Identity as JSON, or null if it does not exist. */
    external fun identityFetch(sdk: Long, identityId: String): String?

    /** Identity balance in credits as a decimal string, or null if the identity doesn't exist. */
    external fun identityFetchBalance(sdk: Long, identityId: String): String?

    /** DPNS name record as JSON, or null if unregistered. */
    external fun dpnsResolve(sdk: Long, name: String): String?

    /** JSON availability object for a DPNS label. */
    external fun dpnsCheckAvailability(sdk: Long, label: String): String?

    /** Homograph-normalized DPNS label (`oxford` -> `0xf0rd`); no network. */
    external fun dpnsNormalizeUsername(name: String): String?

    /** JSON array of usernames owned by an identity. */
    external fun dpnsGetUsernames(sdk: Long, identityId: String, limit: Int): String?

    /** JSON array of DPNS names matching a prefix. */
    external fun dpnsSearch(sdk: Long, prefix: String, limit: Int): String?

    /** Data contract as JSON, or null if it doesn't exist. */
    external fun dataContractFetchJson(sdk: Long, contractId: String): String?

    /** Opaque data-contract handle for document queries; release with [dataContractDestroy]. */
    external fun dataContractFetch(sdk: Long, contractId: String): Long

    /**
     * Fetch a data contract with both its JSON form and canonical serialized
     * bytes in one round-trip. Returns a two-element `Object[]` =
     * `[String? json, ByteArray? serialization]`, or null after throwing.
     * The native contract handle carried by the FFI result is freed on the
     * Rust side — this query surfaces the contract as data, not as a
     * document-query handle.
     */
    external fun dataContractFetchWithSerialization(sdk: Long, contractId: String): Array<Any?>?

    /**
     * One page of every data contract, in ascending contract id order, as a JSON
     * array of `{"id", "dataContract"}` objects. [startAfter]/[startAt] (base58
     * contract id) may be null and are mutually exclusive; [limit] 0 means the
     * default page size. With [idsOnly] every `dataContract` field is null.
     */
    external fun dataContractsFetchByRange(
        sdk: Long,
        limit: Int,
        startAfter: String?,
        startAt: String?,
        idsOnly: Boolean,
    ): String?

    /** Release a handle from [dataContractFetch]. Safe on 0. */
    external fun dataContractDestroy(handle: Long)

    /**
     * Pre-load data contracts into the SDK's context provider so proof
     * verification resolves them without a network fetch. [contractIds]
     * is a comma-separated list of base58 contract ids; [serializedContracts]
     * holds each contract's versioned binary serialization in the SAME order.
     * Empty input is a no-op, and a provider that keeps no contracts ignores
     * them. Throws on error: when contracts cannot be read, the others are
     * loaded all the same and the message names each one that was not; on an
     * id/contract count mismatch nothing is loaded.
     */
    external fun addKnownContracts(
        sdk: Long,
        contractIds: String,
        serializedContracts: Array<ByteArray>,
    )

    /**
     * The `propertyConstraints` rules (protocol version 14) of [documentType]
     * as a JSON array in name order, each
     * `{"name", "rule", "reads": [{"path", "kind"}], "readsOwner", "readsActor", "readsSystem", "readsStored", "readsTotals", "readsReferenced"}`:
     * `kind` is `value`, `presence`, `text`, `identifier`, `length`, `count`,
     * `elements` or `bytes`, a property of the stored version listed under
     * its `$old.` path, `readsSystem` names the system values the rule reads
     * (`$createdAt`, `$updatedAtBlockHeight`, `$revision`, `$old.$updatedAt`,
     * ...), `readsStored` says whether it reads the stored version through
     * `$old.` (missing from a library built before it), `readsActor`
     * whether it reads `$actorId`, the identity signing the write, which
     * `reads` leaves out (missing from a library built before it),
     * `readsTotals` lists its `countOf` and `sumOf` totals as
     * `{"kind", "documentType", "property" (a sumOf only), "filter"}`, and
     * `readsReferenced` the values it reads of the documents the type's
     * references point at as `{"reference", "path", "kind"}` (`kind` as in
     * `reads`, which leaves them out).
     * [serializedContract] is the contract's platform serialization (what
     * [dataContractFetchWithSerialization] returns), read by Rust at the SDK's
     * protocol version; no network call. Throws on error (unknown document
     * type, bytes that are not a contract, empty input).
     */
    external fun dataContractGetPropertyConstraints(
        sdk: Long,
        serializedContract: ByteArray,
        documentType: String,
    ): String?

    /**
     * What [documentType] charges for [action] in action fees (protocol version 14), as
     * `{"charged": {"owner", "moderators"}, "agreement": {"owner", "moderators", "fee_multiplier"}}`,
     * or the JSON text `null` when it charges nothing. Bridges
     * `dash_sdk_document_action_fee_quote`. [serializedContract] as for
     * [dataContractGetPropertyConstraints]; [action] is `create`, `replace`, `delete`,
     * `transfer`, `update_price` or `purchase`; [knownPermille] is the fee multiplier the fee
     * shown is priced with, a `ULong` passed in its bits (`toLong()`), and
     * [increaseTolerancePercent] how far above it the executing epoch's may be. No network call. Throws on error (as above, plus an unknown action or a
     * number out of range).
     */
    external fun documentActionFeeQuote(
        sdk: Long,
        serializedContract: ByteArray,
        documentType: String,
        action: String,
        knownPermille: Long,
        increaseTolerancePercent: Int,
    ): String?

    /**
     * The first `propertyConstraints` rule a document to create would break,
     * as `{"rule", "violation", "message"}`, or the JSON text `null` when it
     * meets every rule. [propertiesJson] is what the create would send and
     * [ownerId] the 32-byte owner `$ownerId` reads; [serializedContract] as
     * for [dataContractGetPropertyConstraints]. A create has no stored
     * version, so every `$old.` read is absent (a stored time, height or
     * revision reads 0) and `$revision` reads 1, as consensus reads them on a
     * create. The device clock stands in for the block time the create
     * records (`$createdAt`, `$updatedAt`, `$transferredAt`), and a rule
     * reading a block height the create records (without `$old.`) is not
     * judged, the height being unknown until the block, nor is one reading a
     * `countOf` or `sumOf` total, which only the platform reads from state, or
     * a value of a referenced document, which the platform reads when it
     * checks the reference. No network call. Throws on error (as above, plus
     * an owner id that is not 32 bytes or properties that are not a JSON
     * object).
     */
    external fun dataContractCheckPropertyConstraints(
        sdk: Long,
        serializedContract: ByteArray,
        documentType: String,
        propertiesJson: String,
        ownerId: ByteArray,
    ): String?

    /**
     * [contractJson] (a contract as [dataContractFetchJson] returns it) with
     * its property type shorthands (protocol version 14) written in full:
     * `"type": "identifier"` and `"type": "bytes", "size": n` become the byte
     * array they stand for, in every document type schema and in
     * `schemaDefs`; everything else comes back as given. Takes no SDK handle;
     * no network call. Throws on error (null input, text that is not a JSON
     * object).
     */
    external fun dataContractJsonExpandPropertyTypeShorthands(contractJson: String): String?

    /**
     * JSON object `{"documents":[…],"total_count":n}`.
     * whereJson/orderByJson/startAfter may be null.
     * [startAfter] is the base58 id of the last document of the previous
     * page; [startAt] above 0 is refused by the FFI.
     */
    external fun documentSearch(
        sdk: Long,
        contractHandle: Long,
        documentType: String,
        whereJson: String?,
        orderByJson: String?,
        limit: Int,
        startAt: Int,
        startAfter: String?,
    ): String?

    /**
     * JSON page of a keep-history document's revisions plus its lifecycle
     * block, from `dash_sdk_document_fetch_history`. [filter] is the C
     * enum discriminant (0 start-at time, 1 start-after cursor, 2 start-at
     * revision, 3 single revision); [timeMs] / [revision] are read according
     * to it; [limit] 0 takes the server default.
     */
    external fun documentHistory(
        sdk: Long,
        contractId: String,
        documentType: String,
        documentId: String,
        filter: Int,
        timeMs: Long,
        revision: Long,
        limit: Int,
    ): String?

    /** JSON count result (optionally grouped). */
    external fun documentCount(
        sdk: Long,
        contractHandle: Long,
        documentType: String,
        whereJson: String?,
        orderByJson: String?,
        groupByJson: String?,
        limit: Long,
    ): String?

    /** JSON sum result over a numeric property. */
    external fun documentSum(
        sdk: Long,
        contractHandle: Long,
        documentType: String,
        sumProperty: String,
        whereJson: String?,
        orderByJson: String?,
        groupByJson: String?,
        limit: Long,
    ): String?

    /** JSON average result over a numeric property. */
    external fun documentAverage(
        sdk: Long,
        contractHandle: Long,
        documentType: String,
        sumProperty: String,
        whereJson: String?,
        orderByJson: String?,
        groupByJson: String?,
        limit: Long,
    ): String?

    /**
     * Canonical base58 token id for a contract id + token position. Pure
     * computation (no SDK handle). Returns the base58 token id or null.
     */
    external fun calculateTokenId(contractId: String, position: Int): String?

    /**
     * Identity token balances as JSON `{"<base58Id>": <u64>, ...}` for the
     * comma-separated base58 [tokenIds]. Null if the query fails.
     */
    external fun identityFetchTokenBalances(
        sdk: Long,
        identityId: String,
        tokenIds: String,
    ): String?

    /**
     * On-chain token statuses as JSON `{"<base58Id>": {"paused": bool}, ...}`
     * for the comma-separated base58 [tokenIds]. Null if the query fails.
     */
    external fun tokenGetStatuses(sdk: Long, tokenIds: String): String?

    /**
     * Data-contract locator for a single base58 [tokenId] as JSON
     * `{"contract_id": "<base58>", "token_contract_position": <u16>}`, or
     * null if the token is unknown.
     */
    external fun tokenGetContractInfo(sdk: Long, tokenId: String): String?

    // ── Identity: keys, revision, by-pubkey-hash, batch balances ──────────

    /** Identity public keys as a JSON object keyed by key id; `{}` for an absent identity. */
    external fun identityFetchPublicKeys(sdk: Long, identityId: String): String?

    /**
     * An identity's public keys with the block time of the proof they were read with
     * (`platform_wallet_fetch_identity_public_keys`), as the BLOB
     * `rs-unified-sdk-jni/src/identity_public_keys.rs` documents. Throws for an [identityId]
     * that is not 32 bytes, a null [sdk] and a failed query; never returns null.
     */
    external fun identityFetchPublicKeysWithBlockTime(sdk: Long, identityId: ByteArray): ByteArray

    /** Identity balance + revision as a JSON object, or null. */
    external fun identityFetchBalanceAndRevision(sdk: Long, identityId: String): String?

    /**
     * What is left of the budgets of [keyIds] of [identityId] (protocol version 14),
     * as a JSON object keyed by key id: `{"5": "1000", "6": null}`. A budgeted key
     * maps to the credits left as a decimal string; a key without a budget, or that
     * the identity does not have, maps to null. Bridges
     * `dash_sdk_identity_fetch_keys_remaining_budgets`.
     */
    external fun identityFetchKeysRemainingBudgets(
        sdk: Long,
        identityId: String,
        keyIds: IntArray,
    ): String?

    /** Identity owning a unique public-key hash (hex) as JSON, or null. */
    external fun identityFetchByPublicKeyHash(sdk: Long, publicKeyHash: String): String?

    /**
     * Identities sharing a non-unique public-key hash (hex) as a JSON array.
     * [startAfter] (base58 identity id) may be null for the first page.
     */
    external fun identityFetchByNonUniquePublicKeyHash(
        sdk: Long,
        publicKeyHash: String,
        startAfter: String?,
    ): String?

    /**
     * Balances for many identities. [identityIds] is a flat `byte[]` of
     * `n * 32` bytes (each raw 32-byte id concatenated). Returns a JSON
     * array `[{"identityIdHex":..,"balance":..,"found":..}]`, or null.
     */
    external fun identitiesFetchBalances(sdk: Long, identityIds: ByteArray): String?

    /** An identity's current nonce as a decimal string, or null. */
    external fun identityFetchNonce(sdk: Long, identityId: String): String?

    /** An identity's nonce for a contract as a decimal string, or null. */
    external fun identityFetchContractNonce(
        sdk: Long,
        identityId: String,
        contractId: String,
    ): String?

    /**
     * Contract keys for many identities as a JSON object keyed by base58 id,
     * or null. [identityIds] and [purposes] are comma-separated lists;
     * [documentTypeName] may be null.
     */
    external fun identitiesFetchContractKeys(
        sdk: Long,
        identityIds: String,
        contractId: String,
        documentTypeName: String?,
        purposes: String,
    ): String?

    // ── Addresses ─────────────────────────────────────────────────────────

    /**
     * Single Platform address info as JSON
     * `{"addressHex":..,"nonce":..,"balance":..,"found":..}`. [address] is
     * the address's storage bytes, of any type (21 bytes for P2PKH or P2SH,
     * 33 for P2PQKH or P2PQSH); Rust decodes it and refuses a malformed one.
     * Null after throwing.
     */
    external fun addressFetchInfo(sdk: Long, address: ByteArray): String?

    /**
     * Many Platform addresses' info as a JSON array, in input order. JNI
     * descriptor `(J[B)Ljava/lang/String;`. [addresses] is `u32 rowCount`
     * then per row `u8 addressLen, u8[addressLen] address` (big-endian), each
     * address in storage form, of any type and mixed, as
     * `queries/AddressPublicKeys.kt` `encodeAddressRows` frames them. Null
     * after throwing. Renamed from `addressesFetchInfos` when its
     * `addressLen` argument was dropped, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments.
     */
    external fun addressesFetchInfosRows(sdk: Long, addresses: ByteArray): String?

    // ── Contested resources / voting (read-only) ──────────────────────────

    /** Contested resources for a contract/type/index as JSON, or null. */
    external fun contestedResourcesGet(
        sdk: Long,
        contractId: String,
        documentTypeName: String,
        indexName: String,
        startIndexValuesJson: String?,
        endIndexValuesJson: String?,
        count: Int,
        orderAscending: Boolean,
    ): String?

    /** Contested-resource vote state (contenders + tallies) as JSON, or null. */
    external fun contestedResourceVoteState(
        sdk: Long,
        contractId: String,
        documentTypeName: String,
        indexName: String,
        indexValuesJson: String,
        resultType: Int,
        allowIncludeLockedAndAbstaining: Boolean,
        count: Int,
    ): String?

    /** Voters for a contestant on a contested resource as JSON, or null. */
    external fun contestedResourceVotersForIdentity(
        sdk: Long,
        contractId: String,
        documentTypeName: String,
        indexName: String,
        indexValuesJson: String,
        contestantId: String,
        count: Int,
        orderAscending: Boolean,
    ): String?

    /**
     * One page of the contested-resource votes cast by an identity as JSON, or null.
     * [startAfter] is the base58 vote poll id the page starts after, or null.
     */
    external fun contestedResourceIdentityVotes(
        sdk: Long,
        identityId: String,
        limit: Int,
        startAfter: String?,
        orderAscending: Boolean,
    ): String?

    /** Vote polls whose end date is in a time window, as JSON, or null. */
    external fun votingVotePollsByEndDate(
        sdk: Long,
        startTimeMs: Long,
        startTimeIncluded: Boolean,
        endTimeMs: Long,
        endTimeIncluded: Boolean,
        limit: Int,
        ascending: Boolean,
    ): String?

    // ── Evonode ───────────────────────────────────────────────────────────

    /** Evonode proposed-block counts for an epoch by id list (JSON), or null. */
    external fun evonodeProposedEpochBlocksByIds(sdk: Long, epoch: Int, idsJson: String): String?

    /** Evonode proposed-block counts for an epoch by range (JSON), or null. */
    external fun evonodeProposedEpochBlocksByRange(
        sdk: Long,
        epoch: Int,
        limit: Int,
        startAfter: String?,
        startAt: String?,
    ): String?

    // ── Protocol version ──────────────────────────────────────────────────

    /**
     * Refresh the SDK's protocol version from the network (proven
     * `getEpochsInfo` ratchet). Returns the resulting version as a decimal
     * string, or null.
     */
    external fun refreshProtocolVersion(sdk: Long): String?

    /** Protocol-version upgrade state (per-version tallies) as JSON, or null. */
    external fun protocolVersionUpgradeState(sdk: Long): String?

    /** Protocol-version upgrade vote status by evonode as JSON, or null. */
    external fun protocolVersionUpgradeVoteStatus(
        sdk: Long,
        startProTxHash: String?,
        count: Int,
    ): String?

    // ── System ────────────────────────────────────────────────────────────

    /**
     * GroveDB path-elements query. [pathJson] is a JSON array of path
     * segments and [keysJson] a JSON array of keys, which the native call
     * refuses to go without. Returns a JSON array of elements, or null.
     */
    external fun systemGetPathElements(sdk: Long, pathJson: String, keysJson: String): String?

    /** Prefunded specialized balance for a base58 id, as JSON, or null. */
    external fun systemGetPrefundedSpecializedBalance(sdk: Long, id: String): String?

    /** Total credits in Platform as a decimal string, or null. */
    external fun systemGetTotalCreditsInPlatform(sdk: Long): String?

    /** Current quorums info as a JSON array, or null. */
    external fun systemGetCurrentQuorumsInfo(sdk: Long): String?

    /**
     * Epochs info as a JSON array. [startEpoch] (decimal string) may be null,
     * which starts from epoch 0 when ascending (not from the current epoch:
     * see [systemGetCurrentEpoch]). Returns JSON, or null.
     */
    external fun systemGetEpochsInfo(
        sdk: Long,
        startEpoch: String?,
        count: Int,
        ascending: Boolean,
    ): String?

    /**
     * The current (newest started) epoch as a JSON object with the keys [systemGetEpochsInfo]
     * writes per epoch, read with proofs (`dash_sdk_system_get_current_epoch`). Null without an
     * exception when Platform has no epoch yet; a failed read throws.
     */
    external fun systemGetCurrentEpoch(sdk: Long): String?

    // ── Group ─────────────────────────────────────────────────────────────

    /** Group info (required power + members) at a position, as JSON, or null. */
    external fun groupGetInfo(sdk: Long, contractId: String, groupContractPosition: Int): String?

    /**
     * A contract group's owner, admins, name and description, proved, as JSON
     * (`dash_sdk_contract_group_get_info`). Null without an exception when the proof shows
     * no such group; a malformed [contractGroupId] (base58) or a failed fetch throws.
     */
    external fun contractGroupGetInfo(sdk: Long, contractGroupId: String): String?

    /**
     * Group actions at a position filtered by [status] (u8 enum discriminant).
     * [startAtActionId] may be null; [startActionIdIncluded] says whether that
     * action belongs to the page. A position, status or limit that does not
     * fit the FFI's width is refused by the JNI layer. Returns JSON, or null.
     */
    external fun groupGetActions(
        sdk: Long,
        contractId: String,
        groupContractPosition: Int,
        status: Int,
        startAtActionId: String?,
        startActionIdIncluded: Boolean,
        limit: Int,
    ): String?

    /** Signers of a specific group action as JSON, or null. */
    external fun groupGetActionSigners(
        sdk: Long,
        contractId: String,
        groupContractPosition: Int,
        status: Int,
        actionId: String,
    ): String?

    // ── Tokens (additional read queries) ──────────────────────────────────

    /** A token's total supply as a decimal string, or null. */
    external fun tokenGetTotalSupply(sdk: Long, tokenId: String): String?

    /** An identity's last perpetual-distribution claim for a token (JSON), or null. */
    external fun tokenGetPerpetualDistributionLastClaim(
        sdk: Long,
        tokenId: String,
        identityId: String,
    ): String?

    /** Direct-purchase prices for a comma-separated base58 token-id list (JSON), or null. */
    external fun tokenGetDirectPurchasePrices(sdk: Long, tokenIds: String): String?

    /**
     * Pre-programmed distributions for a token, paginated. [startTimeMs] is
     * the raw bits of a `u64` (`ULong.toLong()`). [startRecipient] (base58)
     * may be null. Returns JSON, or null.
     */
    external fun tokenGetPreProgrammedDistributions(
        sdk: Long,
        tokenId: String,
        startTimeMs: Long,
        startRecipient: String?,
        startRecipientIncluded: Boolean,
        limit: Int,
    ): String?
}
