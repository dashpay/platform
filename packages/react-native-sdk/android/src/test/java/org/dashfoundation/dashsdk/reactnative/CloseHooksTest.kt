package org.dashfoundation.dashsdk.reactnative

import org.junit.Assert.assertEquals
import org.junit.Test

class CloseHooksTest {
    private val reported = mutableListOf<String>()
    private val hooks = CloseHooks { message, _ -> reported.add(message) }

    @Test
    fun `should run every hook once, in the order added`() {
        val ran = mutableListOf<Int>()
        hooks.add { ran.add(1) }
        hooks.add { ran.add(2) }

        hooks.run()
        hooks.run()

        assertEquals(listOf(1, 2), ran)
    }

    @Test
    fun `should run a hook added after the close began at once`() {
        val ran = mutableListOf<String>()
        hooks.run()

        hooks.add { ran.add("late") }

        assertEquals(listOf("late"), ran)
    }

    @Test
    fun `should report a hook that throws and still run the others`() {
        val ran = mutableListOf<Int>()
        hooks.add { throw IllegalStateException("boom") }
        hooks.add { ran.add(2) }

        hooks.run()

        assertEquals(listOf(2), ran)
        assertEquals(listOf("A close hook failed"), reported)
    }

    @Test
    fun `should not run a hook before the close begins`() {
        val ran = mutableListOf<Int>()

        hooks.add { ran.add(1) }

        assertEquals(emptyList<Int>(), ran)
    }
}
