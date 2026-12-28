package org.dashfoundation.example.services

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class KeyDisableGateTest {

    @Test
    fun `should allow a key only when the wallet names no refusal`() = runBlocking {
        assertEquals(KeyDisableGate.Allowed, KeyDisableGate.ask { null })
        assertEquals(KeyDisableGate.Refused("last key"), KeyDisableGate.ask { "last key" })
        assertEquals(KeyDisableGate.Refused("no wallet"), KeyDisableGate.ask { error("no wallet") })
    }
}
