package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractDocumentDeletion
import org.dashfoundation.dashsdk.moderation.ContractDocumentFieldsChange
import org.dashfoundation.dashsdk.moderation.ContractDocumentRemovalEntry
import org.dashfoundation.dashsdk.moderation.ContractDocumentRestore
import org.dashfoundation.dashsdk.moderation.ContractDocumentTypeModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimBalance
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeePotState
import org.dashfoundation.dashsdk.moderation.ContractFeeShareOwed
import org.dashfoundation.dashsdk.moderation.ContractIdentityModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationList
import org.dashfoundation.dashsdk.moderation.ContractModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationReason
import org.dashfoundation.dashsdk.moderation.ContractModerationStatus
import org.dashfoundation.dashsdk.moderation.ContractModeratorRole
import org.dashfoundation.dashsdk.moderation.ContractModeratorsPotTeam
import org.dashfoundation.dashsdk.moderation.ContractSettledDeletionRule
import org.dashfoundation.dashsdk.moderation.ContractTeamActionSignature
import org.dashfoundation.dashsdk.moderation.ContractTeamActionStatus
import org.dashfoundation.dashsdk.moderation.ContractUserModerationAction
import org.dashfoundation.dashsdk.moderation.ModeratedContractUser
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

/**
 * The wallet's contract fee claims and moderation writes: their arguments as the Kotlin SDK
 * takes them, and their results as the plain shapes of `src/NativeDashSdkContracts.ts`, the
 * ones `ios/DashSdkContractsMarshal.swift` writes. Also the contract history and many-fetch
 * arguments and results.
 */
class ContractModerationWalletMarshalTest {

    private fun args(vararg keysAndValues: Any?) = ContractArgs(JavaOnlyMap.of(*keysAndValues), "args")

    private fun refusal(block: () -> Unit): String {
        try {
            block()
        } catch (error: BridgeException) {
            return error.message.orEmpty()
        }
        fail("expected a BridgeException")
        throw IllegalStateException()
    }

    private val removal = ContractDocumentRemovalEntry(
        documentId = "doc",
        documentOwnerId = "owner",
        moderatorId = "moderator",
        reason = ContractModerationReason(null, "off topic", null, null),
        removedAtMs = 1_700_000_000_000,
        documentHash = "ab".repeat(32),
        restoredBy = null,
        restoredAtMs = null,
        keptFields = emptyMap(),
    )

    @Test
    fun `should convert a fee pot and a moderation action by their JSON names`() {
        assertEquals(ContractFeePot.MODERATORS, ContractsArgs.feePot("moderators", "args.pot"))
        assertEquals(
            ContractUserModerationAction.CLEAR_WARNINGS,
            ContractsArgs.userModerationAction("clearWarnings", "args.action"),
        )
        assertEquals("args.pot must be \"owner\" or \"moderators\"", refusal { ContractsArgs.feePot("team", "args.pot") })
        assertEquals(
            "args.action must be one of \"ban\", \"unban\", \"suspend\", \"unsuspend\", \"warn\", \"clearWarnings\"",
            refusal { ContractsArgs.userModerationAction("mute", "args.action") },
        )
    }

    @Test
    fun `should read a reason with or without its document`() {
        val bare = ContractsArgs.reason(args("text", "spam"))
        assertEquals("spam", bare.text)
        assertNull(bare.reasonDocumentId)
        val withDocument = ContractsArgs.reason(args("text", "", "reasonDocumentId", "07".repeat(32)))
        assertArrayEquals(ByteArray(32) { 7 }, withDocument.reasonDocumentId)
    }

    @Test
    fun `should read an unsigned 64-bit time across its whole range`() {
        assertEquals(ULong.MAX_VALUE, args("startAtMs", "18446744073709551615").optULong("startAtMs"))
        assertNull(args().optULong("startAtMs"))
        assertEquals(
            "args.startAtMs is not an unsigned decimal string",
            refusal { args("startAtMs", "-1").optULong("startAtMs") },
        )
    }

    @Test
    fun `should write the fee claim eligibility and the claim`() {
        assertEquals(
            mapOf(
                "contractId" to "c",
                "ownerPotClaimants" to listOf("o"),
                "feeShareOwed" to listOf(mapOf("identityId" to "o", "owed" to "18446744073709551615")),
                "moderatorsPotClaimants" to listOf("m1", "m2"),
                "moderatorsPotTeam" to "electedInterim",
            ),
            ContractsResults.eligibility(
                ContractFeeClaimEligibility(
                    contractId = "c",
                    ownerPotClaimants = listOf("o"),
                    feeShareOwed = listOf(ContractFeeShareOwed("o", ULong.MAX_VALUE)),
                    moderatorsPotClaimants = listOf("m1", "m2"),
                    moderatorsPotTeam = ContractModeratorsPotTeam.ELECTED_INTERIM,
                ),
            ),
        )
        val claimed = ContractsResults.claimedFees(
            ClaimedContractFees(
                contractId = "c",
                pot = ContractFeePot.OWNER,
                potAfterClaim = ContractFeePotState(ULong.MAX_VALUE, 3, 9, "o"),
                balances = listOf(ContractFeeClaimBalance("o", ULong.MAX_VALUE)),
                sharedOwnerPot = null,
            ),
        )
        assertEquals("owner", claimed["pot"])
        assertNull("a pot paid out whole has no shared owner pot", claimed["sharedOwnerPot"])
        assertEquals(true, claimed.containsKey("sharedOwnerPot"))
        assertEquals(
            mapOf(
                "credits" to "18446744073709551615",
                "lastClaimEpoch" to 3,
                "lastClaimTimeMs" to "9",
                "lastClaimantId" to "o",
            ),
            claimed["potAfterClaim"],
        )
        assertEquals(listOf(mapOf("identityId" to "o", "balance" to "18446744073709551615")), claimed["balances"])
    }

    @Test
    fun `should write the moderation offer with numbers and absent values as null`() {
        val offer = ContractsResults.moderationOffer(
            ContractModerationOffer(
                contractId = "c",
                moderatorsTeam = ContractModeratorsPotTeam.DECLARED,
                identities = listOf(
                    ContractIdentityModerationOffer(
                        identityId = "m",
                        role = ContractModeratorRole.APPOINTED_MODERATOR,
                        userActions = listOf(ContractUserModerationAction.WARN),
                        documentTypes = listOf(
                            ContractDocumentTypeModerationOffer(
                                documentTypeName = "post",
                                delete = true,
                                deleteWithinSeconds = 86_400,
                                restore = false,
                                changeableFields = listOf("flag"),
                                settledDeletion = ContractSettledDeletionRule(2, true, false),
                            ),
                            ContractDocumentTypeModerationOffer("note", false, null, true, emptyList(), null),
                        ),
                        approveTeamActions = false,
                    ),
                ),
            ),
        )
        assertEquals("declared", offer["moderatorsTeam"])
        @Suppress("UNCHECKED_CAST")
        val identity = (offer["identities"] as List<Map<String, Any?>>).single()
        assertEquals("appointedModerator", identity["role"])
        assertEquals(listOf("warn"), identity["userActions"])
        @Suppress("UNCHECKED_CAST")
        val types = identity["documentTypes"] as List<Map<String, Any?>>
        assertEquals(86_400.0, types[0]["deleteWithinSeconds"])
        assertEquals(
            mapOf("approvals" to 2.0, "leader" to true, "approversPredateDocument" to false),
            types[0]["settledDeletion"],
        )
        assertNull(types[1]["deleteWithinSeconds"])
        assertNull(types[1]["settledDeletion"])
    }

    @Test
    fun `should write a moderated user with the status read shape`() {
        val status = ContractModerationStatus(listOf(ContractModerationList.BANLIST), true, null, null, null, null)
        val user = ContractsResults.moderatedUser(ModeratedContractUser("c", "t", status))
        assertEquals("t", user["identityId"])
        assertEquals(ContractsResults.status(status), user["status"])
    }

    @Test
    fun `should write a deletion's bytes as hex and a missing record as null`() {
        val deletion = ContractsResults.documentDeletion(
            ContractDocumentDeletion("c", "post", "doc", removal, "AQID"),
        )
        assertEquals("010203", deletion["documentBytes"])
        assertEquals(ContractsResults.removal(removal), deletion["removal"])
        val bare = ContractsResults.documentDeletion(ContractDocumentDeletion("c", "post", "doc", null, null))
        assertNull(bare["documentBytes"])
        assertNull(bare["removal"])
    }

    @Test
    fun `should write a restore, a field change and a team action signature`() {
        assertEquals(
            ContractsResults.removal(removal),
            ContractsResults.documentRestore(ContractDocumentRestore("c", "post", "doc", removal))["removal"],
        )
        val change = ContractsResults.fieldsChange(
            ContractDocumentFieldsChange("c", "post", "doc", ULong.MAX_VALUE, "{\"flag\":true}"),
        )
        assertEquals("18446744073709551615", change["revision"])
        assertEquals("{\"flag\":true}", change["documentJson"])
        assertNull(ContractsResults.fieldsChange(ContractDocumentFieldsChange("c", "post", "doc", null, "{}"))["revision"])
        assertEquals(
            mapOf("contractId" to "c", "actionId" to "a", "status" to "closed"),
            ContractsResults.teamActionSignature(ContractTeamActionSignature("c", "a", ContractTeamActionStatus.CLOSED)),
        )
    }

    @Test
    fun `should list the contracts in the order asked and leave out the absent ones`() {
        val contracts = linkedMapOf("A" to "{\"id\":\"A\"}", "B" to null, "C" to "{\"id\":\"C\"}")
        assertEquals(
            "[{\"id\":\"C\"},{\"id\":\"A\"}]",
            ContractsResults.contractsArray(listOf("C", "B", "A"), contracts),
        )
        assertEquals("[]", ContractsResults.contractsArray(listOf("B"), contracts))
    }
}
