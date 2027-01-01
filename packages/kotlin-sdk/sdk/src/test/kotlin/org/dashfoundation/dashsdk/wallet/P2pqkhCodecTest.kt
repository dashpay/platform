package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Decoding of the JSON `rs-unified-sdk-jni/src/platform_address_p2pqkh.rs` returns. */
@RunWith(RobolectricTestRunner::class)
class P2pqkhCodecTest {
    private val hashHex = "ab".repeat(32)
    private val storageHex = "02$hashHex"
    private val addressJson = """{"hash":"$hashHex","storageBytes":"$storageHex","bech32m":"tdash1qexample"}"""

    @Test
    fun shouldDecodeAnAddressInEveryForm() {
        val address = P2pqkhCodec.address(org.json.JSONObject(addressJson))
        assertArrayEquals(ByteArray(32) { 0xab.toByte() }, address.hash)
        assertArrayEquals(byteArrayOf(2) + ByteArray(32) { 0xab.toByte() }, address.destination.storageBytes)
        assertEquals("tdash1qexample", address.bech32m)
        assertEquals(listOf(address), P2pqkhCodec.addresses("[$addressJson]"))
    }

    @Test
    fun shouldDecodeRecordsWithAndWithoutAProvenState() {
        val records = P2pqkhCodec.records(
            """[{"address":$addressJson,"accountIndex":0,"keyClass":1,"keyType":5,"addressIndex":4294967295,
                 "funds":{"balance":500,"nonce":3,"asOfHeight":77},"isUsed":true},
                {"address":$addressJson,"accountIndex":2,"keyClass":0,"keyType":12,"addressIndex":0,
                 "funds":null,"isUsed":false}]""",
        )
        assertEquals(2, records.size)
        assertEquals(4294967295L, records[0].addressIndex)
        assertEquals(P2pqkhFunds(500, 3, 77), records[0].funds)
        assertTrue(records[0].isUsed)
        assertEquals(12, records[1].keyType)
        assertNull(records[1].funds)
        assertFalse(records[1].isUsed)
    }

    @Test
    fun shouldDecodeThePreflightAndPackTheHashesEndToEnd() {
        val blocked = P2pqkhCodec.preflight(
            """{"canWithdraw":false,"netWithdrawable":0,"estimatedFee":0,"reason":"too many inputs"}""",
        )
        assertFalse(blocked.canWithdraw)
        assertEquals("too many inputs", blocked.reason)
        val first = ByteArray(32) { 1 }
        val second = ByteArray(32) { 2 }
        assertArrayEquals(first + second, P2pqkhCodec.pack(listOf(first, second)))
        assertEquals(0, P2pqkhCodec.pack(emptyList()).size)
        // Two wrong lengths can add up to a right one: Rust could not tell.
        assertThrows(IllegalArgumentException::class.java) {
            P2pqkhCodec.pack(listOf(ByteArray(31), ByteArray(33)))
        }
    }

    /**
     * That this compiles is the test: a call by position with plain integer
     * literals names one overload. The credits and the fee rate are an `Int`
     * and a `Long` in different places, so two overloads of the same length
     * would make such a call ambiguous.
     */
    @Test
    fun shouldTellTheWithdrawalsApartByPosition() {
        val withdrawals = listOf<suspend ManagedPlatformWallet.(Long, Long) -> Any>(
            { signer, resolver -> withdrawWithP2pqkh(0, "yAddress", 144, signer, resolver) },
            { _, _ -> withdrawWithP2pqkh(0, "yAddress", 144, 20) },
            { signer, resolver -> withdrawWithP2pqkh(0, "yAddress", 100_000_000, 144, signer, resolver) },
            { signer, resolver -> withdrawWithP2pqkh(0, "yAddress", emptyList(), 144, signer, resolver) },
        )
        assertEquals(4, withdrawals.size)
    }
}
