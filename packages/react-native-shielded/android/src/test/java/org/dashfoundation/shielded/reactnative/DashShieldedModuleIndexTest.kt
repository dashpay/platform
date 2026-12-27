package org.dashfoundation.shielded.reactnative

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/** `DashShieldedModule.index`: a JS number as the unsigned 32-bit integer the library takes. */
class DashShieldedModuleIndexTest {
    private fun refused(value: Double): String {
        val error = assertThrows(IllegalArgumentException::class.java) {
            DashShieldedModule.index(value, "account")
        }
        return error.message.orEmpty()
    }

    @Test
    fun `should accept every whole number from 0 to the largest unsigned 32-bit integer`() {
        assertEquals(0u, DashShieldedModule.index(0.0, "account"))
        // JS has a negative zero, and it is still zero.
        assertEquals(0u, DashShieldedModule.index(-0.0, "account"))
        assertEquals(1u, DashShieldedModule.index(1.0, "account"))
        assertEquals(9999u, DashShieldedModule.index(9999.0, "defaultPort"))
        // Past the signed 32-bit range, where a conversion through Int would go wrong.
        assertEquals(2147483648u, DashShieldedModule.index(2147483648.0, "account"))
        assertEquals(UInt.MAX_VALUE, DashShieldedModule.index(4294967295.0, "account"))
    }

    @Test
    fun `should refuse a negative number`() {
        refused(-1.0)
        refused(-0.5)
        refused(-4294967296.0)
    }

    @Test
    fun `should refuse a fraction`() {
        refused(0.5)
        refused(1.0000001)
        refused(4294967294.5)
    }

    @Test
    fun `should refuse a number above the largest unsigned 32-bit integer`() {
        refused(4294967296.0)
        refused(4294967295.5)
        refused(1e20)
        refused(Double.MAX_VALUE)
    }

    @Test
    fun `should refuse a number that is not finite`() {
        refused(Double.NaN)
        refused(Double.POSITIVE_INFINITY)
        refused(Double.NEGATIVE_INFINITY)
    }

    @Test
    fun `should name the argument and the value it refuses`() {
        assertEquals("account must be a whole number from 0 to 4294967295, got -1.0", refused(-1.0))
        assertEquals(
            "coreFeePerByte must be a whole number from 0 to 4294967295, got 1.5",
            assertThrows(IllegalArgumentException::class.java) {
                DashShieldedModule.index(1.5, "coreFeePerByte")
            }.message,
        )
    }
}
