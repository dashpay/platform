package org.dashfoundation.dashsdk.moderation

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * Decoding of what the wallet's contract fee claim and moderation natives return, and the pot
 * and action bytes they take. Kotlin counterpart of the Swift SDK's decoder tests of
 * `ContractFeeClaim.swift` and `ContractUserModeration.swift`: the payloads follow the ones
 * `platform-wallet-ffi`'s `contract_fee_claim.rs` and `contract_user_moderation.rs` tests pin.
 * Pure JVM: no native library is loaded.
 */
class ContractModerationWritesTest {

    private val id1 = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
    private val id2 = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"
    private val id3 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"
    private val id4 = "GgBaCs3NCBuZN12kCJgAW63ydqohFkHEdfdEXBPzLHq"
    private val id5 = "LbUiWL3xVV8hTFYBVdbTNrpDo41NKS6o3LHHuDzjfcY"
    private val id9 = "cGfHiC6Kgg3FpFZvgwGcswsCRtp4aBP2fzuXRQPizuN"

    private val removalJson =
        """{"documentId":"$id3","documentOwnerId":"$id4","moderatorId":"$id5",""" +
            """"reason":{"code":null,"text":"off topic"},"removedAt":1700000000000,""" +
            """"documentHash":"${"ab".repeat(32)}","keptFields":{}}"""

    @Test
    fun shouldEncodePotsAndActionsAsTheFfiBytes() {
        // CONTRACT_FEE_POT_OWNER / _MODERATORS in contract_fee_claim.rs.
        assertEquals(listOf(0, 1), ContractFeePot.entries.map { it.ffiTag })
        assertEquals(listOf("owner", "moderators"), ContractFeePot.entries.map { it.jsonName })
        // CONTRACT_USER_MODERATION_BAN .. _CLEAR_WARNINGS in contract_user_moderation.rs.
        assertEquals(listOf(0, 1, 2, 3, 4, 5), ContractUserModerationAction.entries.map { it.ffiTag })
        assertEquals(
            listOf("ban", "unban", "suspend", "unsuspend", "warn", "clearWarnings"),
            ContractUserModerationAction.entries.map { it.jsonName },
        )
    }

    @Test
    fun shouldDecodeAFeeClaimEligibility() {
        val eligibility = ContractModerationJson.feeClaimEligibility(
            """{"contractId":"$id1","ownerPotClaimants":["$id2"],"feeShareOwed":[],""" +
                """"moderatorsPotClaimants":["$id2","$id5"],"moderatorsPotTeam":"electedSeated"}""",
        )
        assertEquals(id1, eligibility.contractId)
        assertEquals("a contract without fee shares", emptyList<ContractFeeShareOwed>(), eligibility.feeShareOwed)
        assertEquals(listOf(id2), eligibility.claimants(ContractFeePot.OWNER))
        assertEquals(listOf(id2, id5), eligibility.claimants(ContractFeePot.MODERATORS))
        assertEquals(ContractModeratorsPotTeam.ELECTED_SEATED, eligibility.moderatorsPotTeam)
    }

    @Test
    fun shouldDecodeAClaimWithTheWholeU64Balance() {
        val claimed = ContractModerationJson.claimedFees(
            """{"contractId":"$id1","pot":"moderators","potAfterClaim":{"credits":2,""" +
                """"lastClaimEpoch":12,"lastClaimTimeMs":1700000000000,"lastClaimantId":"$id3"},""" +
                """"balances":[{"identityId":"$id3","balance":18446744073709551615},""" +
                """{"identityId":"$id4","balance":900}]}""",
        )
        assertEquals(ContractFeePot.MODERATORS, claimed.pot)
        assertEquals(ContractFeePotState(2u, 12, 1_700_000_000_000, id3), claimed.potAfterClaim)
        assertEquals(
            listOf(ContractFeeClaimBalance(id3, ULong.MAX_VALUE), ContractFeeClaimBalance(id4, 900u)),
            claimed.balances,
        )
    }

    @Test
    fun shouldDecodeAModerationOffer() {
        val offer = ContractModerationJson.moderationOffer(
            """{"contractId":"$id1","moderatorsTeam":"electedSeated","identities":[{""" +
                """"identityId":"$id5","role":"teamLeader","userActions":["ban","unban"],""" +
                """"documentTypes":[{"documentTypeName":"post","delete":true,"deleteWithinSeconds":86400,""" +
                """"restore":false,"changeableFields":["flag"],""" +
                """"settledDeletion":{"approvals":2,"leader":true,"approversPredateDocument":true}},""" +
                """{"documentTypeName":"note","delete":false,"restore":true,"changeableFields":[]}],""" +
                """"approveTeamActions":true}]}""",
        )
        assertEquals(ContractModeratorsPotTeam.ELECTED_SEATED, offer.moderatorsTeam)
        val identity = offer.identities.single()
        assertEquals(ContractModeratorRole.TEAM_LEADER, identity.role)
        assertEquals(
            listOf(ContractUserModerationAction.BAN, ContractUserModerationAction.UNBAN),
            identity.userActions,
        )
        assertEquals(
            ContractDocumentTypeModerationOffer(
                documentTypeName = "post",
                delete = true,
                deleteWithinSeconds = 86_400,
                restore = false,
                changeableFields = listOf("flag"),
                settledDeletion = ContractSettledDeletionRule(2, leader = true, approversPredateDocument = true),
            ),
            identity.documentType("post"),
        )
        val note = identity.documentType("note")
        assertNull(note?.deleteWithinSeconds)
        assertNull(note?.settledDeletion)
        assertNull(identity.documentType("missing"))
        assertEquals(true, identity.approveTeamActions)
    }

    @Test
    fun shouldDecodeAModeratedUserWithTheStatusReadShape() {
        val user = ContractModerationJson.moderatedUser(
            """{"contractId":"$id1","identityId":"$id2","status":{"lists":["banlist"],"banned":true,""" +
                """"banReason":{"code":null,"text":"spam"}}}""",
        )
        assertEquals(id2, user.identityId)
        assertEquals(listOf(ContractModerationList.BANLIST), user.status.lists)
        assertEquals(true, user.status.banned)
        assertEquals("spam", user.status.banReason?.text)
        assertNull(user.status.warnings)
    }

    @Test
    fun shouldDecodeADeletionWithItsDocumentBytes() {
        val deletion = ContractModerationJson.documentDeletion(
            """{"contractId":"$id1","documentTypeName":"post","documentId":"$id3",""" +
                """"removal":$removalJson,"documentBytes":"AQID"}""",
        )
        assertEquals(id3, deletion.removal?.documentId)
        assertEquals("AQID", deletion.documentBytes)
        assertArrayEquals(byteArrayOf(1, 2, 3), deletion.documentData)
    }

    @Test
    fun shouldDecodeADeletionThatKeepsNoRecord() {
        val deletion = ContractModerationJson.documentDeletion(
            """{"contractId":"$id1","documentTypeName":"post","documentId":"$id3","removal":null}""",
        )
        assertNull(deletion.removal)
        assertNull(deletion.documentBytes)
        assertNull(deletion.documentData)
        val unreadable = deletion.copy(documentBytes = "not base64!")
        assertNull(unreadable.documentData)
    }

    @Test
    fun shouldDecodeARestore() {
        val restore = ContractModerationJson.documentRestore(
            """{"contractId":"$id1","documentTypeName":"post","documentId":"$id3","removal":$removalJson}""",
        )
        assertEquals(id5, restore.removal.moderatorId)
    }

    @Test
    fun shouldDecodeATeamActionSignature() {
        assertEquals(
            ContractTeamActionSignature(id1, id9, ContractTeamActionStatus.ACTIVE),
            ContractModerationJson.teamActionSignature(
                """{"contractId":"$id1","actionId":"$id9","status":"active"}""",
            ),
        )
        assertEquals(
            ContractTeamActionStatus.CLOSED,
            ContractModerationJson.teamActionSignature(
                """{"contractId":"$id1","actionId":"$id9","status":"closed"}""",
            ).status,
        )
    }

    @Test
    fun shouldDecodeAFieldChangeWithItsDocumentKeysSorted() {
        val change = ContractModerationJson.fieldsChange(
            """{"contractId":"$id1","documentTypeName":"post","document":""" +
                """{"${'$'}revision":3,"flag":true,"${'$'}id":"$id3","meta":{"z":1,"a":[{"y":2,"b":3}]}}}""",
        )
        assertEquals(id3, change.documentId)
        assertEquals(3uL, change.revision)
        assertEquals(
            """{"${'$'}id":"$id3","${'$'}revision":3,"flag":true,"meta":{"a":[{"b":3,"y":2}],"z":1}}""",
            change.documentJson,
        )
    }

    @Test
    fun shouldDecodeAFieldChangeOnATypeWithoutRevisions() {
        val change = ContractModerationJson.fieldsChange(
            """{"contractId":"$id1","documentTypeName":"post","document":{"${'$'}id":"$id3","flag":false}}""",
        )
        assertNull(change.revision)
    }

    @Test
    fun shouldRefuseNamesThisBuildDoesNotKnow() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractModerationJson.teamActionSignature("""{"contractId":"$id1","actionId":"$id9","status":"open"}""")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractModerationJson.claimedFees(
                """{"contractId":"$id1","pot":"treasury","potAfterClaim":{"credits":0},"balances":[]}""",
            )
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractModerationJson.feeClaimEligibility(
                """{"contractId":"$id1","ownerPotClaimants":[],"feeShareOwed":[],"moderatorsPotClaimants":[],""" +
                    """"moderatorsPotTeam":"council"}""",
            )
        }
    }

    @Test
    fun shouldRefuseAFieldChangeWithoutTheDocumentId() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractModerationJson.fieldsChange(
                """{"contractId":"$id1","documentTypeName":"post","document":{"flag":true}}""",
            )
        }
    }

    @Test
    fun shouldCompareReasonInputsByTheirBytes() {
        assertEquals(
            ContractModerationReasonInput("spam", byteArrayOf(1, 2)),
            ContractModerationReasonInput("spam", byteArrayOf(1, 2)),
        )
        assertEquals(ContractModerationReasonInput(), ContractModerationReasonInput("", null))
    }
}
