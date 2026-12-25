package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * Decoding of the DPNS contest answers `rs-sdk-ffi` writes
 * (`dpns/queries/contest_fund.rs`, `dpns/queries/contested.rs`), as
 * [Dpns.contestFundToJoin] and [Dpns.allContestedUsernames] read them. Mirrors
 * Swift's `decodeContestFundToJoin` tests.
 */
class DpnsContestCodecTest {

    @Test
    fun shouldReadAContestFundAndNoContestAsNull() {
        assertEquals(10_000_000_000L, DpnsContestCodec.contestFund("""{"contestFund":10000000000}"""))
        assertNull(DpnsContestCodec.contestFund("""{"contestFund":null}"""))
    }

    @Test
    fun shouldRefuseAContestFundPayloadWithoutTheKeyOrOfAnotherShape() {
        listOf(
            "{}",
            """{"contestFund":"10"}""",
            """{"contestFund":-1}""",
            """{"contestFund":1.5}""",
            "[10]",
            "not json",
        ).forEach { json ->
            assertThrows(json, DashSdkError.SerializationError::class.java) {
                DpnsContestCodec.contestFund(json)
            }
        }
    }

    @Test
    fun shouldRefuseAContestFundAboveTheLongRange() {
        assertEquals(Long.MAX_VALUE, DpnsContestCodec.contestFund("""{"contestFund":9223372036854775807}"""))
        assertThrows(DashSdkError.SerializationError::class.java) {
            DpnsContestCodec.contestFund("""{"contestFund":9223372036854775808}""")
        }
    }

    @Test
    fun shouldReadTheContestedLabelsInTheirOrder() {
        assertEquals(listOf("a11ce", "b0b"), DpnsContestCodec.labels("""["a11ce","b0b"]"""))
        assertEquals(emptyList<String>(), DpnsContestCodec.labels("[]"))
    }

    @Test
    fun shouldRefuseContestedLabelsThatAreNotAnArrayOfStrings() {
        listOf("""{"labels":[]}""", """["a11ce",3]""", """[null]""").forEach { json ->
            assertThrows(json, DashSdkError.SerializationError::class.java) {
                DpnsContestCodec.labels(json)
            }
        }
    }
}
