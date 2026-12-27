package org.dashfoundation.shielded.reactnative

import org.dashfoundation.shielded.reactnative.DashShieldedModule.Companion.codeOf
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/** `DashShieldedModule.codeOf`: the code JS gets for a failure. */
class DashShieldedModuleCodeTest {
    @Test
    fun `should pass on the class the library gives a failure`() {
        for (code in listOf("NOT_SENT", "NOT_SENT_RETRYABLE", "MAYBE_SENT", "SHIELDED_ERROR")) {
            val failure = assertThrows(LibraryFailure::class.java) { valueOf(arrayOf(code, "why")) }
            assertEquals("why", failure.message)
            assertEquals(code, codeOf(failure, "otherwise"))
        }
    }

    @Test
    fun `should give a failure the library did not class the code of when it struck`() {
        for (error in listOf(IllegalStateException("handback"), UnsatisfiedLinkError(), OutOfMemoryError())) {
            assertEquals("MAYBE_SENT", codeOf(error, "MAYBE_SENT"))
            assertEquals("SHIELDED_ERROR", codeOf(error, "SHIELDED_ERROR"))
        }
    }
}
