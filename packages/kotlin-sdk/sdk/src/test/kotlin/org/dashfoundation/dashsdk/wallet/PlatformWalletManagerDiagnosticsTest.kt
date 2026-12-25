package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.ffi.TrackedAssetLockNativeData
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The decoding of the manager snapshots the JNI layer hands over
 * (`rs-unified-sdk-jni/src/manager_snapshots.rs`), and the CoinJoin account
 * type of a Core payment.
 */
class PlatformWalletManagerDiagnosticsTest {

    @Test
    fun `should split concatenated ids into 32-byte ids`() {
        val flat = ByteArray(64) { if (it < 32) 1 else 2 }

        val ids = splitIds32(flat)

        assertEquals(2, ids.size)
        assertArrayEquals(ByteArray(32) { 1 }, ids[0])
        assertArrayEquals(ByteArray(32) { 2 }, ids[1])
        assertTrue(splitIds32(ByteArray(0)).isEmpty())
        assertThrows(IllegalArgumentException::class.java) { splitIds32(ByteArray(33)) }
    }

    @Test
    fun `should read each identity row's index little-endian and unsigned`() {
        val flat = byteArrayOf(1, 0, 0, 0) + ByteArray(32) { 0x0a } +
            byteArrayOf(0xff.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte()) + ByteArray(32) { 0x0b }

        val rows = walletIdentityRows(flat)

        assertEquals(listOf(1L, 0xFFFF_FFFFL), rows.map { it.registrationIndex })
        assertArrayEquals(ByteArray(32) { 0x0a }, rows[0].identityId)
        assertArrayEquals(ByteArray(32) { 0x0b }, rows[1].identityId)
        assertThrows(IllegalArgumentException::class.java) { walletIdentityRows(ByteArray(35)) }
    }

    @Test
    fun `should keep every tracked asset lock with unsigned numbers`() {
        val native = TrackedAssetLockNativeData(
            outpointTxid = ByteArray(32) { 3 },
            outpointVout = -1,
            fundingType = 4,
            status = 0xfe.toByte(),
            registrationIndex = Int.MIN_VALUE,
            instantLockPresent = true,
            chainLockHeight = 99,
            identityRecipient = null,
            identityRecipientUnassigned = false,
            hasPlatformAddressRecipients = true,
        )

        val lock = TrackedAssetLockSnapshot.fromNative(native)

        assertEquals(0xFFFF_FFFFL, lock.outpointVout)
        assertEquals(4, lock.lockType)
        assertEquals(254, lock.status)
        assertEquals(0x8000_0000L, lock.registrationIndex)
        assertEquals(99L, lock.chainLockHeight)
        assertNull(lock.identityRecipient)
        assertTrue(lock.hasPlatformAddressRecipients)
    }

    @Test
    fun `should send from the CoinJoin account with the builder's CoinJoin type`() {
        for (type in ManagedPlatformWallet.AccountType.entries) {
            val builder = CoreTransactionBuilder.AccountType.entries.single { it.name == type.name }
            assertEquals(builder.ffiValue, type.ffiValue)
        }
        assertEquals(2, ManagedPlatformWallet.AccountType.COIN_JOIN.ffiValue)
    }
}
