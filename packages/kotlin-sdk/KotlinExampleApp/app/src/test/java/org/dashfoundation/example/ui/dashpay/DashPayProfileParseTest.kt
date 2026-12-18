package org.dashfoundation.example.ui.dashpay

import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The profile JSON carries each payment address as the hex of its stored
 * bytes, at the length the wallet hands over. The Platform address is 21 bytes
 * for a P2PKH or P2SH address and 33 for a post-quantum one. Runs on
 * Robolectric for Android's own org.json.
 */
@RunWith(RobolectricTestRunner::class)
class DashPayProfileParseTest {

    private fun hex(bytes: ByteArray) = bytes.joinToString("") { "%02x".format(it) }

    @Test
    fun shouldReadAPlatformAddressOfEitherSizeAtItsLength() {
        val older = byteArrayOf(0) + ByteArray(20) { 0x11 }
        val postQuantum = byteArrayOf(2) + ByteArray(32) { 0x22 }
        for (address in listOf(older, postQuantum)) {
            val profile = parseDashPayProfile(
                """{"displayName":"Tips","platformPaymentAddress":"${hex(address)}"}""",
            )
            assertArrayEquals(address, profile?.paymentAddress(DashPayPaymentAddressKind.PLATFORM))
        }
    }

    @Test
    fun shouldReadNoPlatformAddressWhenTheJsonHasNone() {
        val profile = parseDashPayProfile("""{"displayName":"Tips"}""")
        assertNull(profile?.paymentAddress(DashPayPaymentAddressKind.PLATFORM))
    }
}
