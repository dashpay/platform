package org.dashfoundation.shielded.reactnative

import org.dashfoundation.shielded.reactnative.DashShieldedModule.Companion.codeOf
import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.dash.DashException

/** `DashShieldedModule.codeOf`: the code JS gets for a failure. */
class DashShieldedModuleCodeTest {
    @Test
    fun `should pass on the class the library gives a spend`() {
        assertEquals("NOT_SENT", codeOf(DashException.NotSent("r", false), "MAYBE_SENT"))
        assertEquals("NOT_SENT_RETRYABLE", codeOf(DashException.NotSent("r", true), "MAYBE_SENT"))
        assertEquals("MAYBE_SENT", codeOf(DashException.MaybeSent("r"), "NOT_SENT"))
    }

    @Test
    fun `should give a failure the library did not class the code of when it struck`() {
        for (error in listOf(DashException.Internal("r"), IllegalStateException("handback"), UnsatisfiedLinkError())) {
            assertEquals("MAYBE_SENT", codeOf(error, "MAYBE_SENT"))
            assertEquals("SHIELDED_ERROR", codeOf(error, "SHIELDED_ERROR"))
        }
    }
}
