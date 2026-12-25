package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The `shieldedAssetLockBuilt` event as `ios/DashSdkShieldedMarshal.swift` writes it, from the
 * outpoint the Kotlin SDK's `shieldedFundFromAssetLock` reports.
 */
class ShieldedAssetLockBuiltEventTest {

    @Test
    fun `should write the outpoint with the txid in display order and an unsigned vout`() {
        // txid 0x01..0x20 in wire order, then vout 0xFFFFFFFF little-endian.
        val raw = ByteArray(32) { (it + 1).toByte() } + byteArrayOf(-1, -1, -1, -1)
        val outPoint = AssetLockBuiltOutPoint.fromRawBytes(raw)

        val event = ShieldedMarshal.assetLockBuiltEvent("m", ByteArray(32) { 9 }, "op", outPoint)

        assertEquals("shieldedAssetLockBuilt", event["type"])
        assertEquals("m", event["managerId"])
        assertEquals("09".repeat(32), event["walletId"])
        assertEquals("op", event["operationId"])
        // The txid of the stored row's key: `outPoint` is `<txid>:<vout>`.
        assertEquals((32 downTo 1).joinToString("") { "%02x".format(it) }, event["txid"])
        assertEquals(event["txid"], (event["outPoint"] as String).substringBefore(':'))
        assertEquals(4_294_967_295.0, event["vout"])
        assertEquals(outPoint.outPointHex, event["outPoint"])
    }

    @Test
    fun `should write a missing operation id as null`() {
        val outPoint = AssetLockBuiltOutPoint.fromRawBytes(ByteArray(36))
        val event = ShieldedMarshal.assetLockBuiltEvent("m", ByteArray(32), null, outPoint)
        assertEquals(null, event["operationId"])
        assertEquals(0.0, event["vout"])
    }
}
