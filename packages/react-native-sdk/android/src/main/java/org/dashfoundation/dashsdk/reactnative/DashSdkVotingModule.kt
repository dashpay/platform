package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore
import org.dashfoundation.dashsdk.voting.ContestedIndexValue
import org.dashfoundation.dashsdk.voting.DecisionProposalEdit
import org.dashfoundation.dashsdk.voting.DecisionProposalParams
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyAddress
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalEdit
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalParams
import org.dashfoundation.dashsdk.voting.ProposalChoiceParams

/**
 * The voting area's module, `DashSdkVoting`: the codegen spec of
 * `src/NativeDashSdkVoting.ts` over the Kotlin SDK, built as
 * [DashSdkWalletModule] is.
 *
 * Every call reads all its arguments first ([VotingArgs], [VotingMarshal]),
 * then makes its Kotlin SDK call and converts the result. A stored-key vote
 * is the one call the Kotlin SDK documents for it: the vote inside
 * `PlatformWalletManager.withStoredMasternodeVotingKey(identifier)`, which
 * supplies its signer. Where an omitted optional argument meets a Kotlin SDK
 * parameter with a default, the SDK's declared default is passed (`0` for "no
 * bound" or "the SDK's default limit", `null` for the first page).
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
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val given = VotingArgs.of(params, "params")
        val proposal = DecisionProposalParams(
            title = given.string("title"),
            description = given.string("description"),
            url = given.optString("url"),
            passPercent = given.count("passPercent"),
            minimumTurnoutPercent = given.count("minimumTurnoutPercent"),
            endDateMs = given.decimal("endDateMs"),
        )
        val entry = entry(managerId)
        val created = entry.manager.decisionProposals.create(
            entry.wallet(wallet).handle,
            owner,
            proposal,
            entry.manager.signerHandle,
        )
        map(VotingMarshal.createdDocument(created.id, created.documentJson))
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
        entry.manager.decisionProposals.edit(
            entry.wallet(wallet).handle,
            owner,
            proposal,
            change,
            entry.manager.signerHandle,
        )
    }

    /** Inside `withStoredMasternodeVotingKey(identifier)`, `Sdk.decisionProposals.castVote(proposalId, choice, proTxHash, voter)`. */
    override fun castDecisionProposalVote(
        managerId: String?,
        proposalId: String?,
        choice: String?,
        voter: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(proposalId, "proposalId")
        val answer = VotingMarshal.yesNoChoice(Marshal.present(choice, "choice"), "choice")
        val masternode = VotingMarshal.voter(VotingArgs.of(voter, "voter"))
        val identifier = masternode.requireIdentifier()
        val entry = entry(managerId)
        entry.manager.withStoredMasternodeVotingKey(identifier) { signer ->
            entry.sdk.decisionProposals.castVote(id, answer, masternode.proTxHash, signer)
        }
        null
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
        val created = entry.manager.multipleChoiceProposals.create(
            entry.wallet(wallet).handle,
            owner,
            proposal,
            entry.manager.signerHandle,
        )
        map(VotingMarshal.createdDocument(created.id, created.documentJson))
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
        entry.manager.multipleChoiceProposals.edit(
            entry.wallet(wallet).handle,
            owner,
            proposal,
            change,
            entry.manager.signerHandle,
        )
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
        val wallet = walletIdBytes(walletId)
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val proposal = VotingBase58.id(Marshal.present(proposalId, "proposalId"), "proposalId")
        val given = VotingArgs.of(params, "params")
        val choice = ProposalChoiceParams(title = given.string("title"), description = given.optString("description"))
        val entry = entry(managerId)
        val entered = entry.manager.multipleChoiceProposals.enterChoice(
            entry.wallet(wallet).handle,
            owner,
            proposal,
            choice,
            entry.manager.signerHandle,
        )
        map(VotingMarshal.createdDocument(entered.id, entered.documentJson))
    }

    /** Inside `withStoredMasternodeVotingKey(identifier)`, `Sdk.multipleChoiceProposals.castVote(proposalId, choice, proTxHash, voter)`. */
    override fun castMultipleChoiceProposalVote(
        managerId: String?,
        proposalId: String?,
        choice: ReadableMap?,
        voter: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(proposalId, "proposalId")
        val answer = VotingMarshal.multipleChoiceVote(VotingArgs.of(choice, "choice"))
        val masternode = VotingMarshal.voter(VotingArgs.of(voter, "voter"))
        val identifier = masternode.requireIdentifier()
        val entry = entry(managerId)
        entry.manager.withStoredMasternodeVotingKey(identifier) { signer ->
            entry.sdk.multipleChoiceProposals.castVote(id, answer, masternode.proTxHash, signer)
        }
        null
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

    /** Not available: the Kotlin SDK has no wallet contest read. The arguments are still read first, as on iOS. */
    override fun fetchContestVoteState(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        label: String?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        identityIdBytes(identityId, "identityId")
        Marshal.present(label, "label")
        throw BridgeException(
            Unavailable.onAndroid("fetchContestVoteState", "ManagedPlatformWallet.fetchContestVoteState"),
        )
    }

    /** Inside `withStoredMasternodeVotingKey(identifier)`, `PlatformWalletManager.voteCasting.castVote(sdk, ..., voter)`. */
    override fun castContestedResourceVote(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val poll = VotingMarshal.poll(given)
            val choice = VotingMarshal.contestedChoice(given.obj("choice"))
            val masternode = VotingMarshal.voter(given.obj("voter"))
            val identifier = masternode.requireIdentifier()
            val entry = entry(managerId)
            entry.manager.withStoredMasternodeVotingKey(identifier) { signer ->
                entry.manager.voteCasting.castVote(
                    entry.sdk,
                    poll.dataContractId,
                    poll.documentTypeName,
                    poll.indexName,
                    poll.indexValues,
                    choice,
                    masternode.proTxHash,
                    signer,
                )
            }
            null
        }

    /** Not available: the Kotlin SDK has no wallet masternode vote. The arguments are still read first, as on iOS. */
    override fun castMasternodeContestedResourceVote(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        val given = VotingArgs.of(args, "args")
        VotingMarshal.poll(given)
        given.hex("proTxHash", VotingMarshal.PRO_TX_HASH_LENGTH)
        VotingMarshal.contestedChoice(given.obj("choice"))
        given.optCount("votingKeyIndexHint")
        throw BridgeException(
            Unavailable.onAndroid(
                "castMasternodeContestedResourceVote",
                "PlatformWalletManager.castMasternodeContestedResourceVote",
            ),
        )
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

    /** The rows of `identityDao().observeByNetwork(network)` that name a voting key, their current value. Read only. */
    override fun storedMasternodeVoters(managerId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        val rows = entry.database.identityDao().observeByNetwork(entry.network.ffiValue).first()
        array(
            rows.mapNotNull { row ->
                row.votingPrivateKeyIdentifier?.let { VotingMarshal.storedVoter(row, it) }
            },
        )
    }

    /** `MasternodeVotingKeyStore.votingAddressOfIdentifier(voter.votingKeyIdentifier)`; no key is read. */
    override fun storedMasternodeVotingAddress(managerId: String?, voter: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val masternode = VotingMarshal.voter(VotingArgs.of(voter, "voter"))
            val identifier = masternode.requireIdentifier()
            entry(managerId)
            Marshal.hex(MasternodeVotingKeyStore.votingAddressOfIdentifier(identifier))
        }

    /**
     * Not available: the Kotlin SDK stores a voting key only on an identity
     * row the host wrote (`MasternodeVotingKeyStore.assignToIdentity`) and has
     * no owner or payout key slot. The arguments are still read first, as on
     * iOS.
     */
    override fun storeMasternodeKey(
        managerId: String?,
        identityId: String?,
        keyType: String?,
        privateKey: String?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        identityIdBytes(identityId, "identityId")
        val type = Marshal.present(keyType, "keyType")
        if (type !in listOf("voting", "owner", "payout")) {
            throw BridgeException("keyType must be \"voting\", \"owner\" or \"payout\"")
        }
        Marshal.present(privateKey, "privateKey")
        throw BridgeException(Unavailable.onAndroid("storeMasternodeKey", "KeychainManager.storeSpecialKeyIfAbsent"))
    }

    // ── Voting queries ─────────────────────────────────────────────────

    /** `Sdk.voting.contestedResources(...)`, its JSON as plain values; `null` when the SDK returns none. */
    override fun contestedResources(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = VotingArgs.of(args, "args")
        val contractId = given.string("dataContractId")
        val documentType = given.string("documentTypeName")
        val indexName = given.string("indexName")
        val start = given.optStrings("startIndexValues")?.let(VotingMarshal::indexValuesJson)
        val end = given.optStrings("endIndexValues")?.let(VotingMarshal::indexValuesJson)
        val limit = given.optCount("limit")
        val ascending = given.bool("orderAscending")
        writable(
            VotingMarshal.json(
                entry(managerId).sdk.voting.contestedResources(
                    contractId,
                    documentType,
                    indexName,
                    start,
                    end,
                    limit ?: 0,
                    ascending,
                ),
            ),
        )
    }

    /** `Sdk.voting.contestedResourceVoteState(...)`, with `resultType` as its number. */
    override fun contestedResourceVoteState(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val poll = VotingMarshal.poll(given)
            val resultType = VotingMarshal.resultType(given.string("resultType"), "args.resultType")
            val allowLockedAndAbstaining = given.bool("allowIncludeLockedAndAbstainingVoteTally")
            val count = given.optCount("count")
            writable(
                VotingMarshal.json(
                    entry(managerId).sdk.voting.contestedResourceVoteState(
                        poll.dataContractId,
                        poll.documentTypeName,
                        poll.indexName,
                        VotingMarshal.indexValuesJson(poll.indexValues),
                        resultType,
                        allowLockedAndAbstaining,
                        count ?: 0,
                    ),
                ),
            )
        }

    /** `Sdk.voting.contestedResourceVotersForIdentity(...)`. */
    override fun contestedResourceVotersForIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val poll = VotingMarshal.poll(given)
            val contestant = given.string("contestantId")
            val count = given.optCount("count")
            val ascending = given.bool("orderAscending")
            writable(
                VotingMarshal.json(
                    entry(managerId).sdk.voting.contestedResourceVotersForIdentity(
                        poll.dataContractId,
                        poll.documentTypeName,
                        poll.indexName,
                        VotingMarshal.indexValuesJson(poll.indexValues),
                        contestant,
                        count ?: 0,
                        ascending,
                    ),
                ),
            )
        }

    /** `Sdk.voting.contestedResourceIdentityVotes(identityId, limit, offset, orderAscending)`. */
    override fun contestedResourceIdentityVotes(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = VotingArgs.of(args, "args")
            val identity = given.string("identityId")
            val limit = given.optCount("limit")
            val offset = given.optCount("offset")
            val ascending = given.bool("orderAscending")
            writable(
                VotingMarshal.json(
                    entry(managerId).sdk.voting.contestedResourceIdentityVotes(
                        identity,
                        limit ?: 0,
                        offset ?: 0,
                        ascending,
                    ),
                ),
            )
        }

    /**
     * `Sdk.voting.votePollsByEndDate(startTimeMs, true, endTimeMs, true, limit, offset, ascending)`:
     * both bounds included, as Swift's `getVotePollsByEndDate` always has them.
     */
    override fun votePollsByEndDate(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = VotingArgs.of(args, "args")
        val start = given.optDecimal("startTimeMs")
        val end = given.optDecimal("endTimeMs")
        val limit = given.optCount("limit")
        val offset = given.optCount("offset")
        val ascending = given.bool("orderAscending")
        writable(
            VotingMarshal.json(
                entry(managerId).sdk.voting.votePollsByEndDate(
                    startTimeMs = start ?: 0,
                    startTimeIncluded = true,
                    endTimeMs = end ?: 0,
                    endTimeIncluded = true,
                    limit = limit ?: 0,
                    offset = offset ?: 0,
                    ascending = ascending,
                ),
            ),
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

    /** A plain JSON value as React Native's: a map, a list, or the value itself. */
    @Suppress("UNCHECKED_CAST")
    private fun ModuleCalls.writable(value: Any?): Any? = when (value) {
        is Map<*, *> -> map(value as Map<String, Any?>)
        is List<*> -> array(value)
        else -> value
    }

    companion object {
        const val NAME = NativeDashSdkVotingSpec.NAME
    }
}
