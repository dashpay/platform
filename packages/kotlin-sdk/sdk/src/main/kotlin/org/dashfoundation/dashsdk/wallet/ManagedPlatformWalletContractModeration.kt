package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.ContractModerationNative
import org.dashfoundation.dashsdk.moderation.ContractDocumentDeletion
import org.dashfoundation.dashsdk.moderation.ContractDocumentFieldsChange
import org.dashfoundation.dashsdk.moderation.ContractDocumentRestore
import org.dashfoundation.dashsdk.moderation.ContractModerationJson
import org.dashfoundation.dashsdk.moderation.ContractModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationReasonInput
import org.dashfoundation.dashsdk.moderation.ContractTeamActionSignature
import org.dashfoundation.dashsdk.moderation.ContractUserModerationAction
import org.dashfoundation.dashsdk.moderation.ModeratedContractUser

// Contract moderation writes (protocol version 14). Moderating a contract's users and
// documents, and asking who may, are platform wallet operations
// (`platform_wallet_contract_moderation_offer`, `platform_wallet_contract_user_moderate`,
// `platform_wallet_contract_document_delete` / `_restore` / `_change_fields` /
// `_propose_settled_deletion` and `platform_wallet_contract_team_action_approve`). rs-sdk,
// the wallet and Platform decide everything: the signing key, who may moderate what, and
// whether the target, document or team action admits it. These wrappers marshal the
// arguments in and the JSON out. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWalletContractModeration.swift`,
// kept in its own file as there.
//
// Every write signs with the moderator's CRITICAL authentication key that [signerHandle] (a
// native `SignerHandle`, the wallet manager's identity signer, kept alive by the caller)
// holds, and broadcasts. A write the network confirmed is returned even if the caller was
// cancelled while the native call ran ([opReturningCompletedResult]); a result Kotlin cannot
// read carries Rust's handback class, as the write already went through. A refusal by
// Platform throws with its consensus code; an identity this wallet does not hold throws
// before anything is signed.

private fun requireModerationId(id: ByteArray, name: String) {
    require(id.size == 32) { "$name must be exactly 32 bytes, got ${id.size}" }
}

private fun requireModerationReason(reason: ContractModerationReasonInput) {
    reason.reasonDocumentId?.let { requireModerationId(it, "reasonDocumentId") }
}

/**
 * Which of this wallet's identities may moderate [contractId] (32 bytes), and what each may
 * do: the moderations of an identity, what it may do on each document type, and whether it
 * approves team actions. Rust reads the contract and, when it declares elected moderation,
 * the team of its seated charter. A host offers a moderation only to the identities this
 * names; Platform still checks it when it is sent. It names identities by role, not by key.
 *
 * Port of Swift's `ManagedPlatformWallet.contractModerationOffer(contractId:)`.
 */
suspend fun ManagedPlatformWallet.contractModerationOffer(contractId: ByteArray): ContractModerationOffer {
    requireModerationId(contractId, "contractId")
    val walletHandle = handle
    return gate.op {
        val json = mapNativeErrors { ContractModerationNative.moderationOffer(walletHandle, contractId) }
        ContractModerationJson.moderationOffer(json)
    }
}

/**
 * Send one moderation [action] of [targetIdentityId] on [contractId], signed by
 * [moderatorIdentityId], an identity this wallet holds, and return the target's status on the
 * list it edited as the proof shows it.
 *
 * @param suspendUntilMs for a suspension, the block time it lasts until, in milliseconds;
 *   ignored by every other action. Rust refuses a suspension without one.
 * @param reason stored with a ban, a suspension and a warning; the reversals carry none.
 *
 * Port of Swift's `ManagedPlatformWallet.moderateContractUser`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.moderateContractUser(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    targetIdentityId: ByteArray,
    action: ContractUserModerationAction,
    suspendUntilMs: ULong?,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): ModeratedContractUser {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(targetIdentityId, "targetIdentityId")
    requireModerationReason(reason)
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val json = mapNativeErrors {
            ContractModerationNative.userModerate(
                walletHandle,
                moderatorIdentityId,
                contractId,
                targetIdentityId,
                action.ffiTag,
                suspendUntilMs != null,
                (suspendUntilMs ?: 0uL).toLong(),
                reason.text,
                reason.reasonDocumentId,
                signerHandle,
            )
        }
        readingPaidOutput("the contract user moderation") { ContractModerationJson.moderatedUser(json) }
    }
}

/**
 * Delete document [documentId] of [documentTypeName] on [contractId] as a moderator, signed
 * by [moderatorIdentityId], an identity this wallet holds. Returns the removal record the
 * deletion left, and the document as it was just before, which [restoreContractDocument]
 * takes back. Throws without signing when Platform holds no such contract or the read before
 * the deletion proves no such document.
 *
 * Port of Swift's `ManagedPlatformWallet.deleteContractDocument`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.deleteContractDocument(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): ContractDocumentDeletion {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(documentId, "documentId")
    requireModerationReason(reason)
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val json = mapNativeErrors {
            ContractModerationNative.documentDelete(
                walletHandle,
                moderatorIdentityId,
                contractId,
                documentTypeName,
                documentId,
                reason.text,
                reason.reasonDocumentId,
                signerHandle,
            )
        }
        readingPaidOutput("the contract document deletion") { ContractModerationJson.documentDeletion(json) }
    }
}

/**
 * Restore a document of [documentTypeName] on [contractId] that a moderator deleted, signed
 * by [moderatorIdentityId], an identity this wallet holds. [documentBytes] is the document as
 * it was: [ContractDocumentDeletion.documentData]. Rust refuses empty bytes.
 *
 * Port of Swift's `ManagedPlatformWallet.restoreContractDocument`.
 */
suspend fun ManagedPlatformWallet.restoreContractDocument(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentBytes: ByteArray,
    signerHandle: Long,
): ContractDocumentRestore {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val json = mapNativeErrors {
            ContractModerationNative.documentRestore(
                walletHandle,
                moderatorIdentityId,
                contractId,
                documentTypeName,
                documentBytes,
                signerHandle,
            )
        }
        readingPaidOutput("the contract document restore") { ContractModerationJson.documentRestore(json) }
    }
}

/**
 * Set the moderator fields [fieldsJson] names on document [documentId] of [documentTypeName]
 * on [contractId], signed by [moderatorIdentityId], an identity this wallet holds, and return
 * the document as it now stands, as its proof shows it.
 *
 * @param fieldsJson a JSON object keyed by top-level property name, each a field only
 *   moderators write that this moderator may change; Rust and Platform judge it.
 *
 * Port of Swift's `ManagedPlatformWallet.changeContractDocumentFields`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.changeContractDocumentFields(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    fieldsJson: String,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): ContractDocumentFieldsChange {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(documentId, "documentId")
    requireModerationReason(reason)
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val json = mapNativeErrors {
            ContractModerationNative.documentChangeFields(
                walletHandle,
                moderatorIdentityId,
                contractId,
                documentTypeName,
                documentId,
                fieldsJson,
                reason.text,
                reason.reasonDocumentId,
                signerHandle,
            )
        }
        readingPaidOutput("the contract document field change") { ContractModerationJson.fieldsChange(json) }
    }
}

/**
 * Propose, as a member of an elected contract's seated team, the deletion of the settled
 * document [documentId] of [documentTypeName] on [contractId], signed by
 * [moderatorIdentityId], an identity this wallet holds. Returns the team action the proposal
 * opened (the proposer's approval counted); it runs once enough members approve it with
 * [approveContractTeamAction].
 *
 * Port of Swift's `ManagedPlatformWallet.proposeSettledContractDocumentDeletion`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.proposeSettledContractDocumentDeletion(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): ContractTeamActionSignature {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(documentId, "documentId")
    requireModerationReason(reason)
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val json = mapNativeErrors {
            ContractModerationNative.documentProposeSettledDeletion(
                walletHandle,
                moderatorIdentityId,
                contractId,
                documentTypeName,
                documentId,
                reason.text,
                reason.reasonDocumentId,
                signerHandle,
            )
        }
        readingPaidOutput("the settled deletion proposal") { ContractModerationJson.teamActionSignature(json) }
    }
}

/**
 * Approve the team action [actionId] (32 bytes) another member of [contractId]'s seated team
 * proposed, signed by [moderatorIdentityId], an identity this wallet holds. Returns the action
 * as the proof shows it: closed once the approvals met its rule and it ran.
 *
 * Port of Swift's `ManagedPlatformWallet.approveContractTeamAction`.
 */
suspend fun ManagedPlatformWallet.approveContractTeamAction(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    actionId: ByteArray,
    signerHandle: Long,
): ContractTeamActionSignature {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(actionId, "actionId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val json = mapNativeErrors {
            ContractModerationNative.teamActionApprove(
                walletHandle,
                moderatorIdentityId,
                contractId,
                actionId,
                signerHandle,
            )
        }
        readingPaidOutput("the team action approval") { ContractModerationJson.teamActionSignature(json) }
    }
}
