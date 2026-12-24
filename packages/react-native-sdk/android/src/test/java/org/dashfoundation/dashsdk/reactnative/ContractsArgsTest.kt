package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.moderation.ContractModerationList
import org.dashfoundation.dashsdk.moderation.ContractTeamActionStatus
import org.dashfoundation.dashsdk.queries.DocumentHistoryFilter
import org.dashfoundation.dashsdk.wallet.PrivateDocumentSenderAuth
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The contracts area's argument readers: each field kind it adds, the tags it
 * converts, and the refusals, which name the argument and field by path and
 * never the value.
 */
class ContractsArgsTest {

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

    @Test
    fun `should read booleans and refuse other types by name`() {
        assertEquals(true, args("idsOnly", true).optBoolean("idsOnly"))
        assertEquals(false, args("idsOnly", false).optBoolean("idsOnly"))
        assertNull(args().optBoolean("idsOnly"))
        assertNull(args("idsOnly", null).optBoolean("idsOnly"))
        assertEquals("args.idsOnly must be a boolean", refusal { args("idsOnly", 1.0).optBoolean("idsOnly") })
        assertEquals("args.idsOnly must be a boolean", refusal { args("idsOnly", "secret").optBoolean("idsOnly") })
    }

    @Test
    fun `should read signed whole numbers for a limit, -1 included`() {
        assertEquals(-1L, args("limit", -1.0).optLong("limit"))
        assertEquals(25L, args("limit", 25.0).optLong("limit"))
        assertNull(args().optLong("limit"))
        assertEquals(
            "args.limit must be a whole number that fits a signed 64-bit integer",
            refusal { args("limit", 1.5).optLong("limit") },
        )
        assertEquals(
            "args.limit must be a whole number that fits a signed 64-bit integer",
            refusal { args("limit", Double.NaN).optLong("limit") },
        )
    }

    @Test
    fun `should read an unsigned page limit and refuse a negative one`() {
        assertEquals(10u, args("limit", 10.0).optUInt("limit"))
        assertNull(args().optUInt("limit"))
        assertEquals("args.limit must be a whole number from 0 to 4294967295", refusal { args("limit", -1.0).optUInt("limit") })
    }

    @Test
    fun `should read a key id across the whole unsigned 32-bit range, above Int MAX_VALUE included`() {
        assertEquals(4294967295L, args("recipientKeyId", 4294967295.0).uint("recipientKeyId").toLong())
        assertEquals(2147483648L, args("recipientKeyId", 2147483648.0).uint("recipientKeyId").toLong())
        assertEquals(4u, args("recipientKeyId", 4.0).uint("recipientKeyId"))
        assertEquals("args.recipientKeyId is missing", refusal { args().uint("recipientKeyId") })
        assertEquals(
            "args.recipientKeyId must be a whole number from 0 to 4294967295",
            refusal { args("recipientKeyId", 4294967296.0).uint("recipientKeyId") },
        )
    }

    @Test
    fun `should read a version to check, refuse an explicit 0 and leave an absent one out`() {
        assertEquals(4294967295L, args("expectedCurrentVersion", 4294967295.0).optCheckedVersion("expectedCurrentVersion"))
        assertEquals(1L, args("expectedCurrentVersion", 1.0).optCheckedVersion("expectedCurrentVersion"))
        assertNull(args().optCheckedVersion("expectedCurrentVersion"))
        assertNull(args("expectedCurrentVersion", null).optCheckedVersion("expectedCurrentVersion"))
        assertEquals(
            "args.expectedCurrentVersion must be greater than zero; leave it out for no version check",
            refusal { args("expectedCurrentVersion", 0.0).optCheckedVersion("expectedCurrentVersion") },
        )
    }

    @Test
    fun `should read ids as 32 bytes of hex and bytes of any length`() {
        assertArrayEquals(ByteArray(32) { 0xAB.toByte() }, args("contractId", "ab".repeat(32)).id("contractId"))
        assertArrayEquals(byteArrayOf(0, -1), args("serialization", "00FF").bytes("serialization"))
        assertEquals("args.contractId must be 32 bytes, got 2", refusal { args("contractId", "00ff").id("contractId") })
        assertEquals("args.serialization is not hex", refusal { args("serialization", "zz").bytes("serialization") })
    }

    @Test
    fun `should read nested objects, absent ones as null`() {
        val reason = args("reason", JavaOnlyMap.of("text", "spam")).obj("reason")
        assertEquals("spam", reason.string("text"))
        assertNull(args().optObj("filter"))
        assertEquals("args.reason is missing", refusal { args().obj("reason") })
        assertEquals("args.reason must be an object", refusal { args("reason", "spam").obj("reason") })
        assertEquals("args.reason.text is missing", refusal { args("reason", JavaOnlyMap.of()).obj("reason").string("text") })
    }

    @Test
    fun `should read string and object arrays and refuse a bad element by index`() {
        assertEquals(listOf("60", "20"), ContractsArgs.strings(JavaOnlyArray.of("60", "20"), "path"))
        assertEquals("path[1] must be a string", refusal { ContractsArgs.strings(JavaOnlyArray.of("60", 1.0), "path") })
        assertEquals("path is missing", refusal { ContractsArgs.strings(null, "path") })
        val known = ContractsArgs.objects(JavaOnlyArray.of(JavaOnlyMap.of("contractId", "x")), "contracts")
        assertEquals("x", known.single().string("contractId"))
        assertEquals("contracts[0] must be an object", refusal { ContractsArgs.objects(JavaOnlyArray.of("x"), "contracts") })
    }

    @Test
    fun `should convert the moderation tags by their JSON names`() {
        assertEquals(ContractModerationList.SUSPENSIONS, ContractsArgs.moderationList("suspensions", "list"))
        assertEquals(ContractTeamActionStatus.CLOSED, ContractsArgs.teamActionStatus("closed", "status"))
        assertEquals(PrivateDocumentSenderAuth.DENIABLE_MAC, ContractsArgs.senderAuth("deniableMac", "args.auth"))
        assertEquals(
            "list must be \"banlist\", \"suspensions\" or \"warnings\"",
            refusal { ContractsArgs.moderationList("BANLIST", "list") },
        )
        assertEquals("status must be \"active\" or \"closed\"", refusal { ContractsArgs.teamActionStatus("open", "status") })
        assertEquals(
            "args.auth must be \"anonymous\" or \"deniableMac\"",
            refusal { ContractsArgs.senderAuth("signature", "args.auth") },
        )
    }

    @Test
    fun `should read every document history filter`() {
        fun filter(vararg fields: Any?) = ContractsArgs.historyFilter(ContractArgs(JavaOnlyMap.of(*fields), "args.filter"))
        assertTrue(filter("kind", "startAtTime", "timeMs", "0") is DocumentHistoryFilter.StartAtTime)
        assertTrue(filter("kind", "startAfter", "timeMs", "1", "revision", "2") is DocumentHistoryFilter.StartAfter)
        assertTrue(filter("kind", "startAtRevision", "revision", "3") is DocumentHistoryFilter.StartAtRevision)
        assertTrue(filter("kind", "revision", "revision", "3") is DocumentHistoryFilter.Revision)
        assertEquals("args.filter.revision is missing", refusal { filter("kind", "startAfter", "timeMs", "1") })
        assertEquals(
            "args.filter.kind must be \"startAtTime\", \"startAfter\", \"startAtRevision\" or \"revision\"",
            refusal { filter("kind", "latest") },
        )
    }

    @Test
    fun `should never repeat a refused value`() {
        val secret = "abandon ability able about above absent absorb abstract absurd abuse access accident"
        val messages = listOf(
            refusal { args("idsOnly", secret).optBoolean("idsOnly") },
            refusal { args("contractId", secret).id("contractId") },
            refusal { ContractsArgs.moderationList(secret, "list") },
        )
        messages.forEach { assertFalse(it.contains(secret)) }
    }
}
