package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.wallet.MnemonicStorage
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class MarshalTest {

    @Test
    fun shouldWriteBytesAsLowercaseHexAndReadEitherCase() {
        val bytes = byteArrayOf(0, 0x0f, 0x7f, -128, -1)
        assertEquals("000f7f80ff", Marshal.hex(bytes))
        assertArrayEquals(bytes, Marshal.bytes("000f7f80ff", "id"))
        assertArrayEquals(bytes, Marshal.bytes("000F7F80FF", "id"))
        assertArrayEquals(ByteArray(0), Marshal.bytes("", "proof"))
    }

    /**
     * Core hashes cross in display order, the order explorers and the DashPay
     * payments list use: the SDKs' wire-order bytes reversed, both ways.
     */
    @Test
    fun shouldWriteAndReadCoreHashesInDisplayOrder() {
        val wire = ByteArray(32) { it.toByte() }
        val display = (31 downTo 0).joinToString("") { "%02x".format(it) }
        assertEquals(display, Marshal.displayHex(wire))
        assertArrayEquals(wire, Marshal.txid(display, "txid"))
        assertArrayEquals(wire, Marshal.txid(Marshal.displayHex(wire), "txid"))
        assertNull(Marshal.displayHexOrNull(null))
        assertNull(Marshal.displayHexOrNull(ByteArray(0)))
        assertEquals(display, Marshal.displayHexOrNull(wire))
        assertBridgeError("txid must be 32 bytes, got 2") { Marshal.txid("0001", "txid") }
    }

    /** A stored 36-byte outpoint reads as its display-order txid and its unsigned little-endian vout. */
    @Test
    fun shouldReadAStoredOutPoint() {
        val wire = ByteArray(32) { it.toByte() }
        val display = (31 downTo 0).joinToString("") { "%02x".format(it) }
        val raw = wire + byteArrayOf(0xfe.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte())
        assertEquals(display to 4_294_967_294L, Marshal.outPoint(raw, "outpoint"))
        assertEquals("$display:4294967294", Marshal.outPointHex(raw, "outpoint"))
        assertEquals("$display:1", Marshal.outPointHex(wire + byteArrayOf(1, 0, 0, 0), "outpoint"))
        assertBridgeError("outpoint must be 36 bytes, got 32") { Marshal.outPoint(wire, "outpoint") }
    }

    @Test
    fun shouldRefuseTextThatIsNotHex() {
        // Odd length, a prefix, a non-hex letter, and digits of another script
        // (Character.digit would read the Arabic-Indic three as 3).
        for (text in listOf("abc", "0x00", "zz", "٣٣")) {
            assertBridgeError("id") { Marshal.bytes(text, "id") }
        }
    }

    /** An omitted `mnemonicStorage` is the SDK's default, and another word is refused by field name. */
    @Test
    fun shouldReadTheMnemonicStorageNames() {
        assertEquals(MnemonicStorage.STORED, Marshal.mnemonicStorage(null, "options.mnemonicStorage"))
        assertEquals(MnemonicStorage.STORED, Marshal.mnemonicStorage("stored", "options.mnemonicStorage"))
        assertEquals(MnemonicStorage.HOST_HELD, Marshal.mnemonicStorage("hostHeld", "options.mnemonicStorage"))
        for (name in listOf("", "host", "HOST_HELD", "hostheld")) {
            assertBridgeError("options.mnemonicStorage must be 'stored' or 'hostHeld'") {
                Marshal.mnemonicStorage(name, "options.mnemonicStorage")
            }
        }
    }

    /** A fixed-size value of another length is refused before the SDK sees it, as on iOS. */
    @Test
    fun shouldRefuseAFixedSizeValueOfAnotherLength() {
        assertEquals(32, Marshal.bytes("aa".repeat(32), "walletId", ByteLength.WALLET_ID).size)
        assertEquals(43, Marshal.bytes("dd".repeat(43), "recipient", ByteLength.SHIELDED_ADDRESS).size)
        for (length in listOf(0, 31, 33)) {
            assertBridgeError("walletId must be 32 bytes") {
                Marshal.bytes("aa".repeat(length), "walletId", ByteLength.WALLET_ID)
            }
        }
        assertBridgeError("recipient must be 43 bytes") {
            Marshal.bytes("dd".repeat(32), "recipient", ByteLength.SHIELDED_ADDRESS)
        }
    }

    @Test
    fun shouldReadUnsignedDecimalsThatFitALong() {
        assertEquals(0L, Marshal.long("0", "amount"))
        assertEquals(150_000_000_000L, Marshal.long("150000000000", "amount"))
        assertEquals(Long.MAX_VALUE, Marshal.long("9223372036854775807", "amount"))
    }

    @Test
    fun shouldRefuseADecimalTheKotlinSdkCannotCarry() {
        for (text in listOf("", "-1", "+1", " 1", "1.0", "1e3", "0x10", "١")) {
            assertBridgeError("amount is not an unsigned decimal string") { Marshal.long(text, "amount") }
        }
        assertBridgeError("does not fit") { Marshal.long("9223372036854775808", "amount") }
        assertBridgeError("does not fit") { Marshal.long("18446744073709551615", "amount") }
    }

    /** Rust's u64 crosses JNI bit for bit, so a negative Long is a u64 above Long.MAX_VALUE. */
    @Test
    fun shouldWriteALongAsTheUnsignedValueRustHas() {
        assertEquals("0", Marshal.decimal(0))
        assertEquals("9223372036854775807", Marshal.decimal(Long.MAX_VALUE))
        assertEquals("18446744073709551615", Marshal.decimal(-1))
    }

    @Test
    fun shouldReadWholeNumbersInRange() {
        assertEquals(0, Marshal.count(0.0, "account"))
        assertEquals(Int.MAX_VALUE, Marshal.count(Int.MAX_VALUE.toDouble(), "account"))
        for (value in listOf(-1.0, 1.5, Double.NaN, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY, Int.MAX_VALUE + 1.0)) {
            assertBridgeError("account must be a whole number from 0 to 2147483647") { Marshal.count(value, "account") }
        }
        // A required top-level number arrives as a nullable Double: null is refused, by name.
        assertEquals(3, Marshal.count(3.0 as Double?, "limit"))
        assertBridgeError("limit is missing") { Marshal.count(null as Double?, "limit") }
        assertEquals(0u, Marshal.uint(0.0, "birthHeight"))
        assertEquals(UInt.MAX_VALUE, Marshal.uint(4_294_967_295.0, "birthHeight"))
        for (value in listOf(-1.0, 4_294_967_296.0, 0.5, Double.NaN)) {
            assertBridgeError("birthHeight must be a whole number") { Marshal.uint(value, "birthHeight") }
        }
    }

    /** An omitted option stays null, so the Kotlin SDK's own default applies. */
    @Test
    fun shouldPassOpenOptionsThroughAndLeaveOmittedOnesToTheSdk() {
        val omitted = OpenOptions.of("testnet", null, null)
        assertEquals(Network.TESTNET, omitted.network)
        assertNull(omitted.contextProvider)
        assertNull(omitted.keySecurityPolicy)

        val given = OpenOptions.of("mainnet", "trusted", "deviceBound")
        assertEquals(Network.MAINNET, given.network)
        assertEquals(Sdk.ContextProviderKind.TRUSTED, given.contextProvider)
        assertEquals(KeySecurityPolicy.DEVICE_BOUND, given.keySecurityPolicy)
        assertEquals(Sdk.ContextProviderKind.ADAPTIVE, OpenOptions.of("testnet", "adaptive", null).contextProvider)
        assertEquals(KeySecurityPolicy.AUTH_GATED, OpenOptions.of("testnet", null, "authGated").keySecurityPolicy)

        assertBridgeError("options.network must be") { OpenOptions.of("regtest", null, null) }
        assertBridgeError("options.contextProvider must be") { OpenOptions.of("testnet", "spv", null) }
        assertBridgeError("options.androidKeySecurityPolicy must be") { OpenOptions.of("testnet", null, "DEVICE_BOUND") }
    }

    /** The devnet's name and URL pass as given: the Kotlin SDK checks them. */
    @Test
    fun shouldTakeADevnetWithItsNameAndRefuseOneWithoutOrOnAnotherNetwork() {
        val named = OpenOptions.of("devnet", null, null, devnet = DevnetOptions("mezcal", null))
        assertEquals(Network.DEVNET, named.network)
        assertEquals(DevnetOptions("mezcal", null), named.devnet)
        val withUrl = DevnetOptions("", "http://192.0.2.1")
        assertEquals(withUrl, OpenOptions.of("devnet", null, null, devnet = withUrl).devnet)
        assertNull(OpenOptions.of("testnet", null, null).devnet)

        assertBridgeError("options.devnet is missing") { OpenOptions.of("devnet", null, null) }
        for (network in listOf("testnet", "mainnet")) {
            assertBridgeError("options.devnet is only for network 'devnet'") {
                OpenOptions.of(network, null, null, devnet = DevnetOptions("mezcal", null))
            }
        }
    }

    private fun assertBridgeError(expected: String, block: () -> Unit) {
        try {
            block()
            fail("expected a BridgeException containing '$expected'")
        } catch (error: BridgeException) {
            assertTrue("'${error.message}' should contain '$expected'", error.message.orEmpty().contains(expected))
        }
    }
}
