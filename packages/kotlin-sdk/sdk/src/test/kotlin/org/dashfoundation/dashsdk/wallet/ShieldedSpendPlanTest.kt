package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.ShieldedSpendPlanData
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The plan a native `shieldedPlanSpend` returns maps field by field, the kind
 * byte maps as the FFI numbers it, and the digest is copied in and out so a
 * caller cannot change the plan it confirmed.
 */
class ShieldedSpendPlanTest {

    private fun data(kind: Int = 2, digest: ByteArray = ByteArray(32) { it.toByte() }) =
        ShieldedSpendPlanData(
            kind = kind,
            coreFeePerByte = 1,
            amount = 50_000_000L,
            recipientAmount = 49_999_000L,
            fee = 1_234_567L,
            totalInput = 60_000_000L,
            totalDebited = 51_234_567L,
            noteCount = 3,
            digest = digest,
        )

    @Test
    fun `should map the kind bytes as the FFI numbers them`() {
        assertEquals(ShieldedSpendKind.Transfer, ShieldedSpendKind.fromNative(0))
        assertEquals(ShieldedSpendKind.Unshield, ShieldedSpendKind.fromNative(1))
        assertEquals(ShieldedSpendKind.Withdrawal, ShieldedSpendKind.fromNative(2))
        assertEquals(ShieldedSpendKind.IdentityTopUp, ShieldedSpendKind.fromNative(4))
        assertEquals(
            listOf(0, 1, 2, 4),
            ShieldedSpendKind.entries.map { it.native },
        )
    }

    @Test
    fun `should refuse an unknown kind byte`() {
        for (unknown in listOf(3, 5, -1)) {
            assertThrows(DashSdkError.SerializationError::class.java) {
                ShieldedSpendPlan.fromNative(data(kind = unknown))
            }
        }
    }

    @Test
    fun `should map every field of the native plan`() {
        val digest = ByteArray(32) { (it * 3).toByte() }
        val plan = ShieldedSpendPlan.fromNative(data(digest = digest))
        assertEquals(ShieldedSpendKind.Withdrawal, plan.kind)
        assertEquals(1, plan.coreFeePerByte)
        assertEquals(50_000_000L, plan.amount)
        assertEquals(49_999_000L, plan.recipientAmount)
        assertEquals(1_234_567L, plan.fee)
        assertEquals(60_000_000L, plan.totalInput)
        assertEquals(51_234_567L, plan.totalDebited)
        assertEquals(3, plan.noteCount)
        assertArrayEquals(digest, plan.digest)
    }

    @Test
    fun `should copy the digest in and out`() {
        val digest = ByteArray(32) { 7 }
        val plan = ShieldedSpendPlan.fromNative(data(digest = digest))
        digest[0] = 9
        assertEquals(7.toByte(), plan.digest[0])
        plan.digest[1] = 9
        assertEquals(7.toByte(), plan.digest[1])
    }

    @Test
    fun `should compare plans by value with the digest by content`() {
        val a = ShieldedSpendPlan.fromNative(data())
        val b = ShieldedSpendPlan.fromNative(data())
        assertEquals(a, b)
        assertEquals(a.hashCode(), b.hashCode())
        val other = ShieldedSpendPlan.fromNative(data(digest = ByteArray(32) { 1 }))
        assertNotEquals(a, other)
    }

    @Test
    fun `should leave the digest out of toString`() {
        val plan = ShieldedSpendPlan.fromNative(data(digest = ByteArray(32) { 0x5a }))
        assertFalse(plan.toString().contains("digest"))
    }
}
