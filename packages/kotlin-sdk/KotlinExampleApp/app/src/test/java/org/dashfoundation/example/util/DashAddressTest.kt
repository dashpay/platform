package org.dashfoundation.example.util

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DashAddressTest {

    private val raw43 = ByteArray(43) { (it + 7).toByte() }

    @Test
    fun encodeOrchardRoundTripsThroughParse() {
        val encoded = DashAddress.encodeOrchard(raw43, Network.TESTNET)
        assertNotNull(encoded)
        assertTrue(
            "testnet Orchard addresses carry the tdash HRP",
            encoded!!.startsWith("tdash1"),
        )
        val parsed = DashAddress.parse(encoded, Network.TESTNET)
        assertTrue(parsed is DashAddressType.Orchard)
        assertArrayEquals(raw43, (parsed as DashAddressType.Orchard).raw43)
    }

    @Test
    fun encodeOrchardUsesMainnetHrpOnMainnet() {
        val encoded = DashAddress.encodeOrchard(raw43, Network.MAINNET)
        assertNotNull(encoded)
        assertTrue(encoded!!.startsWith("dash1"))
    }

    @Test
    fun encodeOrchardRejectsWrongLength() {
        assertNull(DashAddress.encodeOrchard(ByteArray(42), Network.TESTNET))
        assertNull(DashAddress.encodeOrchard(ByteArray(44), Network.TESTNET))
    }

    private val refuse: (String, Network) -> Boolean = { _, _ -> false }

    @Test
    fun wrongNetworkHrpIsUnknown() {
        val mainnetEncoded = DashAddress.encodeOrchard(raw43, Network.MAINNET)!!
        assertEquals(
            DashAddressType.Unknown,
            DashAddress.parse(mainnetEncoded, Network.TESTNET, refuse),
        )
    }

    /** Rust's reader stands in: the native library is not loaded here. */
    private val rustRefuses: (String) -> ByteArray =
        { throw DashSdkError.InvalidParameter("not a Platform address") }

    @Test
    fun everyPlatformAddressRustReadsIsAPlatformAddress() {
        // Bech32m type byte, hash length and storage type byte of P2PKH, P2SH,
        // P2PQKH and P2PQSH. Which are addresses is Rust's answer alone.
        val types = listOf(Triple(0xb0, 20, 0), Triple(0x80, 20, 1), Triple(0x00, 32, 2), Triple(0xd8, 32, 3))
        for ((bech32mType, hashLength, storageType) in types) {
            val hash = ByteArray(hashLength) { it.toByte() }
            val text = Bech32m.encode("tdash", byteArrayOf(bech32mType.toByte()) + hash)!!
            val storage = byteArrayOf(storageType.toByte()) + hash
            val asked = mutableListOf<String>()
            val parsed = DashAddress.parse(" $text\n", Network.TESTNET, refuse) { asked += it; storage }
            assertEquals(DashAddressType.Platform(PlatformAddressDestination(storage)), parsed)
            assertEquals("Rust gets the trimmed text", listOf(text), asked)
        }
    }

    @Test
    fun textRustRefusesIsNoPlatformAddress() {
        val text = Bech32m.encode("tdash", byteArrayOf(0x42) + ByteArray(20))!!
        assertEquals(DashAddressType.Unknown, DashAddress.parse(text, Network.TESTNET, refuse, rustRefuses))
    }

    @Test
    fun aPlatformAddressOfAnotherNetworkNeverReachesRust() {
        // Rust reads either HRP, so the network is matched before it is asked.
        val mainnet = Bech32m.encode("dash", byteArrayOf(0x00) + ByteArray(32))!!
        assertEquals(
            DashAddressType.Unknown,
            DashAddress.parse(mainnet, Network.TESTNET, refuse) { error("asked for another network") },
        )
    }

    @Test
    fun parseOrchardReadsOnlyOrchardAddresses() {
        val orchard = DashAddress.encodeOrchard(raw43, Network.TESTNET)!!
        assertArrayEquals(raw43, DashAddress.parseOrchard(orchard, Network.TESTNET))
        assertNull(DashAddress.parseOrchard(orchard, Network.MAINNET))
        assertNull(DashAddress.parseOrchard(Bech32m.encode("tdash", byteArrayOf(0) + ByteArray(32))!!, Network.TESTNET))
        assertNull(DashAddress.parseOrchard("not-an-address", Network.TESTNET))
    }

    @Test
    fun coreAddressDetectedWhenRustAcceptsIt() {
        val core = Base58.encode(ByteArray(25) { (it + 1).toByte() })
        val asked = mutableListOf<Pair<String, Network>>()
        val parsed = DashAddress.parse(core, Network.DEVNET, isValidCoreAddress = { address, network ->
            asked += address to network
            true
        })
        assertTrue(parsed is DashAddressType.Core)
        assertEquals(core, (parsed as DashAddressType.Core).address)
        // The selected network reaches Rust unchanged: Rust groups the
        // networks that share address prefixes.
        assertEquals(listOf(core to Network.DEVNET), asked)
    }

    @Test
    fun coreAddressRustRefusesIsUnknown() {
        // A wrong network or a bad checksum: Rust's answer decides.
        val core = Base58.encode(ByteArray(25) { (it + 1).toByte() })
        assertEquals(DashAddressType.Unknown, DashAddress.parse(core, Network.MAINNET, refuse))
    }

    @Test
    fun textThatIsNoBech32mAddressIsLeftToTheCoreCheck() {
        // No Kotlin length or alphabet gate: Rust refuses what is not Core.
        val asked = mutableListOf<String>()
        val check: (String, Network) -> Boolean = { address, _ -> asked += address; false }
        val short = Base58.encode(ByteArray(24) { 1 })
        assertEquals(DashAddressType.Unknown, DashAddress.parse("not-an-address", Network.TESTNET, check))
        assertEquals(DashAddressType.Unknown, DashAddress.parse(short, Network.TESTNET, check))
        assertEquals(listOf("not-an-address", short), asked)
    }

    @Test
    fun platformAndOrchardAddressesNeverReachTheCoreCheck() {
        val check: (String, Network) -> Boolean = { _, _ -> error("not a Core candidate") }
        val orchard = DashAddress.encodeOrchard(raw43, Network.TESTNET)!!
        val platform = Bech32m.encode("tdash", byteArrayOf(0xb0.toByte()) + ByteArray(20))!!
        assertTrue(DashAddress.parse(orchard, Network.TESTNET, check) is DashAddressType.Orchard)
        assertTrue(DashAddress.parse(platform, Network.TESTNET, check) { ByteArray(21) } is DashAddressType.Platform)
    }

    @Test
    fun garbageIsUnknown() {
        val check: (String, Network) -> Boolean = { _, _ -> error("empty text is never checked") }
        assertEquals(DashAddressType.Unknown, DashAddress.parse("", Network.TESTNET, check))
        assertEquals(DashAddressType.Unknown, DashAddress.parse("   ", Network.TESTNET, check))
    }
}
