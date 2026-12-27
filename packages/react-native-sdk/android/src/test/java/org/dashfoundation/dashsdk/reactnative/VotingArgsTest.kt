package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.voting.DecisionProposalEdit
import org.dashfoundation.dashsdk.voting.MultipleChoiceProposalEdit
import org.dashfoundation.dashsdk.voting.MultipleChoiceVoteChoice
import org.dashfoundation.dashsdk.voting.VoteChoice
import org.dashfoundation.dashsdk.voting.YesNoAbstainVoteChoice
import org.json.JSONArray
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The voting area's argument readers and input conversions: what each
 * accepts, what it refuses, and that a refusal names the field by path,
 * never its value.
 */
class VotingArgsTest {

    /** A value no refusal may repeat: a private key is passed as text. */
    private val secret = "aa".repeat(32)

    private val dpnsContractId = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
    private val dpnsContractHex = "e668c659af66aee1e72c186dde7b5b7e0a1d712a09c40d5721f622bf53c53155"

    private fun args(vararg keysAndValues: Any?) = VotingArgs(JavaOnlyMap.of(*keysAndValues), "args")

    private fun refusal(read: () -> Unit): String {
        try {
            read()
        } catch (error: BridgeException) {
            return error.message ?: ""
        }
        fail("expected a BridgeException")
        return ""
    }

    @Test
    fun shouldDecodeBase58AsTheSdksWriteIt() {
        assertEquals(dpnsContractHex, Marshal.hex(VotingBase58.decode(dpnsContractId)!!))
        assertArrayEquals(ByteArray(32), VotingBase58.decode("1".repeat(32)))
        assertArrayEquals(
            byteArrayOf(0) + ByteArray(31) { 0xff.toByte() },
            VotingBase58.decode("14uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofL"),
        )
        // A top bit set: no sign byte may be left in front.
        assertArrayEquals(
            byteArrayOf(0x80.toByte()) + ByteArray(31),
            VotingBase58.decode("9cfBkPsoQ2NPHYPi7b69bcQG8FKfNc33k2UfRxiPFyd9"),
        )
        assertArrayEquals(ByteArray(0), VotingBase58.decode(""))
        assertNull(VotingBase58.decode("0OIl"))
    }

    @Test
    fun shouldRefuseABase58IdThatIsNotThirtyTwoBytes() {
        assertEquals(dpnsContractHex, Marshal.hex(VotingBase58.id(dpnsContractId, "proposalId")))
        assertEquals("proposalId must be a 32-byte id in base58", refusal { VotingBase58.id("abc", "proposalId") })
        assertEquals("proposalId must be a 32-byte id in base58", refusal { VotingBase58.id("0x$secret", "proposalId") })
    }

    @Test
    fun shouldRefuseAnOffsetAboveZeroAndSayHowToPage() {
        args().refuseOffset("page by startAfter")
        args("offset", null).refuseOffset("page by startAfter")
        args("offset", 0.0).refuseOffset("page by startAfter")
        assertEquals(
            "args.offset is not supported; page by startAfter",
            refusal { args("offset", 1.0).refuseOffset("page by startAfter") },
        )
    }

    @Test
    fun shouldReadPercentagesFromZeroTo255AndRefuseTheRestByName() {
        assertEquals(0, args("passPercent", 0.0).percent("passPercent"))
        assertEquals(60, args("passPercent", 60.0).percent("passPercent"))
        assertEquals(255, args("passPercent", 255.0).percent("passPercent"))
        val range = "args.passPercent must be an integer from 0 to 255"
        assertEquals(range, refusal { args("passPercent", 256.0).percent("passPercent") })
        assertEquals(range, refusal { args("passPercent", -1.0).percent("passPercent") })
        assertEquals(range, refusal { args("passPercent", 60.5).percent("passPercent") })
        assertEquals(range, refusal { args("passPercent", Double.NaN).percent("passPercent") })
        assertEquals("args.passPercent is missing", refusal { args().percent("passPercent") })
        assertEquals("args.passPercent must be a number", refusal { args("passPercent", "60").percent("passPercent") })
    }

    @Test
    fun shouldReadBooleansAndRefuseEveryOtherTypeByName() {
        assertTrue(args("orderAscending", true).bool("orderAscending"))
        assertFalse(args("orderAscending", false).bool("orderAscending"))
        assertNull(args().optBool("orderAscending"))
        assertNull(args("orderAscending", null).optBool("orderAscending"))
        assertEquals("args.orderAscending is missing", refusal { args().bool("orderAscending") })
        assertEquals(
            "args.orderAscending must be a boolean",
            refusal { args("orderAscending", secret).bool("orderAscending") },
        )
        assertEquals("args.orderAscending must be a boolean", refusal { args("orderAscending", 1.0).bool("orderAscending") })
    }

    @Test
    fun shouldReadStringListsInOrderAndRefuseOtherElementsByIndex() {
        assertEquals(
            listOf("dash", "\\0xf0rd"),
            args("indexValues", JavaOnlyArray.of("dash", "\\0xf0rd")).strings("indexValues"),
        )
        assertEquals(emptyList<String>(), args("indexValues", JavaOnlyArray()).strings("indexValues"))
        assertNull(args().optStrings("indexValues"))
        assertEquals("args.indexValues is missing", refusal { args().strings("indexValues") })
        assertEquals("args.indexValues must be an array", refusal { args("indexValues", secret).strings("indexValues") })
        assertEquals(
            "args.indexValues[1] must be a string",
            refusal { args("indexValues", JavaOnlyArray.of("dash", 1.0)).strings("indexValues") },
        )
    }

    @Test
    fun shouldReadNestedObjectsWithTheirPath() {
        val nested = args("voter", JavaOnlyMap.of("identityId", 7.0)).obj("voter")
        assertEquals("args.voter", nested.path)
        assertEquals("args.voter.identityId must be a string", refusal { nested.string("identityId") })
        assertEquals("args.voter must be an object", refusal { args("voter", secret).obj("voter") })
        assertNull(args().optObj("voter"))
    }

    @Test
    fun shouldReadOptionalDecimalsAsLongs() {
        assertEquals(1_734_567_890_123L, args("fromMs", "1734567890123").optDecimal("fromMs"))
        assertNull(args().optDecimal("fromMs"))
        assertEquals("args.fromMs is not an unsigned decimal string", refusal { args("fromMs", "-1").optDecimal("fromMs") })
    }

    @Test
    fun shouldReadAVoterByItsIdentityIdAsIosDoes() {
        val identityId = "bb".repeat(32)
        val proTxHash = "ee".repeat(32)
        val voter = VotingMarshal.voter(args("identityId", identityId, "proTxHash", proTxHash))
        assertEquals(identityId, Marshal.hex(voter.identityId))
        assertEquals(proTxHash, Marshal.hex(voter.proTxHash))

        assertEquals(
            "args.identityId must be 32 bytes, got 20",
            refusal { VotingMarshal.voter(args("identityId", "bb".repeat(20), "proTxHash", proTxHash)) },
        )
        assertEquals(
            "args.proTxHash must be 32 bytes, got 20",
            refusal { VotingMarshal.voter(args("identityId", identityId, "proTxHash", "ff".repeat(20))) },
        )
    }

    @Test
    fun shouldConvertEveryVoteChoiceTagAndRefuseAnUnknownOne() {
        assertEquals(YesNoAbstainVoteChoice.ABSTAIN, VotingMarshal.yesNoChoice("abstain", "choice"))
        assertEquals("choice must be \"yes\", \"no\" or \"abstain\"", refusal { VotingMarshal.yesNoChoice("YES", "choice") })

        assertEquals(
            MultipleChoiceVoteChoice.Choice(dpnsContractId),
            VotingMarshal.multipleChoiceVote(args("kind", "choice", "choiceId", dpnsContractId)),
        )
        assertEquals(MultipleChoiceVoteChoice.NoneOfTheChoices, VotingMarshal.multipleChoiceVote(args("kind", "noneOfTheChoices")))
        assertEquals(MultipleChoiceVoteChoice.Abstain, VotingMarshal.multipleChoiceVote(args("kind", "abstain")))
        assertEquals("args.choiceId is missing", refusal { VotingMarshal.multipleChoiceVote(args("kind", "choice")) })
        assertEquals(
            "args.kind must be \"choice\", \"noneOfTheChoices\" or \"abstain\"",
            refusal { VotingMarshal.multipleChoiceVote(args("kind", "lock")) },
        )

        assertEquals(
            VoteChoice.TowardsIdentity(dpnsContractId),
            VotingMarshal.contestedChoice(args("kind", "towardsIdentity", "identityId", dpnsContractId)),
        )
        assertEquals(VoteChoice.Abstain, VotingMarshal.contestedChoice(args("kind", "abstain")))
        assertEquals(VoteChoice.Lock, VotingMarshal.contestedChoice(args("kind", "lock")))
        assertEquals(
            "args.kind must be \"towardsIdentity\", \"abstain\" or \"lock\"",
            refusal { VotingMarshal.contestedChoice(args("kind", "choice")) },
        )
    }

    @Test
    fun shouldReadFieldChangesKeepingAnOmittedField() {
        assertEquals(DecisionProposalEdit.UrlChange.Keep, VotingMarshal.urlChange(args()))
        assertEquals(DecisionProposalEdit.UrlChange.Keep, VotingMarshal.urlChange(args("url", JavaOnlyMap.of("kind", "keep"))))
        assertEquals(
            DecisionProposalEdit.UrlChange.Set("https://example.org"),
            VotingMarshal.urlChange(args("url", JavaOnlyMap.of("kind", "set", "value", "https://example.org"))),
        )
        assertEquals(DecisionProposalEdit.UrlChange.Remove, VotingMarshal.urlChange(args("url", JavaOnlyMap.of("kind", "remove"))))
        assertEquals(
            "args.url.kind must be \"keep\", \"set\" or \"remove\"",
            refusal { VotingMarshal.urlChange(args("url", JavaOnlyMap.of("kind", "clear"))) },
        )

        val document = JavaOnlyMap.of("id", dpnsContractId, "contractId", dpnsContractId, "documentType", "note")
        val change = VotingMarshal.change(args("descriptionDocument", JavaOnlyMap.of("kind", "set", "value", document)), "descriptionDocument") {
            VotingMarshal.descriptionDocument(it.obj("value"))
        }
        val set = change as MultipleChoiceProposalEdit.Change.Set
        assertEquals(dpnsContractHex, Marshal.hex(set.value.id))
        assertEquals(dpnsContractHex, Marshal.hex(set.value.contractId))
        assertEquals("note", set.value.documentType)
        assertEquals(
            "args.descriptionDocument.value.id must be a 32-byte id in base58",
            refusal {
                VotingMarshal.change(
                    args("descriptionDocument", JavaOnlyMap.of("kind", "set", "value", JavaOnlyMap.of("id", secret))),
                    "descriptionDocument",
                ) { VotingMarshal.descriptionDocument(it.obj("value")) }
            },
        )
    }

    @Test
    fun shouldMapResultTypeNamesToTheKotlinSdksNumbers() {
        assertEquals(0, VotingMarshal.resultType("documents", "args.resultType"))
        assertEquals(1, VotingMarshal.resultType("vote_tally", "args.resultType"))
        assertEquals(2, VotingMarshal.resultType("documents_and_vote_tally", "args.resultType"))
        assertEquals(
            "args.resultType must be \"documents\", \"vote_tally\" or \"documents_and_vote_tally\"",
            refusal { VotingMarshal.resultType("tally", "args.resultType") },
        )
    }

    @Test
    fun shouldEncodeIndexValuesAsAJsonStringArrayKeepingBackslashes() {
        val json = VotingMarshal.indexValuesJson(listOf("dash", "\\0xf0rd", "quote\"d"))
        val parsed = JSONArray(json)
        assertEquals(3, parsed.length())
        assertEquals("dash", parsed.getString(0))
        assertEquals("\\0xf0rd", parsed.getString(1))
        assertEquals("quote\"d", parsed.getString(2))
        assertEquals("[]", VotingMarshal.indexValuesJson(emptyList()))
    }
}
