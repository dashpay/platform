package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.dpns.ContestVoteState
import org.dashfoundation.dashsdk.dpns.ContestWinner
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.security.MasternodeKeyStoreOutcome
import org.dashfoundation.dashsdk.voting.DecisionProposal
import org.dashfoundation.dashsdk.voting.DecisionProposalEdit
import org.dashfoundation.dashsdk.voting.DescriptionDocumentParams
import org.dashfoundation.dashsdk.voting.EmergencySwitchSnapshot
import org.dashfoundation.dashsdk.voting.MasternodeIdentityType
import org.dashfoundation.dashsdk.voting.MasternodeLoadedIdentityStore
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheck
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoad
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoadedIdentity
import org.dashfoundation.dashsdk.voting.MasternodeYesNoVote
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposal
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalEdit
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalVote
import org.dashfoundation.dashsdk.voting.MultipleChoiceVoteChoice
import org.dashfoundation.dashsdk.voting.PlatformBlockInfo
import org.dashfoundation.dashsdk.voting.ProposalChoice
import org.dashfoundation.dashsdk.voting.VoteChoice
import org.dashfoundation.dashsdk.voting.YesNoAbstainVoteChoice
import org.dashfoundation.dashsdk.voting.YesNoMinimumVotingPower
import org.dashfoundation.dashsdk.voting.YesNoVotePollPurpose
import org.dashfoundation.dashsdk.voting.YesNoVotePollState
import org.dashfoundation.dashsdk.voting.YesNoVotePollStatus
import org.dashfoundation.dashsdk.wallet.MasternodeIdentityLoadStore
import org.json.JSONArray

/**
 * The voting area's arguments as the Kotlin SDK's types, and its results as
 * the plain shapes of `src/NativeDashSdkVoting.ts`: maps, lists, strings,
 * numbers, booleans and `null`. Bytes are lowercase hex, 64-bit quantities
 * decimal strings, base58 ids as the SDK writes them. A tag this version does
 * not know is refused with a [BridgeException] before any SDK call; nothing
 * else is checked, renamed, filtered or defaulted.
 */
internal object VotingMarshal {
    /** A pro_tx_hash. */
    const val PRO_TX_HASH_LENGTH = 32

    /** A masternode voting address: the hash160 of the voting public key. */
    const val VOTING_ADDRESS_LENGTH = 20

    // ── Input ──────────────────────────────────────────────────────────

    /** `ContestedResourcePoll`, the vote poll of a contested resource. */
    class Poll(
        val dataContractId: String,
        val documentTypeName: String,
        val indexName: String,
        val indexValues: List<String>,
    )

    /**
     * `MasternodeVoter`: the loaded identity whose stored voting key signs
     * ([identityId], as on iOS) and the masternode the vote is for.
     */
    class Voter(val identityId: ByteArray, val proTxHash: ByteArray)

    fun poll(args: VotingArgs): Poll = Poll(
        dataContractId = args.string("dataContractId"),
        documentTypeName = args.string("documentTypeName"),
        indexName = args.string("indexName"),
        indexValues = args.strings("indexValues"),
    )

    fun voter(args: VotingArgs): Voter = Voter(
        identityId = args.hex("identityId", ByteLength.IDENTITY_ID),
        proTxHash = args.hex("proTxHash", PRO_TX_HASH_LENGTH),
    )

    /** `LoadAndStoreMasternodeIdentityArgs.identityType`. */
    fun identityType(text: String, field: String): MasternodeIdentityType = when (text) {
        "masternode" -> MasternodeIdentityType.MASTERNODE
        "evonode" -> MasternodeIdentityType.EVONODE
        else -> throw BridgeException("$field must be \"masternode\" or \"evonode\"")
    }

    fun yesNoChoice(text: String, field: String): YesNoAbstainVoteChoice =
        YesNoAbstainVoteChoice.entries.firstOrNull { it.jsonName == text }
            ?: throw BridgeException("$field must be \"yes\", \"no\" or \"abstain\"")

    fun multipleChoiceVote(choice: VotingArgs): MultipleChoiceVoteChoice = when (choice.string("kind")) {
        "choice" -> MultipleChoiceVoteChoice.Choice(choice.string("choiceId"))
        "noneOfTheChoices" -> MultipleChoiceVoteChoice.NoneOfTheChoices
        "abstain" -> MultipleChoiceVoteChoice.Abstain
        else -> throw BridgeException(
            "${choice.path}.kind must be \"choice\", \"noneOfTheChoices\" or \"abstain\"",
        )
    }

    fun contestedChoice(choice: VotingArgs): VoteChoice = when (choice.string("kind")) {
        "towardsIdentity" -> VoteChoice.TowardsIdentity(choice.string("identityId"))
        "abstain" -> VoteChoice.Abstain
        "lock" -> VoteChoice.Lock
        else -> throw BridgeException("${choice.path}.kind must be \"towardsIdentity\", \"abstain\" or \"lock\"")
    }

    fun descriptionDocument(document: VotingArgs): DescriptionDocumentParams = DescriptionDocumentParams(
        id = document.base58Id("id"),
        contractId = document.base58Id("contractId"),
        documentType = document.string("documentType"),
    )

    /** A `ProposalFieldChange` field; omitted, the field is kept. */
    fun <T> change(
        args: VotingArgs,
        key: String,
        value: (VotingArgs) -> T,
    ): MultipleChoiceProposalEdit.Change<T> {
        val change = args.optObj(key) ?: return MultipleChoiceProposalEdit.Change.Keep
        return when (change.string("kind")) {
            "keep" -> MultipleChoiceProposalEdit.Change.Keep
            "set" -> MultipleChoiceProposalEdit.Change.Set(value(change))
            "remove" -> MultipleChoiceProposalEdit.Change.Remove
            else -> throw BridgeException("${change.path}.kind must be \"keep\", \"set\" or \"remove\"")
        }
    }

    /** The url change of a decision proposal edit; omitted, the url is kept. */
    fun urlChange(args: VotingArgs): DecisionProposalEdit.UrlChange =
        when (val change = change(args, "url") { it.string("value") }) {
            MultipleChoiceProposalEdit.Change.Keep -> DecisionProposalEdit.UrlChange.Keep
            is MultipleChoiceProposalEdit.Change.Set -> DecisionProposalEdit.UrlChange.Set(change.value)
            MultipleChoiceProposalEdit.Change.Remove -> DecisionProposalEdit.UrlChange.Remove
        }

    /**
     * The result type of a vote state read as the number the Kotlin SDK
     * takes: the discriminant Swift's `getContestedResourceVoteState` maps
     * the same three names to.
     */
    fun resultType(text: String, field: String): Int = when (text) {
        "documents" -> 0
        "vote_tally" -> 1
        "documents_and_vote_tally" -> 2
        else -> throw BridgeException("$field must be \"documents\", \"vote_tally\" or \"documents_and_vote_tally\"")
    }

    /** Index values as the JSON string array the Kotlin SDK's contested-resource reads take. */
    fun indexValuesJson(values: List<String>): String = JSONArray(values).toString()

    // ── Output ─────────────────────────────────────────────────────────

    private fun decimal(value: Long?): String? = value?.let(Marshal::decimal)

    fun emergencySwitches(snapshot: EmergencySwitchSnapshot): Map<String, Any?> = mapOf(
        "protocolVersion" to snapshot.protocolVersion,
        "blockHeight" to Marshal.decimal(snapshot.blockHeight),
        "blockTimeMs" to Marshal.decimal(snapshot.blockTimeMs),
        "switches" to snapshot.switches.map { status ->
            mapOf(
                "emergencySwitch" to status.emergencySwitch,
                "id" to status.id,
                "flippedEvonodes" to status.flippedEvonodes,
                "totalEvonodes" to status.totalEvonodes,
                "pauseTiersFired" to status.pauseTiersFired,
                "pausedUntilMs" to decimal(status.pausedUntilMs),
                "paused" to status.paused,
                "offSinceMs" to decimal(status.offSinceMs),
                "off" to status.off,
            )
        },
    )

    fun decisionProposal(proposal: DecisionProposal): Map<String, Any?> = mapOf(
        "id" to proposal.id,
        "ownerId" to proposal.ownerId,
        "revision" to decimal(proposal.revision),
        "createdAtMs" to decimal(proposal.createdAtMs),
        "updatedAtMs" to decimal(proposal.updatedAtMs),
        "title" to proposal.title,
        "description" to proposal.description,
        "url" to proposal.url,
        "passPercent" to proposal.passPercent,
        "minimumTurnoutPercent" to proposal.minimumTurnoutPercent,
        "endDateMs" to Marshal.decimal(proposal.endDateMs),
    )

    fun block(block: PlatformBlockInfo): Map<String, Any?> = mapOf(
        "height" to Marshal.decimal(block.height),
        "coreHeight" to block.coreHeight,
        "timeMs" to Marshal.decimal(block.timeMs),
        "epoch" to block.epoch,
    )

    fun pollState(state: YesNoVotePollState): Map<String, Any?> {
        val purpose = when (val value = state.votePoll.purpose) {
            is YesNoVotePollPurpose.DecisionProposal -> mapOf("kind" to "decisionProposal", "documentId" to value.documentId)
        }
        val minimum = when (val value = state.votePoll.minimumVotingPower) {
            is YesNoMinimumVotingPower.Absolute -> mapOf(
                "kind" to "absolute",
                "votingPower" to Marshal.decimal(value.votingPower),
            )
            is YesNoMinimumVotingPower.FractionOfTotal -> mapOf(
                "kind" to "fractionOfTotal",
                "numerator" to value.numerator,
                "denominator" to value.denominator,
                "rounding" to value.rounding.jsonName,
            )
        }
        val status = when (val value = state.status) {
            is YesNoVotePollStatus.Started -> mapOf("kind" to "started", "startBlock" to block(value.startBlock))
            is YesNoVotePollStatus.Finished -> mapOf(
                "kind" to "finished",
                "result" to mapOf(
                    "passed" to value.result.passed,
                    "yesVotingPower" to Marshal.decimal(value.result.yesVotingPower),
                    "noVotingPower" to Marshal.decimal(value.result.noVotingPower),
                    "abstainVotingPower" to Marshal.decimal(value.result.abstainVotingPower),
                    "requiredVotingPower" to Marshal.decimal(value.result.requiredVotingPower),
                    "startBlock" to block(value.result.startBlock),
                    "finalizationBlock" to block(value.result.finalizationBlock),
                ),
            )
        }
        return mapOf(
            "votePoll" to mapOf(
                "purpose" to purpose,
                "supermajorityNumerator" to state.votePoll.supermajorityNumerator,
                "supermajorityDenominator" to state.votePoll.supermajorityDenominator,
                "minimumVotingPower" to minimum,
            ),
            "status" to status,
            "yesVotingPower" to Marshal.decimal(state.yesVotingPower),
            "noVotingPower" to Marshal.decimal(state.noVotingPower),
            "abstainVotingPower" to Marshal.decimal(state.abstainVotingPower),
        )
    }

    fun masternodeYesNoVote(vote: MasternodeYesNoVote): Map<String, Any?> = mapOf(
        "choice" to vote.choice.jsonName,
        "timesVoted" to vote.timesVoted,
    )

    /** A created proposal or entered choice; the Kotlin SDK already writes its id in base58. */
    fun createdDocument(id: String, documentJson: String): Map<String, Any?> = mapOf(
        "id" to id,
        "documentJson" to documentJson,
    )

    fun multipleChoiceProposal(proposal: MultipleChoiceProposal): Map<String, Any?> = mapOf(
        "id" to proposal.id,
        "ownerId" to proposal.ownerId,
        "revision" to decimal(proposal.revision),
        "createdAtMs" to decimal(proposal.createdAtMs),
        "updatedAtMs" to decimal(proposal.updatedAtMs),
        "title" to proposal.title,
        "descriptionDocument" to proposal.descriptionDocument?.let { document ->
            mapOf("id" to document.id, "contractId" to document.contractId, "documentType" to document.documentType)
        },
        "url" to proposal.url,
        "open" to proposal.open,
    )

    fun proposalChoice(choice: ProposalChoice): Map<String, Any?> = mapOf(
        "id" to choice.id,
        "ownerId" to choice.ownerId,
        "proposalId" to choice.proposalId,
        "revision" to decimal(choice.revision),
        "createdAtMs" to decimal(choice.createdAtMs),
        "updatedAtMs" to decimal(choice.updatedAtMs),
        "title" to choice.title,
        "description" to choice.description,
    )

    fun multipleChoiceProposalVote(vote: MultipleChoiceProposalVote): Map<String, Any?> = mapOf(
        "choices" to vote.choices.map { entry ->
            mapOf(
                "id" to entry.id,
                "choice" to entry.choice?.let(::proposalChoice),
                "voteTally" to entry.voteTally,
            )
        },
        "abstainVoteTally" to vote.abstainVoteTally,
        "noneOfTheChoicesVoteTally" to vote.noneOfTheChoicesVoteTally,
        "result" to vote.result?.let { result ->
            mapOf(
                "outcome" to result.outcome.jsonName,
                "keptChoiceId" to result.keptChoiceId,
                "finalizationBlock" to block(result.finalizationBlock),
            )
        },
    )

    fun multipleChoiceVoteChoice(choice: MultipleChoiceVoteChoice): Map<String, Any?> = when (choice) {
        is MultipleChoiceVoteChoice.Choice -> mapOf("kind" to "choice", "choiceId" to choice.choiceId)
        MultipleChoiceVoteChoice.NoneOfTheChoices -> mapOf("kind" to "noneOfTheChoices")
        MultipleChoiceVoteChoice.Abstain -> mapOf("kind" to "abstain")
    }

    fun votingKeyCheck(check: MasternodeVotingKeyCheck): Map<String, Any?> = when (check) {
        MasternodeVotingKeyCheck.Valid -> mapOf("kind" to "valid")
        is MasternodeVotingKeyCheck.Invalid -> mapOf("kind" to "invalid", "message" to check.message)
        is MasternodeVotingKeyCheck.Undetermined -> mapOf("kind" to "undetermined", "message" to check.message)
    }

    /**
     * `NativeContestVoteState`: the wallet's contest snapshot, the shape iOS
     * gives from Swift's `ContestVoteState`. The end time is a `u64` of
     * milliseconds, as a decimal string; the tallies are `u32`s.
     */
    fun contestVoteState(state: ContestVoteState): Map<String, Any?> = mapOf(
        "label" to state.label,
        "endTimeMs" to Marshal.decimal(state.endTimeMs),
        "contenders" to state.contenders.map {
            mapOf("identityId" to Marshal.hex(it.identityId), "voteTally" to it.voteTally.toDouble())
        },
        "abstainVotes" to state.abstainVotes.toDouble(),
        "lockVotes" to state.lockVotes.toDouble(),
        "winner" to when (val winner = state.winner) {
            ContestWinner.None -> mapOf("kind" to "none")
            is ContestWinner.WonByIdentity -> mapOf("kind" to "wonByIdentity", "identityId" to Marshal.hex(winner.identityId))
            ContestWinner.Locked -> mapOf("kind" to "locked")
        },
    )

    /** `NativeMasternodeKeyStoreOutcome`, the kinds iOS gives from `KeychainManager.SpecialKeyStoreOutcome`. */
    fun keyStoreOutcome(outcome: MasternodeKeyStoreOutcome): Map<String, Any?> = when (outcome) {
        is MasternodeKeyStoreOutcome.Stored -> mapOf("kind" to "stored", "identifier" to outcome.identifier)
        is MasternodeKeyStoreOutcome.AlreadyStored -> mapOf("kind" to "alreadyStored", "identifier" to outcome.identifier)
        is MasternodeKeyStoreOutcome.Conflicting ->
            mapOf("kind" to "conflicting", "storedKeyDigest" to Marshal.hex(outcome.storedKeyDigest))
        MasternodeKeyStoreOutcome.Failed -> mapOf("kind" to "failed")
    }

    fun votingLoad(load: MasternodeVotingLoad): Map<String, Any?> = when (load) {
        is MasternodeVotingLoad.Loaded -> mapOf(
            "kind" to "loaded",
            "role" to load.identity.role.raw,
            "identityId" to Marshal.hex(load.identity.identityId),
            "identityJson" to load.identity.identityJson,
            "votingKeyCheck" to load.identity.votingKeyCheck?.let(::votingKeyCheck),
        )
        is MasternodeVotingLoad.Refused -> refusedLoad(load)
    }

    /** A refused load, as both [votingLoad] and [identityStore] report it. */
    private fun refusedLoad(load: MasternodeVotingLoad.Refused): Map<String, Any?> = mapOf(
        "kind" to "refused",
        "message" to load.message,
        "votingKeyRefusedFor" to load.votingKeyRefusedFor?.let(Marshal::hex),
    )

    /**
     * `NativeMasternodeIdentityStore`: what `storeLoadedIdentity` did with
     * [loaded], the identity the load gave.
     */
    fun identityStore(
        loaded: MasternodeVotingLoadedIdentity,
        stored: MasternodeLoadedIdentityStore,
    ): Map<String, Any?> = when (stored) {
        is MasternodeLoadedIdentityStore.Saved -> mapOf(
            "kind" to "saved",
            "role" to loaded.role.raw,
            "identityId" to Marshal.hex(loaded.identityId),
            "votingKeyCheck" to loaded.votingKeyCheck?.let(::votingKeyCheck),
            "key" to keyStoreOutcome(stored.key),
            "checkRecorded" to stored.checkRecorded,
        )
        // Android compares the stored key by its identifier, so it can
        // always read it; a write that fails throws instead.
        is MasternodeLoadedIdentityStore.KeyRefused -> mapOf(
            "kind" to "keyRefused",
            "role" to loaded.role.raw,
            "identityId" to Marshal.hex(loaded.identityId),
            "message" to stored.message,
            "checkRecorded" to true,
        )
    }

    /**
     * `NativeMasternodeIdentityStore` for a load that refused: no row or key
     * was stored. `checkRecorded` is always true on Android, as for `keyRefused`.
     */
    fun identityStoreRefused(load: MasternodeVotingLoad.Refused): Map<String, Any?> =
        refusedLoad(load) + ("checkRecorded" to true)

    /** `NativeMasternodeIdentityStore` of `loadAndStoreMasternodeIdentity`. */
    fun identityLoadStore(result: MasternodeIdentityLoadStore): Map<String, Any?> = when (result) {
        is MasternodeIdentityLoadStore.Loaded -> identityStore(result.identity, result.store)
        is MasternodeIdentityLoadStore.Refused -> identityStoreRefused(result.refusal)
    }

    /**
     * The identity types the voter pickers of both reference apps list, as
     * `IdentityEntity.identityType` stores them (`IdentityType.rawValue`):
     * KotlinExampleApp's `VOTING_IDENTITY_TYPES`, Swift's `.masternode` and
     * `.evonode`.
     */
    val VOTER_IDENTITY_TYPES = setOf("Masternode", "Evonode")

    /**
     * The rows of [rows] a stored-key vote can be cast for, in their order:
     * a masternode or evonode identity ([VOTER_IDENTITY_TYPES]) that names a
     * voting key. Each as [storedVoter].
     */
    fun storedVoters(rows: List<IdentityEntity>): List<Map<String, Any?>> = rows.mapNotNull { row ->
        row.votingPrivateKeyIdentifier
            ?.takeIf { row.identityType in VOTER_IDENTITY_TYPES }
            ?.let { storedVoter(row, it) }
    }

    /** A stored masternode or evonode identity row that holds a voting key, its fields as stored. */
    fun storedVoter(row: IdentityEntity, votingKeyIdentifier: String): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(row.identityId),
        "identityType" to row.identityType,
        "alias" to row.alias,
        "votingKeyIdentifier" to votingKeyIdentifier,
        "masternodeProTxHash" to row.masternodeProTxHash?.let(Marshal::hex),
        "masternodeRole" to row.masternodeRoleRaw,
        "votingKeyCheck" to row.votingKeyCheckRaw,
        "votingKeyCheckMessage" to row.votingKeyCheckMessage,
        "votingKeyCheckAddress" to row.votingKeyCheckAddress?.let(Marshal::hex),
    )
}
