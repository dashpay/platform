package org.dashfoundation.example

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.DashAddressType
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

/**
 * [DashAddress.parse] with Rust's `Address.validate`, not the stand-in the JVM
 * tests pass: the check the send and withdraw screens make on a typed Core
 * address. The addresses are the first receive addresses pinned in the SDK's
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

    private companion object {
        const val TESTNET = "yiz7bBUGQUJ4cTfUWqwwPq7g8XTc7ynEEw"
        const val MAINNET = "XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5"
    }
}
