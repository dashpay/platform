package org.dashfoundation.dashsdk.voting

import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.waitEvidenceResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.DecisionProposalsNative
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

/**
 * Decision proposals (protocol version 15): yes/no questions any identity puts to the
 * masternodes, as `proposal` documents of the decision proposals system contract. Reads of
 * proposals and their polls, and the masternode vote. Kotlin counterpart of the Swift
 * SDK's `SDK+DecisionProposals.swift`; reach it through `Sdk.decisionProposals`. Creating
 * and editing a proposal go through the wallet: [DecisionProposalTransactions].
 *
 * Thin wrapper over [DecisionProposalsNative]: rs-sdk decides everything (which documents
 * are proposals, the poll's id, the vote), every read is proved, and nothing is checked
 * here. Every call runs under the SDK's query gate, so closing the SDK waits for it. Ids
 * are base58 strings. A network below protocol version 15 has no decision proposals
 * contract, which the calls report as an error.
 */
class DecisionProposals internal constructor(private val sdk: Sdk) {

    /** The decision proposals system contract id, base58. */
    val contractId: String by lazy { DecisionProposalsNative.contractId() }

    /** The document type name of a proposal. */
    val documentTypeName: String by lazy { DecisionProposalsNative.documentTypeName() }

    /** The proposal [proposalId], or null when there is none. */
    suspend fun fetch(proposalId: String): DecisionProposal? = sdk.queryGate.op {
        mapNativeErrors { DecisionProposalsNative.fetch(sdk.handle, proposalId) }
            ?.let(DecisionProposal::fromJson)
    }

    /**
     * One page of the proposals whose end date is within the bounds, closing soonest first
     * (by end date, then by creation time). The current time as [endDateFromMs] lists the
     * open proposals.
     *
     * @param endDateFromMs the earliest end date listed, included; 0 for no lower bound.
     * @param endDateToMs the end date the listing stops before; 0 for no upper bound.
     * @param limit the most proposals to return, at most 100; 0 for 100. A page shorter
     *   than the limit is the last.
     * @param startAfter the id of the last proposal of the previous page; null for the first.
     */
    suspend fun listByEndDate(
        endDateFromMs: Long = 0,
        endDateToMs: Long = 0,
        limit: Int = 0,
        startAfter: String? = null,
    ): List<DecisionProposal> = sdk.queryGate.op {
        val json = mapNativeErrors {
            DecisionProposalsNative.listByEndDate(
                sdk.handle,
                endDateFromMs,
                endDateToMs,
                limit,
                startAfter,
            )
        }
        DecisionProposal.listFromJson(json.returned("listByEndDate"))
    }

    /** One page of [ownerId]'s proposals, in the order it filed them; paging as [listByEndDate]. */
    suspend fun listByOwner(
        ownerId: String,
        limit: Int = 0,
        startAfter: String? = null,
    ): List<DecisionProposal> = sdk.queryGate.op {
        val json = mapNativeErrors {
            DecisionProposalsNative.listByOwner(sdk.handle, ownerId, limit, startAfter)
        }
        DecisionProposal.listFromJson(json.returned("listByOwner"))
    }

    /** One page of every proposal, newest first; paging as [listByEndDate]. */
    suspend fun listByCreatedAt(
        limit: Int = 0,
        startAfter: String? = null,
    ): List<DecisionProposal> = sdk.queryGate.op {
        val json = mapNativeErrors {
            DecisionProposalsNative.listByCreatedAt(sdk.handle, limit, startAfter)
        }
        DecisionProposal.listFromJson(json.returned("listByCreatedAt"))
    }

    /**
     * The end date to create a proposal with when the user asked for [requestedEndDateMs]
     * (milliseconds since the Unix epoch) now, for a form that offers "ends in N days" or a
     * date picker.
     *
     * Platform accepts an end date from a week to four weeks after the block that creates
     * the proposal, which comes seconds after now, so exactly a week from now is always
     * refused and exactly four weeks from now is refused when this device's clock is ahead
     * of the block's. rs-sdk moves an end date within an hour of either edge to an hour
     * inside the window (so by at most two hours) and returns any other as it is, for
     * Platform to judge. [DecisionProposalTransactions.create] puts the end date it is given
     * as it is: pass it this one.
     */
    suspend fun endDate(requestedEndDateMs: Long): Long = sdk.queryGate.op {
        val decimal = mapNativeErrors {
            DecisionProposalsNative.getEndDate(sdk.handle, requestedEndDateMs)
        }.returned("getEndDate")
        decimal.toLongOrNull()
            ?: throw DashSdkError.SerializationError(
                "getEndDate returned a non-numeric end date: $decimal",
            )
    }

    /**
     * The id of the yes/no poll [proposalId] opens, base58: the id
     * `Voting.votePollsByEndDate` lists it under.
     */
    suspend fun votePollId(proposalId: String): String = sdk.queryGate.op {
        mapNativeErrors { DecisionProposalsNative.getVotePollId(sdk.handle, proposalId) }
            .returned("getVotePollId")
    }

    /** The status and tallies of [proposalId]'s poll, or null for a proposal never created. */
    suspend fun votePollState(proposalId: String): YesNoVotePollState? = sdk.queryGate.op {
        mapNativeErrors { DecisionProposalsNative.getVotePollState(sdk.handle, proposalId) }
            ?.let(YesNoVotePollState::fromJson)
    }

    /**
     * A masternode's answer on [proposalId], or null when it has not voted on it, and once
     * the poll finished (which removes its votes).
     *
     * @param proTxHash the masternode's 32-byte pro_tx_hash in wire order, as [castVote]
     *   takes it.
     */
    suspend fun masternodeVote(proTxHash: ByteArray, proposalId: String): MasternodeYesNoVote? =
        sdk.queryGate.op {
            mapNativeErrors {
                DecisionProposalsNative.getMasternodeVote(sdk.handle, proTxHash, proposalId)
            }?.let(MasternodeYesNoVote::fromJson)
        }

    /**
     * Vote on [proposalId] for a masternode and wait for the response: the vote is signed
     * with the masternode voting key derived from [votingPrivateKey] and broadcast for
     * [proTxHash]. A masternode may vote 5 times on a proposal, but not give the answer it
     * already gave. A vote from a wallet that is not a masternode is refused by Platform
     * (no voter identity), the expected outcome.
     *
     * @param proTxHash 32-byte pro_tx_hash in wire order: the orientation `Txid` stores,
     *   which a parsed ProRegTx yields. NOT the byte order of the hex Core displays, which
     *   is its reverse (see [VoteCasting.castVote]).
     * @param votingPrivateKey 32-byte masternode voting private key; not stored.
     */
    suspend fun castVote(
        proposalId: String,
        choice: YesNoAbstainVoteChoice,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
    ) {
        sendCastVote(proposalId, choice, proTxHash, votingPrivateKey, wantWaitResult = false)
    }

    /**
     * [castVote], also returning the evidence of the vote's wait: the same vote, refused and failing
     * exactly as [castVote] is. A returned result means the vote went through, whatever it holds:
     * - [WaitEvidenceResult.Available]: what Rust verified of the wait, the receipt, the proof's
     *   guarantee and the state before the vote's block;
     * - [WalletWriteEvidenceResult.NotWritten]: the call returned no evidence, a bug on the Rust
     *   side, which logs it, or a JVM that could not hold its text;
     * - [WalletWriteEvidenceResult.Unreadable]: evidence this SDK version cannot read, with what
     *   did not read.
     *
     * Neither of the last two means that the vote failed, so neither is a reason to send it
     * again.
     */
    suspend fun castVoteWithWaitResult(
        proposalId: String,
        choice: YesNoAbstainVoteChoice,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
    ): WaitEvidenceResult =
        waitEvidenceResult(sendCastVote(proposalId, choice, proTxHash, votingPrivateKey, wantWaitResult = true))

    private suspend fun sendCastVote(
        proposalId: String,
        choice: YesNoAbstainVoteChoice,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        wantWaitResult: Boolean,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            DecisionProposalsNative.castVote(
                sdk.handle,
                proposalId,
                choice.discriminant,
                proTxHash,
                votingPrivateKey,
                sdk.network.ffiValue,
                wantWaitResult,
            )
        }
    }

    /**
     * Vote on [proposalId] for a masternode with [voter], the signer of its stored voting key,
     * and wait for the response: the vote of the `votingPrivateKey` overload, for a key the
     * app stores ([org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore]). Kotlin
     * counterpart of the signer form of `SDK.castDecisionProposalVote` in Swift's
     * `SDK+DecisionProposals.swift`.
     *
     * Call it inside `PlatformWalletManager.withStoredMasternodeVotingKey`, which supplies
     * [voter]. Rust builds the ECDSA_HASH160 voting key from the voter's voting address and
     * asks the signer to sign with it. The voter's signer and the SDK both stay alive until
     * the call returns.
     *
     * @param proTxHash 32-byte pro_tx_hash in wire order, as for the `votingPrivateKey`
     *   overload.
     * @param voter the signer of the masternode's stored voting key.
     * @throws IllegalStateException when [voter] is used after its call ended.
     */
    suspend fun castVote(
        proposalId: String,
        choice: YesNoAbstainVoteChoice,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ) {
        sendCastVote(proposalId, choice, proTxHash, voter, wantWaitResult = false)
    }

    /**
     * [castVote], also returning the evidence of the vote's wait: the same vote, refused and failing
     * exactly as [castVote] is. A returned result means the vote went through, whatever it holds:
     * - [WaitEvidenceResult.Available]: what Rust verified of the wait, the receipt, the proof's
     *   guarantee and the state before the vote's block;
     * - [WalletWriteEvidenceResult.NotWritten]: the call returned no evidence, a bug on the Rust
     *   side, which logs it, or a JVM that could not hold its text;
     * - [WalletWriteEvidenceResult.Unreadable]: evidence this SDK version cannot read, with what
     *   did not read.
     *
     * Neither of the last two means that the vote failed, so neither is a reason to send it
     * again.
     */
    suspend fun castVoteWithWaitResult(
        proposalId: String,
        choice: YesNoAbstainVoteChoice,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ): WaitEvidenceResult =
        waitEvidenceResult(sendCastVote(proposalId, choice, proTxHash, voter, wantWaitResult = true))

    private suspend fun sendCastVote(
        proposalId: String,
        choice: YesNoAbstainVoteChoice,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
        wantWaitResult: Boolean,
    ): String? = voter.withSignerHandle(sdk.network, proTxHash) { signerHandle, checkedHash ->
        sdk.queryGate.op {
            mapNativeErrors {
                DecisionProposalsNative.castVoteWithSigner(
                    sdk.handle,
                    proposalId,
                    choice.discriminant,
                    checkedHash,
                    voter.votingAddress,
                    signerHandle,
                    wantWaitResult,
                )
            }
        }
    }
}

/**
 * Creating and editing decision proposals through the platform wallet: the Kotlin
 * counterpart of Swift's `ManagedPlatformWallet` decision proposal slice
 * (`ManagedPlatformWalletDecisionProposals.swift`). Reach it through
 * `PlatformWalletManager.decisionProposals`; callers thread the wallet handle and the
 * manager's `signerHandle` into each call, as for the wallet's document calls.
 *
 * Each call is one native call (`platform_wallet_decision_proposal_create` / `_edit`): the
 * wallet builds the proposal (or reads the stored one and edits it), picks the signing key,
 * broadcasts and waits for Platform to confirm. Nothing is decided or checked here.
 *
 * Both writes have a `...WithWaitResult` twin, as Swift's `ManagedPlatformWallet` has: the
 * same call, refusing, failing and succeeding exactly as the plain form does, that also hands
 * back the evidence of its wait beside the value ([WalletWriteResult]). The plain form asks for
 * none and reads none. A proposal is a document, so the one step is
 * [WriteStep.DocumentCreate][org.dashfoundation.dashsdk.batch.WriteStep.DocumentCreate] for a
 * create and [WriteStep.DocumentReplace][org.dashfoundation.dashsdk.batch.WriteStep.DocumentReplace]
 * for an edit, and it always holds what the wait established: these writes give no absent reason.
 *
 * - A returned result means the write succeeded. A thrown error is the plain form's, and does
 *   not by itself mean that nothing was sent: read its payment class
 *   ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) and resolve the wallet's
 *   pending operation ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations])
 *   before running the write again. A panic in the native call is such an error, classed as
 *   possibly sent.
 * - An evidence with no steps means this call holds no result of a wait. It never means that
 *   nothing was sent: the write's value, not its evidence, decides whether to try again.
 *
 * Cancellation: native code cannot see a coroutine's cancellation, so a write can complete
 * after its caller was cancelled. The coroutine that made the call then still receives
 * what Platform confirmed (see [opReturningCompletedResult]) instead of an exception, so it
 * can record a paid create rather than pay for it again. That coroutine stays
 * cancelled, so handle the result before its next suspension point. Code outside the
 * coroutine never gets the result: awaiting its `Deferred` throws a
 * `CancellationException`, and joining its `Job` only returns.
 */
class DecisionProposalTransactions internal constructor(
    private val gate: TeardownGate?,
    /** The JNI calls of the two writes; tests replace it. */
    private val native: DecisionProposalWritesNative = DecisionProposalWritesNative.Jni,
) {

    /**
     * Create and broadcast a decision proposal of [ownerId] asking what [params] says,
     * signed via [signerHandle] with a key the wallet selects. The create states the
     * decision proposal fund (0.5 Dash at protocol version 15), paid by the owner on top of
     * the fees.
     *
     * @param walletHandle the handle of the wallet that holds [ownerId].
     * @param ownerId the proposer's 32-byte identity id.
     * @return the proposal Platform confirmed: its id and the document's canonical JSON.
     */
    suspend fun create(
        walletHandle: Long,
        ownerId: ByteArray,
        params: DecisionProposalParams,
        signerHandle: Long,
    ): CreatedDecisionProposal = gate.opReturningCompletedResult {
        sendCreate(walletHandle, ownerId, params, signerHandle, null)
    }

    /**
     * [create] with the evidence of its wait beside the proposal. Its one step is
     * [WriteStep.DocumentCreate][org.dashfoundation.dashsdk.batch.WriteStep.DocumentCreate].
     * Port of Swift's `ManagedPlatformWallet.createDecisionProposalWithWaitResult`. See
     * [DecisionProposalTransactions] for what a returned result, a thrown error and an evidence
     * with no steps mean.
     */
    suspend fun createWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        params: DecisionProposalParams,
        signerHandle: Long,
    ): WalletWriteResult<CreatedDecisionProposal> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val created = sendCreate(walletHandle, ownerId, params, signerHandle, out)
        walletWriteResult(out) { created }
    }

    /** The body [create] and its twin share. */
    private fun sendCreate(
        walletHandle: Long,
        ownerId: ByteArray,
        params: DecisionProposalParams,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): CreatedDecisionProposal {
        val proposalId = ByteArray(PROPOSAL_ID_SIZE)
        val documentJson = mapNativeErrors {
            native.create(
                walletHandle,
                ownerId,
                params.title,
                params.description,
                params.url,
                params.passPercent,
                params.minimumTurnoutPercent,
                params.endDateMs,
                signerHandle,
                proposalId,
                waitResultOut,
            )
        }
        // The proposal is already filed and paid for: a result Kotlin cannot
        // build carries Rust's handback class.
        return readingPaidOutput("the created proposal") {
            CreatedDecisionProposal(id = proposalId.toBase58String(), documentJson = documentJson)
        }
    }

    /**
     * Give the proposal [proposalId] of [ownerId] the text [edit] sets and broadcast the
     * replace, signed via [signerHandle] with a key the wallet selects as [create] does.
     *
     * The wallet reads the proposal once and puts the edit at the revision after the one
     * read: if another edit lands in between, Platform refuses this one (its
     * [DashSdkError.consensusError] code is 40106) rather than overwrite it, and the caller
     * reads the proposal again before offering the edit anew. rs-sdk refuses an edit that
     * changes nothing, and Platform one more than a day after the proposal was created.
     *
     * @param proposalId the proposal's 32-byte id.
     * @return the confirmed document's canonical JSON, at its new revision.
     * @throws DashSdkError.PlatformWallet.NotFound when there is no such proposal.
     */
    suspend fun edit(
        walletHandle: Long,
        ownerId: ByteArray,
        proposalId: ByteArray,
        edit: DecisionProposalEdit,
        signerHandle: Long,
    ): String = gate.opReturningCompletedResult {
        sendEdit(walletHandle, ownerId, proposalId, edit, signerHandle, null)
    }

    /**
     * [edit] with the evidence of its wait beside the document. Its one step is
     * [WriteStep.DocumentReplace][org.dashfoundation.dashsdk.batch.WriteStep.DocumentReplace].
     * Port of Swift's `ManagedPlatformWallet.editDecisionProposalWithWaitResult`.
     */
    suspend fun editWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        proposalId: ByteArray,
        edit: DecisionProposalEdit,
        signerHandle: Long,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val documentJson = sendEdit(walletHandle, ownerId, proposalId, edit, signerHandle, out)
        walletWriteResult(out) { documentJson }
    }

    /** The body [edit] and its twin share. */
    private fun sendEdit(
        walletHandle: Long,
        ownerId: ByteArray,
        proposalId: ByteArray,
        edit: DecisionProposalEdit,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String {
        val url = edit.url.toNative()
        return mapNativeErrors {
            native.edit(
                walletHandle,
                ownerId,
                proposalId,
                edit.title,
                edit.description,
                url.url,
                url.removeUrl,
                signerHandle,
                waitResultOut,
            )
        }
    }

    private companion object {
        /** The length of the id the create writes back. */
        const val PROPOSAL_ID_SIZE = 32
    }
}

/**
 * The JNI calls behind [DecisionProposalTransactions], one seam so unit tests can stand in for
 * the native library, which JVM tests never load. Production uses [Jni]. Each takes
 * `waitResultOut`, null for no evidence or a one-element array that receives the text
 * (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface DecisionProposalWritesNative {
    fun create(
        walletHandle: Long, ownerId: ByteArray, title: String, description: String, url: String?, passPercent: Int,
        minimumTurnoutPercent: Int, endDateMs: Long, signerHandle: Long, outProposalId: ByteArray,
        waitResultOut: Array<String?>?,
    ): String

    fun edit(
        walletHandle: Long, ownerId: ByteArray, proposalId: ByteArray, title: String?, description: String?,
        url: String?, removeUrl: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    /** [DecisionProposalsNative]'s exports. */
    object Jni : DecisionProposalWritesNative {
        override fun create(
            walletHandle: Long, ownerId: ByteArray, title: String, description: String, url: String?,
            passPercent: Int, minimumTurnoutPercent: Int, endDateMs: Long, signerHandle: Long,
            outProposalId: ByteArray, waitResultOut: Array<String?>?,
        ): String = DecisionProposalsNative.create(
            walletHandle, ownerId, title, description, url, passPercent, minimumTurnoutPercent, endDateMs,
            signerHandle, outProposalId, waitResultOut,
        )

        override fun edit(
            walletHandle: Long, ownerId: ByteArray, proposalId: ByteArray, title: String?, description: String?,
            url: String?, removeUrl: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = DecisionProposalsNative.edit(
            walletHandle, ownerId, proposalId, title, description, url, removeUrl, signerHandle, waitResultOut,
        )
    }
}

/**
 * The value a native call returned. Null is reserved for a thrown error (already raised by
 * the JNI layer) or an absence the call can report; for a call that always answers, null is
 * a broken native result.
 */
private fun <T : Any> T?.returned(call: String): T =
    this ?: throw DashSdkError.InternalError("DecisionProposalsNative.$call returned nothing")
