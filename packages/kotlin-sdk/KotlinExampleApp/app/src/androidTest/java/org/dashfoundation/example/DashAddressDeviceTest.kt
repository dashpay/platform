package org.dashfoundation.example

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.DashAddressType
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

/**
 * [DashAddress.parse] with Rust's `Address.validate`, not the stand-in the JVM
 * tests pass: the check the send and withdraw screens make on a typed Core
 * address, and with Rust's reader of a Platform one. The Core addresses are the first receive addresses pinned in the SDK's
 * KeyWalletHelpersTest.
 */
@RunWith(AndroidJUnit4::class)
class DashAddressDeviceTest {

    @Test
    fun shouldAcceptACoreAddressOnItsOwnNetworkOnly() {
        assertEquals(DashAddressType.Core(TESTNET), DashAddress.parse(TESTNET, Network.TESTNET))
        assertEquals(DashAddressType.Core(MAINNET), DashAddress.parse(MAINNET, Network.MAINNET))
        assertEquals(DashAddressType.Unknown, DashAddress.parse(TESTNET, Network.MAINNET))
        assertEquals(DashAddressType.Unknown, DashAddress.parse(MAINNET, Network.TESTNET))
    }

    @Test
    fun shouldCheckADevnetOrRegtestAddressAsATestnetOne() {
        assertEquals(DashAddressType.Core(TESTNET), DashAddress.parse(TESTNET, Network.DEVNET))
        assertEquals(DashAddressType.Core(TESTNET), DashAddress.parse(TESTNET, Network.REGTEST))
        assertEquals(DashAddressType.Unknown, DashAddress.parse(MAINNET, Network.DEVNET))
    }

    @Test
    fun shouldRefuseABrokenChecksumAndText() {
        // Same length and alphabet, last character changed: still a 25-byte
        // payload, so only Rust's checksum check can refuse it.
        val broken = TESTNET.dropLast(1) + if (TESTNET.last() == 'w') 'x' else 'w'
        assertEquals(DashAddressType.Unknown, DashAddress.parse(broken, Network.TESTNET))
        assertEquals(DashAddressType.Unknown, DashAddress.parse("not an address", Network.TESTNET))
        assertEquals(DashAddressType.Unknown, DashAddress.parse("", Network.TESTNET))
    }

    @Test
    fun shouldTrimAroundAnAddress() {
        assertEquals(DashAddressType.Core(TESTNET), DashAddress.parse("  $TESTNET\n", Network.TESTNET))
    }

    @Test
    fun shouldReadAPlatformAddressOfEachHashLengthOnItsOwnNetworkOnly() {
        val postQuantum = PlatformAddressDestination(byteArrayOf(0x02) + ByteArray(32) { 0x33 })
        assertEquals(DashAddressType.Platform(postQuantum), DashAddress.parse(P2PQKH, Network.TESTNET))
        assertEquals(DashAddressType.Platform(postQuantum), DashAddress.parse(P2PQKH, Network.DEVNET))
        assertEquals(DashAddressType.Unknown, DashAddress.parse(P2PQKH, Network.MAINNET))
        val classical = PlatformAddressDestination(byteArrayOf(0x00) + ByteArray(20) { 0x11 })
        assertEquals(DashAddressType.Platform(classical), DashAddress.parse(P2PKH, Network.TESTNET))
        assertEquals(DashAddressType.Unknown, DashAddress.parse(P2PQKH.dropLast(1) + "p", Network.TESTNET))
    }

    private companion object {
        /** Pinned with their storage bytes in the SDK's PlatformAddressTextBindingTest. */
        const val P2PQKH = "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q"
        const val P2PKH = "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl"
        const val TESTNET = "yiz7bBUGQUJ4cTfUWqwwPq7g8XTc7ynEEw"
        const val MAINNET = "XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5"
    }
}
