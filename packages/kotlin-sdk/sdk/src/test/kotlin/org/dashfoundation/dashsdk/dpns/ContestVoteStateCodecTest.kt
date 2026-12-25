package org.dashfoundation.dashsdk.dpns

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Decoding of the JSON `rs-unified-sdk-jni/src/wallet_dpns_names.rs` copies
 * the wallet's contest snapshot into (its Rust tests pin the same shapes).
 */
@RunWith(RobolectricTestRunner::class)
class ContestVoteStateCodecTest {
    private val first = "01".repeat(32)
    private val second = "02".repeat(32)

    private fun state(winner: String, endTimeMs: String = "\"1700000000000\"") =
        """{"label":"alice","endTimeMs":$endTimeMs,""" +
            """"contenders":[{"identityId":"$first","voteTally":3},{"identityId":"$second","voteTally":0}],""" +
            """"abstainVotes":4,"lockVotes":5,"winner":$winner}"""

    @Test
    fun shouldDecodeAnOpenContestWithItsContendersInOrder() {
        val decoded = ContestVoteStateCodec.decode(state("""{"kind":"none"}"""))
        assertEquals("alice", decoded.label)
        assertEquals(1_700_000_000_000L, decoded.endTimeMs)
        assertEquals(2, decoded.contenders.size)
        assertArrayEquals(ByteArray(32) { 1 }, decoded.contenders[0].identityId)
        assertEquals(3L, decoded.contenders[0].voteTally)
        assertEquals(0L, decoded.contenders[1].voteTally)
        assertEquals(4L, decoded.abstainVotes)
        assertEquals(5L, decoded.lockVotes)
        assertEquals(ContestWinner.None, decoded.winner)
    }

    @Test
    fun shouldDecodeAWonAndALockedContest() {
        val won = ContestVoteStateCodec.decode(state("""{"kind":"wonByIdentity","identityId":"$first"}"""))
        assertEquals(ContestWinner.WonByIdentity(ByteArray(32) { 1 }), won.winner)
        assertEquals(ContestWinner.Locked, ContestVoteStateCodec.decode(state("""{"kind":"locked"}""")).winner)
    }

    @Test
    fun shouldReadTheEndTimeAsAnUnsigned64BitNumber() {
        val decoded = ContestVoteStateCodec.decode(state("""{"kind":"none"}""", "\"18446744073709551615\""))
        assertEquals(-1L, decoded.endTimeMs)
    }

    @Test
    fun shouldRefuseAnUnknownWinnerOrAMalformedField() {
        listOf(
            state("""{"kind":7}"""),
            state("""{"kind":"wonByIdentity"}"""),
            state("""{"kind":"none"}""", "1700000000000"),
            state("""{"kind":"none"}""", "\"-1\""),
            state("""{"kind":"none"}""").replace("\"voteTally\":3", "\"voteTally\":4294967296"),
            state("""{"kind":"none"}""").replace(first, "01"),
        ).forEach { json ->
            assertThrows(json, DashSdkError.SerializationError::class.java) {
                ContestVoteStateCodec.decode(json)
            }
        }
    }
}
