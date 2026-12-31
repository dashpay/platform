package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the contract moderation and fee pot reads (protocol version 14):
 * mirrors `rs-unified-sdk-jni/src/contract_moderation.rs`, one export per C function of
 * `rs-sdk-ffi` (`dash_sdk_contract_moderation_get_*` and `dash_sdk_contract_get_fee_pots`).
 * The wallet's fee claims and moderation writes follow the reads, below.
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.moderation.ContractModeration],
 * one native call per method; no export stitches two C calls together. `sdk` is
 * `Sdk.handle`. Ids are base58 strings. Every read returns the JSON the C function wrote,
 * or null when it returned no data; errors throw [DashSDKException].
 *
 * The byte arguments mirror `ContractModerationListFFI` and `ContractTeamActionStatusFFI` in
 * `packages/rs-sdk-ffi/src/contract_moderation/mod.rs`: list 0 banlist, 1 suspensions,
 * 2 warnings; status 0 active, 1 closed. A `limit` of [NO_LIMIT] passes no bound (the page
 * cap of the network queried); any other value must fit a `u32` and is passed as it is.
 *
 * The wallet writes take the evidence of their waits as `CreditsNative` does
 * (`rs-unified-sdk-jni/src/wait_result.rs`): each takes `waitResultOut`, null
 * for none or a one-element array that receives the text on success. No text
 * means none was asked for or none was written.
 */
internal object ContractModerationNative {

    /** The `limit` that passes no page bound. */
    const val NO_LIMIT: Long = -1

    /**
     * One identity's status on the lists read (`dash_sdk_contract_moderation_get_status`).
     *
     * @param lists the list bytes; null for no selection (every list the contract keeps),
     *   empty for an explicit empty selection, which the node judges.
     */
    external fun getStatus(
        sdk: Long,
        contractId: String,
        identityId: String,
        lists: ByteArray?,
    ): String?

    /** One page of a moderation list (`dash_sdk_contract_moderation_get_entries`). */
    external fun getEntries(
        sdk: Long,
        contractId: String,
        list: Int,
        startAfter: String?,
        limit: Long,
    ): String?

    /** One page of a type's removal records (`dash_sdk_contract_moderation_get_document_removals`). */
    external fun getDocumentRemovals(
        sdk: Long,
        contractId: String,
        documentTypeName: String,
        startAfter: String?,
        limit: Long,
    ): String?

    /**
     * The removal records of the documents named
     * (`dash_sdk_contract_moderation_get_document_removals_by_ids`).
     */
    external fun getDocumentRemovalsByIds(
        sdk: Long,
        contractId: String,
        documentTypeName: String,
        documentIds: Array<String>,
    ): String?

    /** One page of an elected contract's team actions (`dash_sdk_contract_moderation_get_team_actions`). */
    external fun getTeamActions(
        sdk: Long,
        contractId: String,
        status: Int,
        startAtActionId: String?,
        startAtActionIdIncluded: Boolean,
        limit: Long,
    ): String?

    /** Who approved one team action (`dash_sdk_contract_moderation_get_team_action_signers`). */
    external fun getTeamActionSigners(
        sdk: Long,
        contractId: String,
        status: Int,
        actionId: String,
    ): String?

    /** The seated team's moderation action counts (`dash_sdk_contract_moderation_get_action_counts`). */
    external fun getActionCounts(sdk: Long, contractId: String): String?

    /** A contract's fee pots (`dash_sdk_contract_get_fee_pots`). */
    external fun getFeePots(sdk: Long, contractId: String): String?

    // ── The wallet's claims and moderation writes ──────────────────────
    //
    // Mirrors `rs-unified-sdk-jni/src/contract_moderation_wallet.rs`, one export per C
    // function of `platform-wallet-ffi` (`platform_wallet_contract_fee_claim*`,
    // `platform_wallet_contract_moderation_offer`, and the `_with_wait_result` forms of
    // `platform_wallet_contract_user_moderate`, `platform_wallet_contract_document_*` and
    // `platform_wallet_contract_team_action_approve`),
    // whose tests check these parameter lists: change both sides together. The public API is
    // the `ManagedPlatformWallet` extension functions of
    // `org.dashfoundation.dashsdk.wallet` (`contractFeeClaimEligibility`, `claimContractFees`,
    // `contractModerationOffer`, `moderateContractUser`, ...). `walletHandle` is
    // `ManagedPlatformWallet.handle`; ids are 32 bytes; `signerHandle` is a native
    // `SignerHandle`. Each returns the JSON the C function wrote; a write's JSON is paid
    // output, and one that cannot reach Kotlin throws Rust's handback failure.

    /** `platform_wallet_contract_fee_claim_eligibility`. */
    external fun feeClaimEligibility(walletHandle: Long, contractId: ByteArray): String

    /**
     * `platform_wallet_contract_fee_claim_with_wait_result`; [pot] is the FFI byte (0 owner,
     * 1 moderators).
     */
    external fun feeClaim(
        walletHandle: Long,
        claimantIdentityId: ByteArray,
        contractId: ByteArray,
        pot: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_moderation_offer`. */
    external fun moderationOffer(walletHandle: Long, contractId: ByteArray): String

    /**
     * `platform_wallet_contract_user_moderate_with_wait_result`; [action] is the FFI byte (0 ban
     * to 5 clear warnings). [suspendUntilMs] (the two's-complement `Long` of a `u64`) is passed
     * only when [hasSuspendUntil]; [reasonDocumentId] is null for none.
     */
    @Suppress("LongParameterList")
    external fun userModerate(
        walletHandle: Long,
        moderatorIdentityId: ByteArray,
        contractId: ByteArray,
        targetIdentityId: ByteArray,
        action: Int,
        hasSuspendUntil: Boolean,
        suspendUntilMs: Long,
        reasonText: String,
        reasonDocumentId: ByteArray?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_document_delete_with_wait_result`. */
    @Suppress("LongParameterList")
    external fun documentDelete(
        walletHandle: Long,
        moderatorIdentityId: ByteArray,
        contractId: ByteArray,
        documentTypeName: String,
        documentId: ByteArray,
        reasonText: String,
        reasonDocumentId: ByteArray?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_document_restore_with_wait_result`. */
    @Suppress("LongParameterList")
    external fun documentRestore(
        walletHandle: Long,
        moderatorIdentityId: ByteArray,
        contractId: ByteArray,
        documentTypeName: String,
        documentBytes: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_document_change_fields_with_wait_result`. */
    @Suppress("LongParameterList")
    external fun documentChangeFields(
        walletHandle: Long,
        moderatorIdentityId: ByteArray,
        contractId: ByteArray,
        documentTypeName: String,
        documentId: ByteArray,
        fieldsJson: String,
        reasonText: String,
        reasonDocumentId: ByteArray?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_document_propose_settled_deletion_with_wait_result`. */
    @Suppress("LongParameterList")
    external fun documentProposeSettledDeletion(
        walletHandle: Long,
        moderatorIdentityId: ByteArray,
        contractId: ByteArray,
        documentTypeName: String,
        documentId: ByteArray,
        reasonText: String,
        reasonDocumentId: ByteArray?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_team_action_approve_with_wait_result`. */
    external fun teamActionApprove(
        walletHandle: Long,
        moderatorIdentityId: ByteArray,
        contractId: ByteArray,
        actionId: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String
}
