package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The argument readers over the bad inputs JavaScript can pass inside an
 * object or array argument. Every refusal is a BridgeException naming the
 * argument and field by path, and never the value.
 */
class ReadableArgsTest {

    /** A value no refusal may repeat: an options object can hold the mnemonic. */
    private val secret = "abandon ability able about above absent absorb abstract absurd abuse access accident"

    private class Row(val title: String, val field: Any?, val read: (Args) -> Unit, val expected: String)

    private fun args(vararg keysAndValues: Any?) = Args(JavaOnlyMap.of(*keysAndValues), "args")

    @Test
    fun shouldRefuseEveryBadNumberByName() {
        val rows = listOf(
            Row("a string", secret, { it.count("account") }, "args.account must be a number"),
            Row("a boolean", true, { it.count("account") }, "args.account must be a number"),
            Row("an object", JavaOnlyMap.of("value", 1.0), { it.count("account") }, "args.account must be a number"),
            Row("an array", JavaOnlyArray.of(1.0), { it.count("account") }, "args.account must be a number"),
            Row("a fraction", 1.5, { it.count("account") }, "args.account must be a whole number from 0 to 2147483647"),
            Row("a negative", -1.0, { it.count("account") }, "args.account must be a whole number from 0 to 2147483647"),
            Row("out of range", 2_147_483_648.0, { it.count("account") }, "args.account must be a whole number"),
            Row("NaN", Double.NaN, { it.count("account") }, "args.account must be a whole number"),
            Row("an infinity", Double.POSITIVE_INFINITY, { it.count("account") }, "args.account must be a whole number"),
            Row("null", null, { it.count("account") }, "args.account is missing"),
        )
        for (row in rows) {
            assertRefused(row.title, row.expected) { row.read(args("account", row.field)) }
        }
        assertRefused("missing", "args.account is missing") { args().count("account") }
        assertEquals(0, args("account", 0.0).count("account"))
        assertEquals(7, args("account", 7).count("account"))
        assertNull(args().optCount("startIndex"))
        assertNull(args("startIndex", null).optCount("startIndex"))
        assertRefused("optional, negative", "args.startIndex must be a whole number") {
            args("startIndex", -5.0).optCount("startIndex")
        }
    }

    @Test
    fun shouldRefuseEveryBadStringByName() {
        val rows = listOf(
            Row("a number", 12.0, { it.string("mnemonic") }, "args.mnemonic must be a string"),
            Row("a boolean", false, { it.string("mnemonic") }, "args.mnemonic must be a string"),
            Row("an object", JavaOnlyMap.of("words", secret), { it.string("mnemonic") }, "args.mnemonic must be a string"),
            Row("null", null, { it.string("mnemonic") }, "args.mnemonic is missing"),
        )
        for (row in rows) {
            assertRefused(row.title, row.expected) { row.read(args("mnemonic", row.field)) }
        }
        assertRefused("missing", "args.mnemonic is missing") { args().string("mnemonic") }
        assertRefused("optional, a number", "args.memo must be a string") { args("memo", 1.0).optString("memo") }
        assertNull(args("memo", null).optString("memo"))
        assertEquals(secret, args("mnemonic", secret).string("mnemonic"))
    }

    /** `openManager`'s `storesPostQuantumAddresses`, an optional boolean. */
    @Test
    fun shouldReadAnOptionalBooleanAndRefuseAnyOtherType() {
        val key = "storesPostQuantumAddresses"
        val rows = listOf(
            Row("a string", secret, { it.optBoolean(key) }, "args.$key must be a boolean"),
            Row("a number", 1.0, { it.optBoolean(key) }, "args.$key must be a boolean"),
            Row("an object", JavaOnlyMap.of("value", true), { it.optBoolean(key) }, "args.$key must be a boolean"),
        )
        for (row in rows) {
            assertRefused(row.title, row.expected) { row.read(args(key, row.field)) }
        }
        assertNull(args().optBoolean(key))
        assertNull(args(key, null).optBoolean(key))
        assertEquals(true, args(key, true).optBoolean(key))
        assertEquals(false, args(key, false).optBoolean(key))
    }

    @Test
    fun shouldRefuseBadHexAndDecimalsByName() {
        val rows = listOf(
            Row("hex of another length", "aa".repeat(31), { it.hex("walletId", ByteLength.WALLET_ID) },
                "args.walletId must be 32 bytes, got 31"),
            Row("an address of another length", "dd".repeat(32), { it.hex("walletId", ByteLength.SHIELDED_ADDRESS) },
                "args.walletId must be 43 bytes, got 32"),
            Row("not hex", "zz".repeat(32), { it.hex("walletId", ByteLength.WALLET_ID) }, "args.walletId is not hex"),
            Row("odd length", "abc", { it.hex("walletId", ByteLength.WALLET_ID) }, "args.walletId is not hex"),
            Row("hex as a number", 32.0, { it.hex("walletId", ByteLength.WALLET_ID) }, "args.walletId must be a string"),
            Row("a negative decimal", "-1", { it.decimal("walletId") }, "args.walletId is not an unsigned decimal string"),
            Row("a fractional decimal", "1.5", { it.decimal("walletId") }, "args.walletId is not an unsigned decimal string"),
            Row("a decimal past a Long", "9223372036854775808", { it.decimal("walletId") }, "args.walletId does not fit"),
            Row("an amount as a number", 1000.0, { it.decimal("walletId") }, "args.walletId must be a string"),
        )
        for (row in rows) {
            assertRefused(row.title, row.expected) { row.read(args("walletId", row.field)) }
        }
        assertArrayEquals(ByteArray(32) { 0xaa.toByte() }, args("walletId", "aa".repeat(32)).hex("walletId", 32))
        assertNull(args().optHex("contactIdentityId", ByteLength.IDENTITY_ID))
        assertRefused("optional, wrong length", "args.contactIdentityId must be 32 bytes") {
            args("contactIdentityId", "bb".repeat(8)).optHex("contactIdentityId", ByteLength.IDENTITY_ID)
        }
        assertArrayEquals(ByteArray(0), args("autoAcceptProof", "").optBytes("autoAcceptProof"))
    }

    /** A txid argument is given in display order and reaches the SDK in wire order. */
    @Test
    fun shouldReadADisplayOrderTxidAsWireBytes() {
        val display = (31 downTo 0).joinToString("") { "%02x".format(it) }
        assertArrayEquals(ByteArray(32) { it.toByte() }, args("outPointTxid", display).txid("outPointTxid"))
        assertArrayEquals(ByteArray(32) { it.toByte() }, args("outPointTxid", display.uppercase()).txid("outPointTxid"))
        assertRefused("short", "args.outPointTxid must be 32 bytes, got 31") {
            args("outPointTxid", "aa".repeat(31)).txid("outPointTxid")
        }
        assertRefused("missing", "args.outPointTxid is missing") { args().txid("outPointTxid") }
    }

    /** Nested objects (`source`, `expectedRecipient`) are read the same way, and named by their path. */
    @Test
    fun shouldRefuseBadNestedObjectsByPath() {
        for ((title, value, expected) in listOf(
            Triple("null", null, "args.source is missing"),
            Triple("a string", "account", "args.source must be an object"),
            Triple("a number", 0.0, "args.source must be an object"),
            Triple("an array", JavaOnlyArray.of("account", 0.0), "args.source must be an object"),
        )) {
            assertRefused(title, expected) { args("source", value).obj("source") }
        }
        assertRefused("missing", "args.source is missing") { args().obj("source") }

        val source = args("source", JavaOnlyMap.of("kind", "account", "account", true)).obj("source")
        assertEquals("account", source.string("kind"))
        assertRefused("nested boolean for a number", "args.source.account must be a number") {
            source.count("account")
        }
        val recipient = args(
            "expectedRecipient",
            JavaOnlyMap.of("identityId", "cc".repeat(32), "address", "dd".repeat(42)),
        ).obj("expectedRecipient")
        assertRefused("nested address of another length", "args.expectedRecipient.address must be 43 bytes, got 42") {
            recipient.hex("address", ByteLength.SHIELDED_ADDRESS)
        }
        assertRefused("nested missing field", "args.source.identityId is missing") {
            source.hex("identityId", ByteLength.IDENTITY_ID)
        }
    }

    /** JavaScript null or undefined for a whole argument arrives as Java null. */
    @Test
    fun shouldRefuseAMissingArgumentByName() {
        assertRefused("options null", "options is missing") { Args.of(null, "options") }
        assertRefused("string null", "managerId is missing") { Marshal.present(null as String?, "managerId") }
        assertRefused("accounts null", "accounts is missing") { counts(null, "accounts") }
    }

    @Test
    fun shouldRefuseEveryBadArrayElementByIndex() {
        assertEquals(listOf(0, 3), counts(JavaOnlyArray.of(0.0, 3), "accounts"))
        assertEquals(emptyList<Int>(), counts(JavaOnlyArray.of(), "accounts"))
        for ((title, element, expected) in listOf(
            Triple("a string", secret, "accounts[1] must be a number"),
            Triple("a boolean", true, "accounts[1] must be a number"),
            Triple("null", null, "accounts[1] must be a number"),
            Triple("an object", JavaOnlyMap.of(), "accounts[1] must be a number"),
            Triple("a fraction", 0.5, "accounts[1] must be a whole number"),
            Triple("a negative", -2.0, "accounts[1] must be a whole number"),
            Triple("out of range", 1e10, "accounts[1] must be a whole number"),
        )) {
            assertRefused(title, expected) { counts(JavaOnlyArray.of(0.0, element), "accounts") }
        }
    }

    private fun assertRefused(title: String, expected: String, block: () -> Unit) {
        try {
            block()
            fail("$title: expected a BridgeException containing '$expected'")
        } catch (error: BridgeException) {
            val message = error.message.orEmpty()
            assertTrue("$title: '$message' should contain '$expected'", message.contains(expected))
            assertFalse("$title: the refusal repeats the value", message.contains("abandon"))
        }
    }
}
