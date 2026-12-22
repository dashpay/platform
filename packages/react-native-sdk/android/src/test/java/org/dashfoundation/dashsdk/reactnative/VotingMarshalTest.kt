package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.dpns.ContestContender
import org.dashfoundation.dashsdk.dpns.ContestVoteState
import org.dashfoundation.dashsdk.dpns.ContestWinner
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.security.MasternodeKeyStoreOutcome
import org.dashfoundation.dashsdk.voting.DecisionProposal
import org.dashfoundation.dashsdk.voting.EmergencySwitchSnapshot
import org.dashfoundation.dashsdk.voting.EmergencySwitchStatus
import org.dashfoundation.dashsdk.voting.MasternodeIdentityType
import org.dashfoundation.dashsdk.voting.MasternodeLoadedIdentityStore
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheck
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoad
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoadedIdentity
import org.dashfoundation.dashsdk.voting.MasternodeYesNoVote
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposal
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalVote
import org.dashfoundation.dashsdk.voting.MultipleChoiceVoteChoice
import org.dashfoundation.dashsdk.voting.PlatformBlockInfo
import org.dashfoundation.dashsdk.voting.ProposalChoice
import org.dashfoundation.dashsdk.voting.VotingPowerRounding
import org.dashfoundation.dashsdk.voting.YesNoAbstainVoteChoice
import org.dashfoundation.dashsdk.voting.YesNoMinimumVotingPower
import org.dashfoundation.dashsdk.voting.YesNoVotePoll
import org.dashfoundation.dashsdk.voting.YesNoVotePollPurpose
import org.dashfoundation.dashsdk.voting.YesNoVotePollResult
import org.dashfoundation.dashsdk.voting.YesNoVotePollState
import org.dashfoundation.dashsdk.voting.YesNoVotePollStatus
import org.dashfoundation.dashsdk.wallet.MasternodeIdentityLoadStore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The voting area's results as the plain shapes of
 * `src/NativeDashSdkVoting.ts`: every field copied, 64-bit quantities as
 * unsigned decimal strings, bytes as hex, absent values as `null`.
 */
class VotingMarshalTest {

    private val proposalId = "Ac4wfhBLDXYfrdXeqBhVz2fW6rTNTKgxNhUwPbkbbxDT"
    private val ownerId = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
    private val block = PlatformBlockInfo(height = 120, coreHeight = 900, timeMs = 1_734_567_890_123, epoch = 3)
    private val blockMap = mapOf("height" to "120", "coreHeight" to 900L, "timeMs" to "1734567890123", "epoch" to 3)

    @Test
    fun shouldCopyAnEmergencySwitchSnapshotWithUnsignedDecimals() {
        val snapshot = EmergencySwitchSnapshot(
            protocolVersion = 16,
            blockHeight = -1L,
            blockTimeMs = 1_734_567_890_123,
            switches = listOf(
                EmergencySwitchStatus(
                    emergencySwitch = "stopTransfersToCore",
                    id = 0,
                    flippedEvonodes = 29,
                    totalEvonodes = 100,
                    pauseTiersFired = 1,
                    pausedUntilMs = 1_734_600_000_000,
                    offSinceMs = null,
                    off = false,
                    paused = true,
                ),
            ),
        )
        assertEquals(
            mapOf(
                "protocolVersion" to 16,
                "blockHeight" to "18446744073709551615",
                "blockTimeMs" to "1734567890123",
                "switches" to listOf(
                    mapOf(
                        "emergencySwitch" to "stopTransfersToCore",
                        "id" to 0,
                        "flippedEvonodes" to 29L,
                        "totalEvonodes" to 100L,
                        "pauseTiersFired" to 1,
                        "pausedUntilMs" to "1734600000000",
                        "paused" to true,
                        "offSinceMs" to null,
                        "off" to false,
                    ),
                ),
            ),
            VotingMarshal.emergencySwitches(snapshot),
        )
    }

    @Test
    fun shouldCopyADecisionProposalKeepingAbsentFieldsNull() {
        val proposal = DecisionProposal(
            id = proposalId,
            ownerId = ownerId,
            revision = null,
            createdAtMs = 1_734_567_890_123,
            updatedAtMs = null,
            title = "Raise the limit?",
            description = "Yes raises it.",
            url = null,
            passPercent = 60,
            minimumTurnoutPercent = 10,
            endDateMs = 1_736_000_000_000,
        )
        assertEquals(
            mapOf(
                "id" to proposalId,
                "ownerId" to ownerId,
                "revision" to null,
                "createdAtMs" to "1734567890123",
                "updatedAtMs" to null,
                "title" to "Raise the limit?",
                "description" to "Yes raises it.",
                "url" to null,
                "passPercent" to 60,
                "minimumTurnoutPercent" to 10,
                "endDateMs" to "1736000000000",
            ),
            VotingMarshal.decisionProposal(proposal),
        )
    }

    @Test
    fun shouldTagEveryPollStatusAndMinimumVotingPower() {
        val finished = YesNoVotePollState(
            votePoll = YesNoVotePoll(
                purpose = YesNoVotePollPurpose.DecisionProposal(proposalId),
                supermajorityNumerator = 3,
                supermajorityDenominator = 5,
                minimumVotingPower = YesNoMinimumVotingPower.FractionOfTotal(1, 10, VotingPowerRounding.DOWN_PLUS_ONE),
            ),
            status = YesNoVotePollStatus.Finished(
                YesNoVotePollResult(
                    passed = true,
                    yesVotingPower = 40,
                    noVotingPower = 4,
                    abstainVotingPower = 1,
                    requiredVotingPower = 30,
                    startBlock = block,
                    finalizationBlock = block,
                ),
            ),
            yesVotingPower = 0,
            noVotingPower = 0,
            abstainVotingPower = 0,
        )
        val map = VotingMarshal.pollState(finished)
        assertEquals(
            mapOf(
                "purpose" to mapOf("kind" to "decisionProposal", "documentId" to proposalId),
                "supermajorityNumerator" to 3,
                "supermajorityDenominator" to 5,
                "minimumVotingPower" to mapOf(
                    "kind" to "fractionOfTotal",
                    "numerator" to 1,
                    "denominator" to 10,
                    "rounding" to "downPlusOne",
                ),
            ),
            map["votePoll"],
        )
        assertEquals(
            mapOf(
                "kind" to "finished",
                "result" to mapOf(
                    "passed" to true,
                    "yesVotingPower" to "40",
                    "noVotingPower" to "4",
                    "abstainVotingPower" to "1",
                    "requiredVotingPower" to "30",
                    "startBlock" to blockMap,
                    "finalizationBlock" to blockMap,
                ),
            ),
            map["status"],
        )
        assertEquals("0", map["yesVotingPower"])

        val started = VotingMarshal.pollState(
            finished.copy(
                votePoll = finished.votePoll.copy(minimumVotingPower = YesNoMinimumVotingPower.Absolute(7)),
                status = YesNoVotePollStatus.Started(block),
                yesVotingPower = 12,
            ),
        )
        assertEquals(mapOf("kind" to "started", "startBlock" to blockMap), started["status"])
        assertEquals(
            mapOf("kind" to "absolute", "votingPower" to "7"),
            (started["votePoll"] as Map<*, *>)["minimumVotingPower"],
        )
        assertEquals("12", started["yesVotingPower"])
    }

    @Test
    fun shouldWriteAnswersByTheirJsonNames() {
        assertEquals(
            mapOf("choice" to "no", "timesVoted" to 2),
            VotingMarshal.masternodeYesNoVote(MasternodeYesNoVote(YesNoAbstainVoteChoice.NO, 2)),
        )
        assertEquals(
            mapOf("kind" to "choice", "choiceId" to proposalId),
            VotingMarshal.multipleChoiceVoteChoice(MultipleChoiceVoteChoice.Choice(proposalId)),
        )
        assertEquals(
            mapOf("kind" to "noneOfTheChoices"),
            VotingMarshal.multipleChoiceVoteChoice(MultipleChoiceVoteChoice.NoneOfTheChoices),
        )
        assertEquals(mapOf("kind" to "abstain"), VotingMarshal.multipleChoiceVoteChoice(MultipleChoiceVoteChoice.Abstain))
    }

    @Test
    fun shouldCopyAMultipleChoiceProposalItsChoicesAndItsVote() {
        val proposal = MultipleChoiceProposal(
            id = proposalId,
            ownerId = ownerId,
            revision = 2,
            createdAtMs = null,
            updatedAtMs = null,
            title = "Which logo?",
            descriptionDocument = MultipleChoiceProposal.DescriptionDocument(proposalId, ownerId, "note"),
            url = null,
            open = true,
        )
        assertEquals(
            mapOf(
                "id" to proposalId,
                "ownerId" to ownerId,
                "revision" to "2",
                "createdAtMs" to null,
                "updatedAtMs" to null,
                "title" to "Which logo?",
                "descriptionDocument" to mapOf("id" to proposalId, "contractId" to ownerId, "documentType" to "note"),
                "url" to null,
                "open" to true,
            ),
            VotingMarshal.multipleChoiceProposal(proposal),
        )

        val choice = ProposalChoice(ownerId, ownerId, proposalId, null, null, null, "Blue", null)
        val vote = MultipleChoiceProposalVote(
            choices = listOf(
                MultipleChoiceProposalVote.ChoiceInVote(ownerId, choice, 4),
                MultipleChoiceProposalVote.ChoiceInVote(proposalId, null, null),
            ),
            abstainVoteTally = null,
            noneOfTheChoicesVoteTally = 1,
            result = MultipleChoiceProposalVote.Result(MultipleChoiceProposalVote.Outcome.KEPT_CHOICE, ownerId, block),
        )
        assertEquals(
            mapOf(
                "choices" to listOf(
                    mapOf("id" to ownerId, "choice" to VotingMarshal.proposalChoice(choice), "voteTally" to 4L),
                    mapOf("id" to proposalId, "choice" to null, "voteTally" to null),
                ),
                "abstainVoteTally" to null,
                "noneOfTheChoicesVoteTally" to 1L,
                "result" to mapOf("outcome" to "keptChoice", "keptChoiceId" to ownerId, "finalizationBlock" to blockMap),
            ),
            VotingMarshal.multipleChoiceProposalVote(vote),
        )
        assertEquals("Blue", VotingMarshal.proposalChoice(choice)["title"])
        assertNull(VotingMarshal.proposalChoice(choice)["description"])
    }

    @Test
    fun shouldTagEveryVotingKeyCheckAndLoad() {
        assertEquals(mapOf("kind" to "valid"), VotingMarshal.votingKeyCheck(MasternodeVotingKeyCheck.Valid))
        assertEquals(
            mapOf("kind" to "invalid", "message" to "rotated away"),
            VotingMarshal.votingKeyCheck(MasternodeVotingKeyCheck.Invalid("rotated away")),
        )
        assertEquals(
            mapOf("kind" to "undetermined", "message" to "fetch failed"),
            VotingMarshal.votingKeyCheck(MasternodeVotingKeyCheck.Undetermined("fetch failed")),
        )

        val identityId = ByteArray(32) { 0xbb.toByte() }
        val loaded = MasternodeVotingLoad.Loaded(
            MasternodeVotingLoadedIdentity(
                MasternodeVotingLoadedIdentity.Role.VOTER,
                identityId,
                "{\"id\":\"x\"}",
                MasternodeVotingKeyCheck.Valid,
            ),
        )
        assertEquals(
            mapOf(
                "kind" to "loaded",
                "role" to "voter",
                "identityId" to "bb".repeat(32),
                "identityJson" to "{\"id\":\"x\"}",
                "votingKeyCheck" to mapOf("kind" to "valid"),
            ),
            VotingMarshal.votingLoad(loaded),
        )
        assertEquals(
            mapOf("kind" to "refused", "message" to "not a masternode", "votingKeyRefusedFor" to null),
            VotingMarshal.votingLoad(MasternodeVotingLoad.Refused("not a masternode")),
        )
        assertEquals(
            "bb".repeat(32),
            VotingMarshal.votingLoad(MasternodeVotingLoad.Refused("refused", identityId))["votingKeyRefusedFor"],
        )
    }

    @Test
    fun shouldCopyAStoredVoterRowAsStored() {
        val row = IdentityEntity(
            identityId = ByteArray(32) { 0xbb.toByte() },
            alias = "mn-1",
            identityType = "Masternode",
            votingPrivateKeyIdentifier = "mnvoting.x",
            networkRaw = 1,
            votingKeyCheckRaw = "undetermined",
            votingKeyCheckMessage = "fetch failed",
            votingKeyCheckAddress = ByteArray(20) { 0xff.toByte() },
            masternodeProTxHash = ByteArray(32) { 0xee.toByte() },
            masternodeRoleRaw = "owner",
        )
        assertEquals(
            mapOf(
                "identityId" to "bb".repeat(32),
                "identityType" to "Masternode",
                "alias" to "mn-1",
                "votingKeyIdentifier" to "mnvoting.x",
                "masternodeProTxHash" to "ee".repeat(32),
                "masternodeRole" to "owner",
                "votingKeyCheck" to "undetermined",
                "votingKeyCheckMessage" to "fetch failed",
                "votingKeyCheckAddress" to "ff".repeat(20),
            ),
            VotingMarshal.storedVoter(row, "mnvoting.x"),
        )
    }

    @Test
    fun shouldListOnlyMasternodeAndEvonodeRowsThatNameAVotingKey() {
        fun row(id: Int, type: String, identifier: String?) = IdentityEntity(
            identityId = ByteArray(32) { id.toByte() },
            identityType = type,
            votingPrivateKeyIdentifier = identifier,
            networkRaw = 1,
        )
        val voters = VotingMarshal.storedVoters(
            listOf(
                row(1, "Masternode", "mnvoting.a"),
                row(2, "User", "mnvoting.b"),
                row(3, "Evonode", "mnvoting.c"),
                row(4, "Masternode", null),
                row(5, "masternode", "mnvoting.e"),
            ),
        )
        assertEquals(
            listOf("01".repeat(32) to "Masternode", "03".repeat(32) to "Evonode"),
            voters.map { it["identityId"] to it["identityType"] },
        )
        assertEquals(listOf("mnvoting.a", "mnvoting.c"), voters.map { it["votingKeyIdentifier"] })
    }

    /** The wallet's contest snapshot: the end time unsigned, ids hex, the shape iOS gives. */
    @Test
    fun shouldConvertAWalletContestVoteState() {
        val first = ByteArray(32) { 1 }
        val state = ContestVoteState(
            label = "alice",
            endTimeMs = -1L,
            contenders = listOf(ContestContender(first, 3L)),
            abstainVotes = 4L,
            lockVotes = 4294967295L,
            winner = ContestWinner.WonByIdentity(first),
        )
        assertEquals(
            mapOf(
                "label" to "alice",
                "endTimeMs" to "18446744073709551615",
                "contenders" to listOf(mapOf("identityId" to "01".repeat(32), "voteTally" to 3.0)),
                "abstainVotes" to 4.0,
                "lockVotes" to 4294967295.0,
                "winner" to mapOf("kind" to "wonByIdentity", "identityId" to "01".repeat(32)),
            ),
            VotingMarshal.contestVoteState(state),
        )
        assertEquals(
            mapOf("kind" to "locked"),
            VotingMarshal.contestVoteState(
                ContestVoteState("a", 0L, emptyList(), 0L, 0L, ContestWinner.Locked),
            )["winner"],
        )
    }

    @Test
    fun shouldNameEachKeyStoreOutcomeAsIosDoes() {
        assertEquals(
            mapOf("kind" to "stored", "identifier" to "mnvoting.a"),
            VotingMarshal.keyStoreOutcome(MasternodeKeyStoreOutcome.Stored("mnvoting.a")),
        )
        assertEquals(
            mapOf("kind" to "alreadyStored", "identifier" to "mnvoting.a"),
            VotingMarshal.keyStoreOutcome(MasternodeKeyStoreOutcome.AlreadyStored("mnvoting.a")),
        )
        assertEquals(
            mapOf("kind" to "conflicting", "storedKeyDigest" to "ab".repeat(32)),
            VotingMarshal.keyStoreOutcome(MasternodeKeyStoreOutcome.Conflicting(ByteArray(32) { 0xab.toByte() })),
        )
        assertEquals(mapOf("kind" to "failed"), VotingMarshal.keyStoreOutcome(MasternodeKeyStoreOutcome.Failed))
    }

    @Test
    fun shouldReportWhatStoringALoadedIdentityDidWithTheLoadedIdentity() {
        val loaded = MasternodeVotingLoadedIdentity(
            MasternodeVotingLoadedIdentity.Role.OWNER,
            ByteArray(32) { 0xbb.toByte() },
            "{\"id\":\"x\"}",
            MasternodeVotingKeyCheck.Undetermined("fetch failed"),
        )
        assertEquals(
            mapOf(
                "kind" to "saved",
                "role" to "owner",
                "identityId" to "bb".repeat(32),
                "votingKeyCheck" to mapOf("kind" to "undetermined", "message" to "fetch failed"),
                "key" to mapOf("kind" to "stored", "identifier" to "mnvoting.a"),
                "checkRecorded" to false,
            ),
            VotingMarshal.identityStore(
                loaded,
                MasternodeLoadedIdentityStore.Saved(MasternodeKeyStoreOutcome.Stored("mnvoting.a"), checkRecorded = false),
            ),
        )
        assertEquals(
            mapOf(
                "kind" to "keyRefused",
                "role" to "owner",
                "identityId" to "bb".repeat(32),
                "message" to "not its key",
                "checkRecorded" to true,
            ),
            VotingMarshal.identityStore(loaded, MasternodeLoadedIdentityStore.KeyRefused("not its key")),
        )
        assertEquals(
            mapOf(
                "kind" to "refused",
                "message" to "not a masternode",
                "votingKeyRefusedFor" to "cc".repeat(32),
                "checkRecorded" to true,
            ),
            VotingMarshal.identityStoreRefused(
                MasternodeVotingLoad.Refused("not a masternode", ByteArray(32) { 0xcc.toByte() }),
            ),
        )
    }

    @Test
    fun shouldReportTheManagersLoadAndStoreAsTheSpecShape() {
        val loaded = MasternodeVotingLoadedIdentity(
            MasternodeVotingLoadedIdentity.Role.VOTER,
            ByteArray(32) { 0xbb.toByte() },
            "{}",
            MasternodeVotingKeyCheck.Valid,
        )
        assertEquals(
            mapOf(
                "kind" to "saved",
                "role" to "voter",
                "identityId" to "bb".repeat(32),
                "votingKeyCheck" to mapOf("kind" to "valid"),
                "key" to mapOf("kind" to "alreadyStored", "identifier" to "mnvoting.a"),
                "checkRecorded" to true,
            ),
            VotingMarshal.identityLoadStore(
                MasternodeIdentityLoadStore.Loaded(
                    loaded,
                    MasternodeLoadedIdentityStore.Saved(MasternodeKeyStoreOutcome.AlreadyStored("mnvoting.a")),
                ),
            ),
        )
        assertEquals(
            mapOf(
                "kind" to "refused",
                "message" to "rotated away",
                "votingKeyRefusedFor" to "cc".repeat(32),
                "checkRecorded" to true,
            ),
            VotingMarshal.identityLoadStore(
                MasternodeIdentityLoadStore.Refused(
                    MasternodeVotingLoad.Refused("rotated away", ByteArray(32) { 0xcc.toByte() }),
                    recorded = true,
                ),
            ),
        )
    }

    @Test
    fun shouldReadOnlyTheTwoMasternodeIdentityTypes() {
        assertEquals(MasternodeIdentityType.MASTERNODE, VotingMarshal.identityType("masternode", "args.identityType"))
        assertEquals(MasternodeIdentityType.EVONODE, VotingMarshal.identityType("evonode", "args.identityType"))
        val refused = runCatching { VotingMarshal.identityType("Masternode", "args.identityType") }.exceptionOrNull()
        assertEquals("args.identityType must be \"masternode\" or \"evonode\"", (refused as BridgeException).message)
    }
}
