package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.batch.evidenceOrThrow
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyNotStoredException
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore
import org.dashfoundation.dashsdk.voting.ContestedIndexValue
import org.dashfoundation.dashsdk.voting.DecisionProposalEdit
import org.dashfoundation.dashsdk.voting.DecisionProposalParams
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyAddress
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalEdit
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalParams
import org.dashfoundation.dashsdk.voting.ProposalChoiceParams
import org.dashfoundation.dashsdk.wallet.castMasternodeContestedResourceVote
import org.dashfoundation.dashsdk.wallet.castMasternodeContestedResourceVoteWithWaitResult
import org.dashfoundation.dashsdk.wallet.fetchContestVoteState
import org.dashfoundation.dashsdk.wallet.loadAndStoreMasternodeIdentity

/**
 * The voting area's module, `DashSdkVoting`: the codegen spec of
 * `src/NativeDashSdkVoting.ts` over the Kotlin SDK, built as
 * [DashSdkWalletModule] is.
 *
 * Every call reads all its arguments first ([VotingArgs], [VotingMarshal]),
 * then makes its Kotlin SDK call and converts the result. A stored-key vote
 * is the one call the Kotlin SDK documents for it: the vote inside
 * `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`, which
 * supplies its signer for the key the identity's stored row names. Where an
 * omitted optional argument meets a Kotlin SDK parameter with a default, the
 * SDK's declared default is passed (`0` for "no bound" or "the SDK's default
 * limit", `null` for the first page).
 */
class DashSdkVotingModule(reactContext: ReactApplicationContext) : NativeDashSdkVotingSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    // ── Emergency switches ─────────────────────────────────────────────

    /** `Sdk.emergencySwitches.snapshot()`. */
    override fun fetchEmergencySwitches(managerId: String?, promise: Promise) = calls.run(promise) {
        map(VotingMarshal.emergencySwitches(entry(managerId).sdk.emergencySwitches.snapshot()))
    }

    // ── Decision proposals ─────────────────────────────────────────────

    /** `Sdk.decisionProposals.fetch(proposalId)`. */
    override fun fetchDecisionProposal(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            entry(managerId).sdk.decisionProposals.fetch(id)?.let { map(VotingMarshal.decisionProposal(it)) }
        }

    /** `Sdk.decisionProposals.listByEndDate(endDateFromMs, endDateToMs, limit, startAfter)`. */
    override fun listDecisionProposalsByEndDate(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val from = given.optDecimal("fromMs")
            val to = given.optDecimal("toMs")
            val limit = given.optCount("limit")
            val startAfter = given.optString("startAfter")
            val page = entry(managerId).sdk.decisionProposals.listByEndDate(
                endDateFromMs = from ?: 0,
                endDateToMs = to ?: 0,
                limit = limit ?: 0,
                startAfter = startAfter,
            )
            array(page.map(VotingMarshal::decisionProposal))
        }

    /** `Sdk.decisionProposals.listByOwner(ownerId, limit, startAfter)`. */
    override fun listDecisionProposalsByOwner(
        managerId: String?,
        ownerId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val owner = Marshal.present(ownerId, "ownerId")
        val given = VotingArgs.of(args, "args")
        val limit = given.optCount("limit")
        val startAfter = given.optString("startAfter")
        val page = entry(managerId).sdk.decisionProposals.listByOwner(owner, limit ?: 0, startAfter)
        array(page.map(VotingMarshal::decisionProposal))
    }

    /** `Sdk.decisionProposals.listByCreatedAt(limit, startAfter)`. */
    override fun listDecisionProposalsByCreatedAt(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val limit = given.optCount("limit")
            val startAfter = given.optString("startAfter")
            val page = entry(managerId).sdk.decisionProposals.listByCreatedAt(limit ?: 0, startAfter)
            array(page.map(VotingMarshal::decisionProposal))
        }

    /** `Sdk.decisionProposals.endDate(requestedEndDateMs)`. */
    override fun decisionProposalEndDate(managerId: String?, requestedEndDateMs: String?, promise: Promise) =
        calls.run(promise) {
            val requested = Marshal.long(Marshal.present(requestedEndDateMs, "requestedEndDateMs"), "requestedEndDateMs")
            Marshal.decimal(entry(managerId).sdk.decisionProposals.endDate(requested))
        }

    /** `Sdk.decisionProposals.votePollId(proposalId)`. */
    override fun decisionProposalVotePollId(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            entry(managerId).sdk.decisionProposals.votePollId(id)
        }

    /** `Sdk.decisionProposals.votePollState(proposalId)`. */
    override fun decisionProposalVotePollState(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            entry(managerId).sdk.decisionProposals.votePollState(id)?.let { map(VotingMarshal.pollState(it)) }
        }

    /** `Sdk.decisionProposals.masternodeVote(proTxHash, proposalId)`. */
    override fun decisionProposalMasternodeVote(
        managerId: String?,
        proposalId: String?,
        proTxHash: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(proposalId, "proposalId")
        val proTx = proTxHashBytes(proTxHash)
        entry(managerId).sdk.decisionProposals.masternodeVote(proTx, id)
            ?.let { map(VotingMarshal.masternodeYesNoVote(it)) }
    }

    /** `PlatformWalletManager.decisionProposals.create(walletHandle, ownerId, params, signerHandle)`. */
    override fun createDecisionProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        params: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { createDecisionProposal(managerId, walletId, ownerIdentityId, params, wantWaitResult = false) }

    /** [createDecisionProposal] with `decisionProposals.createWithWaitResult`: `WalletWriteResult`. */
    override fun createDecisionProposalWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        params: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { createDecisionProposal(managerId, walletId, ownerIdentityId, params, wantWaitResult = true) }

    private suspend fun ModuleCalls.createDecisionProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        params: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val given = VotingArgs.of(params, "params")
        val proposal = DecisionProposalParams(
            title = given.string("title"),
            description = given.string("description"),
            url = given.optString("url"),
            passPercent = given.percent("passPercent"),
            minimumTurnoutPercent = given.percent("minimumTurnoutPercent"),
            endDateMs = given.decimal("endDateMs"),
        )
        val entry = entry(managerId)
        val proposals = entry.manager.decisionProposals
        val handle = entry.wallet(wallet).handle
        if (!wantWaitResult) {
            val created = proposals.create(handle, owner, proposal, entry.manager.signerHandle)
            return map(VotingMarshal.createdDocument(created.id, created.documentJson))
        }
        val written = proposals.createWithWaitResult(handle, owner, proposal, entry.manager.signerHandle)
        val created = written.value
        return map(
            BatchMarshal.walletWriteResult(VotingMarshal.createdDocument(created.id, created.documentJson), written.evidence),
        )
    }

    /** `PlatformWalletManager.decisionProposals.edit(walletHandle, ownerId, proposalId, edit, signerHandle)`. */
    override fun editDecisionProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        edit: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        editDecisionProposal(managerId, walletId, ownerIdentityId, proposalId, edit, wantWaitResult = false)
    }

    /** [editDecisionProposal] with `decisionProposals.editWithWaitResult`: `WalletWriteResult`. */
    override fun editDecisionProposalWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        edit: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        editDecisionProposal(managerId, walletId, ownerIdentityId, proposalId, edit, wantWaitResult = true)
    }

    private suspend fun ModuleCalls.editDecisionProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        edit: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val proposal = VotingBase58.id(Marshal.present(proposalId, "proposalId"), "proposalId")
        val given = VotingArgs.of(edit, "edit")
        val change = DecisionProposalEdit(
            title = given.optString("title"),
            description = given.optString("description"),
            url = VotingMarshal.urlChange(given),
        )
        val entry = entry(managerId)
        val proposals = entry.manager.decisionProposals
        val handle = entry.wallet(wallet).handle
        if (!wantWaitResult) {
            return proposals.edit(handle, owner, proposal, change, entry.manager.signerHandle)
        }
        val written = proposals.editWithWaitResult(handle, owner, proposal, change, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    /** Inside `withStoredMasternodeVotingKey(voter.identityId)`, `Sdk.decisionProposals.castVote(proposalId, choice, proTxHash, voter)`. */
    override fun castDecisionProposalVote(
        managerId: String?,
        proposalId: String?,
        choice: String?,
        voter: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { castDecisionProposalVote(managerId, proposalId, choice, voter, wantWaitResult = false) }

    /** [castDecisionProposalVote] with `Sdk.decisionProposals.castVoteWithWaitResult`: `WaitEvidence`. */
    override fun castDecisionProposalVoteWithWaitResult(
        managerId: String?,
        proposalId: String?,
        choice: String?,
        voter: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { castDecisionProposalVote(managerId, proposalId, choice, voter, wantWaitResult = true) }

    private suspend fun ModuleCalls.castDecisionProposalVote(
        managerId: String?,
        proposalId: String?,
        choice: String?,
        voter: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val id = Marshal.present(proposalId, "proposalId")
        val answer = VotingMarshal.yesNoChoice(Marshal.present(choice, "choice"), "choice")
        val masternode = VotingMarshal.voter(VotingArgs.of(voter, "voter"))
        val entry = entry(managerId)
        val evidence = entry.manager.withStoredMasternodeVotingKey(masternode.identityId) { signer ->
            if (wantWaitResult) {
                // D-100: the SDK returns the evidence or why there is none; JavaScript still rejects for none.
                entry.sdk.decisionProposals.castVoteWithWaitResult(id, answer, masternode.proTxHash, signer).evidenceOrThrow()
            } else {
                entry.sdk.decisionProposals.castVote(id, answer, masternode.proTxHash, signer)
                null
            }
        }
        return evidence?.let { map(BatchMarshal.waitEvidence(it)) }
    }

    // ── Multiple choice proposals ──────────────────────────────────────

    /** `Sdk.multipleChoiceProposals.fetch(proposalId)`. */
    override fun fetchMultipleChoiceProposal(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            entry(managerId).sdk.multipleChoiceProposals.fetch(id)?.let { map(VotingMarshal.multipleChoiceProposal(it)) }
        }

    /** `Sdk.multipleChoiceProposals.listByOwner(ownerId, limit, startAfter)`. */
    override fun listMultipleChoiceProposalsByOwner(
        managerId: String?,
        ownerId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val owner = Marshal.present(ownerId, "ownerId")
        val given = VotingArgs.of(args, "args")
        val limit = given.optCount("limit")
        val startAfter = given.optString("startAfter")
        val page = entry(managerId).sdk.multipleChoiceProposals.listByOwner(owner, limit ?: 0, startAfter)
        array(page.map(VotingMarshal::multipleChoiceProposal))
    }

    /** `Sdk.multipleChoiceProposals.listByCreatedAt(limit, startAfter)`. */
    override fun listMultipleChoiceProposalsByCreatedAt(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val limit = given.optCount("limit")
            val startAfter = given.optString("startAfter")
            val page = entry(managerId).sdk.multipleChoiceProposals.listByCreatedAt(limit ?: 0, startAfter)
            array(page.map(VotingMarshal::multipleChoiceProposal))
        }

    /** `Sdk.multipleChoiceProposals.vote(proposalId)`. */
    override fun multipleChoiceProposalVote(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            map(VotingMarshal.multipleChoiceProposalVote(entry(managerId).sdk.multipleChoiceProposals.vote(id)))
        }

    /** `Sdk.multipleChoiceProposals.keptChoice(proposalId)`. */
    override fun multipleChoiceProposalKeptChoice(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            entry(managerId).sdk.multipleChoiceProposals.keptChoice(id)?.let { map(VotingMarshal.proposalChoice(it)) }
        }

    /** `Sdk.multipleChoiceProposals.masternodeVote(proTxHash, proposalId)`. */
    override fun multipleChoiceProposalMasternodeVote(
        managerId: String?,
        proposalId: String?,
        proTxHash: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(proposalId, "proposalId")
        val proTx = proTxHashBytes(proTxHash)
        entry(managerId).sdk.multipleChoiceProposals.masternodeVote(proTx, id)
            ?.let { map(VotingMarshal.multipleChoiceVoteChoice(it)) }
    }

    /** `Sdk.multipleChoiceProposals.processingFee()`, credits as a decimal string. */
    override fun multipleChoiceProposalProcessingFee(managerId: String?, promise: Promise) = calls.run(promise) {
        entry(managerId).sdk.multipleChoiceProposals.processingFee().toString()
    }

    /** `Sdk.multipleChoiceProposals.choiceFundToJoin(proposalId)`, credits as a decimal string. */
    override fun multipleChoiceProposalChoiceFundToJoin(managerId: String?, proposalId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(proposalId, "proposalId")
            entry(managerId).sdk.multipleChoiceProposals.choiceFundToJoin(id).toString()
        }

    /** `PlatformWalletManager.multipleChoiceProposals.create(walletHandle, ownerId, params, signerHandle)`. */
    override fun createMultipleChoiceProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        params: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        createMultipleChoiceProposal(managerId, walletId, ownerIdentityId, params, wantWaitResult = false)
    }

    /** [createMultipleChoiceProposal] with `multipleChoiceProposals.createWithWaitResult`: `WalletWriteResult`. */
    override fun createMultipleChoiceProposalWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        params: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        createMultipleChoiceProposal(managerId, walletId, ownerIdentityId, params, wantWaitResult = true)
    }

    private suspend fun ModuleCalls.createMultipleChoiceProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        params: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val given = VotingArgs.of(params, "params")
        val proposal = MultipleChoiceProposalParams(
            title = given.string("title"),
            descriptionDocument = given.optObj("descriptionDocument")?.let(VotingMarshal::descriptionDocument),
            url = given.optString("url"),
            open = given.bool("open"),
        )
        val entry = entry(managerId)
        val proposals = entry.manager.multipleChoiceProposals
        val handle = entry.wallet(wallet).handle
        if (!wantWaitResult) {
            val created = proposals.create(handle, owner, proposal, entry.manager.signerHandle)
            return map(VotingMarshal.createdDocument(created.id, created.documentJson))
        }
        val written = proposals.createWithWaitResult(handle, owner, proposal, entry.manager.signerHandle)
        val created = written.value
        return map(
            BatchMarshal.walletWriteResult(VotingMarshal.createdDocument(created.id, created.documentJson), written.evidence),
        )
    }

    /** `PlatformWalletManager.multipleChoiceProposals.edit(walletHandle, ownerId, proposalId, edit, signerHandle)`. */
    override fun editMultipleChoiceProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        edit: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        editMultipleChoiceProposal(managerId, walletId, ownerIdentityId, proposalId, edit, wantWaitResult = false)
    }

    /** [editMultipleChoiceProposal] with `multipleChoiceProposals.editWithWaitResult`: `WalletWriteResult`. */
    override fun editMultipleChoiceProposalWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        edit: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        editMultipleChoiceProposal(managerId, walletId, ownerIdentityId, proposalId, edit, wantWaitResult = true)
    }

    private suspend fun ModuleCalls.editMultipleChoiceProposal(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        edit: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val proposal = VotingBase58.id(Marshal.present(proposalId, "proposalId"), "proposalId")
        val given = VotingArgs.of(edit, "edit")
        val change = MultipleChoiceProposalEdit(
            title = given.optString("title"),
            descriptionDocument = VotingMarshal.change(given, "descriptionDocument") {
                VotingMarshal.descriptionDocument(it.obj("value"))
            },
            url = VotingMarshal.change(given, "url") { it.string("value") },
        )
        val entry = entry(managerId)
        val proposals = entry.manager.multipleChoiceProposals
        val handle = entry.wallet(wallet).handle
        if (!wantWaitResult) {
            return proposals.edit(handle, owner, proposal, change, entry.manager.signerHandle)
        }
        val written = proposals.editWithWaitResult(handle, owner, proposal, change, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    /** `PlatformWalletManager.multipleChoiceProposals.enterChoice(walletHandle, ownerId, proposalId, params, signerHandle)`. */
    override fun enterMultipleChoiceProposalChoice(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        params: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        enterMultipleChoiceProposalChoice(managerId, walletId, ownerIdentityId, proposalId, params, wantWaitResult = false)
    }

    /** [enterMultipleChoiceProposalChoice] with `multipleChoiceProposals.enterChoiceWithWaitResult`: `WalletWriteResult`. */
    override fun enterMultipleChoiceProposalChoiceWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        params: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        enterMultipleChoiceProposalChoice(managerId, walletId, ownerIdentityId, proposalId, params, wantWaitResult = true)
    }

    private suspend fun ModuleCalls.enterMultipleChoiceProposalChoice(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        proposalId: String?,
        params: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val proposal = VotingBase58.id(Marshal.present(proposalId, "proposalId"), "proposalId")
        val given = VotingArgs.of(params, "params")
        val choice = ProposalChoiceParams(title = given.string("title"), description = given.optString("description"))
        val entry = entry(managerId)
        val proposals = entry.manager.multipleChoiceProposals
        val handle = entry.wallet(wallet).handle
        if (!wantWaitResult) {
            val entered = proposals.enterChoice(handle, owner, proposal, choice, entry.manager.signerHandle)
            return map(VotingMarshal.createdDocument(entered.id, entered.documentJson))
        }
        val written = proposals.enterChoiceWithWaitResult(handle, owner, proposal, choice, entry.manager.signerHandle)
        val entered = written.value
        return map(
            BatchMarshal.walletWriteResult(VotingMarshal.createdDocument(entered.id, entered.documentJson), written.evidence),
        )
    }

    /** Inside `withStoredMasternodeVotingKey(voter.identityId)`, `Sdk.multipleChoiceProposals.castVote(proposalId, choice, proTxHash, voter)`. */
    override fun castMultipleChoiceProposalVote(
        managerId: String?,
        proposalId: String?,
        choice: ReadableMap?,
        voter: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { castMultipleChoiceProposalVote(managerId, proposalId, choice, voter, wantWaitResult = false) }

    /** [castMultipleChoiceProposalVote] with `Sdk.multipleChoiceProposals.castVoteWithWaitResult`: `WaitEvidence`. */
    override fun castMultipleChoiceProposalVoteWithWaitResult(
        managerId: String?,
        proposalId: String?,
        choice: ReadableMap?,
        voter: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { castMultipleChoiceProposalVote(managerId, proposalId, choice, voter, wantWaitResult = true) }

    private suspend fun ModuleCalls.castMultipleChoiceProposalVote(
        managerId: String?,
        proposalId: String?,
        choice: ReadableMap?,
        voter: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val id = Marshal.present(proposalId, "proposalId")
        val answer = VotingMarshal.multipleChoiceVote(VotingArgs.of(choice, "choice"))
        val masternode = VotingMarshal.voter(VotingArgs.of(voter, "voter"))
        val entry = entry(managerId)
        val evidence = entry.manager.withStoredMasternodeVotingKey(masternode.identityId) { signer ->
            if (wantWaitResult) {
                // D-100: the SDK returns the evidence or why there is none; JavaScript still rejects for none.
                entry.sdk.multipleChoiceProposals.castVoteWithWaitResult(id, answer, masternode.proTxHash, signer).evidenceOrThrow()
            } else {
                entry.sdk.multipleChoiceProposals.castVote(id, answer, masternode.proTxHash, signer)
                null
            }
        }
        return evidence?.let { map(BatchMarshal.waitEvidence(it)) }
    }

    // ── Contested resources (DPNS contests) ────────────────────────────

    /** `Sdk.dpns.normalizeLabel(label)`. */
    override fun normalizeDpnsLabel(managerId: String?, label: String?, promise: Promise) = calls.run(promise) {
        val text = Marshal.present(label, "label")
        entry(managerId).sdk.dpns.normalizeLabel(text)
    }

    /** `ContestedIndexValue.text(value)`. */
    override fun contestedIndexValueText(value: String?, promise: Promise) = calls.run(promise) {
        ContestedIndexValue.text(Marshal.present(value, "value"))
    }

    /** `ManagedPlatformWallet.fetchContestVoteState(identityId, label)`; `null` when there is no such contest. */
    override fun fetchContestVoteState(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        label: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val text = Marshal.present(label, "label")
        val wallet = entry(managerId).wallet(walletIdBytes(walletId))
        wallet.fetchContestVoteState(identity, text)?.let { map(VotingMarshal.contestVoteState(it)) }
    }

    /** Inside `withStoredMasternodeVotingKey(voter.identityId)`, `PlatformWalletManager.voteCasting.castVote(sdk, ..., voter)`. */
    override fun castContestedResourceVote(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { castContestedResourceVote(managerId, args, wantWaitResult = false) }

    /** [castContestedResourceVote] with `PlatformWalletManager.voteCasting.castVoteWithWaitResult`: `WaitEvidence`. */
    override fun castContestedResourceVoteWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { castContestedResourceVote(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.castContestedResourceVote(managerId: String?, args: ReadableMap?, wantWaitResult: Boolean): Any? {
        val given = VotingArgs.of(args, "args")
        val poll = VotingMarshal.poll(given)
        val choice = VotingMarshal.contestedChoice(given.obj("choice"))
        val masternode = VotingMarshal.voter(given.obj("voter"))
        val entry = entry(managerId)
        val evidence = entry.manager.withStoredMasternodeVotingKey(masternode.identityId) { signer ->
            val voting = entry.manager.voteCasting
            if (wantWaitResult) {
                // D-100: the SDK returns the evidence or why there is none; JavaScript still rejects for none.
                voting.castVoteWithWaitResult(
                    entry.sdk,
                    poll.dataContractId,
                    poll.documentTypeName,
                    poll.indexName,
                    poll.indexValues,
                    choice,
                    masternode.proTxHash,
                    signer,
                ).evidenceOrThrow()
            } else {
                voting.castVote(
                    entry.sdk,
                    poll.dataContractId,
                    poll.documentTypeName,
                    poll.indexName,
                    poll.indexValues,
                    choice,
                    masternode.proTxHash,
                    signer,
                )
                null
            }
        }
        return evidence?.let { map(BatchMarshal.waitEvidence(it)) }
    }

    /**
     * `PlatformWalletManager.castMasternodeContestedResourceVote(walletId, proTxHash, ..., votingKeyIndexHint)`:
     * the `ProviderVotingKeys` index of the key that signed.
     */
    override fun castMasternodeContestedResourceVote(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { castMasternodeContestedResourceVote(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [castMasternodeContestedResourceVote] with
     * `PlatformWalletManager.castMasternodeContestedResourceVoteWithWaitResult`: `WalletWriteResult`, as a wallet
     * write. Its evidence is converted behind [BatchMarshal.walletWriteEvidence], so a conversion failure after the
     * vote went through gives `unreadable` with the key's index kept and never rejects. The `...WithWaitResult`
     * forms of the three other votes resolve with a `WaitEvidence` alone and have no such guard yet (issue 8191).
     */
    override fun castMasternodeContestedResourceVoteWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { castMasternodeContestedResourceVote(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.castMasternodeContestedResourceVote(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val given = VotingArgs.of(args, "args")
        val poll = VotingMarshal.poll(given)
        val proTxHash = given.hex("proTxHash", VotingMarshal.PRO_TX_HASH_LENGTH)
        val choice = VotingMarshal.contestedChoice(given.obj("choice"))
        val hint = given.optCount("votingKeyIndexHint")?.toLong()
        val manager = entry(managerId).manager
        if (!wantWaitResult) {
            val keyIndex = manager.castMasternodeContestedResourceVote(
                walletId = wallet,
                proTxHash = proTxHash,
                dataContractId = poll.dataContractId,
                documentTypeName = poll.documentTypeName,
                indexName = poll.indexName,
                indexValues = poll.indexValues,
                choice = choice,
                votingKeyIndexHint = hint,
            )
            // A u32, which a JavaScript number carries exactly.
            return keyIndex.toDouble()
        }
        val written = manager.castMasternodeContestedResourceVoteWithWaitResult(
            walletId = wallet,
            proTxHash = proTxHash,
            dataContractId = poll.dataContractId,
            documentTypeName = poll.documentTypeName,
            indexName = poll.indexName,
            indexValues = poll.indexValues,
            choice = choice,
            votingKeyIndexHint = hint,
        )
        return map(BatchMarshal.walletWriteResult(written.value.toDouble(), written.evidence))
    }

    // ── Masternode voting keys ─────────────────────────────────────────

    /** `MasternodeVotingKeyStore.privateKeyBytesFromText(text)`, then `votingAddress(privateKey)`; the key is zeroed. */
    override fun masternodeVotingAddress(managerId: String?, privateKey: String?, promise: Promise) =
        calls.run(promise) {
            val text = Marshal.present(privateKey, "privateKey")
            val store = MasternodeVotingKeyStore(entry(managerId).walletStorage)
            val key = store.privateKeyBytesFromText(text)
            try {
                Marshal.hex(store.votingAddress(key))
            } finally {
                key.fill(0)
            }
        }

    /** `Sdk.voting.loadMasternodeForVoting(wireOrderProTxHash, votingAddress)`. */
    override fun loadMasternodeForVoting(
        managerId: String?,
        proTxHash: String?,
        votingAddress: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val proTx = proTxHashBytes(proTxHash)
        val address = votingAddress?.let { votingKeyAddress(it, "votingAddress") }
        map(VotingMarshal.votingLoad(entry(managerId).sdk.voting.loadMasternodeForVoting(proTx, address)))
    }

    /** `Sdk.voting.checkMasternodeVotingKey(wireOrderProTxHash, votingAddress)`. */
    override fun checkMasternodeVotingKey(
        managerId: String?,
        proTxHash: String?,
        votingAddress: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val proTx = proTxHashBytes(proTxHash)
        val address = votingKeyAddress(Marshal.present(votingAddress, "votingAddress"), "votingAddress")
        map(VotingMarshal.votingKeyCheck(entry(managerId).sdk.voting.checkMasternodeVotingKey(proTx, address)))
    }

    /**
     * The masternode and evonode rows of `identityDao().observeByNetwork(network)`
     * that name a voting key ([VotingMarshal.storedVoters]), their current value.
     * Read only.
     */
    override fun storedMasternodeVoters(managerId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        array(VotingMarshal.storedVoters(entry.database.identityDao().observeByNetwork(entry.network.ffiValue).first()))
    }

    /**
     * `MasternodeVotingKeyStore.votingAddressOfIdentifier` of the identifier
     * `MasternodeVotingKeyStore.storedIdentifierOf(database, voter.identityId, network)`
     * finds on the voter's row; no key is read. Rejects with
     * `MasternodeVotingKeyNotStoredException` when the row names none.
     */
    override fun storedMasternodeVotingAddress(managerId: String?, voter: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val masternode = VotingMarshal.voter(VotingArgs.of(voter, "voter"))
            val entry = entry(managerId)
            val identifier = MasternodeVotingKeyStore.storedIdentifierOf(
                entry.database,
                masternode.identityId,
                entry.network.ffiValue,
            ) ?: throw MasternodeVotingKeyNotStoredException()
            Marshal.hex(MasternodeVotingKeyStore.votingAddressOfIdentifier(identifier))
        }

    /**
     * `MasternodeVotingKeyStore.privateKeyBytesFromText(text)`, then
     * `PlatformWalletManager.loadAndStoreMasternodeIdentity(proTxHash, identityType, key, alias)`:
     * the load and the store (or, for a refused load, the refusal's record) as
     * one operation the manager's close waits for. The key is zeroed.
     */
    override fun loadAndStoreMasternodeIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val proTx = given.hex("proTxHash", VotingMarshal.PRO_TX_HASH_LENGTH)
            val identityType = VotingMarshal.identityType(given.string("identityType"), "args.identityType")
            val text = given.string("votingPrivateKey")
            val alias = given.optString("alias")
            val entry = entry(managerId)
            val key = MasternodeVotingKeyStore(entry.walletStorage).privateKeyBytesFromText(text)
            try {
                map(
                    VotingMarshal.identityLoadStore(
                        entry.manager.loadAndStoreMasternodeIdentity(proTx, identityType, key, alias),
                    ),
                )
            } finally {
                key.fill(0)
            }
        }

    /**
     * A voting key: `MasternodeVotingKeyStore.privateKeyBytesFromText(text)`,
     * then `storeIfAbsent(database, identityId, network, key)` (the port of
     * `KeychainManager.storeSpecialKeyIfAbsent` with `.voting`); the key is
     * zeroed. The identity's row must be stored on the manager's network
     * (by [loadAndStoreMasternodeIdentity]): the Kotlin SDK records a voting
     * key on it, and otherwise rejects (`MasternodeIdentityNotStoredException`).
     *
     * Owner and payout keys are not available: the Kotlin SDK has no slot
     * for them. The arguments are still read first, as on iOS.
     */
    override fun storeMasternodeKey(
        managerId: String?,
        identityId: String?,
        keyType: String?,
        privateKey: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val type = Marshal.present(keyType, "keyType")
        if (type !in listOf("voting", "owner", "payout")) {
            throw BridgeException("keyType must be \"voting\", \"owner\" or \"payout\"")
        }
        val text = Marshal.present(privateKey, "privateKey")
        val entry = entry(managerId)
        if (type != "voting") {
            throw BridgeException(
                Unavailable.onAndroid("storeMasternodeKey", "owner or payout key slot"),
            )
        }
        val store = MasternodeVotingKeyStore(entry.walletStorage)
        val key = store.privateKeyBytesFromText(text)
        try {
            map(VotingMarshal.keyStoreOutcome(store.storeIfAbsent(entry.database, identity, entry.network.ffiValue, key)))
        } finally {
            key.fill(0)
        }
    }

    // ── Voting queries ─────────────────────────────────────────────────
    //
    // Each returns the Kotlin SDK's JSON text unchanged (`null` when the SDK
    // returns none): parsing it here would carry 64-bit numbers as doubles.

    /** `Sdk.voting.contestedResources(...)`, its JSON text. */
    override fun contestedResources(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = VotingArgs.of(args, "args")
        val contractId = given.string("dataContractId")
        val documentType = given.string("documentTypeName")
        val indexName = given.string("indexName")
        val start = given.optStrings("startIndexValues")?.let(VotingMarshal::indexValuesJson)
        val end = given.optStrings("endIndexValues")?.let(VotingMarshal::indexValuesJson)
        val limit = given.optCount("limit")
        val ascending = given.bool("orderAscending")
        entry(managerId).sdk.voting.contestedResources(
            contractId,
            documentType,
            indexName,
            start,
            end,
            limit ?: 0,
            ascending,
        )
    }

    /** `Sdk.voting.contestedResourceVoteState(...)`, with `resultType` as its number; its JSON text. */
    override fun contestedResourceVoteState(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val poll = VotingMarshal.poll(given)
            val resultType = VotingMarshal.resultType(given.string("resultType"), "args.resultType")
            val allowLockedAndAbstaining = given.bool("allowIncludeLockedAndAbstainingVoteTally")
            val count = given.optCount("count")
            entry(managerId).sdk.voting.contestedResourceVoteState(
                poll.dataContractId,
                poll.documentTypeName,
                poll.indexName,
                VotingMarshal.indexValuesJson(poll.indexValues),
                resultType,
                allowLockedAndAbstaining,
                count ?: 0,
            )
        }

    /** `Sdk.voting.contestedResourceVotersForIdentity(...)`, its JSON text. */
    override fun contestedResourceVotersForIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val poll = VotingMarshal.poll(given)
            val contestant = given.string("contestantId")
            val count = given.optCount("count")
            val ascending = given.bool("orderAscending")
            entry(managerId).sdk.voting.contestedResourceVotersForIdentity(
                poll.dataContractId,
                poll.documentTypeName,
                poll.indexName,
                VotingMarshal.indexValuesJson(poll.indexValues),
                contestant,
                count ?: 0,
                ascending,
            )
        }

    /** `Sdk.voting.contestedResourceIdentityVotes(identityId, limit, startAfter, orderAscending)`, its JSON text. */
    override fun contestedResourceIdentityVotes(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val identity = given.string("identityId")
            val limit = given.optCount("limit")
            val startAfter = given.optString("startAfter")
            given.refuseOffset("to page, pass the last vote's vote_poll_id as startAfter")
            val ascending = given.bool("orderAscending")
            entry(managerId).sdk.voting.contestedResourceIdentityVotes(identity, limit ?: 0, startAfter, ascending)
        }

    /**
     * `Sdk.voting.votePollsByEndDate(startTimeMs, true, endTimeMs, true, limit, ascending)`,
     * its JSON text: both bounds included, as Swift's `getVotePollsByEndDate` always has them.
     */
    override fun votePollsByEndDate(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = VotingArgs.of(args, "args")
        val start = given.optDecimal("startTimeMs")
        val end = given.optDecimal("endTimeMs")
        val limit = given.optCount("limit")
        given.refuseOffset("to page, move startTimeMs or endTimeMs to the last timestamp")
        val ascending = given.bool("orderAscending")
        entry(managerId).sdk.voting.votePollsByEndDate(
            startTimeMs = start ?: 0,
            startTimeIncluded = true,
            endTimeMs = end ?: 0,
            endTimeIncluded = true,
            limit = limit ?: 0,
            ascending = ascending,
        )
    }

    // ── Helpers ────────────────────────────────────────────────────────

    /** A required pro_tx_hash argument: 32 bytes as hex, wire order. */
    private fun proTxHashBytes(hex: String?): ByteArray =
        Marshal.bytes(Marshal.present(hex, "proTxHash"), "proTxHash", VotingMarshal.PRO_TX_HASH_LENGTH)

    /** A voting address: 20 bytes as hex. */
    private fun votingKeyAddress(hex: String, field: String): MasternodeVotingKeyAddress =
        MasternodeVotingKeyAddress.of(Marshal.bytes(hex, field, VotingMarshal.VOTING_ADDRESS_LENGTH))
            ?: throw BridgeException("$field must be ${VotingMarshal.VOTING_ADDRESS_LENGTH} bytes")

    companion object {
        const val NAME = NativeDashSdkVotingSpec.NAME
    }
}
