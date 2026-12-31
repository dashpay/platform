package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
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
//
// Each of the six writes has a `...WithWaitResult` twin, as Swift's `ManagedPlatformWallet`
// has: the same call, refusing, failing and succeeding exactly as the plain form does, with the
// same checks, that also hands back the evidence of its wait beside the value
// (`WalletWriteResult`). The plain form asks for none and reads none. Each has one step, and all
// six name it `WriteStep.ContractUserModeration`: it always holds what the wait established, and
// these writes give no absent reason.
// - A returned result means the write succeeded. A thrown error is the plain form's, and does
//   not by itself mean that nothing was sent: read its payment class (`DashSdkError.delivery`,
//   `isRetryable`) and resolve the wallet's pending operation (`pendingOperations`) before
//   running the write again. A panic in the native call is such an error, classed as possibly
//   sent.
// - An evidence with no steps means this call holds no result of a wait. It never means that
//   nothing was sent: the write's value, not its evidence, decides whether to try again.

private fun requireModerationId(id: ByteArray, name: String) {
    require(id.size == 32) { "$name must be exactly 32 bytes, got ${id.size}" }
}

private fun requireModerationReason(reason: ContractModerationReasonInput) {
    reason.reasonDocumentId?.let { requireModerationId(it, "reasonDocumentId") }
}

private fun requireDocumentModeration(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
) {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(documentId, "documentId")
    requireModerationReason(reason)
    require(signerHandle != 0L) { "signerHandle must not be 0" }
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
    requireUserModeration(moderatorIdentityId, contractId, targetIdentityId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendUserModeration(
            walletHandle, moderatorIdentityId, contractId, targetIdentityId, action, suspendUntilMs, reason,
            signerHandle, null, ContractModerationWritesNative.Jni,
        )
    }
}

/**
 * [moderateContractUser] with the evidence of its wait beside the target's status. Its one step
 * is [WriteStep.ContractUserModeration][org.dashfoundation.dashsdk.batch.WriteStep.ContractUserModeration]. Port of Swift's
 * `ManagedPlatformWallet.moderateContractUserWithWaitResult`. The comment at the top of this file
 * says what a returned result, a thrown error and an evidence with no steps mean.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.moderateContractUserWithWaitResult(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    targetIdentityId: ByteArray,
    action: ContractUserModerationAction,
    suspendUntilMs: ULong?,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): WalletWriteResult<ModeratedContractUser> {
    requireUserModeration(moderatorIdentityId, contractId, targetIdentityId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendUserModeration(
                walletHandle, moderatorIdentityId, contractId, targetIdentityId, action, suspendUntilMs, reason,
                signerHandle, out, ContractModerationWritesNative.Jni,
            )
        }
    }
}

private fun requireUserModeration(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    targetIdentityId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
) {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(targetIdentityId, "targetIdentityId")
    requireModerationReason(reason)
    require(signerHandle != 0L) { "signerHandle must not be 0" }
}

/** The body [moderateContractUser] and its twin share. */
@Suppress("LongParameterList")
internal fun sendUserModeration(
    walletHandle: Long,
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    targetIdentityId: ByteArray,
    action: ContractUserModerationAction,
    suspendUntilMs: ULong?,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractModerationWritesNative,
): ModeratedContractUser {
    val json = mapNativeErrors {
        native.userModerate(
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
            waitResultOut,
        )
    }
    return readingPaidOutput("the contract user moderation") { ContractModerationJson.moderatedUser(json) }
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
    requireDocumentModeration(moderatorIdentityId, contractId, documentId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendContractDocumentDeletion(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, reason, signerHandle, null,
            ContractModerationWritesNative.Jni,
        )
    }
}

/**
 * [deleteContractDocument] with the evidence of its wait beside the removal record. Its one step is
 * [WriteStep.ContractUserModeration][org.dashfoundation.dashsdk.batch.WriteStep.ContractUserModeration]. Port of Swift's
 * `ManagedPlatformWallet.deleteContractDocumentWithWaitResult`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.deleteContractDocumentWithWaitResult(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): WalletWriteResult<ContractDocumentDeletion> {
    requireDocumentModeration(moderatorIdentityId, contractId, documentId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendContractDocumentDeletion(
                walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, reason, signerHandle,
                out, ContractModerationWritesNative.Jni,
            )
        }
    }
}

/** The body [deleteContractDocument] and its twin share. */
@Suppress("LongParameterList")
internal fun sendContractDocumentDeletion(
    walletHandle: Long,
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractModerationWritesNative,
): ContractDocumentDeletion {
    val json = mapNativeErrors {
        native.documentDelete(
            walletHandle,
            moderatorIdentityId,
            contractId,
            documentTypeName,
            documentId,
            reason.text,
            reason.reasonDocumentId,
            signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the contract document deletion") { ContractModerationJson.documentDeletion(json) }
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
    requireRestore(moderatorIdentityId, contractId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendContractDocumentRestore(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentBytes, signerHandle, null,
            ContractModerationWritesNative.Jni,
        )
    }
}

/**
 * [restoreContractDocument] with the evidence of its wait beside the restore. Its one step is
 * [WriteStep.ContractUserModeration][org.dashfoundation.dashsdk.batch.WriteStep.ContractUserModeration]. Port of Swift's
 * `ManagedPlatformWallet.restoreContractDocumentWithWaitResult`.
 */
suspend fun ManagedPlatformWallet.restoreContractDocumentWithWaitResult(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentBytes: ByteArray,
    signerHandle: Long,
): WalletWriteResult<ContractDocumentRestore> {
    requireRestore(moderatorIdentityId, contractId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendContractDocumentRestore(
                walletHandle, moderatorIdentityId, contractId, documentTypeName, documentBytes, signerHandle, out,
                ContractModerationWritesNative.Jni,
            )
        }
    }
}

private fun requireRestore(moderatorIdentityId: ByteArray, contractId: ByteArray, signerHandle: Long) {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
}

/** The body [restoreContractDocument] and its twin share. */
@Suppress("LongParameterList")
internal fun sendContractDocumentRestore(
    walletHandle: Long,
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentBytes: ByteArray,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractModerationWritesNative,
): ContractDocumentRestore {
    val json = mapNativeErrors {
        native.documentRestore(
            walletHandle,
            moderatorIdentityId,
            contractId,
            documentTypeName,
            documentBytes,
            signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the contract document restore") { ContractModerationJson.documentRestore(json) }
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
    requireDocumentModeration(moderatorIdentityId, contractId, documentId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendContractDocumentFieldsChange(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, fieldsJson, reason,
            signerHandle, null, ContractModerationWritesNative.Jni,
        )
    }
}

/**
 * [changeContractDocumentFields] with the evidence of its wait beside the document. Its one step
 * is [WriteStep.ContractUserModeration][org.dashfoundation.dashsdk.batch.WriteStep.ContractUserModeration]. Port of Swift's
 * `ManagedPlatformWallet.changeContractDocumentFieldsWithWaitResult`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.changeContractDocumentFieldsWithWaitResult(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    fieldsJson: String,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): WalletWriteResult<ContractDocumentFieldsChange> {
    requireDocumentModeration(moderatorIdentityId, contractId, documentId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendContractDocumentFieldsChange(
                walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, fieldsJson, reason,
                signerHandle, out, ContractModerationWritesNative.Jni,
            )
        }
    }
}

/** The body [changeContractDocumentFields] and its twin share. */
@Suppress("LongParameterList")
internal fun sendContractDocumentFieldsChange(
    walletHandle: Long,
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    fieldsJson: String,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractModerationWritesNative,
): ContractDocumentFieldsChange {
    val json = mapNativeErrors {
        native.documentChangeFields(
            walletHandle,
            moderatorIdentityId,
            contractId,
            documentTypeName,
            documentId,
            fieldsJson,
            reason.text,
            reason.reasonDocumentId,
            signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the contract document field change") { ContractModerationJson.fieldsChange(json) }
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
    requireDocumentModeration(moderatorIdentityId, contractId, documentId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendSettledDeletionProposal(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, reason, signerHandle, null,
            ContractModerationWritesNative.Jni,
        )
    }
}

/**
 * [proposeSettledContractDocumentDeletion] with the evidence of its wait beside the team action. Its one step is
 * [WriteStep.ContractUserModeration][org.dashfoundation.dashsdk.batch.WriteStep.ContractUserModeration]. Port of Swift's
 * `ManagedPlatformWallet.proposeSettledContractDocumentDeletionWithWaitResult`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.proposeSettledContractDocumentDeletionWithWaitResult(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
): WalletWriteResult<ContractTeamActionSignature> {
    requireDocumentModeration(moderatorIdentityId, contractId, documentId, reason, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendSettledDeletionProposal(
                walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, reason, signerHandle,
                out, ContractModerationWritesNative.Jni,
            )
        }
    }
}

/** The body [proposeSettledContractDocumentDeletion] and its twin share. */
@Suppress("LongParameterList")
internal fun sendSettledDeletionProposal(
    walletHandle: Long,
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    documentTypeName: String,
    documentId: ByteArray,
    reason: ContractModerationReasonInput,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractModerationWritesNative,
): ContractTeamActionSignature {
    val json = mapNativeErrors {
        native.documentProposeSettledDeletion(
            walletHandle,
            moderatorIdentityId,
            contractId,
            documentTypeName,
            documentId,
            reason.text,
            reason.reasonDocumentId,
            signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the settled deletion proposal") { ContractModerationJson.teamActionSignature(json) }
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
    requireApproval(moderatorIdentityId, contractId, actionId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendTeamActionApproval(
            walletHandle, moderatorIdentityId, contractId, actionId, signerHandle, null,
            ContractModerationWritesNative.Jni,
        )
    }
}

/**
 * [approveContractTeamAction] with the evidence of its wait beside the action. Its one step is
 * [WriteStep.ContractUserModeration][org.dashfoundation.dashsdk.batch.WriteStep.ContractUserModeration]. Port of Swift's
 * `ManagedPlatformWallet.approveContractTeamActionWithWaitResult`.
 */
suspend fun ManagedPlatformWallet.approveContractTeamActionWithWaitResult(
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    actionId: ByteArray,
    signerHandle: Long,
): WalletWriteResult<ContractTeamActionSignature> {
    requireApproval(moderatorIdentityId, contractId, actionId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendTeamActionApproval(
                walletHandle, moderatorIdentityId, contractId, actionId, signerHandle, out,
                ContractModerationWritesNative.Jni,
            )
        }
    }
}

private fun requireApproval(moderatorIdentityId: ByteArray, contractId: ByteArray, actionId: ByteArray, signerHandle: Long) {
    requireModerationId(moderatorIdentityId, "moderatorIdentityId")
    requireModerationId(contractId, "contractId")
    requireModerationId(actionId, "actionId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
}

/** The body [approveContractTeamAction] and its twin share. */
internal fun sendTeamActionApproval(
    walletHandle: Long,
    moderatorIdentityId: ByteArray,
    contractId: ByteArray,
    actionId: ByteArray,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractModerationWritesNative,
): ContractTeamActionSignature {
    val json = mapNativeErrors {
        native.teamActionApprove(walletHandle, moderatorIdentityId, contractId, actionId, signerHandle, waitResultOut)
    }
    return readingPaidOutput("the team action approval") { ContractModerationJson.teamActionSignature(json) }
}

/**
 * The JNI calls behind the six moderation writes, one seam so unit tests can stand in for the
 * native library, which JVM tests never load. Production uses [Jni]. Each takes `waitResultOut`,
 * null for no evidence or a one-element array that receives the text
 * (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface ContractModerationWritesNative {
    fun userModerate(
        walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, targetIdentityId: ByteArray,
        action: Int, hasSuspendUntil: Boolean, suspendUntilMs: Long, reasonText: String, reasonDocumentId: ByteArray?,
        signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun documentDelete(
        walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
        documentId: ByteArray, reasonText: String, reasonDocumentId: ByteArray?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    fun documentRestore(
        walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
        documentBytes: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun documentChangeFields(
        walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
        documentId: ByteArray, fieldsJson: String, reasonText: String, reasonDocumentId: ByteArray?,
        signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun documentProposeSettledDeletion(
        walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
        documentId: ByteArray, reasonText: String, reasonDocumentId: ByteArray?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    fun teamActionApprove(
        walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, actionId: ByteArray,
        signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    /** [ContractModerationNative]'s exports. */
    object Jni : ContractModerationWritesNative {
        override fun userModerate(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, targetIdentityId: ByteArray,
            action: Int, hasSuspendUntil: Boolean, suspendUntilMs: Long, reasonText: String,
            reasonDocumentId: ByteArray?, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractModerationNative.userModerate(
            walletHandle, moderatorIdentityId, contractId, targetIdentityId, action, hasSuspendUntil, suspendUntilMs,
            reasonText, reasonDocumentId, signerHandle, waitResultOut,
        )

        override fun documentDelete(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentId: ByteArray, reasonText: String, reasonDocumentId: ByteArray?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = ContractModerationNative.documentDelete(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, reasonText,
            reasonDocumentId, signerHandle, waitResultOut,
        )

        override fun documentRestore(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentBytes: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractModerationNative.documentRestore(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentBytes, signerHandle,
            waitResultOut,
        )

        override fun documentChangeFields(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentId: ByteArray, fieldsJson: String, reasonText: String, reasonDocumentId: ByteArray?,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractModerationNative.documentChangeFields(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, fieldsJson, reasonText,
            reasonDocumentId, signerHandle, waitResultOut,
        )

        override fun documentProposeSettledDeletion(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentId: ByteArray, reasonText: String, reasonDocumentId: ByteArray?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = ContractModerationNative.documentProposeSettledDeletion(
            walletHandle, moderatorIdentityId, contractId, documentTypeName, documentId, reasonText,
            reasonDocumentId, signerHandle, waitResultOut,
        )

        override fun teamActionApprove(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, actionId: ByteArray,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractModerationNative.teamActionApprove(
            walletHandle, moderatorIdentityId, contractId, actionId, signerHandle, waitResultOut,
        )
    }
}
