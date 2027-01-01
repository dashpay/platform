package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the identity / document / voting write paths —
 * mirrors `rs-unified-sdk-jni/src/transactions.rs`.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.identity.IdentityUpdates],
 * [org.dashfoundation.dashsdk.documents.DocumentTransactions], and
 * [org.dashfoundation.dashsdk.voting.VoteCasting]. Handles are raw Rust
 * pointers as [Long] (wallet handle, SDK handle, `SignerHandle`); passing a
 * stale or foreign value is undefined behavior, so ownership is confined to
 * the SDK wrapper classes. Errors throw [DashSDKException].
 *
 * Each function is a thin marshaler over a SINGLE FFI entry point — no
 * orchestration crosses this boundary (see `packages/kotlin-sdk/CLAUDE.md`).
 *
 * The wallet writes take the evidence of their waits as `CreditsNative` does
 * (`rs-unified-sdk-jni/src/wait_result.rs`): a write that returns nothing
 * takes `wantWaitResult` and returns the text; a write that returns a value
 * takes `waitResultOut`, null for none or a one-element array that receives
 * the text on success. No text means none was asked for or none was written.
 */
internal object TransactionsNative {

    /**
     * Decode any DPP state transition (a `dash-st:` payload or a DashPay
     * Connect `sign` request) into the packed big-endian blob documented
     * in `rs-unified-sdk-jni/src/parse_state_transition.rs`, decoded by
     * [org.dashfoundation.dashsdk.identity.StateTransitionParser.parseBlob].
     * Bridges `platform_wallet_parse_state_transition`. Accepts tagged and
     * Yappr's tagless framing; never signs or broadcasts. Throws
     * [DashSDKException] on undecodable bytes.
     */
    external fun parseStateTransition(transitionBytes: ByteArray): ByteArray

    /**
     * Add public keys and/or disable existing key ids on an identity,
     * signing the resulting `IdentityUpdateTransition` via [signerHandle]
     * (the identity's MASTER auth key). Bridges
     * `platform_wallet_update_identity_with_signer_with_wait_result` — the exact call Swift
     * `AddIdentityKeyView.submit` makes through `wallet.updateIdentity(...)`.
     *
     * @param addPubkeysBlob big-endian rows for the keys to add: `u32
     *   rowCount` then per row `u32 keyId, u8 keyType, u8 purpose, u8
     *   securityLevel, u8 readOnly, u8 contractBoundsKind, u16 pubkeyLen,
     *   pubkey`, plus (when `contractBoundsKind != 0`) a 32-byte contract id
     *   (the contract group id for kind 3, ContractGroup) and (when `== 2`)
     *   `u16 docTypeLen, docType`, then `u8 limitsFlags` followed by
     *   `u64 totalBudget` (bit 0) and `u64 expiresAt` (bit 1). May be empty.
     * @param disablePublicKeyIds key ids to disable; may be empty. At least
     *   one of add / disable must be non-empty.
     * @param externalKeyIds ids of the added keys the wallet does not derive
     *   at their slot, stored without derivation coordinates; may be empty.
     * @param mnemonicResolverHandle lets Rust read the wallet's seed, after
     *   Platform accepted, to check an added post-quantum key against its
     *   slot and store it with the slot's coordinates; 0 for none.
     */
    external fun updateIdentity(
        walletHandle: Long,
        identityId: ByteArray,
        addPubkeysBlob: ByteArray,
        disablePublicKeyIds: IntArray,
        signerHandle: Long,
        externalKeyIds: IntArray,
        mnemonicResolverHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Why the wallet does not let key [keyId] of [identityId] be disabled on its own, or null
     * when it may be. Bridges `platform_wallet_identity_key_disable_refusal`. Throws
     * [DashSDKException] when the wallet or the identity is unknown.
     */
    external fun identityKeyDisableRefusal(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
    ): String?

    /**
     * Raise the limits of key [keyId] of [identityId] (protocol version 14):
     * add [addBudget] credits to its total budget when [hasAddBudget], and
     * move its expiry to [expiresAt] (block time in milliseconds) when
     * [hasExpiresAt]. Bridges
     * `platform_wallet_update_identity_key_limits_with_signer`; [signerHandle]
     * holds the identity's MASTER key or a CRITICAL authentication key
     * without limits and without contract bounds. Room learns of the raised
     * limits through the persistence changeset.
     */
    external fun updateIdentityKeyLimits(
        walletHandle: Long,
        identityId: ByteArray,
        keyId: Int,
        hasAddBudget: Boolean,
        addBudget: Long,
        hasExpiresAt: Boolean,
        expiresAt: Long,
        signerHandle: Long,
    )

    /**
     * Purchase for-sale [documentId] on [contractId]'s [documentType] for
     * [price] credits, with [purchaserId] as the buyer — signed via
     * [signerHandle] with the purchaser's AUTHENTICATION key the Rust side
     * selects for the document type. Bridges
     * `platform_wallet_document_purchase_with_wait_result`. Returns the confirmed document's
     * canonical JSON (the confirmed 32-byte id is its `$id` field).
     *
     * @param actionFeeAgreement what the signer agrees to pay in action fees (protocol version
     *   14), as the `agreement` JSON of [QueriesNative.documentActionFeeQuote]; `null` agrees to
     *   nothing. The same on every document write here but the erase, which no type charges for.
     */
    external fun documentPurchaseV2(
        walletHandle: Long,
        purchaserId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        actionFeeAgreement: String?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Set the trade price of [documentId] on [contractId]'s [documentType],
     * owned by [ownerId], to [price] credits — signed via [signerHandle] with
     * the owner's AUTHENTICATION key the Rust side selects for the document
     * type. Bridges `platform_wallet_document_set_price_with_wait_result`.
     * Returns the confirmed document's canonical JSON (now carrying
     * `$price`).
     */
    external fun documentSetPriceV2(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        actionFeeAgreement: String?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Create + broadcast a new document on [contractId]'s [documentType],
     * owned by [ownerId], signed via [signerHandle]. Bridges
     * `platform_wallet_create_document_with_signer_with_wait_result` (Swift
     * `ManagedPlatformWallet.createDocument`). Like every document write
     * here there is no key id — the Rust side selects an AUTHENTICATION +
     * ECDSA key satisfying the document type's security level from the
     * wallet's `IdentityManager`.
     *
     * @param propertiesJson JSON object keyed by property name (byte-array
     *   fields as hex, identifier fields as base58); `"{}"` for a type with
     *   no required properties.
     * @param maxContestFund the most, in credits, the owner pays into the
     *   contest a contested document joins; `0` states the current fund to
     *   join, read just before signing. Must be non-negative.
     * @return the confirmed document's canonical JSON (its 32-byte id is the
     *   base58 `$id` field).
     */
    external fun documentCreateV2(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        propertiesJson: String,
        maxContestFund: Long,
        actionFeeAgreement: String?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Replace + broadcast the full property set of [documentId] on
     * [contractId]'s [documentType], owned by [ownerId], signed via
     * [signerHandle] with the owner's AUTHENTICATION key the Rust side
     * selects for the document type. Bridges
     * `platform_wallet_document_replace_with_wait_result` (Swift
     * `ManagedPlatformWallet.replaceDocument`). The revision is bumped on
     * the Rust side — the caller does not pass a revision.
     *
     * @param propertiesJson the FULL replacement property object (byte-array
     *   fields as hex, identifier fields as base58), same encoding as
     *   [documentCreateV2].
     * @return the confirmed document's canonical JSON (its 32-byte id is the
     *   base58 `$id` field).
     */
    external fun documentReplaceV2(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        propertiesJson: String,
        actionFeeAgreement: String?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Delete + broadcast [documentId] on [contractId]'s [documentType],
     * owned by [ownerId], signed via [signerHandle] with the owner's
     * AUTHENTICATION key the Rust side selects for the document type.
     * Bridges `platform_wallet_document_delete_with_wait_result` (Swift
     * `ManagedPlatformWallet.deleteDocument`). Delete returns no document
     * body, so this returns the deleted document's 32-byte id for
     * confirmation.
     */
    external fun documentDeleteV2(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        actionFeeAgreement: String?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    /**
     * Delete + broadcast the `indexOnly` document [documentId] on [contractId]'s [documentType],
     * owned by [ownerId], by its values: [propertiesJson] is the document's own properties as it
     * was created with them, plus `"$createdAt"` (ms) for a type whose entries commit to it.
     * Signed via [signerHandle] with the owner key Rust selects. Bridges
     * `platform_wallet_document_delete_by_values` (Swift
     * `ManagedPlatformWallet.deleteDocument(...propertiesJSON:signer:)`). [documentId] is the
     * document's `$id` as a search returns it; Platform identifies an index-only document's
     * entries by their values and does not match it. Returns [documentId] as passed in, once
     * Platform's proof shows the entry absent; that proof would also hold had it never existed.
     */
    external fun documentDeleteByValuesV2(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        propertiesJson: String,
        actionFeeAgreement: String?,
        signerHandle: Long,
    ): ByteArray

    /** Bridges the Rust wallet's single read/decide/submit/observe operation. */
    external fun documentEraseAndObserve(
        walletHandle: Long,
        submittingIdentityId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Transfer + broadcast [documentId] on [contractId]'s [documentType],
     * from [ownerId] to [recipientId], signed via [signerHandle] with the
     * owner's AUTHENTICATION key the Rust side selects for the document type.
     * Bridges `platform_wallet_document_transfer_with_wait_result` (Swift
     * `ManagedPlatformWallet.transferDocument`). Only valid for document
     * types whose schema is `transferable`.
     *
     * @return the confirmed document's canonical JSON, now reflecting the
     *   new owner (its 32-byte id is the base58 `$id` field).
     */
    external fun documentTransferV2(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        recipientId: ByteArray,
        actionFeeAgreement: String?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * Cast a masternode contested-resource vote and wait for the response.
     * Bridges `dash_sdk_contested_resource_cast_vote_with_wait_result` (Swift
     * `SDK.castContestedResourceVote`).
     *
     * @param voteChoice `0` TowardsIdentity (requires [contenderIdentityId]),
     *   `1` Abstain, `2` Lock.
     * @param contenderIdentityId base58 contender id; required only when
     *   [voteChoice] == 0, else may be null.
     * @param voterProTxHash 32-byte masternode pro_tx_hash.
     * @param votingPrivateKey 32-byte masternode voting private key (both the
     *   signer and the ECDSA_HASH160 voting key are derived Rust-side; the
     *   bytes are not stored).
     * @param networkOrd `Network.ffiValue` (0 Mainnet, 1 Testnet, 2 Devnet,
     *   3 Regtest).
     */
    external fun castContestedResourceVote(
        sdkHandle: Long,
        contractId: String,
        documentType: String,
        indexName: String,
        indexValuesJson: String,
        voteChoice: Int,
        contenderIdentityId: String?,
        voterProTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        networkOrd: Int,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Cast a masternode contested-resource vote signed by [signerHandle] and
     * wait for the response. Bridges
     * `dash_sdk_contested_resource_cast_vote_with_signer_with_wait_result` (Swift
     * `SDK.castContestedResourceVote(..., votingAddress:, signer:)` in
     * `PlatformQueryExtensions.swift`). Rust builds the ECDSA_HASH160 voting
     * key from [votingAddress] and asks the signer to sign with it, so the
     * signer is asked for the 20 address bytes with key type 2.
     *
     * @param voteChoice as for [castContestedResourceVote].
     * @param contenderIdentityId as for [castContestedResourceVote].
     * @param voterProTxHash 32-byte masternode pro_tx_hash in wire order.
     * @param votingAddress 20-byte voting address (hash160 of the compressed
     *   voting public key).
     * @param signerHandle a live signer handle the caller keeps alive for the
     *   call (`PlatformWalletManager.signerHandle`).
     */
    external fun castContestedResourceVoteWithSigner(
        sdkHandle: Long,
        contractId: String,
        documentType: String,
        indexName: String,
        indexValuesJson: String,
        voteChoice: Int,
        contenderIdentityId: String?,
        voterProTxHash: ByteArray,
        votingAddress: ByteArray,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}
